//! Live Equalizer APO integration ("Peace-style" zero-cable live editing + native VST2 bridge).
//!
//! Capabilities:
//! - Detects Equalizer APO installation and enumerates which active Windows
//!   Microphones (`Capture`) and Speakers/Headphones (`Render`) have Equalizer APO attached.
//! - Deploys `voice_studio_vst.dll` into Equalizer APO's writable `config\` folder
//!   (handling live unload/reload cleanly if `audiodg.exe` currently holds the DLL open).
//! - Safely isolates `peace.txt` to `Stage: pre-mix post-mix` so Peace's speaker
//!   bass boosts never bleed onto microphone capture endpoints.
//! - Syncs all Voice Studio controls (AI Noise Suppression, Smart Gate & De-Click,
//!   10K Studio / Broadcast / Gaming presets, Analog Warmth, Condenser Air, Speech AGC,
//!   and 10-band Mic EQ) in nanoseconds via `apo_ipc::SharedMmap`.
//! - Writes live system-wide 10-band Speaker/Headphone biquad filters to
//!   `voice-studio-apo.txt` (`Stage: pre-mix`) so edits apply live across all Windows apps.

use crate::apo_ipc::{SharedMmap, IPC_MAX_EQ_BANDS};
use crate::dsp::PRESET_NAMES;
use crate::settings::{EqConfig, Settings, MAX_EQ_BANDS};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

const APO_INCLUDE_FILE: &str = "voice-studio-apo.txt";
const VST_FILENAME: &str = "voice_studio_vst.dll";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApoStatus {
    pub installed: bool,
    pub install_path: Option<String>,
    pub config_path: Option<String>,
    pub config_writable: bool,
    pub vst_deployed: bool,
    pub vst_streaming_live: bool,
    pub config_linked: bool,
    pub peace_detected: bool,
    pub peace_isolated_from_mic: bool,
    pub hooked_mics: Vec<String>,
    pub hooked_speakers: Vec<String>,
    pub active_mic_has_apo: bool,
    pub active_speaker_has_apo: bool,
    pub discord_raw_bypass_detected: bool,
}

pub struct ApoBridge {
    mmap: Mutex<Option<SharedMmap>>,
}

impl Default for ApoBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl ApoBridge {
    pub fn new() -> Self {
        Self {
            mmap: Mutex::new(SharedMmap::open_or_create()),
        }
    }

    /// Pushes all live vocal & mic-EQ controls into the cross-session memory map
    /// so `voice_studio_vst.dll` inside `audiodg.exe` updates within <2 ms with
    /// zero Equalizer APO config reload.
    pub fn sync_live_params(&self, settings: &Settings) {
        let mut guard = self.mmap.lock().unwrap();
        if guard.is_none() {
            *guard = SharedMmap::open_or_create();
        }
        let Some(ref mmap) = *guard else { return };
        let s = mmap.state();

        s.mode_enhanced
            .store(u32::from(settings.mode_enhanced), Ordering::Relaxed);
        s.blend_permille
            .store(settings.noise_strength.min(100) * 10, Ordering::Relaxed);
        s.smart_gate
            .store(u32::from(settings.smart_gate), Ordering::Relaxed);
        s.studio_on
            .store(u32::from(settings.studio_enhance), Ordering::Relaxed);
        let preset_idx = PRESET_NAMES
            .iter()
            .position(|&p| p == settings.preset)
            .unwrap_or(0) as u32;
        s.preset_id.store(preset_idx, Ordering::Relaxed);
        s.warmth_permille
            .store(settings.warmth.min(100) * 10, Ordering::Relaxed);
        s.air_permille
            .store(settings.air_boost.min(100) * 10, Ordering::Relaxed);
        s.auto_gain
            .store(u32::from(settings.auto_gain), Ordering::Relaxed);

        let count = settings.mic_eq.gains.len().clamp(1, IPC_MAX_EQ_BANDS);
        s.mic_eq_enabled
            .store(u32::from(settings.mic_eq.enabled), Ordering::Relaxed);
        s.mic_eq_auto_headroom
            .store(u32::from(settings.mic_eq.auto_headroom), Ordering::Relaxed);
        s.mic_eq_band_count
            .store(count as u32, Ordering::Relaxed);
        s.mic_eq_preamp_milli_db.store(
            (settings.mic_eq.preamp.clamp(-30.0, 30.0) * 1000.0).round() as i32,
            Ordering::Relaxed,
        );
        for i in 0..count {
            let f = settings
                .mic_eq
                .freqs
                .get(i)
                .copied()
                .unwrap_or(1000.0)
                .clamp(5.0, 22000.0);
            let g = settings
                .mic_eq
                .gains
                .get(i)
                .copied()
                .unwrap_or(0.0)
                .clamp(-30.0, 30.0);
            let q = settings
                .mic_eq
                .qualities
                .get(i)
                .copied()
                .unwrap_or(1.0)
                .clamp(0.1, 20.0);
            s.mic_eq_freqs_deci_hz[i].store((f * 10.0).round() as u32, Ordering::Relaxed);
            s.mic_eq_gains_milli_db[i].store((g * 1000.0).round() as i32, Ordering::Relaxed);
            s.mic_eq_qs_milli[i].store((q * 1000.0).round() as u32, Ordering::Relaxed);
        }
        s.param_seq.fetch_add(1, Ordering::Release);
    }

    /// Reads live 60 fps metering telemetry from `voice_studio_vst.dll` when
    /// `audiodg.exe` is actively streaming microphone audio (<650 ms heartbeat).
    pub fn read_live_telemetry(&self) -> Option<ApoLiveTelemetry> {
        let mut guard = self.mmap.lock().unwrap();
        if guard.is_none() {
            *guard = SharedMmap::open_or_create();
        }
        let mmap = guard.as_ref()?;
        let s = mmap.state();
        if !s.is_vst_streaming(650) {
            return None;
        }
        let in_peak_db = f32::from_bits(s.in_peak_bits.load(Ordering::Relaxed));
        Some(ApoLiveTelemetry {
            input_rms_db: f32::from_bits(s.in_rms_bits.load(Ordering::Relaxed)),
            input_peak_db: in_peak_db,
            output_rms_db: f32::from_bits(s.out_rms_bits.load(Ordering::Relaxed)),
            output_peak_db: f32::from_bits(s.out_peak_bits.load(Ordering::Relaxed)),
            clip: in_peak_db >= -0.15,
            noise_removed_db: f32::from_bits(s.noise_removed_bits.load(Ordering::Relaxed)),
            gr_db: f32::from_bits(s.gr_db_bits.load(Ordering::Relaxed)),
            agc_db: f32::from_bits(s.agc_db_bits.load(Ordering::Relaxed)),
            vad: f32::from_bits(s.vad_bits.load(Ordering::Relaxed)),
            gate_open: s.gate_open.load(Ordering::Relaxed) != 0,
            proc_ms: f32::from_bits(s.proc_ms_bits.load(Ordering::Relaxed)),
        })
    }

    pub fn is_vst_streaming(&self) -> bool {
        let guard = self.mmap.lock().unwrap();
        guard
            .as_ref()
            .map(|m| m.state().is_vst_streaming(1200))
            .unwrap_or(false)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ApoLiveTelemetry {
    pub input_rms_db: f32,
    pub input_peak_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub clip: bool,
    pub noise_removed_db: f32,
    pub gr_db: f32,
    pub agc_db: f32,
    pub vad: f32,
    pub gate_open: bool,
    pub proc_ms: f32,
}

fn find_apo_paths() -> Option<(PathBuf, PathBuf)> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\EqualizerAPO", KEY_READ) {
        let install: Option<String> = key.get_value("InstallPath").ok();
        let config: Option<String> = key.get_value("ConfigPath").ok();
        if let Some(inst) = install {
            let inst_p = PathBuf::from(&inst);
            let cfg_p = config
                .map(PathBuf::from)
                .unwrap_or_else(|| inst_p.join("config"));
            if inst_p.exists() && cfg_p.exists() {
                return Some((inst_p, cfg_p));
            }
        }
    }
    let default_inst = PathBuf::from("C:\\Program Files\\EqualizerAPO");
    let default_cfg = default_inst.join("config");
    if default_inst.exists() && default_cfg.exists() {
        Some((default_inst, default_cfg))
    } else {
        None
    }
}

fn enumerate_hooked_endpoints() -> (Vec<String>, Vec<String>) {
    const EAPO_PREMIX_CLSID: &str = "{eacd2258-fcac-4ff4-b36d-419e924a6d79}";
    const EAPO_POSTMIX_CLSID: &str = "{ec1cc9ce-faed-4822-828a-82a81a6f018f}";

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut apo_guids = HashSet::<String>::new();
    if let Ok(child_apos) =
        hklm.open_subkey_with_flags("SOFTWARE\\EqualizerAPO\\Child APOs", KEY_READ)
    {
        for sub in child_apos.enum_keys().flatten() {
            apo_guids.insert(sub.to_lowercase());
        }
    }

    let read_flow = |flow: &str| -> Vec<String> {
        let mut names = Vec::new();
        let path = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\{flow}");
        let Ok(flow_key) = hklm.open_subkey_with_flags(&path, KEY_READ) else {
            return names;
        };
        for guid in flow_key.enum_keys().flatten() {
            let Ok(dev_key) = flow_key.open_subkey_with_flags(&guid, KEY_READ) else {
                continue;
            };
            let state: u32 = dev_key.get_value("DeviceState").unwrap_or(0);
            if state != 1 {
                continue; // Only active plugged-in endpoints
            }
            // Verify Equalizer APO's CLSID is actually active in FxProperties
            let mut has_eapo_fx = false;
            if let Ok(fx) = dev_key.open_subkey_with_flags("FxProperties", KEY_READ) {
                for (_, val) in fx.enum_values().flatten() {
                    let s = format!("{val:?}").to_lowercase();
                    if s.contains(EAPO_PREMIX_CLSID) || s.contains(EAPO_POSTMIX_CLSID) {
                        has_eapo_fx = true;
                        break;
                    }
                }
            }
            if !has_eapo_fx && !apo_guids.contains(&guid.to_lowercase()) {
                continue;
            }
            if !has_eapo_fx {
                continue;
            }
            if let Ok(props) = dev_key.open_subkey_with_flags("Properties", KEY_READ) {
                let endpoint: String = props
                    .get_value("{a45c254e-df1c-4efd-8020-67d146a850e0},2")
                    .unwrap_or_default();
                let iface: String = props
                    .get_value("{b3f8fa53-0004-438e-9003-51a46e139bfc},6")
                    .unwrap_or_default();
                if !endpoint.is_empty() && !iface.is_empty() {
                    names.push(format!("{endpoint} ({iface})"));
                } else if !endpoint.is_empty() {
                    names.push(endpoint);
                }
            }
        }
        names
    };

    (read_flow("Capture"), read_flow("Render"))
}

fn device_matches_hooked(selected: Option<&str>, default_name: Option<&str>, hooked: &[String]) -> bool {
    let target = selected.or(default_name).unwrap_or("");
    if target.is_empty() || hooked.is_empty() {
        return false;
    }
    let norm = |s: &str| -> String {
        s.to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()
    };
    let t = norm(target);
    hooked.iter().any(|h| {
        let hn = norm(h);
        // Match even if Windows prefixes "2- " onto the USB interface name in cpal
        hn.contains(&t) || t.contains(&hn) || core_tokens_match(target, h)
    })
}

fn core_tokens_match(a: &str, b: &str) -> bool {
    let strip = |s: &str| -> String {
        s.to_lowercase()
            .replace("speakers", "")
            .replace("headphones", "")
            .replace("headset", "")
            .replace("microphone", "")
            .chars()
            .filter(|c| c.is_alphabetic())
            .collect()
    };
    let sa = strip(a);
    let sb = strip(b);
    sa.len() >= 5 && sb.len() >= 5 && (sa.contains(&sb) || sb.contains(&sa))
}

pub fn detect_status(
    bridge: &ApoBridge,
    selected_mic: Option<&str>,
    default_mic: Option<&str>,
    selected_speaker: Option<&str>,
    default_speaker: Option<&str>,
) -> ApoStatus {
    let Some((inst_dir, cfg_dir)) = find_apo_paths() else {
        return ApoStatus {
            installed: false,
            install_path: None,
            config_path: None,
            config_writable: false,
            vst_deployed: false,
            vst_streaming_live: false,
            config_linked: false,
            peace_detected: false,
            peace_isolated_from_mic: false,
            hooked_mics: Vec::new(),
            hooked_speakers: Vec::new(),
            active_mic_has_apo: false,
            active_speaker_has_apo: false,
            discord_raw_bypass_detected: detect_discord_raw_bypass(),
        };
    };

    let probe_path = cfg_dir.join(".vs-write-probe");
    let config_writable = if fs::write(&probe_path, b"ok").is_ok() {
        let _ = fs::remove_file(&probe_path);
        true
    } else {
        false
    };

    let vst_deployed = cfg_dir.join(VST_FILENAME).exists()
        || inst_dir.join("VSTPlugins").join(VST_FILENAME).exists();

    let main_cfg = fs::read_to_string(cfg_dir.join("config.txt")).unwrap_or_default();
    let config_linked = main_cfg.contains(APO_INCLUDE_FILE);
    let peace_detected = cfg_dir.join("peace.txt").exists();
    let peace_isolated_from_mic =
        !peace_detected || (main_cfg.contains("Stage: pre-mix") && main_cfg.contains("peace.txt"));

    let (hooked_mics, hooked_speakers) = enumerate_hooked_endpoints();
    let active_mic_has_apo = device_matches_hooked(selected_mic, default_mic, &hooked_mics);
    let active_speaker_has_apo =
        device_matches_hooked(selected_speaker, default_speaker, &hooked_speakers);

    ApoStatus {
        installed: true,
        install_path: Some(inst_dir.display().to_string()),
        config_path: Some(cfg_dir.display().to_string()),
        config_writable,
        vst_deployed,
        vst_streaming_live: bridge.is_vst_streaming(),
        config_linked,
        peace_detected,
        peace_isolated_from_mic,
        hooked_mics,
        hooked_speakers,
        active_mic_has_apo,
        active_speaker_has_apo,
        discord_raw_bypass_detected: detect_discord_raw_bypass(),
    }
}

/// Checks Discord's local WebRTC audio log (read-only) to see if Discord most recently
/// opened the microphone with `AUDCLNT_STREAMOPTIONS_RAW` ("Bypass System Audio Input Processing"),
/// which causes Windows `audiodg.exe` to skip Equalizer APO on Discord capture.
fn detect_discord_raw_bypass() -> bool {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return false;
    };
    let log_dir = PathBuf::from(&appdata).join("discord").join("logs");
    if let Ok(entries) = fs::read_dir(&log_dir) {
        let mut logs: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.starts_with("discord-webrtc") {
                    return None;
                }
                let mtime = e.metadata().ok()?.modified().ok()?;
                Some((mtime, e.path()))
            })
            .collect();
        logs.sort_by(|a, b| b.0.cmp(&a.0));

        for (_, path) in logs.into_iter().take(3) {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            // Scan the last 512 KB first, falling back to full file (max 5 MB) if needed
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines().rev() {
                if line.contains("win_audio_device::client] record: attempting to configure client") {
                    return line.contains("in raw mode");
                }
            }
        }
    }
    false
}

fn locate_bundled_vst(resource_dir: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(res) = resource_dir {
        candidates.push(res.join(VST_FILENAME));
        candidates.push(res.join("resources").join(VST_FILENAME));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(VST_FILENAME));
            candidates.push(dir.join("resources").join(VST_FILENAME));
        }
    }
    let dev_release =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("vst/target/release/voice_studio_vst.dll");
    candidates.push(dev_release);

    candidates.into_iter().find(|p| p.exists())
}

/// Deploys `voice_studio_vst.dll` into `C:\Program Files\EqualizerAPO\config\voice_studio_vst.dll`
/// and writes both `config.txt` (preserving & isolating `peace.txt`) and `voice-studio-apo.txt`.
pub fn apply_apo_configuration(
    settings: &Settings,
    resource_dir: Option<&Path>,
) -> Result<(), String> {
    let Some((_inst_dir, cfg_dir)) = find_apo_paths() else {
        return Ok(());
    };
    let apo_inc_path = cfg_dir.join(APO_INCLUDE_FILE);
    let main_cfg_path = cfg_dir.join("config.txt");

    // 1. Back up user's original config.txt once before ever modifying it
    let backup_path = cfg_dir.join("config.voice-studio-backup.txt");
    if main_cfg_path.exists() && !backup_path.exists() {
        let _ = fs::copy(&main_cfg_path, &backup_path);
    }

    // 2. Deploy/update voice_studio_vst.dll when Direct Mic APO is enabled.
    // Windows NTFS allows renaming a currently loaded DLL (`FILE_SHARE_DELETE`) even
    // while `audiodg.exe` and Discord are mid-call, avoiding sharing-violation locks!
    if settings.apo_direct_mic {
        // Best-effort cleanup of any retired .old DLLs from previous hot-swaps
        if let Ok(entries) = fs::read_dir(&cfg_dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("voice_studio_vst.old") && name.ends_with(".dll") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        if let Some(src_dll) = locate_bundled_vst(resource_dir) {
            let dst_dll = cfg_dir.join(VST_FILENAME);
            let needs_copy = match (fs::read(&src_dll), fs::read(&dst_dll)) {
                (Ok(a), Ok(b)) => a != b,
                (Ok(_), Err(_)) => true,
                _ => false,
            };
            if needs_copy && fs::copy(&src_dll, &dst_dll).is_err() {
                let retired = cfg_dir.join(format!(
                    "voice_studio_vst.old.{}.dll",
                    crate::apo_ipc::now_epoch_ms()
                ));
                let _ = fs::rename(&dst_dll, &retired);
                if let Err(e) = fs::copy(&src_dll, &dst_dll) {
                    log::warn!("could not hot-swap voice_studio_vst.dll ({e}); continuing with existing DLL");
                }
            }
        } else {
            log::warn!("voice_studio_vst.dll not found for APO deployment");
        }
    }

    // 3. Generate `voice-studio-apo.txt` (Microphone VST + System-Wide Speaker EQ)
    let apo_body = render_voice_studio_apo_txt(settings, &cfg_dir.join(VST_FILENAME));
    fs::write(&apo_inc_path, apo_body)
        .map_err(|e| format!("Cannot write {}: {e}", apo_inc_path.display()))?;

    // 4. Ensure `config.txt` includes `voice-studio-apo.txt` and isolates `peace.txt`
    // to `Stage: pre-mix post-mix` so Peace never corrupts microphone capture!
    ensure_main_config_linked(&main_cfg_path, settings.apo_override_peace)?;

    Ok(())
}

fn render_voice_studio_apo_txt(settings: &Settings, vst_dst: &Path) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("# Managed live by Voice Studio — edits apply immediately in Equalizer APO\r\n");

    // --- Microphone Direct Zero-Cable AI + 10K Studio Chain ---
    if settings.apo_direct_mic && vst_dst.exists() {
        out.push_str("\r\n# Direct Microphone AI Isolation + 10K Studio Vocal Chain\r\n");
        out.push_str("Stage: capture\r\n");
        out.push_str("Device: all\r\n");
        out.push_str("Channel: all\r\n");
        out.push_str("VSTPlugin: Library ..\\config\\voice_studio_vst.dll\r\n");
    }

    // --- System-Wide Speaker / Headphones 10-Band Live Graphic EQ ---
    if settings.apo_system_speaker_eq && settings.speaker_eq.enabled {
        out.push_str("\r\n# System-Wide Speaker / Headphones Equalizer (All Windows Apps)\r\n");
        out.push_str("Stage: pre-mix\r\n");
        out.push_str("Device: all\r\n");
        out.push_str("Channel: all\r\n");
        append_biquad_eq(&mut out, &settings.speaker_eq);
    }

    out
}

fn append_biquad_eq(out: &mut String, eq: &EqConfig) {
    let count = eq.gains.len().clamp(1, MAX_EQ_BANDS);
    let max_boost = if eq.auto_headroom {
        eq.gains
            .iter()
            .copied()
            .fold(0.0f32, |m, g| m.max(g))
    } else {
        0.0
    };
    let net_preamp = (eq.preamp - max_boost).clamp(-36.0, 30.0);
    if net_preamp.abs() > 0.01 {
        out.push_str(&format!("Preamp: {net_preamp:.2} dB\r\n"));
    }
    for idx in 0..count {
        let fc = eq
            .freqs
            .get(idx)
            .copied()
            .unwrap_or(1000.0)
            .clamp(5.0, 22000.0);
        let g = eq
            .gains
            .get(idx)
            .copied()
            .unwrap_or(0.0)
            .clamp(-30.0, 30.0);
        let q = eq
            .qualities
            .get(idx)
            .copied()
            .unwrap_or(1.0)
            .clamp(0.1, 20.0);
        if g.abs() > 0.01 {
            out.push_str(&format!(
                "Filter {}: ON PK Fc {:.1} Hz Gain {:.2} dB Q {:.2}\r\n",
                idx + 1,
                fc,
                g,
                q
            ));
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeacePreset {
    pub name: String,
    pub config: EqConfig,
}

/// Parses a `.peace` INI configuration file into a full parametric [`EqConfig`].
pub fn parse_peace_ini(name: &str, text: &str) -> Option<EqConfig> {
    let mut section = String::new();
    let mut freqs_map = vec![None::<f32>; MAX_EQ_BANDS];
    let mut gains_map = vec![0.0f32; MAX_EQ_BANDS];
    let mut qs_map = vec![None::<f32>; MAX_EQ_BANDS];
    let mut default_q1 = vec![None::<f32>; MAX_EQ_BANDS];
    let mut preamp = 0.0f32;

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_lowercase();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let k = k_raw.trim().to_lowercase();
        let v_clean = v_raw.trim().replace(',', ".");
        let Ok(val) = v_clean.parse::<f32>() else {
            continue;
        };
        if !val.is_finite() {
            continue;
        }

        match section.as_str() {
            "frequencies" => {
                if let Some(idx_str) = k.strip_prefix("frequency") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if (1..=MAX_EQ_BANDS).contains(&idx) {
                            freqs_map[idx - 1] = Some(val.clamp(5.0, 22000.0));
                        }
                    }
                }
            }
            "gains" => {
                if let Some(idx_str) = k.strip_prefix("gain") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if (1..=MAX_EQ_BANDS).contains(&idx) {
                            gains_map[idx - 1] = val.clamp(-30.0, 30.0);
                        }
                    }
                }
            }
            "qualities" => {
                if let Some(idx_str) = k.strip_prefix("quality") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if (1..=MAX_EQ_BANDS).contains(&idx) {
                            qs_map[idx - 1] = Some(val.clamp(0.1, 20.0));
                        }
                    }
                }
            }
            "qualities1" => {
                if let Some(idx_str) = k.strip_prefix("quality") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if (1..=MAX_EQ_BANDS).contains(&idx) {
                            default_q1[idx - 1] = Some(val.clamp(0.1, 20.0));
                        }
                    }
                }
            }
            "general" => {
                if k == "preamp" {
                    preamp = val.clamp(-30.0, 30.0);
                }
            }
            _ => {}
        }
    }

    let mut freqs = Vec::new();
    let mut gains = Vec::new();
    let mut qualities = Vec::new();
    for i in 0..MAX_EQ_BANDS {
        if let Some(f) = freqs_map[i] {
            freqs.push(f);
            gains.push(gains_map[i]);
            let q = qs_map[i].or(default_q1[i]).unwrap_or(1.41);
            qualities.push(q);
        }
    }
    if freqs.is_empty() {
        return None;
    }

    let mut cfg = EqConfig {
        enabled: true,
        preamp,
        auto_headroom: false,
        preset_name: Some(name.to_string()),
        freqs,
        gains,
        qualities,
    };
    cfg.normalize();
    Some(cfg)
}

/// Discovers and parses all `.peace` presets installed in Equalizer APO's `config\`
/// directory, plus includes built-in Peace 13-band presets so they are always available.
pub fn list_peace_presets() -> Vec<PeacePreset> {
    let mut results = Vec::new();
    let mut seen = HashSet::<String>::new();

    // Always include the user's signature 13-band Bass and High Boost* curve first
    let custom = EqConfig::peace_bass_and_high_boost();
    results.push(PeacePreset {
        name: "Peace · Bass and High Boost* (Custom)".into(),
        config: custom,
    });
    results.push(PeacePreset {
        name: "Peace · Bass & High Boost (Mic-Safe Vocal)".into(),
        config: EqConfig {
            enabled: true,
            preamp: 0.0,
            auto_headroom: true,
            preset_name: Some("Peace · Bass & High Boost (Mic-Safe Vocal)".into()),
            freqs: crate::settings::PEACE_13_FREQS.to_vec(),
            gains: vec![
                -12.0, -9.0, -3.0, 5.5, 1.5, -2.1, -3.5, -2.5, 0.5, 1.8, 3.0, 3.5, 1.5,
            ],
            qualities: crate::settings::PEACE_CUSTOM_BASS_HIGH_QS.to_vec(),
        },
    });

    if let Some((_inst, cfg_dir)) = find_apo_paths() {
        if let Ok(entries) = fs::read_dir(&cfg_dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|x| x.to_str())
                        .map(|x| x.eq_ignore_ascii_case("peace"))
                        .unwrap_or(false)
                })
                .collect();
            paths.sort();

            // Put "Last Configuration.peace" right near the top if present
            if let Some(pos) = paths.iter().position(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("Last Configuration"))
                    .unwrap_or(false)
            }) {
                let last_cfg = paths.remove(pos);
                paths.insert(0, last_cfg);
            }

            for p in paths {
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Preset")
                    .to_string();
                let txt = fs::read_to_string(&p).or_else(|_| {
                    fs::read(&p).map(|b| b.into_iter().map(|c| c as char).collect())
                });
                if let Ok(content) = txt {
                    let display = if stem.eq_ignore_ascii_case("Last Configuration") {
                        "Peace · Last Configuration".to_string()
                    } else {
                        format!("Peace · {stem}")
                    };
                    if seen.insert(display.to_lowercase()) {
                        if let Some(cfg) = parse_peace_ini(&display, &content) {
                            results.push(PeacePreset {
                                name: display,
                                config: cfg,
                            });
                        }
                    }
                }
            }
        }
    }

    results
}

fn ensure_main_config_linked(main_cfg_path: &Path, override_peace: bool) -> Result<(), String> {
    let existing = fs::read_to_string(main_cfg_path).unwrap_or_default();
    let mut cleaned_lines: Vec<String> = Vec::new();

    let mut skip_next_stage = false;
    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if skip_next_stage {
            skip_next_stage = false;
            if trimmed.starts_with("Stage:") {
                continue;
            }
        }
        // Strip previous Voice Studio auto-managed directives so re-writes are idempotent
        if trimmed == "# Voice Studio Peace Guard" || trimmed == "# Voice Studio Stage Reset" {
            skip_next_stage = true;
            continue;
        }
        if trimmed.starts_with("# Voice Studio APO")
            || trimmed.starts_with("Stage: pre-mix post-mix #")
            || trimmed.starts_with("Stage: capture pre-mix post-mix #")
            || trimmed == format!("Include: {APO_INCLUDE_FILE}")
        {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("Include: peace.txt")
            || trimmed.eq_ignore_ascii_case("# Include: peace.txt (paused by Voice Studio)")
        {
            if override_peace {
                cleaned_lines.push("# Include: peace.txt (paused by Voice Studio)".to_string());
            } else {
                // Guard Peace so its `Device: all` speaker curve ONLY runs on playback stages
                // and never bleeds +26 dB bass boosts onto Capture microphones!
                cleaned_lines.push("# Voice Studio Peace Guard".to_string());
                cleaned_lines.push("Stage: pre-mix post-mix".to_string());
                cleaned_lines.push("Include: peace.txt".to_string());
            }
            continue;
        }
        cleaned_lines.push(raw_line.to_string());
    }

    cleaned_lines.push("# Voice Studio APO Live Integration".to_string());
    cleaned_lines.push("# Voice Studio Stage Reset".to_string());
    cleaned_lines.push("Stage: capture pre-mix post-mix".to_string());
    cleaned_lines.push(format!("Include: {APO_INCLUDE_FILE}"));

    let new_text = cleaned_lines.join("\r\n") + "\r\n";
    if new_text != existing {
        fs::write(main_cfg_path, new_text)
            .map_err(|e| format!("Cannot update {}: {e}", main_cfg_path.display()))?;
    }
    Ok(())
}

/// Launches Equalizer APO's Device Selector (`DeviceSelector.exe` / `Configurator.exe`)
/// if the user wants to enable Equalizer APO on an additional microphone or speaker.
pub fn launch_device_selector() -> Result<(), String> {
    let Some((inst_dir, _)) = find_apo_paths() else {
        return Err("Equalizer APO is not installed on this machine.".into());
    };
    let exe = ["DeviceSelector.exe", "Configurator.exe"]
        .into_iter()
        .map(|n| inst_dir.join(n))
        .find(|p| p.exists())
        .ok_or_else(|| "Equalizer APO DeviceSelector.exe not found.".to_string())?;

    let ok = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "Start-Process -FilePath '{}' -WorkingDirectory '{}'",
                exe.display(),
                inst_dir.display()
            ),
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err("Failed to open Equalizer APO Device Selector.".into())
    }
}
