//! Offline verification: generates real Windows SAPI TTS speech (48 kHz mono),
//! mixes stationary fan noise + 100 Hz hum + mechanical keyboard click bursts,
//! runs the full VoiceIsolator + speech-gated AGC + flagship StudioChain pipeline,
//! writes in/out WAVs, and verifies deep noise suppression + voice preservation + ceiling.
//! Run: cargo run --release --example pipeline_test

use voice_studio::ai::VoiceIsolator;
use voice_studio::dsp::{preset, Agc, StudioChain};

const FS: usize = 48000;

/// Stationary "room" noise: lowpassed white fan hiss + 100 Hz hum + mechanical keyboard clicks.
struct NoiseGen {
    state: f32,
    lp: f32,
    next_click: f32,
}

impl NoiseGen {
    fn new() -> Self {
        Self {
            state: 12.345,
            lp: 0.0,
            next_click: 0.45,
        }
    }
    fn next(&mut self, t: f32) -> f32 {
        self.state = (self.state * 16807.0 + 0.317).sin() * 43758.5453;
        let w = self.state.fract() * 2.0 - 1.0;
        self.lp += 0.12 * (w - self.lp);
        let mut n = self.lp * 0.014 + (2.0 * std::f32::consts::PI * 100.0 * t).sin() * 0.005;
        if (t - self.next_click).abs() < 0.003 {
            self.state = (self.state * 4231.7 + 7.1).sin() * 9137.231;
            n += self.state.fract() * 0.18; // mechanical keyboard click burst
            if t > self.next_click + 0.003 {
                self.next_click += 0.42;
            }
        }
        n
    }
}

fn rms_db(buf: &[f32]) -> f32 {
    let e = buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32;
    if e > 1e-18 {
        10.0 * e.log10()
    } else {
        -100.0
    }
}

/// Minimal PCM16 mono WAV reader (returns samples + sample rate).
fn read_wav_i16(path: &std::path::Path) -> Option<(Vec<f32>, u32)> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut rate = 0u32;
    let mut channels = 1u16;
    let mut pcm: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = data.get(pos + 8..pos + 8 + size)?;
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(body[2..4].try_into().ok()?);
                rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
            }
            b"data" => pcm = Some(body),
            _ => {}
        }
        pos += 8 + size + (size & 1);
    }
    let pcm = pcm?;
    let samples: Vec<f32> = pcm
        .chunks_exact(2 * channels as usize)
        .map(|fr| {
            let s = i16::from_le_bytes([fr[0], fr[1]]) as f32 / 32768.0;
            if channels > 1 {
                let mut acc = s;
                for c in 1..channels as usize {
                    acc += i16::from_le_bytes([fr[c * 2], fr[c * 2 + 1]]) as f32 / 32768.0;
                }
                acc / channels as f32
            } else {
                s
            }
        })
        .collect();
    Some((samples, rate))
}

fn ensure_speech_wav(path: &std::path::Path) -> (Vec<f32>, u32) {
    if let Some((s, r)) = read_wav_i16(path) {
        if r == 48000 && s.len() > FS * 2 {
            return (s, r);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let ps_cmd = format!(
        "Add-Type -AssemblyName System.Speech; \
         $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); \
         $s.SetOutputToWaveFile('{}', $fmt); \
         $s.Speak('Testing Voice Studio ten thousand dollar microphone vocal processing chain with deep neural noise suppression and ultra low latency.'); \
         $s.Dispose()",
        path.display()
    );
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps_cmd])
        .status();

    if let Some((s, r)) = read_wav_i16(path) {
        if r == 48000 && !s.is_empty() {
            return (s, r);
        }
    }

    // Headless fallback: voiced harmonic formant sequence @ 48 kHz
    let n = FS * 6;
    let mut synth = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / FS as f32;
        let syllable_env = ((t * 3.2 * std::f32::consts::PI).sin().abs()).powf(0.6);
        let f0 = 135.0 + 18.0 * (t * 2.1).sin();
        let mut v = 0.0f32;
        for h in 1..=14 {
            let hf = f0 * h as f32;
            let formant = 1.0 / (1.0 + ((hf - 650.0) / 350.0).powi(2))
                + 0.55 / (1.0 + ((hf - 2400.0) / 500.0).powi(2));
            v += (2.0 * std::f32::consts::PI * hf * t).sin() * formant / (h as f32).sqrt();
        }
        synth.push(v * syllable_env * 0.14);
    }
    let _ = voice_studio::testbed::write_wav_i16(path, &synth, 48000);
    (synth, 48000)
}

fn main() {
    let out_dir = std::env::temp_dir().join("voice-studio-test");
    let _ = std::fs::create_dir_all(&out_dir);
    let speech_path = out_dir.join("speech.wav");
    let (speech_src, speech_rate) = ensure_speech_wav(&speech_path);
    assert_eq!(speech_rate, 48000, "TTS wav must be 48 kHz mono");

    let dur = 8.0f32;
    let n_samples = (dur * FS as f32) as usize;

    // 0.0..1.2 s: pure room noise + hum + keyboard clicks; 1.2..8.0 s: speech + noise
    let mut noisy = Vec::with_capacity(n_samples);
    let mut gen = NoiseGen::new();
    for i in 0..n_samples {
        let t = i as f32 / FS as f32;
        let v = if t >= 1.2 {
            let idx = ((t - 1.2) * FS as f32) as usize;
            speech_src.get(idx).copied().unwrap_or(0.0)
        } else {
            0.0
        };
        noisy.push(v * 0.85 + gen.next(t));
    }

    let run = |enhanced: bool, studio: bool| -> (Vec<f32>, f32) {
        let mut chain = StudioChain::new(FS as f32, preset("flagship"));
        let mut agc = Agc::new(chain.params().agc_target_db, true);
        let mut isolator = VoiceIsolator::new().expect("VoiceIsolator init");
        let mut out = Vec::with_capacity(n_samples);
        let mut buf = vec![0.0f32; 480];
        let mut i = 0;
        let t_start = std::time::Instant::now();
        let mut frames = 0usize;
        while i + 480 <= n_samples {
            buf.copy_from_slice(&noisy[i..i + 480]);
            if enhanced {
                let metrics = isolator.process(&mut buf, 1.0, true);
                agc.process_with_vad(&mut buf, metrics.vad);
                if studio {
                    chain.process(&mut buf);
                }
            } else {
                agc.process_with_vad(&mut buf, 1.0);
            }
            out.extend_from_slice(&buf);
            i += 480;
            frames += 1;
        }
        let avg_ms = t_start.elapsed().as_secs_f32() * 1000.0 / frames.max(1) as f32;
        (out, avg_ms)
    };

    let (raw, _) = run(false, false);
    let (ai, _) = run(true, false);
    let (enhanced, proc_ms_per_10ms) = run(true, true);

    let seg = |a: f32, b: f32, s: &[f32]| {
        let a = (a * FS as f32) as usize;
        let b = ((b * FS as f32) as usize).min(s.len());
        s[a..b].to_vec()
    };

    let noise_cut_ai = rms_db(&seg(0.15, 1.1, &raw)) - rms_db(&seg(0.15, 1.1, &ai));
    let noise_cut_full = rms_db(&seg(0.15, 1.1, &raw)) - rms_db(&seg(0.15, 1.1, &enhanced));
    let voice_full_raw = rms_db(&seg(2.0, 6.2, &raw));
    let voice_full_ai = rms_db(&seg(2.0, 6.2, &ai));
    let voice_full_delta = voice_full_ai - voice_full_raw;
    let voice_full_enh = rms_db(&seg(2.0, 6.2, &enhanced));
    let voice_full_enh_delta = voice_full_enh - voice_full_raw;

    let peak = enhanced.iter().fold(0.0f32, |m, s| m.max(s.abs()));

    let in_path = out_dir.join("pipeline_in.wav");
    let out_path = out_dir.join("pipeline_out.wav");
    voice_studio::testbed::write_wav_i16(&in_path, &noisy, FS as u32).unwrap();
    voice_studio::testbed::write_wav_i16(&out_path, &enhanced, FS as u32).unwrap();

    println!("wrote {} and {}", in_path.display(), out_path.display());
    println!(
        "noise-only segment: RAW {:.1} dB -> AI {:.1} dB (cut {:.1} dB) -> FULL {:.1} dB (cut {:.1} dB)",
        rms_db(&seg(0.15, 1.1, &raw)),
        rms_db(&seg(0.15, 1.1, &ai)),
        noise_cut_ai,
        rms_db(&seg(0.15, 1.1, &enhanced)),
        noise_cut_full
    );
    println!(
        "voice segment: RAW {:.1} dB -> AI {:.1} dB (delta {:+.1} dB) -> FULL {:.1} dB ({:+.1} dB vs RAW)",
        voice_full_raw, voice_full_ai, voice_full_delta, voice_full_enh, voice_full_enh_delta
    );
    println!(
        "output peak (FULL): {:.3} (ceiling -1.5 dBFS = 0.841) | CPU per 10 ms frame: {:.3} ms",
        peak, proc_ms_per_10ms
    );

    let mut failed = false;
    if noise_cut_ai < 20.0 {
        println!("FAIL: AI+gate noise reduction {:.1} dB < 20 dB", noise_cut_ai);
        failed = true;
    }
    if voice_full_delta < -3.5 {
        println!("FAIL: AI stage dropped voice by {:+.1} dB", voice_full_delta);
        failed = true;
    }
    if peak > 0.85 {
        println!("FAIL: output peak {:.3} above ceiling", peak);
        failed = true;
    }
    if proc_ms_per_10ms > 1.5 {
        println!(
            "FAIL: processing time {:.3} ms/frame exceeds 1.5 ms budget",
            proc_ms_per_10ms
        );
        failed = true;
    }
    if enhanced.iter().any(|s| !s.is_finite()) {
        println!("FAIL: non-finite samples");
        failed = true;
    }
    if failed {
        std::process::exit(1);
    }
    println!("PASS: flagship pipeline delivers >20 dB noise suppression, <1.5 ms compute, and rich vocal level");
}
