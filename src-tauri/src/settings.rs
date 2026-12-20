//! Local-first settings persisted to %APPDATA%\Voice Studio\settings.json.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const MAX_EQ_BANDS: usize = 31;
pub const DEFAULT_10_FREQS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const PEACE_13_FREQS: [f32; 13] = [
    10.0, 21.0, 42.0, 83.0, 166.0, 333.0, 577.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0, 20000.0,
];
pub const PEACE_CUSTOM_BASS_HIGH_GAINS: [f32; 13] = [
    21.3, 26.3, 16.1, 7.8, -0.5, -2.1, -3.7, -3.7, -0.5, 0.8, 2.3, 5.7, 4.7,
];
pub const PEACE_CUSTOM_BASS_HIGH_QS: [f32; 13] = [
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5, 1.0,
];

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
            noise_strength: 100,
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
            mic_eq: EqConfig::peace_bass_and_high_boost(),
            speaker_eq: EqConfig::peace_bass_and_high_boost(),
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
                s.mic_eq.normalize();
                s.speaker_eq.normalize();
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
        5
    } else if buffer_frames_48k <= 480 {
        7
    } else if buffer_frames_48k <= 720 {
        10
    } else {
        18
    };
    ((sink_rate * ms_num) / 1000).max(120)
}

fn default_auto_headroom() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp: f32,
    #[serde(default = "default_auto_headroom")]
    pub auto_headroom: bool,
    pub preset_name: Option<String>,
    pub freqs: Vec<f32>,
    pub gains: Vec<f32>,
    pub qualities: Vec<f32>,
}

impl Default for EqConfig {
    /// Classic 10-band ISO graphic equalizer with automatic boost headroom
    /// (preserves backward compatibility with legacy configs and unit tests).
    fn default() -> Self {
        Self {
            enabled: false,
            preamp: 0.0,
            auto_headroom: true,
            preset_name: None,
            freqs: DEFAULT_10_FREQS.to_vec(),
            gains: vec![0.0; 10],
            qualities: vec![1.4; 10],
        }
    }
}

impl EqConfig {
    /// Peace 13-band "Bass and High Boost*" preset (`10 Hz .. 20 kHz`, `±30 dB`, `0 dB` preamp).
    pub fn peace_bass_and_high_boost() -> Self {
        Self {
            enabled: true,
            preamp: 0.0,
            auto_headroom: false,
            preset_name: Some("Bass and High Boost* (Peace)".into()),
            freqs: PEACE_13_FREQS.to_vec(),
            gains: PEACE_CUSTOM_BASS_HIGH_GAINS.to_vec(),
            qualities: PEACE_CUSTOM_BASS_HIGH_QS.to_vec(),
        }
    }

    /// Ensures `freqs`, `gains`, and `qualities` have matching valid lengths (`1..=31`)
    /// and finite values within Peace/APO bounds (`Fc: 5..22000 Hz`, `Gain: ±30 dB`, `Q: 0.1..20`).
    pub fn normalize(&mut self) {
        if self.gains.is_empty() {
            self.gains = vec![0.0; 10];
        }
        if self.gains.len() > MAX_EQ_BANDS {
            self.gains.truncate(MAX_EQ_BANDS);
        }
        let n = self.gains.len();
        if self.freqs.len() != n {
            if n == 10 {
                self.freqs = DEFAULT_10_FREQS.to_vec();
            } else if n == 13 {
                self.freqs = PEACE_13_FREQS.to_vec();
            } else {
                self.freqs.resize(n, 1000.0);
            }
        }
        if self.qualities.len() != n {
            let def_q = if n == 10 { 1.4 } else { 1.41 };
            self.qualities.resize(n, def_q);
        }
        self.preamp = if self.preamp.is_finite() {
            self.preamp.clamp(-30.0, 30.0)
        } else {
            0.0
        };
        for i in 0..n {
            self.freqs[i] = if self.freqs[i].is_finite() {
                self.freqs[i].clamp(5.0, 22000.0)
            } else {
                1000.0
            };
            self.gains[i] = if self.gains[i].is_finite() {
                self.gains[i].clamp(-30.0, 30.0)
            } else {
                0.0
            };
            self.qualities[i] = if self.qualities[i].is_finite() {
                self.qualities[i].clamp(0.1, 20.0)
            } else {
                1.0
            };
        }
    }
}
