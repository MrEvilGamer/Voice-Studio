//! Real-time low-latency audio engine:
//! capture → hybrid VoiceIsolator → speech-gated AGC → 7-stage studio DSP → EQ → sinks.
//!
//! Low-latency optimizations:
//! - Lock-free `Thread::unpark` wakeup from capture callback (eliminates 15.6 ms Windows timer sleep).
//! - Windows MMCSS `"Pro Audio"` real-time thread scheduling (`AvSetMmThreadCharacteristicsW`).
//! - Fixed low-latency WASAPI buffer requests on both input and output streams with automatic fallback.
//! - Sub-millisecond (0.67 ms) SIMD windowed-sinc resampling (`rubato::SincFixedIn`) replacing 26 ms FFT blocks.
//! - Dynamic latency-scaled sink prefill + proportional drift & backlog controller.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, StreamConfig, SupportedStreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use serde::Serialize;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

use crate::ai::VoiceIsolator;
use crate::dsp::{Agc, StudioChain, StudioParams};

pub const TARGET_RATE: usize = 48000;
pub const FRAME: usize = 480; // 10 ms @ 48 kHz

const INPUT_RING: usize = 19200; // 400 ms capacity (capped dynamically during steady state)
const SINK_RING: usize = 9600; // 200 ms capacity

// ---------------------------------------------------------------------------
// Windows MMCSS "Pro Audio" real-time thread priority guard
// ---------------------------------------------------------------------------

pub struct MmcssGuard {
    #[cfg(windows)]
    handle: *mut core::ffi::c_void,
}

#[cfg(windows)]
#[link(name = "avrt")]
extern "system" {
    fn AvSetMmThreadCharacteristicsW(
        task_name: *const u16,
        task_index: *mut u32,
    ) -> *mut core::ffi::c_void;
    fn AvRevertMmThreadCharacteristics(handle: *mut core::ffi::c_void) -> i32;
}

impl MmcssGuard {
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            let task: [u16; 10] = [
                b'P' as u16,
                b'r' as u16,
                b'o' as u16,
                b' ' as u16,
                b'A' as u16,
                b'u' as u16,
                b'd' as u16,
                b'i' as u16,
                b'o' as u16,
                0,
            ];
            let mut idx = 0u32;
            let handle = unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut idx) };
            Self { handle }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            unsafe {
                AvRevertMmThreadCharacteristics(self.handle);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineState {
    Stopped = 0,
    Starting = 1,
    Running = 2,
    Restarting = 3,
    Error = 4,
}

fn state_from_u8(v: u8) -> EngineState {
    match v {
        1 => EngineState::Starting,
        2 => EngineState::Running,
        3 => EngineState::Restarting,
        4 => EngineState::Error,
        _ => EngineState::Stopped,
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub state: EngineState,
    pub input_rms_db: f32,
    pub input_peak_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub clip: bool,
    pub noise_removed_db: f32,
    pub gr_db: f32,
    pub gate_open: bool,
    pub proc_ms: f32,
    pub pipeline_ms: f32,
    pub ai_active: bool,
    pub dsp_active: bool,
    pub agc_db: f32,
    pub vad: f32,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DevInfo {
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceLists {
    pub inputs: Vec<DevInfo>,
    pub outputs: Vec<DevInfo>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSelection {
    pub input: Option<String>,
    pub monitor: Option<String>,
    pub virtual_out: Option<String>,
    pub buffer_frames: u32,
}

impl DeviceSelection {
    pub fn with_buffers(mut self, buffer_frames: u32) -> Self {
        self.buffer_frames = buffer_frames;
        self
    }
}

/// Real-time-safe atomic control surface shared between UI and processing thread.
pub struct Controls {
    pub mode_enhanced: AtomicBool,
    pub blend_permille: AtomicU32, // 0..1000
    pub smart_gate: AtomicBool,
    pub studio_on: AtomicBool,
    pub warmth_permille: AtomicU32, // 0..1000
    pub air_permille: AtomicU32,    // 0..1000
    pub monitor_on: AtomicBool,
    pub monitor_vol_permille: AtomicU32, // 0..1000
    pub auto_gain: AtomicBool,
    /// True when `voice_studio_vst.dll` is already processing this microphone inside Equalizer APO (`audiodg.exe`).
    pub apo_bypass_local_dsp: AtomicBool,
    /// True when Equalizer APO is already applying `speaker_eq` system-wide on the monitoring playback device.
    pub apo_bypass_local_speaker_eq: AtomicBool,
}

impl Controls {
    pub fn new() -> Self {
        Self {
            mode_enhanced: AtomicBool::new(true),
            blend_permille: AtomicU32::new(850),
            smart_gate: AtomicBool::new(true),
            studio_on: AtomicBool::new(true),
            warmth_permille: AtomicU32::new(550),
            air_permille: AtomicU32::new(550),
            monitor_on: AtomicBool::new(false),
            monitor_vol_permille: AtomicU32::new(800),
            auto_gain: AtomicBool::new(true),
            apo_bypass_local_dsp: AtomicBool::new(false),
            apo_bypass_local_speaker_eq: AtomicBool::new(false),
        }
    }
}

#[derive(Clone, Debug)]
pub enum DevEvent {
    ListChanged,
}

enum Cmd {
    Apply(DeviceSelection),
    Shutdown,
}

// ---------------------------------------------------------------------------
// Shared engine state
// ---------------------------------------------------------------------------

struct SharedInput {
    cons: Mutex<Consumer<f32>>,
    rate: Mutex<usize>,
    drain: AtomicBool,
    proc_thread: OnceLock<Thread>,
}

impl SharedInput {
    #[inline(always)]
    fn wake_processor(&self) {
        if let Some(t) = self.proc_thread.get() {
            t.unpark();
        }
    }
}

struct SinkSlot {
    inner: Mutex<Option<SinkCore>>,
}

struct SinkRes {
    r: SincFixedIn<f32>,
    in_buf: Vec<Vec<f32>>,
    out_buf: Vec<Vec<f32>>,
    chunk_in: usize,
}

struct SinkCore {
    tx: Producer<f32>,
    rate: usize,
    target_occ: usize,
    res: Option<SinkRes>,
    pending: Vec<f32>,
    vol: f32,
    vol_target: f32,
    drops: u64,
}

struct Shared {
    controls: Arc<Controls>,
    state: AtomicU8,
    message: Mutex<Option<String>>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    input: Arc<SharedInput>,
    monitor: Arc<SinkSlot>,
    virt: Arc<SinkSlot>,
    shutdown: Arc<AtomicBool>,
    err_input: Arc<AtomicBool>,
}

impl Shared {
    fn set_state(&self, s: EngineState) {
        self.state.store(s as u8, Ordering::SeqCst);
    }
    fn set_msg(&self, m: Option<String>) {
        *self.message.lock().unwrap() = m;
    }
    fn append_msg(&self, m: &str) {
        let mut guard = self.message.lock().unwrap();
        match guard.as_mut() {
            Some(existing) => existing.push_str(&format!(" · {m}")),
            None => *guard = Some(m.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Sub-millisecond SIMD Sinc Resampler helpers
// ---------------------------------------------------------------------------

/// Public mixdown helpers for the testbed (mono downmix into a ring).
pub fn mixdown_push_pub(data: &[f32], channels: usize, tx: &mut Producer<f32>) {
    mixdown_push(data, channels, tx, |s| *s);
}
pub fn mixdown_push_conv<T: Copy>(
    data: &[T],
    channels: usize,
    tx: &mut Producer<f32>,
    conv: impl Fn(&T) -> f32,
) {
    mixdown_push(data, channels, tx, conv);
}

/// Builds a low-latency SIMD windowed-sinc mono resampler (`sinc_len = 64`,
/// algorithmic delay ~0.67 ms instead of 26 ms FFT overlap-add blocks).
pub(crate) fn make_resampler(
    from: usize,
    to: usize,
    approx_chunk: usize,
) -> Option<(SincFixedIn<f32>, usize, usize)> {
    if from == to || from == 0 || to == 0 {
        return None;
    }
    let chunk_in = approx_chunk.max(64);
    let params = SincInterpolationParameters {
        sinc_len: 64,
        f_cutoff: 0.93,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let ratio = to as f64 / from as f64;
    match SincFixedIn::<f32>::new(ratio, 1.02, params, chunk_in, 1) {
        Ok(r) => {
            let chunk_out = r.output_frames_max();
            Some((r, chunk_in, chunk_out))
        }
        Err(_) => None,
    }
}

struct InputRes {
    r: SincFixedIn<f32>,
    in_buf: Vec<Vec<f32>>,
    out_buf: Vec<Vec<f32>>,
    chunk_in: usize,
    carry: Vec<f32>,
    carry_pos: usize,
}

// ---------------------------------------------------------------------------
// Engine handle
// ---------------------------------------------------------------------------

pub struct Engine {
    pub controls: Arc<Controls>,
    shared: Arc<Shared>,
    sel: Arc<Mutex<DeviceSelection>>,
    cmd_tx: Sender<Cmd>,
    dsp_tx: Sender<StudioParams>,
    pub equalizers: Arc<Mutex<(crate::settings::EqConfig, crate::settings::EqConfig)>>,
    dev_rx: Mutex<Receiver<DevEvent>>,
}

impl Engine {
    pub fn new(initial: DeviceSelection, controls: Arc<Controls>) -> Arc<Self> {
        let (_iptx, icrx) = RingBuffer::<f32>::new(INPUT_RING);
        let shared = Arc::new(Shared {
            controls: controls.clone(),
            state: AtomicU8::new(EngineState::Starting as u8),
            message: Mutex::new(None),
            latest: Arc::new(Mutex::new(None)),
            input: Arc::new(SharedInput {
                cons: Mutex::new(icrx),
                rate: Mutex::new(TARGET_RATE),
                drain: AtomicBool::new(false),
                proc_thread: OnceLock::new(),
            }),
            monitor: Arc::new(SinkSlot {
                inner: Mutex::new(None),
            }),
            virt: Arc::new(SinkSlot {
                inner: Mutex::new(None),
            }),
            shutdown: Arc::new(AtomicBool::new(false)),
            err_input: Arc::new(AtomicBool::new(false)),
        });

        let sel = Arc::new(Mutex::new(initial));
        let (cmd_tx, cmd_rx) = channel::<Cmd>();
        let equalizers = Arc::new(Mutex::new((
            crate::settings::EqConfig::default(),
            crate::settings::EqConfig::default(),
        )));
        let process_eq = equalizers.clone();
        let (dsp_tx, dsp_rx) = channel::<StudioParams>();
        let (dev_tx, dev_rx) = channel::<DevEvent>();

        {
            let shared_proc = shared.clone();
            let join = std::thread::Builder::new()
                .name("voice-processing".into())
                .spawn(move || process_loop(shared_proc, dsp_rx, process_eq))
                .expect("spawn processing thread");
            let _ = shared.input.proc_thread.set(join.thread().clone());
        }
        {
            let shared = shared.clone();
            let sel = sel.clone();
            std::thread::Builder::new()
                .name("voice-reconfigure".into())
                .spawn(move || reconfigure_loop(shared, sel, cmd_rx))
                .expect("spawn reconfigure thread");
        }
        {
            let shared = shared.clone();
            let sel = sel.clone();
            let watcher_tx = cmd_tx.clone();
            std::thread::Builder::new()
                .name("voice-watcher".into())
                .spawn(move || watcher_loop(shared, sel, watcher_tx, dev_tx))
                .expect("spawn watcher thread");
        }

        let _ = cmd_tx.send(Cmd::Apply(sel.lock().unwrap().clone()));

        Arc::new(Self {
            controls,
            shared,
            sel,
            cmd_tx,
            dsp_tx,
            equalizers,
            dev_rx: Mutex::new(dev_rx),
        })
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        self.shared.latest.lock().unwrap().clone()
    }

    pub fn apply_devices(&self, sel: DeviceSelection) {
        let _ = self.cmd_tx.send(Cmd::Apply(sel));
    }

    pub fn set_preset_params(&self, p: StudioParams) {
        let _ = self.dsp_tx.send(p);
    }

    pub fn current_selection(&self) -> DeviceSelection {
        self.sel.lock().unwrap().clone()
    }

    pub fn poll_event(&self) -> Option<DevEvent> {
        self.dev_rx.lock().unwrap().try_recv().ok()
    }

    pub fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.input.wake_processor();
        let _ = self.cmd_tx.send(Cmd::Shutdown);
    }

    pub fn list_devices() -> DeviceLists {
        let host = cpal::default_host();
        let def_in = host.default_input_device().and_then(|d| d.name().ok());
        let def_out = host.default_output_device().and_then(|d| d.name().ok());
        let inputs = host
            .input_devices()
            .map(|it| {
                it.filter_map(|d| d.name().ok())
                    .map(|name| DevInfo {
                        is_default: Some(&name) == def_in.as_ref(),
                        name,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let outputs = host
            .output_devices()
            .map(|it| {
                it.filter_map(|d| d.name().ok())
                    .map(|name| DevInfo {
                        is_default: Some(&name) == def_out.as_ref(),
                        name,
                    })
                    .collect()
            })
            .unwrap_or_default();
        DeviceLists { inputs, outputs }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Stream building (called from reconfigure thread only)
// ---------------------------------------------------------------------------

/// Normalizes Windows audio endpoint names across USB port re-enumeration
/// (e.g. `"Speakers (2- EKSA E900 Pro )"` <-> `"Speakers (EKSA E900 Pro )"`).
fn normalize_win_device_name(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    if let Some(paren) = lower.find('(') {
        let prefix = &lower[..=paren];
        let rest = lower[paren + 1..].trim_start();
        // Strip leading "<digits>- " inside parentheses
        let stripped = match rest.find('-') {
            Some(dash) if !rest[..dash].is_empty() && rest[..dash].chars().all(|c| c.is_ascii_digit()) => {
                rest[dash + 1..].trim_start()
            }
            _ => rest,
        };
        format!("{prefix}{stripped}")
    } else {
        lower
    }
}

fn find_input(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, String> {
    match name {
        Some(n) => {
            let mut devs: Vec<cpal::Device> = host
                .input_devices()
                .map_err(|e| format!("cannot enumerate inputs: {e}"))?
                .collect();
            if let Some(pos) = devs.iter().position(|d| d.name().ok().as_deref() == Some(n)) {
                return Ok(devs.swap_remove(pos));
            }
            let target_norm = normalize_win_device_name(n);
            if let Some(pos) = devs
                .iter()
                .position(|d| d.name().ok().map(|dn| normalize_win_device_name(&dn)) == Some(target_norm.clone()))
            {
                return Ok(devs.swap_remove(pos));
            }
            Err(format!("Microphone \"{n}\" not found"))
        }
        None => host
            .default_input_device()
            .ok_or_else(|| "No microphone found".to_string()),
    }
}

fn find_output(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, String> {
    match name {
        Some(n) => {
            let mut devs: Vec<cpal::Device> = host
                .output_devices()
                .map_err(|e| format!("cannot enumerate outputs: {e}"))?
                .collect();
            if let Some(pos) = devs.iter().position(|d| d.name().ok().as_deref() == Some(n)) {
                return Ok(devs.swap_remove(pos));
            }
            let target_norm = normalize_win_device_name(n);
            if let Some(pos) = devs
                .iter()
                .position(|d| d.name().ok().map(|dn| normalize_win_device_name(&dn)) == Some(target_norm.clone()))
            {
                return Ok(devs.swap_remove(pos));
            }
            Err(format!("Output device \"{n}\" not found"))
        }
        None => host
            .default_output_device()
            .ok_or_else(|| "No output device found".to_string()),
    }
}

#[inline(always)]
fn mixdown_push<T: Copy>(
    data: &[T],
    channels: usize,
    tx: &mut Producer<f32>,
    conv: impl Fn(&T) -> f32,
) {
    if channels <= 1 {
        for s in data {
            let _ = tx.push(conv(s));
        }
    } else {
        let inv_ch = 1.0 / channels as f32;
        for fr in data.chunks_exact(channels) {
            let mut acc = 0.0f32;
            for s in fr {
                acc += conv(s);
            }
            let _ = tx.push(acc * inv_ch);
        }
    }
}

fn scale_buffer_frames(frames_48k: u32, device_rate: usize) -> u32 {
    let base = if frames_48k == 0 { 480 } else { frames_48k };
    ((base as usize * device_rate) / TARGET_RATE).max(120) as u32
}

fn build_input_try(
    dev: &cpal::Device,
    cfg: &SupportedStreamConfig,
    sc: &StreamConfig,
    err_flag: Arc<AtomicBool>,
    waker: Arc<SharedInput>,
) -> Result<(cpal::Stream, Consumer<f32>, usize, usize), String> {
    let channels = sc.channels as usize;
    let result = match cfg.sample_format() {
        SampleFormat::F32 => {
            let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
            let err = err_flag;
            dev.build_input_stream(
                sc,
                move |d: &[f32], _: &cpal::InputCallbackInfo| {
                    mixdown_push(d, channels, &mut tx, |s| *s);
                    waker.wake_processor();
                },
                move |_: cpal::StreamError| err.store(true, Ordering::Relaxed),
                None,
            )
            .map(|s| (s, rx))
        }
        SampleFormat::I16 => {
            let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
            let err = err_flag;
            dev.build_input_stream(
                sc,
                move |d: &[i16], _: &cpal::InputCallbackInfo| {
                    mixdown_push(d, channels, &mut tx, |s| *s as f32 / 32768.0);
                    waker.wake_processor();
                },
                move |_: cpal::StreamError| err.store(true, Ordering::Relaxed),
                None,
            )
            .map(|s| (s, rx))
        }
        SampleFormat::U16 => {
            let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
            let err = err_flag;
            dev.build_input_stream(
                sc,
                move |d: &[u16], _: &cpal::InputCallbackInfo| {
                    mixdown_push(d, channels, &mut tx, |s| (*s as f32 - 32768.0) / 32768.0);
                    waker.wake_processor();
                },
                move |_: cpal::StreamError| err.store(true, Ordering::Relaxed),
                None,
            )
            .map(|s| (s, rx))
        }
        _ => return Err("unsupported input sample format".to_string()),
    };
    match result {
        Ok((stream, rx)) => Ok((stream, rx, sc.sample_rate.0 as usize, channels)),
        Err(e) => Err(format!("input stream: {e}")),
    }
}

fn build_input_stream(
    dev: &cpal::Device,
    cfg: &SupportedStreamConfig,
    buffer_frames_48k: u32,
    err_flag: Arc<AtomicBool>,
    waker: Arc<SharedInput>,
) -> Result<(cpal::Stream, Consumer<f32>, usize, usize), String> {
    let rate = cfg.sample_rate().0 as usize;
    let mut sc: StreamConfig = cfg.config();
    // Request a low-latency WASAPI capture period matching the selected profile
    sc.buffer_size = BufferSize::Fixed(scale_buffer_frames(buffer_frames_48k, rate));
    match build_input_try(dev, cfg, &sc, err_flag.clone(), waker.clone()) {
        Ok(v) => Ok(v),
        Err(_) => {
            let mut sc2: StreamConfig = cfg.config();
            sc2.buffer_size = BufferSize::Default;
            build_input_try(dev, cfg, &sc2, err_flag, waker)
        }
    }
}

fn build_output_try(
    dev: &cpal::Device,
    cfg: &SupportedStreamConfig,
    sc: &StreamConfig,
    channels: usize,
) -> Result<(cpal::Stream, Producer<f32>, usize, usize), String> {
    let result = match cfg.sample_format() {
        SampleFormat::F32 => {
            let (tx, mut rx) = RingBuffer::<f32>::new(SINK_RING);
            let mut fade = OutputFade {
                gain: 0.0,
                last: 0.0,
            };
            dev.build_output_stream(
                sc,
                move |d: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    fill_output(d, channels, &mut rx, &mut fade, |s| s);
                },
                |_: cpal::StreamError| {},
                None,
            )
            .map(|s| (s, tx))
        }
        SampleFormat::I16 => {
            let (tx, mut rx) = RingBuffer::<f32>::new(SINK_RING);
            let mut fade = OutputFade {
                gain: 0.0,
                last: 0.0,
            };
            dev.build_output_stream(
                sc,
                move |d: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    fill_output(d, channels, &mut rx, &mut fade, |s| (s * 32767.0) as i16);
                },
                |_: cpal::StreamError| {},
                None,
            )
            .map(|s| (s, tx))
        }
        SampleFormat::U16 => {
            let (tx, mut rx) = RingBuffer::<f32>::new(SINK_RING);
            let mut fade = OutputFade {
                gain: 0.0,
                last: 0.0,
            };
            dev.build_output_stream(
                sc,
                move |d: &mut [u16], _: &cpal::OutputCallbackInfo| {
                    fill_output(d, channels, &mut rx, &mut fade, |s| {
                        ((s * 32767.0) + 32768.0) as u16
                    });
                },
                |_: cpal::StreamError| {},
                None,
            )
            .map(|s| (s, tx))
        }
        _ => return Err("unsupported output sample format".to_string()),
    };
    match result {
        Ok((stream, tx)) => Ok((stream, tx, sc.sample_rate.0 as usize, channels)),
        Err(e) => Err(format!("output stream: {e}")),
    }
}

fn build_output_stream(
    dev: &cpal::Device,
    cfg: &SupportedStreamConfig,
    buffer_frames_48k: u32,
) -> Result<(cpal::Stream, Producer<f32>, usize, usize), String> {
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0 as usize;
    let mut sc = cfg.config();
    sc.buffer_size = BufferSize::Fixed(scale_buffer_frames(buffer_frames_48k, rate));
    match build_output_try(dev, cfg, &sc, channels) {
        Ok(v) => Ok(v),
        Err(_) => {
            let mut sc2 = cfg.config();
            sc2.buffer_size = BufferSize::Default;
            build_output_try(dev, cfg, &sc2, channels)
        }
    }
}

/// Writes mono samples from the ring into an interleaved output buffer,
/// duplicating the mono sample into every channel of each frame. A short
/// fade hides ring underruns without clicks.
struct OutputFade {
    gain: f32,
    last: f32,
}

fn fill_output<T: Copy>(
    data: &mut [T],
    channels: usize,
    rx: &mut Consumer<f32>,
    fade: &mut OutputFade,
    conv: impl Fn(f32) -> T,
) {
    if channels <= 1 {
        for slot in data.iter_mut() {
            let s = match rx.pop() {
                Ok(s) => {
                    fade.gain += 0.04 * (1.0 - fade.gain);
                    fade.last = s * fade.gain;
                    fade.last
                }
                Err(_) => {
                    fade.gain = 0.0;
                    fade.last *= 0.98;
                    fade.last
                }
            };
            *slot = conv(s);
        }
    } else {
        for fr in data.chunks_mut(channels) {
            let s = match rx.pop() {
                Ok(s) => {
                    fade.gain += 0.04 * (1.0 - fade.gain);
                    fade.last = s * fade.gain;
                    fade.last
                }
                Err(_) => {
                    fade.gain = 0.0;
                    fade.last *= 0.98;
                    fade.last
                }
            };
            let out_val = conv(s);
            for slot in fr.iter_mut() {
                *slot = out_val;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Reconfigure thread
// ---------------------------------------------------------------------------

struct Rig {
    input: Option<cpal::Stream>,
    monitor: Option<cpal::Stream>,
    virt: Option<cpal::Stream>,
}

fn reconfigure_loop(shared: Arc<Shared>, sel: Arc<Mutex<DeviceSelection>>, cmd_rx: Receiver<Cmd>) {
    let mut rig = Rig {
        input: None,
        monitor: None,
        virt: None,
    };
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            Cmd::Shutdown => break,
            Cmd::Apply(s) => {
                if shared.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                *sel.lock().unwrap() = s.clone();
                apply_selection(&shared, &mut rig, &s);
            }
        }
    }
    rig.input = None;
    rig.monitor = None;
    rig.virt = None;
}

fn apply_selection(shared: &Shared, rig: &mut Rig, sel: &DeviceSelection) {
    log::info!(
        "apply selection: input={:?} monitor={:?} virtual={:?} buf={}",
        sel.input,
        sel.monitor,
        sel.virtual_out,
        sel.buffer_frames
    );
    shared.set_state(EngineState::Restarting);

    rig.input = None;
    rig.monitor = None;
    rig.virt = None;
    *shared.monitor.inner.lock().unwrap() = None;
    *shared.virt.inner.lock().unwrap() = None;
    shared.set_msg(None);

    let host = cpal::default_host();
    let mut input_ok = false;

    // ---- input ----
    match find_input(&host, sel.input.as_deref()).and_then(|dev| {
        dev.default_input_config()
            .map_err(|e| format!("input config: {e}"))
            .map(|c| (dev, c))
    }) {
        Ok((dev, cfg)) => match build_input_stream(
            &dev,
            &cfg,
            sel.buffer_frames,
            shared.err_input.clone(),
            shared.input.clone(),
        ) {
            Ok((stream, cons, rate, _ch)) => {
                log::info!(
                    "input: \"{}\" rate={rate} fmt={:?}",
                    dev.name().unwrap_or_default(),
                    cfg.sample_format()
                );
                {
                    let mut g = shared.input.cons.lock().unwrap();
                    *g = cons;
                }
                *shared.input.rate.lock().unwrap() = rate;
                shared.input.drain.store(true, Ordering::SeqCst);
                match stream.play() {
                    Ok(()) => {
                        rig.input = Some(stream);
                        input_ok = true;
                        shared.input.wake_processor();
                    }
                    Err(e) => {
                        log::error!("input start failed: {e}");
                        shared.set_msg(Some(format!("input start: {e}")));
                    }
                }
            }
            Err(e) => {
                log::error!("input stream build failed: {e}");
                shared.set_msg(Some(e));
            }
        },
        Err(e) => {
            log::error!("input: {e}");
            shared.set_msg(Some(e));
        }
    }

    // ---- monitor sink (falls back to Windows default output if saved device was unplugged) ----
    let mon_res = open_sink(&host, sel.monitor.as_deref(), sel.buffer_frames)
        .or_else(|_| open_sink(&host, None, sel.buffer_frames));
    match mon_res {
        Ok((stream, core, name, rate)) => {
            log::info!("monitor sink: \"{name}\" rate={rate} prefill={}", core.target_occ);
            *shared.monitor.inner.lock().unwrap() = Some(core);
            rig.monitor = Some(stream);
        }
        Err(e) => log::warn!("monitor sink unavailable: {e}"),
    }

    // ---- virtual sink ----
    if let Some(vname) = sel.virtual_out.clone() {
        match open_sink(&host, Some(&vname), sel.buffer_frames) {
            Ok((stream, core, name, rate)) => {
                log::info!("virtual sink: \"{name}\" rate={rate} prefill={}", core.target_occ);
                *shared.virt.inner.lock().unwrap() = Some(core);
                rig.virt = Some(stream);
            }
            Err(e) => {
                log::warn!("virtual sink unavailable: {e}");
                shared.append_msg(&format!("Virtual output unavailable: {e}"));
            }
        }
    }

    if input_ok {
        shared.set_state(EngineState::Running);
    } else {
        shared.set_state(EngineState::Error);
    }
}

fn open_sink(
    host: &cpal::Host,
    name: Option<&str>,
    buffer_frames: u32,
) -> Result<(cpal::Stream, SinkCore, String, usize), String> {
    let dev = find_output(host, name)?;
    let dev_name = dev.name().unwrap_or_default();
    let cfg = dev
        .default_output_config()
        .map_err(|e| format!("output config: {e}"))?;
    let (stream, tx, rate, _ch) = build_output_stream(&dev, &cfg, buffer_frames)?;
    let target_occ = crate::settings::quality_prefill(buffer_frames, rate);

    let mut core = SinkCore {
        tx,
        rate,
        target_occ,
        res: None,
        pending: Vec::new(),
        vol: 1.0,
        vol_target: 1.0,
        drops: 0,
    };
    if let Some((r, chunk_in, max_out)) = make_resampler(TARGET_RATE, rate, FRAME) {
        log::info!("sink sinc-resampler: {TARGET_RATE} -> {rate} (chunks {chunk_in} -> {max_out})");
        core.res = Some(SinkRes {
            r,
            in_buf: vec![vec![0.0; chunk_in]],
            out_buf: vec![vec![0.0; max_out]],
            chunk_in,
        });
        core.pending = Vec::with_capacity(chunk_in * 2);
    }
    for _ in 0..target_occ {
        let _ = core.tx.push(0.0);
    }
    stream.play().map_err(|e| format!("output start: {e}"))?;
    Ok((stream, core, dev_name, rate))
}

// ---------------------------------------------------------------------------
// Watcher thread
// ---------------------------------------------------------------------------

fn watcher_loop(
    shared: Arc<Shared>,
    sel: Arc<Mutex<DeviceSelection>>,
    cmd_tx: Sender<Cmd>,
    dev_tx: Sender<DevEvent>,
) {
    let mut prev_inputs: Vec<String> = Vec::new();
    let mut prev_outputs: Vec<String> = Vec::new();
    let mut first = true;
    loop {
        std::thread::sleep(Duration::from_millis(2000));
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let lists = Engine::list_devices();
        let in_names: Vec<String> = lists.inputs.iter().map(|d| d.name.clone()).collect();
        let out_names: Vec<String> = lists.outputs.iter().map(|d| d.name.clone()).collect();

        let list_changed = !first && (in_names != prev_inputs || out_names != prev_outputs);
        if first || list_changed {
            let _ = dev_tx.send(DevEvent::ListChanged);
            prev_inputs = in_names.clone();
            prev_outputs = out_names.clone();
            first = false;
        }

        let err = shared.err_input.swap(false, Ordering::Relaxed);
        let state = shared.state.load(Ordering::SeqCst);
        // Only trigger an automatic stream rebuild on an active stream error, or when
        // hardware devices actually changed (never in an infinite 2-second loop!).
        if err || (list_changed && state == EngineState::Error as u8) || list_changed {
            let sel_now = sel.lock().unwrap().clone();
            log::info!(
                "watcher: re-apply (err={err} state={state} list_changed={list_changed})"
            );
            let _ = cmd_tx.send(Cmd::Apply(sel_now));
        }
    }
}

// ---------------------------------------------------------------------------
// Processing thread (MMCSS Pro Audio real-time priority)
// ---------------------------------------------------------------------------

fn process_loop(
    shared: Arc<Shared>,
    dsp_rx: Receiver<StudioParams>,
    equalizers: Arc<Mutex<(crate::settings::EqConfig, crate::settings::EqConfig)>>,
) {
    let _mmcss = MmcssGuard::new();
    let controls = shared.controls.clone();

    let mut isolator = match VoiceIsolator::new() {
        Ok(d) => {
            log::info!("VoiceIsolator ready, frame_size={}", d.frame_size());
            Some(d)
        }
        Err(e) => {
            log::error!("VoiceIsolator init failed: {e}");
            None
        }
    };
    let n = isolator
        .as_ref()
        .map(|d| d.frame_size())
        .unwrap_or(FRAME)
        .max(FRAME);
    let mut ai_fallback = isolator.is_none();
    let mut dsp_fallback = false;
    if ai_fallback {
        shared.set_msg(Some(
            "AI model failed to load — running Studio DSP only".into(),
        ));
    }

    let studio_params = crate::dsp::preset("flagship");
    let mut chain = StudioChain::new(TARGET_RATE as f32, studio_params);
    let mut agc = Agc::new(studio_params.agc_target_db, true);

    let mut mic_eq = crate::dsp::GraphicEq::new(TARGET_RATE as f32);
    let mut speaker_eq = crate::dsp::GraphicEq::new(TARGET_RATE as f32);
    let mut post_eq_lim = crate::dsp::Limiter::new(TARGET_RATE as f32, -1.2);
    let mut monitor_frame = vec![0.0f32; n];
    let mut frame = vec![0.0f32; n];
    // 1-frame delay buffer for RAW A/B mode so toggling RAW <-> ENHANCED is
    // 100% time-aligned and phase-coherent with RNNoise's 480-sample window.
    let mut raw_delay = vec![0.0f32; n];
    let mut aligned_raw = vec![0.0f32; n];
    let mut ai_out = vec![0.0f32; n];
    let mut dsp_out = vec![0.0f32; n];

    let mut g_mode = if controls.mode_enhanced.load(Ordering::Relaxed) {
        1.0
    } else {
        0.0
    };
    let mut g_studio = if controls.studio_on.load(Ordering::Relaxed) {
        1.0
    } else {
        0.0
    };
    let mut g_post_gate = 1.0f32;

    let mut cur_in_rate = TARGET_RATE;
    let mut in_res: Option<InputRes> = None;

    let mut in_rms_db = -100.0f32;
    let mut in_peak = 0.0f32;
    let mut out_rms_db = -100.0f32;
    let mut out_peak = 0.0f32;
    let mut noise_db = 0.0f32;
    let mut gr_db = 0.0f32;
    let mut gate_open = true;
    let mut proc_ms = 0.0f32;
    let mut pipeline_ms = 0.0f32;
    let mut vad = 0.0f32;
    let mut clip_until = Instant::now() - Duration::from_secs(10);
    let mut last_snap = Instant::now() - Duration::from_secs(1);

    loop {
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        while let Ok(p) = dsp_rx.try_recv() {
            agc.set_target(p.agc_target_db);
            chain.set_params(p);
            log::info!("studio params updated");
        }

        // Input resampler follows device rate changes with sub-ms SIMD sinc filter
        let rate_now = *shared.input.rate.lock().unwrap();
        if rate_now != cur_in_rate {
            cur_in_rate = rate_now;
            in_res = make_resampler(rate_now, TARGET_RATE, (rate_now / 100).max(160)).map(
                |(r, chunk_in, max_out)| InputRes {
                    r,
                    in_buf: vec![vec![0.0; chunk_in]],
                    out_buf: vec![vec![0.0; max_out]],
                    chunk_in,
                    carry: Vec::with_capacity(chunk_in * 2),
                    carry_pos: 0,
                },
            );
            if rate_now != TARGET_RATE {
                log::info!("input sinc-resampler: {rate_now} -> {TARGET_RATE}");
            }
        }

        if shared.input.drain.swap(false, Ordering::SeqCst) {
            let mut cons = shared.input.cons.lock().unwrap();
            while cons.pop().is_ok() {}
            if let Some(r) = in_res.as_mut() {
                r.carry.clear();
                r.carry_pos = 0;
            }
        }

        let (got, in_occ) = pull_frame(&shared.input, cur_in_rate, &mut in_res, &mut frame);
        if !got {
            // Event-driven park woken directly by capture callback's `wake_processor()`
            std::thread::park_timeout(Duration::from_millis(5));
            if last_snap.elapsed() > Duration::from_millis(120) {
                publish(
                    shared.clone(),
                    shared.state.load(Ordering::SeqCst),
                    shared.message.lock().unwrap().clone(),
                    in_rms_db,
                    dbf(in_peak),
                    out_rms_db,
                    dbf(out_peak),
                    Instant::now() < clip_until,
                    noise_db,
                    gr_db,
                    gate_open,
                    proc_ms,
                    pipeline_ms,
                    !ai_fallback && isolator.is_some(),
                    !dsp_fallback,
                    agc.gain_db(),
                    vad,
                );
                last_snap = Instant::now();
            }
            continue;
        }

        let t0 = Instant::now();

        in_peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        in_rms_db = dbf(rms(&frame));
        if in_peak >= 0.985 {
            clip_until = Instant::now() + Duration::from_secs(2);
        }

        let apo_handled = controls.apo_bypass_local_dsp.load(Ordering::Relaxed);
        let (_mic_cfg, spk_cfg) = if apo_handled {
            // Equalizer APO (`voice_studio_vst.dll` inside `audiodg.exe`) has already
            // processed this capture stream in-place! Pass straight through to monitoring
            // so we never double-denoise or double-compress the voice.
            equalizers.lock().unwrap().clone()
        } else {
            let blend = controls.blend_permille.load(Ordering::Relaxed) as f32 / 1000.0;
            let smart_gate = controls.smart_gate.load(Ordering::Relaxed);
            let warmth_norm = controls.warmth_permille.load(Ordering::Relaxed) as f32 / 1000.0;
            let air_norm = controls.air_permille.load(Ordering::Relaxed) as f32 / 1000.0;
            chain.set_user_tone(warmth_norm, air_norm);

            // 1. Hybrid AI Voice Isolation (phase-coherent 480-sample delay aligned)
            let ai_active = !ai_fallback && isolator.is_some();
            let mut post_gate_env = 1.0f32;
            if ai_active {
                aligned_raw.copy_from_slice(&raw_delay);
                raw_delay.copy_from_slice(&frame);

                let iso = isolator.as_mut().unwrap();
                match catch_unwind(AssertUnwindSafe(|| {
                    iso.process(&mut frame, blend, smart_gate)
                })) {
                    Ok(metrics) => {
                        vad = metrics.vad;
                        gate_open = metrics.gate_gain > 0.55;
                        post_gate_env = if smart_gate {
                            1.0 - (1.0 - metrics.gate_gain) * blend
                        } else {
                            1.0
                        };
                        if in_rms_db > -78.0 {
                            let coef = if metrics.noise_removed_db > noise_db {
                                0.12
                            } else {
                                0.025
                            };
                            noise_db += coef * (metrics.noise_removed_db - noise_db);
                        } else {
                            noise_db *= 0.98;
                        }
                    }
                    Err(_) => {
                        ai_fallback = true;
                        log::error!("VoiceIsolator panicked — falling back to DSP-only");
                        shared.set_msg(Some(
                            "AI noise removal failed — running Studio DSP only".into(),
                        ));
                    }
                }
            } else {
                aligned_raw.copy_from_slice(&frame);
                vad = 1.0;
                gate_open = true;
                noise_db = 0.0;
            }

            // 2. Speech-gated Broadcast AGC (levels clean voice; never boosts background room noise!)
            agc.enabled = controls.auto_gain.load(Ordering::Relaxed);
            agc.process_with_vad(&mut frame, vad);
            ai_out.copy_from_slice(&frame);

            // 3. Flagship 7-Stage "$10K Studio" Vocal DSP Chain
            dsp_out.copy_from_slice(&ai_out);
            if !dsp_fallback {
                let res = catch_unwind(AssertUnwindSafe(|| chain.process(&mut dsp_out)));
                if res.is_err() {
                    dsp_fallback = true;
                    log::error!("studio DSP panicked — falling back to passthrough");
                    shared.set_msg(Some("Studio DSP failed — running passthrough".into()));
                    dsp_out.copy_from_slice(&ai_out);
                } else {
                    gr_db = gr_db * 0.8 + chain.gain_reduction_db() * 0.2;
                }
            } else {
                gr_db = 0.0;
            }

            // 4. Phase-coherent crossfades (click-free RAW/ENHANCED + Studio toggling)
            let gm_t = if controls.mode_enhanced.load(Ordering::Relaxed) {
                1.0
            } else {
                0.0
            };
            let gs_t = if controls.studio_on.load(Ordering::Relaxed) {
                1.0
            } else {
                0.0
            };
            let d_mode = (gm_t - g_mode) / n as f32;
            let d_studio = (gs_t - g_studio) / n as f32;
            let mut gm = g_mode;
            let mut gs = g_studio;
            for i in 0..n {
                let enhanced = ai_out[i] + (dsp_out[i] - ai_out[i]) * gs;
                let y = aligned_raw[i] + (enhanced - aligned_raw[i]) * gm;
                frame[i] = y;
                gm += d_mode;
                gs += d_studio;
            }
            g_mode = gm_t;
            g_studio = gs_t;

            // 5. Independent Parametric Microphone Equalizer + Post-EQ Gate & Limiter
            let eqs = equalizers.lock().unwrap().clone();
            mic_eq.process(&mut frame, &eqs.0);
            if gm_t > 0.5 && eqs.0.enabled {
                let d_pg = (post_gate_env - g_post_gate) / n as f32;
                let mut pg = g_post_gate;
                for s in frame.iter_mut() {
                    *s = post_eq_lim.process(*s * pg);
                    pg += d_pg;
                }
                g_post_gate = post_gate_env;
            } else {
                g_post_gate = 1.0;
            }
            eqs
        };

        out_peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        out_rms_db = dbf(rms(&frame));

        // 6. Push to active sinks with adaptive low-latency drift control
        let monitor_enabled = controls.monitor_on.load(Ordering::Relaxed);
        let mon_gain = if monitor_enabled {
            controls.monitor_vol_permille.load(Ordering::Relaxed) as f32 / 1000.0
        } else {
            0.0
        };

        let mut mon_ms = 0.0f32;
        {
            let mut slot = shared.monitor.inner.lock().unwrap();
            if let Some(core) = slot.as_mut() {
                if monitor_enabled || core.vol > 1e-4 {
                    monitor_frame.copy_from_slice(&frame);
                    if !controls.apo_bypass_local_speaker_eq.load(Ordering::Relaxed) {
                        speaker_eq.process(&mut monitor_frame, &spk_cfg);
                    }
                    push_sink(core, &monitor_frame, mon_gain);
                } else {
                    monitor_frame.fill(0.0);
                    push_sink(core, &monitor_frame, 0.0);
                }
                if monitor_enabled {
                    let occ = SINK_RING - core.tx.slots();
                    mon_ms = occ as f32 / core.rate.max(1) as f32 * 1000.0;
                }
            }
        }

        let mut virt_ms = 0.0f32;
        let mut has_virt = false;
        {
            let mut slot = shared.virt.inner.lock().unwrap();
            if let Some(core) = slot.as_mut() {
                push_sink(core, &frame, 1.0);
                let occ = SINK_RING - core.tx.slots();
                virt_ms = occ as f32 / core.rate.max(1) as f32 * 1000.0;
                has_virt = true;
            }
        }

        // Kernel virtual microphone driver transport (inert until driver/ is installed)
        crate::vsmic::push_frame(&frame);

        let in_ms = in_occ as f32 / cur_in_rate.max(1) as f32 * 1000.0;
        let frame_ms = n as f32 / TARGET_RATE as f32 * 1000.0;
        let active_out_ms = if monitor_enabled {
            mon_ms
        } else if has_virt {
            virt_ms
        } else {
            0.0
        };
        proc_ms = proc_ms * 0.88 + t0.elapsed().as_secs_f32() * 1000.0 * 0.12;
        pipeline_ms = in_ms + frame_ms + active_out_ms;

        if last_snap.elapsed() > Duration::from_millis(65) {
            publish(
                shared.clone(),
                shared.state.load(Ordering::SeqCst),
                shared.message.lock().unwrap().clone(),
                in_rms_db,
                dbf(in_peak),
                out_rms_db,
                dbf(out_peak),
                Instant::now() < clip_until,
                noise_db,
                gr_db,
                gate_open,
                proc_ms,
                pipeline_ms,
                !ai_fallback && isolator.is_some(),
                !dsp_fallback,
                agc.gain_db(),
                vad,
            );
            last_snap = Instant::now();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn publish(
    shared: Arc<Shared>,
    state: u8,
    message: Option<String>,
    in_rms_db: f32,
    in_peak_db: f32,
    out_rms_db: f32,
    out_peak_db: f32,
    clip: bool,
    noise_db: f32,
    gr_db: f32,
    gate_open: bool,
    proc_ms: f32,
    pipeline_ms: f32,
    ai_active: bool,
    dsp_active: bool,
    agc_db: f32,
    vad: f32,
) {
    let snap = Snapshot {
        state: state_from_u8(state),
        input_rms_db: in_rms_db,
        input_peak_db: in_peak_db,
        output_rms_db: out_rms_db,
        output_peak_db: out_peak_db,
        clip,
        noise_removed_db: noise_db,
        gr_db,
        gate_open,
        proc_ms,
        pipeline_ms,
        ai_active,
        dsp_active,
        agc_db,
        vad,
        message,
    };
    *shared.latest.lock().unwrap() = Some(snap);
}

#[inline]
fn rms(buf: &[f32]) -> f32 {
    (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
}

#[inline]
fn dbf(v: f32) -> f32 {
    if v > 1e-9 {
        20.0 * v.log10()
    } else {
        -100.0
    }
}

fn pull_frame(
    input: &SharedInput,
    in_rate: usize,
    res: &mut Option<InputRes>,
    out: &mut [f32],
) -> (bool, usize) {
    let mut filled = 0usize;
    let mut cons = input.cons.lock().unwrap();

    // Prevent stale capture latency buildup (> ~45 ms) if OS scheduling stalled briefly
    let max_backlog = ((in_rate * 45) / 1000).max(out.len() * 3);
    if cons.slots() > max_backlog {
        let keep = ((in_rate * 12) / 1000).max(out.len());
        while cons.slots() > keep {
            let _ = cons.pop();
        }
    }

    match res {
        None => {
            if cons.slots() < out.len() {
                return (false, cons.slots());
            }
            while filled < out.len() {
                match cons.pop() {
                    Ok(s) => {
                        out[filled] = s;
                        filled += 1;
                    }
                    Err(_) => return (false, cons.slots()),
                }
            }
            (true, cons.slots())
        }
        Some(r) => loop {
            while r.carry_pos < r.carry.len() && filled < out.len() {
                out[filled] = r.carry[r.carry_pos];
                r.carry_pos += 1;
                filled += 1;
            }
            if filled == out.len() {
                if r.carry_pos >= r.carry.len() {
                    r.carry.clear();
                    r.carry_pos = 0;
                } else if r.carry_pos > 0 {
                    r.carry.drain(..r.carry_pos);
                    r.carry_pos = 0;
                }
                return (true, cons.slots());
            }
            if cons.slots() < r.chunk_in {
                if filled > 0 {
                    r.carry = out[..filled].to_vec();
                    r.carry_pos = 0;
                }
                return (false, cons.slots());
            }
            r.carry.clear();
            r.carry_pos = 0;
            for i in 0..r.chunk_in {
                r.in_buf[0][i] = cons.pop().unwrap_or(0.0);
            }
            match r.r.process_into_buffer(&r.in_buf, &mut r.out_buf, None) {
                Ok((_used, written)) => {
                    r.carry.extend_from_slice(&r.out_buf[0][..written]);
                    r.carry_pos = 0;
                }
                Err(e) => {
                    log::error!("resample error: {e}");
                    return (false, cons.slots());
                }
            }
        },
    }
}

fn push_sink(core: &mut SinkCore, frame: &[f32], vol_target: f32) {
    core.vol_target = vol_target;

    if core.res.is_none() {
        push_samples(core, frame);
        return;
    }
    core.pending.extend_from_slice(frame);
    loop {
        let Some(res) = core.res.as_mut() else { break };
        if core.pending.len() < res.chunk_in {
            break;
        }
        res.in_buf[0].copy_from_slice(&core.pending[..res.chunk_in]);
        let written = res
            .r
            .process_into_buffer(&res.in_buf, &mut res.out_buf, None)
            .map(|(_u, w)| w)
            .unwrap_or(0);
        let chunk: Vec<f32> = if written > 0 {
            res.out_buf[0][..written].to_vec()
        } else {
            Vec::new()
        };
        core.pending.drain(..res.chunk_in);
        if !chunk.is_empty() {
            push_samples(core, &chunk);
        }
    }
}

fn push_samples(core: &mut SinkCore, data: &[f32]) {
    if data.is_empty() {
        return;
    }
    // Proportional adaptive drift controller keeps sink occupancy tightly locked
    // near `target_occ` (5-18 ms) without ever letting buffer bloat to 60+ ms.
    let occupancy = SINK_RING - core.tx.slots();
    let t = core.target_occ.max(120);
    if occupancy > t * 4 {
        // Hard cap: sink stalled or burst accumulated; drop to avoid sluggish delay
        core.vol = core.vol_target;
        return;
    }
    let correction: isize = if occupancy < t / 3 {
        2
    } else if occupancy < (t * 2) / 3 {
        1
    } else if occupancy > (t * 5) / 2 {
        -4
    } else if occupancy > (t * 3) / 2 {
        -1
    } else {
        0
    };

    let count = (data.len() as isize + correction).max(1) as usize;
    let dv = (core.vol_target - core.vol) / count as f32;
    let mut v = core.vol;
    for i in 0..count {
        let pos = i as f32 * (data.len() - 1) as f32 / (count - 1).max(1) as f32;
        let lo = pos.floor() as usize;
        let s = data[lo] + (data[(lo + 1).min(data.len() - 1)] - data[lo]) * (pos - lo as f32);
        v += dv;
        if core.tx.push(s * v).is_err() {
            core.drops += 1;
            break;
        }
    }
    core.vol = v;
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn incomplete_capture_is_preserved() {
        let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
        let input = SharedInput {
            cons: Mutex::new(rx),
            rate: Mutex::new(TARGET_RATE),
            drain: AtomicBool::new(false),
            proc_thread: OnceLock::new(),
        };
        for i in 0..120 {
            tx.push(i as f32).unwrap();
        }
        let mut output = [0.0; FRAME];
        assert!(!pull_frame(&input, TARGET_RATE, &mut None, &mut output).0);
        assert_eq!(input.cons.lock().unwrap().slots(), 120);
        for i in 120..FRAME {
            tx.push(i as f32).unwrap();
        }
        assert!(pull_frame(&input, TARGET_RATE, &mut None, &mut output).0);
        for i in 0..FRAME {
            assert_eq!(output[i], i as f32);
        }
    }

    #[test]
    fn stale_capture_backlog_is_trimmed_for_low_latency() {
        let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
        let input = SharedInput {
            cons: Mutex::new(rx),
            rate: Mutex::new(TARGET_RATE),
            drain: AtomicBool::new(false),
            proc_thread: OnceLock::new(),
        };
        // Push 100 ms (4800 samples) of stale backlog
        for i in 0..4800 {
            tx.push(i as f32).unwrap();
        }
        let mut output = [0.0; FRAME];
        let (got, remaining) = pull_frame(&input, TARGET_RATE, &mut None, &mut output);
        assert!(got);
        assert!(
            remaining <= 480,
            "expected stale backlog trimmed <= 10 ms, got {remaining} samples"
        );
    }

    #[test]
    fn underrun_fades_last_sample() {
        let (mut tx, mut rx) = RingBuffer::<f32>::new(100);
        tx.push(0.5).unwrap();
        let mut fade = OutputFade {
            gain: 1.0,
            last: 0.0,
        };
        let mut output = [0.0; 4];
        fill_output(&mut output, 1, &mut rx, &mut fade, |s| s);
        assert_eq!(output[0], 0.5);
        assert!(output[1] > 0.45 && output[1] < 0.5);
        assert!(output[3] < output[2]);
    }

    #[test]
    fn resampled_partial_frame_is_preserved() {
        let (mut tx, rx) = RingBuffer::<f32>::new(INPUT_RING);
        let input = SharedInput {
            cons: Mutex::new(rx),
            rate: Mutex::new(44100),
            drain: AtomicBool::new(false),
            proc_thread: OnceLock::new(),
        };
        let (r, chunk_in, max_out) = make_resampler(44100, TARGET_RATE, 441).unwrap();
        let mut res = Some(InputRes {
            r,
            in_buf: vec![vec![0.0; chunk_in]],
            out_buf: vec![vec![0.0; max_out]],
            chunk_in,
            carry: vec![0.123; 120],
            carry_pos: 0,
        });
        let mut out = [0.0; FRAME];
        assert!(!pull_frame(&input, 44100, &mut res, &mut out).0);
        assert_eq!(res.as_ref().unwrap().carry.len(), 120);
        for _ in 0..(chunk_in * 2) {
            tx.push(0.0).unwrap();
        }
        assert!(pull_frame(&input, 44100, &mut res, &mut out).0);
        assert!(out[..120].iter().all(|v| (*v - 0.123).abs() < 0.00001));
    }
}
