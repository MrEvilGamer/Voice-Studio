//! Local-first settings persisted to %APPDATA%\Voice Studio\settings.json.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub input_device: Option<String>,
    pub monitor_device: Option<String>,
    pub virtual_output: Option<String>,
    pub noise_strength: u32,
    pub smart_gate: bool,
    pub studio_enhance: bool,
    pub preset: String,
    pub warmth: u32,
    pub air_boost: u32,
    pub monitor_enabled: bool,
    pub monitor_volume: u32,
    pub auto_gain: bool,
    pub mode_enhanced: bool,
    pub start_with_windows: bool,
    pub minimize_to_tray: bool,
    pub launch_minimized: bool,
    pub quality: String,
    pub apo_direct_mic: bool,
    pub apo_system_speaker_eq: bool,
    pub apo_override_peace: bool,
    pub mic_eq: EqConfig,
    pub speaker_eq: EqConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_device: None,
            monitor_device: None,
            virtual_output: None,
            noise_strength: 85,
            smart_gate: true,
            studio_enhance: true,
            preset: "flagship".into(),
            warmth: 55,
            air_boost: 55,
            monitor_enabled: false,
            monitor_volume: 80,
            auto_gain: true,
            mode_enhanced: true,
            start_with_windows: false,
            minimize_to_tray: true,
            launch_minimized: false,
            quality: "low".into(),
            apo_direct_mic: true,
            apo_system_speaker_eq: true,
            apo_override_peace: false,
            mic_eq: EqConfig::default(),
            speaker_eq: EqConfig::default(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("Voice Studio")
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load() -> Settings {
    let path = settings_path();
    let path = if path.exists() {
        path
    } else {
        PathBuf::from(std::env::var("APPDATA").unwrap_or_default())
            .join("AI Voice Studio/settings.json")
    };
    match fs::read_to_string(&path) {
        Ok(txt) => match serde_json::from_str::<Settings>(&txt) {
            Ok(mut s) => {
                s.noise_strength = s.noise_strength.min(100);
                s.warmth = s.warmth.min(100);
                s.air_boost = s.air_boost.min(100);
                s.monitor_volume = s.monitor_volume.min(100);
                if !crate::dsp::PRESET_NAMES.contains(&s.preset.as_str()) {
                    s.preset = "flagship".into();
                }
                s
            }
            Err(e) => {
                eprintln!("settings parse error: {e}");
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    }
}

pub fn save(s: &Settings) {
    let dir = config_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(s) {
        let _ = fs::write(settings_path(), json);
    }
}

/// Target WASAPI stream buffer frames (@ 48 kHz equivalent) for latency profile.
pub fn quality_buffer(quality: &str) -> u32 {
    match quality {
        "ultra" => 240, // ~5 ms — ultra-low latency
        "low" => 480,   // ~10 ms — low latency
        "safe" => 1440, // ~30 ms — maximum stability
        _ => 720,       // balanced ~15 ms
    }
}

/// Target sink ring buffer lead-in samples scaled to the output sample rate.
pub fn quality_prefill(buffer_frames_48k: u32, sink_rate: usize) -> usize {
    let ms_num = if buffer_frames_48k <= 240 {
        5 // 5 ms in Ultra-low
    } else if buffer_frames_48k <= 480 {
        7 // 7 ms in Low
    } else if buffer_frames_48k <= 720 {
        10 // 10 ms in Balanced
    } else {
        18 // 18 ms in Safe
    };
    ((sink_rate * ms_num) / 1000).max(120)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct EqConfig {
    pub enabled: bool,
    pub gains: [f32; 10],
    pub preamp: f32,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            gains: [0.0; 10],
            preamp: 0.0,
        }
    }
}
