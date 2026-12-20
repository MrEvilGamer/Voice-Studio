//! Native 64-bit VST 2.4 Audio Plugin (`voice_studio_vst.dll`) for Equalizer APO.
//!
//! Runs directly inside Windows' real-time `audiodg.exe` system audio graph on
//! `Stage: capture` with ZERO virtual-cable routing latency. Shares live atomic
//! parameters and 60 fps metering telemetry with the Voice Studio desktop UI via
//! `apo_ipc::SharedMmap` (`C:\Users\Public\VoiceStudio\live_ipc.bin`).

#[allow(dead_code)]
#[path = "../../src/ai.rs"]
mod ai;

#[allow(dead_code)]
#[path = "../../src/apo_ipc.rs"]
mod apo_ipc;

pub mod settings {
    use serde::{Deserialize, Serialize};
    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    pub struct EqConfig {
        pub enabled: bool,
        pub preamp: f32,
        pub auto_headroom: bool,
        pub preset_name: Option<String>,
        pub freqs: Vec<f32>,
        pub gains: Vec<f32>,
        pub qualities: Vec<f32>,
    }
    impl Default for EqConfig {
        fn default() -> Self {
            Self {
                enabled: false,
                preamp: 0.0,
                auto_headroom: true,
                preset_name: None,
                freqs: vec![31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0],
                gains: vec![0.0; 10],
                qualities: vec![1.4; 10],
            }
        }
    }
}

#[allow(dead_code)]
#[path = "../../src/dsp.rs"]
mod dsp;

use ai::{VoiceIsolator, RNNOISE_FRAME_SIZE};
use apo_ipc::{now_epoch_ms, SharedMmap};
use core::ffi::c_void;
use dsp::{preset, Agc, GraphicEq, Limiter, StudioChain, PRESET_NAMES};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Steinberg VST 2.4 64-bit C ABI
// ---------------------------------------------------------------------------

pub type VstInt32 = i32;
pub type VstIntPtr = isize;

pub type AudioMasterCallback = Option<
    extern "C" fn(
        effect: *mut AEffect,
        opcode: VstInt32,
        index: VstInt32,
        value: VstIntPtr,
        ptr: *mut c_void,
        opt: f32,
    ) -> VstIntPtr,
>;

pub type AEffectDispatcherProc = extern "C" fn(
    effect: *mut AEffect,
    opcode: VstInt32,
    index: VstInt32,
    value: VstIntPtr,
    ptr: *mut c_void,
    opt: f32,
) -> VstIntPtr;

pub type AEffectProcessProc = extern "C" fn(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    sample_frames: VstInt32,
);

pub type AEffectSetParameterProc =
    extern "C" fn(effect: *mut AEffect, index: VstInt32, parameter: f32);
pub type AEffectGetParameterProc = extern "C" fn(effect: *mut AEffect, index: VstInt32) -> f32;

const K_EFFECT_MAGIC: VstInt32 = 0x5673_7450; // 'VstP'
const EFF_FLAGS_CAN_REPLACING: VstInt32 = 1 << 4;

// VST 2.4 Dispatcher opcodes
const EFF_OPEN: VstInt32 = 0;
const EFF_CLOSE: VstInt32 = 1;
const EFF_SET_PROGRAM: VstInt32 = 2;
const EFF_GET_PROGRAM: VstInt32 = 3;
const EFF_GET_PROGRAM_NAME: VstInt32 = 5;
const EFF_GET_PARAM_LABEL: VstInt32 = 6;
const EFF_GET_PARAM_DISPLAY: VstInt32 = 7;
const EFF_GET_PARAM_NAME: VstInt32 = 8;
const EFF_SET_SAMPLE_RATE: VstInt32 = 10;
const EFF_SET_BLOCK_SIZE: VstInt32 = 11;
const EFF_MAINS_CHANGED: VstInt32 = 12;
const EFF_GET_EFFECT_NAME: VstInt32 = 45;
const EFF_GET_VENDOR_STRING: VstInt32 = 47;
const EFF_GET_PRODUCT_STRING: VstInt32 = 48;
const EFF_GET_VENDOR_VERSION: VstInt32 = 49;
const EFF_CAN_DO: VstInt32 = 51;
const EFF_GET_TAIL_SIZE: VstInt32 = 52;
const EFF_GET_PLUG_CATEGORY: VstInt32 = 35;
const EFF_GET_VST_VERSION: VstInt32 = 58;

#[repr(C)]
pub struct AEffect {
    pub magic: VstInt32,
    pub dispatcher: AEffectDispatcherProc,
    pub process: AEffectProcessProc,
    pub set_parameter: AEffectSetParameterProc,
    pub get_parameter: AEffectGetParameterProc,
    pub num_programs: VstInt32,
    pub num_params: VstInt32,
    pub num_inputs: VstInt32,
    pub num_outputs: VstInt32,
    pub flags: VstInt32,
    pub resvd1: VstIntPtr,
    pub resvd2: VstIntPtr,
    pub initial_delay: VstInt32,
    pub real_qualities: VstInt32,
    pub off_qualities: VstInt32,
    pub io_ratio: f32,
    pub object: *mut c_void,
    pub user: *mut c_void,
    pub unique_id: VstInt32,
    pub version: VstInt32,
    pub process_replacing: AEffectProcessProc,
    pub process_double_replacing: *const c_void,
    pub future: [u8; 56],
}

struct VstPlugin {
    sample_rate: f32,
    ipc: Option<SharedMmap>,
    isolator: Option<VoiceIsolator>,
    agc: Agc,
    chain: StudioChain,
    mic_eq: GraphicEq,
    post_eq_lim: Limiter,
    cur_preset_id: u32,
    raw_delay: [f32; RNNOISE_FRAME_SIZE],
    work_frame: [f32; RNNOISE_FRAME_SIZE],
    ai_out: [f32; RNNOISE_FRAME_SIZE],
    dsp_out: [f32; RNNOISE_FRAME_SIZE],
    g_mode: f32,
    g_studio: f32,
    g_post_gate: f32,
    noise_db_smooth: f32,
    gr_db_smooth: f32,
    proc_ms_smooth: f32,
    // Fallback FIFO when host passes non-480 block sizes (e.g. Benchmark.exe 65536 frames)
    in_fifo: Vec<f32>,
    out_fifo: Vec<f32>,
    out_read: usize,
    fifo_seeded: bool,
    // Fallback VST parameters if IPC file isn't mapped yet
    params: [f32; 6],
}

impl VstPlugin {
    fn new() -> Self {
        let p = preset("flagship");
        let ipc = SharedMmap::open_or_create();
        Self {
            sample_rate: 48000.0,
            ipc,
            isolator: VoiceIsolator::new().ok(),
            agc: Agc::new(p.agc_target_db, true),
            chain: StudioChain::new(48000.0, p),
            mic_eq: GraphicEq::new(48000.0),
            post_eq_lim: Limiter::new(48000.0, -1.2),
            cur_preset_id: 0,
            raw_delay: [0.0; RNNOISE_FRAME_SIZE],
            work_frame: [0.0; RNNOISE_FRAME_SIZE],
            ai_out: [0.0; RNNOISE_FRAME_SIZE],
            dsp_out: [0.0; RNNOISE_FRAME_SIZE],
            g_mode: 1.0,
            g_studio: 1.0,
            g_post_gate: 1.0,
            noise_db_smooth: 0.0,
            gr_db_smooth: 0.0,
            proc_ms_smooth: 0.0,
            in_fifo: Vec::with_capacity(2048),
            out_fifo: Vec::with_capacity(2048),
            out_read: 0,
            fifo_seeded: false,
            params: [1.0, 1.0, 1.0, 1.0, 0.55, 0.55],
        }
    }

    fn reset_fifos(&mut self) {
        self.in_fifo.clear();
        self.out_fifo.clear();
        self.out_read = 0;
        self.fifo_seeded = false;
    }

    /// Processes exactly 480 mono samples @ 48 kHz in place and updates shared telemetry.
    fn process_frame_480(&mut self, buf: &mut [f32; RNNOISE_FRAME_SIZE]) {
        let t0 = Instant::now();
        if self.ipc.is_none() {
            self.ipc = SharedMmap::open_or_create();
        }

        // Read live parameters from cross-session memory map (or fallback VST params)
        let (
            enhanced_on,
            blend,
            smart_gate,
            studio_on,
            preset_idx,
            warmth,
            air,
            auto_gain,
            eq_cfg,
        ) = if let Some(ref mmap) = self.ipc {
            let s = mmap.state();
            let count = (s.mic_eq_band_count.load(Ordering::Relaxed) as usize)
                .clamp(1, apo_ipc::IPC_MAX_EQ_BANDS);
            let mut freqs = Vec::with_capacity(count);
            let mut gains = Vec::with_capacity(count);
            let mut qualities = Vec::with_capacity(count);
            for i in 0..count {
                freqs.push(
                    (s.mic_eq_freqs_deci_hz[i].load(Ordering::Relaxed) as f32 / 10.0)
                        .clamp(5.0, 22000.0),
                );
                gains.push(
                    (s.mic_eq_gains_milli_db[i].load(Ordering::Relaxed) as f32 / 1000.0)
                        .clamp(-30.0, 30.0),
                );
                qualities.push(
                    (s.mic_eq_qs_milli[i].load(Ordering::Relaxed) as f32 / 1000.0)
                        .clamp(0.1, 20.0),
                );
            }
            let eq = settings::EqConfig {
                enabled: s.mic_eq_enabled.load(Ordering::Relaxed) != 0,
                preamp: (s.mic_eq_preamp_milli_db.load(Ordering::Relaxed) as f32 / 1000.0)
                    .clamp(-30.0, 30.0),
                auto_headroom: s.mic_eq_auto_headroom.load(Ordering::Relaxed) != 0,
                preset_name: None,
                freqs,
                gains,
                qualities,
            };
            (
                s.mode_enhanced.load(Ordering::Relaxed) != 0,
                (s.blend_permille.load(Ordering::Relaxed) as f32 / 1000.0).clamp(0.0, 1.0),
                s.smart_gate.load(Ordering::Relaxed) != 0,
                s.studio_on.load(Ordering::Relaxed) != 0,
                s.preset_id.load(Ordering::Relaxed),
                (s.warmth_permille.load(Ordering::Relaxed) as f32 / 1000.0).clamp(0.0, 1.0),
                (s.air_permille.load(Ordering::Relaxed) as f32 / 1000.0).clamp(0.0, 1.0),
                s.auto_gain.load(Ordering::Relaxed) != 0,
                eq,
            )
        } else {
            (
                self.params[0] >= 0.5,
                self.params[1].clamp(0.0, 1.0),
                self.params[2] >= 0.5,
                self.params[3] >= 0.5,
                0,
                self.params[4].clamp(0.0, 1.0),
                self.params[5].clamp(0.0, 1.0),
                true,
                settings::EqConfig::default(),
            )
        };

        if preset_idx != self.cur_preset_id {
            self.cur_preset_id = preset_idx;
            let pname = PRESET_NAMES
                .get(preset_idx as usize)
                .copied()
                .unwrap_or("flagship");
            let p = preset(pname);
            self.agc.set_target(p.agc_target_db);
            self.chain.set_params(p);
        }
        self.chain.set_user_tone(warmth, air);

        // Input metering
        let mut in_peak = 0.0f32;
        let mut in_sq = 0.0f32;
        for &s in buf.iter() {
            let clean = if s.is_finite() { s } else { 0.0 };
            in_peak = in_peak.max(clean.abs());
            in_sq += clean * clean;
        }
        let in_rms = (in_sq / RNNOISE_FRAME_SIZE as f32).sqrt();
        let in_rms_db = dbf(in_rms);

        let aligned_raw = self.raw_delay;
        self.raw_delay = *buf;
        self.work_frame = *buf;

        // 1. Hybrid AI Voice Isolation (phase-aligned)
        let mut vad = 1.0f32;
        let mut gate_open = true;
        let mut post_gate_env = 1.0f32;
        if let Some(iso) = self.isolator.as_mut() {
            let m = iso.process(&mut self.work_frame, blend, smart_gate);
            vad = m.vad;
            gate_open = m.gate_gain > 0.55;
            post_gate_env = if smart_gate {
                1.0 - (1.0 - m.gate_gain) * blend
            } else {
                1.0
            };
            if in_rms_db > -78.0 {
                let c = if m.noise_removed_db > self.noise_db_smooth {
                    0.14
                } else {
                    0.03
                };
                self.noise_db_smooth += c * (m.noise_removed_db - self.noise_db_smooth);
            } else {
                self.noise_db_smooth *= 0.98;
            }
        }

        // 2. Speech-gated Broadcast AGC
        self.agc.enabled = auto_gain;
        self.agc.process_with_vad(&mut self.work_frame, vad);
        self.ai_out = self.work_frame;

        // 3. 7-Stage "$10K Studio" Vocal Channel Strip
        self.dsp_out = self.ai_out;
        self.chain.process(&mut self.dsp_out);
        self.gr_db_smooth = self.gr_db_smooth * 0.8 + self.chain.gain_reduction_db() * 0.2;

        // 4. Click-free RAW/ENHANCED & Studio crossfades
        let gm_t = if enhanced_on { 1.0 } else { 0.0 };
        let gs_t = if studio_on { 1.0 } else { 0.0 };
        let d_mode = (gm_t - self.g_mode) / RNNOISE_FRAME_SIZE as f32;
        let d_studio = (gs_t - self.g_studio) / RNNOISE_FRAME_SIZE as f32;
        let mut gm = self.g_mode;
        let mut gs = self.g_studio;
        for i in 0..RNNOISE_FRAME_SIZE {
            let enh = self.ai_out[i] + (self.dsp_out[i] - self.ai_out[i]) * gs;
            buf[i] = aligned_raw[i] + (enh - aligned_raw[i]) * gm;
            gm += d_mode;
            gs += d_studio;
        }
        self.g_mode = gm_t;
        self.g_studio = gs_t;

        // 5. Multi-band Parametric Microphone EQ + Post-EQ Gate & True-Ceiling Limiter
        // Applying post-EQ gating and limiting guarantees that even extreme +26 dB Peace
        // boosts never lift the silent noise floor or crackle/clip while speaking!
        self.mic_eq.process(buf, &eq_cfg);
        if enhanced_on && eq_cfg.enabled {
            let d_pg = (post_gate_env - self.g_post_gate) / RNNOISE_FRAME_SIZE as f32;
            let mut pg = self.g_post_gate;
            for s in buf.iter_mut() {
                *s = self.post_eq_lim.process(*s * pg);
                pg += d_pg;
            }
            self.g_post_gate = post_gate_env;
        } else {
            self.g_post_gate = 1.0;
        }

        let mut out_peak = 0.0f32;
        let mut out_sq = 0.0f32;
        for &s in buf.iter() {
            out_peak = out_peak.max(s.abs());
            out_sq += s * s;
        }
        let out_rms = (out_sq / RNNOISE_FRAME_SIZE as f32).sqrt();
        let elapsed_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.proc_ms_smooth = self.proc_ms_smooth * 0.88 + elapsed_ms * 0.12;

        // Publish live telemetry back to Voice Studio UI
        if let Some(ref mmap) = self.ipc {
            let s = mmap.state();
            s.sample_rate
                .store(self.sample_rate as u32, Ordering::Relaxed);
            s.in_rms_bits
                .store(dbf(in_rms).to_bits(), Ordering::Relaxed);
            s.in_peak_bits
                .store(dbf(in_peak).to_bits(), Ordering::Relaxed);
            s.out_rms_bits
                .store(dbf(out_rms).to_bits(), Ordering::Relaxed);
            s.out_peak_bits
                .store(dbf(out_peak).to_bits(), Ordering::Relaxed);
            s.noise_removed_bits
                .store(self.noise_db_smooth.to_bits(), Ordering::Relaxed);
            s.gr_db_bits
                .store(self.gr_db_smooth.to_bits(), Ordering::Relaxed);
            s.agc_db_bits
                .store(self.agc.gain_db().to_bits(), Ordering::Relaxed);
            s.vad_bits.store(vad.to_bits(), Ordering::Relaxed);
            s.gate_open
                .store(if gate_open { 1 } else { 0 }, Ordering::Relaxed);
            s.proc_ms_bits
                .store(self.proc_ms_smooth.to_bits(), Ordering::Relaxed);
            s.last_tick_ms.store(now_epoch_ms(), Ordering::Relaxed);
            s.heartbeat_seq.fetch_add(1, Ordering::Release);
        }
    }

    fn process_block(&mut self, in_ch0: &[f32], in_ch1: Option<&[f32]>, out0: &mut [f32], mut out1: Option<&mut [f32]>) {
        let frames = in_ch0.len();
        if frames == 0 {
            return;
        }

        // Mix stereo mic to mono cleanly if ch1 actually carries active signal
        let has_ch1_signal = in_ch1
            .map(|c1| c1.iter().take(64).any(|v| v.abs() > 1e-7))
            .unwrap_or(false);

        // ZERO-FIFO FAST PATH: Windows `audiodg.exe` runs 10 ms periods = 480 frames @ 48 kHz!
        if (self.sample_rate - 48000.0).abs() < 1.0 && frames % RNNOISE_FRAME_SIZE == 0 && self.in_fifo.is_empty() {
            let mut chunk = [0.0f32; RNNOISE_FRAME_SIZE];
            let mut offset = 0;
            while offset < frames {
                if has_ch1_signal {
                    let c1 = in_ch1.unwrap();
                    for i in 0..RNNOISE_FRAME_SIZE {
                        chunk[i] = 0.5 * (in_ch0[offset + i] + c1[offset + i]);
                    }
                } else {
                    chunk.copy_from_slice(&in_ch0[offset..offset + RNNOISE_FRAME_SIZE]);
                }
                self.process_frame_480(&mut chunk);
                out0[offset..offset + RNNOISE_FRAME_SIZE].copy_from_slice(&chunk);
                if let Some(ref mut o1) = out1 {
                    o1[offset..offset + RNNOISE_FRAME_SIZE].copy_from_slice(&chunk);
                }
                offset += RNNOISE_FRAME_SIZE;
            }
            return;
        }

        // Arbitrary block size / arbitrary sample-rate framing path
        if !self.fifo_seeded {
            self.out_fifo.resize(RNNOISE_FRAME_SIZE, 0.0);
            self.out_read = 0;
            self.fifo_seeded = true;
        }

        let ratio = 48000.0 / self.sample_rate.max(8000.0);
        if (ratio - 1.0).abs() < 1e-3 {
            for i in 0..frames {
                let s = if has_ch1_signal {
                    0.5 * (in_ch0[i] + in_ch1.unwrap()[i])
                } else {
                    in_ch0[i]
                };
                self.in_fifo.push(s);
            }
        } else {
            // Fractional linear resample to 48 kHz internal engine rate
            let out_48_len = ((frames as f32) * ratio).round().max(1.0) as usize;
            for j in 0..out_48_len {
                let pos = (j as f32 / (out_48_len - 1).max(1) as f32) * (frames - 1) as f32;
                let lo = pos.floor() as usize;
                let hi = (lo + 1).min(frames - 1);
                let frac = pos - lo as f32;
                let s0 = if has_ch1_signal {
                    0.5 * (in_ch0[lo] + in_ch1.unwrap()[lo])
                } else {
                    in_ch0[lo]
                };
                let s1 = if has_ch1_signal {
                    0.5 * (in_ch0[hi] + in_ch1.unwrap()[hi])
                } else {
                    in_ch0[hi]
                };
                self.in_fifo.push(s0 + (s1 - s0) * frac);
            }
        }

        let mut chunk = [0.0f32; RNNOISE_FRAME_SIZE];
        while self.in_fifo.len() >= RNNOISE_FRAME_SIZE {
            chunk.copy_from_slice(&self.in_fifo[..RNNOISE_FRAME_SIZE]);
            self.in_fifo.drain(..RNNOISE_FRAME_SIZE);
            self.process_frame_480(&mut chunk);
            self.out_fifo.extend_from_slice(&chunk);
        }

        let avail = self.out_fifo.len().saturating_sub(self.out_read);
        if (ratio - 1.0).abs() < 1e-3 {
            for i in 0..frames {
                let y = if self.out_read < self.out_fifo.len() {
                    let v = self.out_fifo[self.out_read];
                    self.out_read += 1;
                    v
                } else {
                    0.0
                };
                out0[i] = y;
                if let Some(ref mut o1) = out1 {
                    o1[i] = y;
                }
            }
        } else {
            let consume = ((frames as f32) * ratio).round().max(1.0) as usize;
            let usable = avail.min(consume);
            for i in 0..frames {
                let y = if usable > 0 {
                    let pos = self.out_read as f32
                        + (i as f32 / (frames - 1).max(1) as f32) * (usable - 1) as f32;
                    let lo = pos.floor() as usize;
                    let hi = (lo + 1).min(self.out_fifo.len() - 1);
                    let frac = pos - lo as f32;
                    self.out_fifo[lo] + (self.out_fifo[hi] - self.out_fifo[lo]) * frac
                } else {
                    0.0
                };
                out0[i] = y;
                if let Some(ref mut o1) = out1 {
                    o1[i] = y;
                }
            }
            self.out_read = (self.out_read + usable).min(self.out_fifo.len());
        }

        if self.out_read > 960 {
            self.out_fifo.drain(..self.out_read);
            self.out_read = 0;
        }
    }
}

#[inline]
fn dbf(v: f32) -> f32 {
    if v > 1e-9 {
        20.0 * v.log10()
    } else {
        -100.0
    }
}

unsafe fn write_vst_str(dst: *mut c_void, s: &str, max_len: usize) {
    if dst.is_null() || max_len == 0 {
        return;
    }
    let out = dst as *mut u8;
    let bytes = s.as_bytes();
    let n = bytes.len().min(max_len - 1);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
    *out.add(n) = 0;
}

extern "C" fn vst_dispatcher(
    effect: *mut AEffect,
    opcode: VstInt32,
    index: VstInt32,
    value: VstIntPtr,
    ptr: *mut c_void,
    opt: f32,
) -> VstIntPtr {
    let res = catch_unwind(AssertUnwindSafe(|| unsafe {
        if effect.is_null() {
            return 0;
        }
        let plugin_ptr = (*effect).object as *mut VstPlugin;
        match opcode {
            EFF_OPEN => 0,
            EFF_CLOSE => {
                if !plugin_ptr.is_null() {
                    (*effect).object = std::ptr::null_mut();
                    drop(Box::from_raw(plugin_ptr));
                }
                drop(Box::from_raw(effect));
                0
            }
            EFF_SET_PROGRAM | EFF_GET_PROGRAM => 0,
            EFF_GET_PROGRAM_NAME => {
                write_vst_str(ptr, "10K Studio Live", 24);
                1
            }
            EFF_GET_PARAM_NAME => {
                let name = match index {
                    0 => "Enhanced",
                    1 => "NoiseCut",
                    2 => "SmartGte",
                    3 => "Studio",
                    4 => "Warmth",
                    5 => "Air",
                    _ => "Param",
                };
                write_vst_str(ptr, name, 8);
                1
            }
            EFF_GET_PARAM_DISPLAY | EFF_GET_PARAM_LABEL => {
                write_vst_str(ptr, "", 8);
                1
            }
            EFF_SET_SAMPLE_RATE => {
                if !plugin_ptr.is_null() && opt > 8000.0 {
                    (*plugin_ptr).sample_rate = opt;
                    (*plugin_ptr).reset_fifos();
                }
                0
            }
            EFF_SET_BLOCK_SIZE => 0,
            EFF_MAINS_CHANGED => {
                if !plugin_ptr.is_null() && value == 0 {
                    (*plugin_ptr).reset_fifos();
                }
                0
            }
            EFF_GET_EFFECT_NAME => {
                write_vst_str(ptr, "Voice Studio 10K", 32);
                1
            }
            EFF_GET_VENDOR_STRING => {
                write_vst_str(ptr, "Voice Studio", 64);
                1
            }
            EFF_GET_PRODUCT_STRING => {
                write_vst_str(ptr, "Voice Studio APO VST", 64);
                1
            }
            EFF_GET_VENDOR_VERSION => 200,
            EFF_GET_PLUG_CATEGORY => 1, // kPlugCategEffect
            EFF_GET_TAIL_SIZE => 480,
            EFF_CAN_DO => 0,
            EFF_GET_VST_VERSION => 2400,
            _ => 0,
        }
    }));
    res.unwrap_or(0)
}

extern "C" fn vst_process_replacing(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    sample_frames: VstInt32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        if effect.is_null() || inputs.is_null() || outputs.is_null() || sample_frames <= 0 {
            return;
        }
        let plugin_ptr = (*effect).object as *mut VstPlugin;
        if plugin_ptr.is_null() {
            return;
        }
        let n = sample_frames as usize;
        let in0_ptr = *inputs;
        let in1_ptr = *inputs.add(1);
        let out0_ptr = *outputs;
        let out1_ptr = *outputs.add(1);
        if in0_ptr.is_null() || out0_ptr.is_null() {
            return;
        }

        // Copy inputs first in case Equalizer APO aliases input and output buffer pointers
        let in0: Vec<f32> = std::slice::from_raw_parts(in0_ptr, n).to_vec();
        let in1: Option<Vec<f32>> = if !in1_ptr.is_null() {
            Some(std::slice::from_raw_parts(in1_ptr, n).to_vec())
        } else {
            None
        };

        let out0 = std::slice::from_raw_parts_mut(out0_ptr, n);
        let out1 = if !out1_ptr.is_null() && out1_ptr != out0_ptr {
            Some(std::slice::from_raw_parts_mut(out1_ptr, n))
        } else {
            None
        };

        (*plugin_ptr).process_block(&in0, in1.as_deref(), out0, out1);
    }));
}

extern "C" fn vst_process_deprecated(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    sample_frames: VstInt32,
) {
    vst_process_replacing(effect, inputs, outputs, sample_frames);
}

extern "C" fn vst_set_parameter(effect: *mut AEffect, index: VstInt32, parameter: f32) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        if effect.is_null() || index < 0 || index >= 6 {
            return;
        }
        let plugin_ptr = (*effect).object as *mut VstPlugin;
        if !plugin_ptr.is_null() {
            (*plugin_ptr).params[index as usize] = parameter.clamp(0.0, 1.0);
        }
    }));
}

extern "C" fn vst_get_parameter(effect: *mut AEffect, index: VstInt32) -> f32 {
    let res = catch_unwind(AssertUnwindSafe(|| unsafe {
        if effect.is_null() || index < 0 || index >= 6 {
            return 0.0;
        }
        let plugin_ptr = (*effect).object as *mut VstPlugin;
        if !plugin_ptr.is_null() {
            (*plugin_ptr).params[index as usize]
        } else {
            0.0
        }
    }));
    res.unwrap_or(0.0)
}

fn create_effect(audio_master: AudioMasterCallback) -> *mut AEffect {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let _ = audio_master;
        let plugin = Box::new(VstPlugin::new());
        let effect = Box::new(AEffect {
            magic: K_EFFECT_MAGIC,
            dispatcher: vst_dispatcher,
            process: vst_process_deprecated,
            set_parameter: vst_set_parameter,
            get_parameter: vst_get_parameter,
            num_programs: 1,
            num_params: 6,
            num_inputs: 2,
            num_outputs: 2,
            flags: EFF_FLAGS_CAN_REPLACING,
            resvd1: 0,
            resvd2: 0,
            initial_delay: RNNOISE_FRAME_SIZE as VstInt32,
            real_qualities: 0,
            off_qualities: 0,
            io_ratio: 1.0,
            object: Box::into_raw(plugin) as *mut c_void,
            user: std::ptr::null_mut(),
            unique_id: 0x5653_3130, // 'VS10'
            version: 2400,
            process_replacing: vst_process_replacing,
            process_double_replacing: std::ptr::null(),
            future: [0u8; 56],
        });
        Box::into_raw(effect)
    }));
    res.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "C" fn VSTPluginMain(audio_master: AudioMasterCallback) -> *mut AEffect {
    create_effect(audio_master)
}

#[no_mangle]
pub extern "C" fn main(audio_master: AudioMasterCallback) -> *mut AEffect {
    create_effect(audio_master)
}
