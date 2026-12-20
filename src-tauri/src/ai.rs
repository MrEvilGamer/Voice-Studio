//! Hybrid real-time AI noise suppression & voice isolation engine:
//! - Vendored Xiph RNNoise neural spectral denoiser (compiled with O2/O3 by build.rs)
//! - Subsonic 45 Hz DC/rumble pre-conditioner for cleaner Bark-band features
//! - Non-speech transient de-clicker (tames keyboard/mouse clicks before FFT)
//! - Exact 480-sample (10 ms) delay compensation eliminating wet/dry comb filtering
//! - Post-neural residual noise-floor suppressor & consonant-safe VAD soft expander

use std::sync::Once;

/// RNNoise's 960-sample 50%-overlap Vorbis window introduces an exact 1-frame
/// (480 samples = 10.0 ms @ 48 kHz) algorithmic delay.
pub const RNNOISE_FRAME_SIZE: usize = 480;

#[repr(C)]
pub struct DenoiseState {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct RnnModel {
    _opaque: [u8; 0],
}

extern "C" {
    fn rnnoise_get_frame_size() -> i32;
    fn rnnoise_create(model: *mut RnnModel) -> *mut DenoiseState;
    fn rnnoise_destroy(st: *mut DenoiseState);
    /// Processes one frame in place. Returns VAD speech probability 0..1.
    fn rnnoise_process_frame(st: *mut DenoiseState, out: *mut f32, input: *const f32) -> f32;
}

/// Ensures RNNoise's global `CommonState` (FFT twiddles & DCT tables) is
/// initialized once without a data race if multiple threads construct denoisers.
fn ensure_rnnoise_tables_initialized() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        let st = rnnoise_create(std::ptr::null_mut());
        if !st.is_null() {
            let zeros = [0.0f32; RNNOISE_FRAME_SIZE];
            let mut out = [0.0f32; RNNOISE_FRAME_SIZE];
            let _ = rnnoise_process_frame(st, out.as_mut_ptr(), zeros.as_ptr());
            rnnoise_destroy(st);
        }
    });
}

pub struct Denoiser {
    st: *mut DenoiseState,
    frame_size: usize,
}

// Each DenoiseState instance is self-contained once global read-only tables are initialized.
unsafe impl Send for Denoiser {}

impl Denoiser {
    pub fn new() -> Result<Self, String> {
        ensure_rnnoise_tables_initialized();
        let st = unsafe { rnnoise_create(std::ptr::null_mut()) };
        if st.is_null() {
            return Err("RNNoise: failed to allocate denoise state".to_string());
        }
        let frame_size = unsafe { rnnoise_get_frame_size() } as usize;
        if frame_size == 0 {
            unsafe { rnnoise_destroy(st) };
            return Err("RNNoise: invalid frame size".to_string());
        }
        Ok(Self { st, frame_size })
    }

    pub fn frame_size(&self) -> usize {
        self.frame_size
    }

    /// Processes `frame` in place (len must equal frame_size).
    /// Returns the VAD speech probability (0.0..1.0).
    ///
    /// RNNoise is trained on PCM16-scale samples (±32768), so we scale up
    /// before the call and back down afterwards.
    #[must_use]
    pub fn process(&mut self, frame: &mut [f32]) -> f32 {
        debug_assert_eq!(frame.len(), self.frame_size);
        if frame.len() != self.frame_size {
            return 0.0;
        }
        const TO_PCM16: f32 = 32768.0;
        const FROM_PCM16: f32 = 1.0 / 32768.0;
        for s in frame.iter_mut() {
            *s = (*s * TO_PCM16).clamp(-65536.0, 65536.0);
        }
        let vad = unsafe { rnnoise_process_frame(self.st, frame.as_mut_ptr(), frame.as_ptr()) };
        for s in frame.iter_mut() {
            *s = if s.is_finite() { *s * FROM_PCM16 } else { 0.0 };
        }
        if vad.is_finite() {
            vad.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

impl Drop for Denoiser {
    fn drop(&mut self) {
        unsafe { rnnoise_destroy(self.st) };
    }
}

/// Telemetry returned per 10 ms frame by [`VoiceIsolator`].
#[derive(Clone, Copy, Debug)]
pub struct IsolationMetrics {
    /// Neural + consonant-onset speech probability (0.0..1.0).
    pub vad: f32,
    /// Instantaneous noise attenuation achieved on the time-aligned frame (dB).
    pub noise_removed_db: f32,
    /// Current smart-expander gate gain (0.0..1.0).
    pub gate_gain: f32,
}

/// Minimal inline 2nd-order Direct-Form II Transposed biquad for pre-conditioning.
#[derive(Clone, Copy)]
struct PreHpf {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl PreHpf {
    fn butterworth_45hz(fs: f32) -> Self {
        let w = 2.0 * std::f64::consts::PI * 45.0 / fs as f64;
        let (s, c) = (w.sin(), w.cos());
        let alpha = s / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (((1.0 + c) * 0.5) / a0) as f32,
            b1: (-(1.0 + c) / a0) as f32,
            b2: (((1.0 + c) * 0.5) / a0) as f32,
            a1: ((-2.0 * c) / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn butterworth_lowpass(fs: f32, fc: f32) -> Self {
        let w = 2.0 * std::f64::consts::PI * (fc as f64) / (fs as f64);
        let (s, c) = (w.sin(), w.cos());
        let alpha = s / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (((1.0 - c) * 0.5) / a0) as f32,
            b1: ((1.0 - c) / a0) as f32,
            b2: (((1.0 - c) * 0.5) / a0) as f32,
            a1: ((-2.0 * c) / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Multi-stage zero-extra-lookahead studio voice isolator:
/// 1. 45 Hz infrasonic & DC pre-filter
/// 2. Speech-protected transient click/clack suppressor (mechanical keyboards/mice)
/// 3. RNNoise neural spectral denoiser
/// 4. Exact 480-sample dry reference delay line (phase-coherent wet/dry blend)
/// 5. Adaptive residual noise-floor Wiener post-filter & consonant-safe VAD expander
pub struct VoiceIsolator {
    denoiser: Denoiser,
    pre_hpf: PreHpf,
    ultrasonic_lpf: PreHpf,
    delay_line: Vec<f32>,
    // De-clicker state
    prev_in: f32,
    bg_slew: f32,
    last_vad: f32,
    // Post-RNNoise residual noise-floor estimator, active-speech de-hisser & smart expander
    residual_floor_sq: f32,
    hf_static_floor_sq: f32,
    dehiss_lp_state: f32,
    dehiss_gain_smooth: f32,
    hf_prev: f32,
    hold_samples: usize,
    gate_gain: f32,
    post_gain_smooth: f32,
}

impl VoiceIsolator {
    pub fn new() -> Result<Self, String> {
        let denoiser = Denoiser::new()?;
        let n = denoiser.frame_size();
        Ok(Self {
            denoiser,
            pre_hpf: PreHpf::butterworth_45hz(48000.0),
            ultrasonic_lpf: PreHpf::butterworth_lowpass(48000.0, 16500.0),
            delay_line: vec![0.0; n],
            prev_in: 0.0,
            bg_slew: 0.002,
            last_vad: 0.0,
            residual_floor_sq: 1e-7,
            hf_static_floor_sq: 1e-8,
            dehiss_lp_state: 0.0,
            dehiss_gain_smooth: 1.0,
            hf_prev: 0.0,
            hold_samples: 0,
            gate_gain: 1.0,
            post_gain_smooth: 1.0,
        })
    }

    pub fn frame_size(&self) -> usize {
        self.denoiser.frame_size()
    }

    /// Processes a 10 ms (480-sample) frame in place.
    /// - `strength`: `0.0..=1.0` wet/dry & suppression intensity
    /// - `smart_gate`: enables adaptive keyboard de-clicking + inter-word VAD downward expander
    pub fn process(
        &mut self,
        frame: &mut [f32],
        strength: f32,
        smart_gate: bool,
    ) -> IsolationMetrics {
        let n = self.denoiser.frame_size();
        if frame.len() != n {
            return IsolationMetrics {
                vad: 0.0,
                noise_removed_db: 0.0,
                gate_gain: 1.0,
            };
        }
        let strength = strength.clamp(0.0, 1.0);

        // 1. Subsonic DC/rumble removal + non-speech impulse click tamer.
        // Only tame extreme slew impulses when recent speech probability is low,
        // keeping active speech plosives and fricatives 100% crisp.
        let declick_active = smart_gate && strength > 0.05 && self.last_vad < 0.38;
        for s in frame.iter_mut() {
            let clean = if s.is_finite() {
                self.pre_hpf.process(*s)
            } else {
                0.0
            };
            let slew = (clean - self.prev_in).abs();
            // Asymmetric background slew tracker: rises slowly on spikes, tracks floor quickly
            if slew < self.bg_slew {
                self.bg_slew += 0.05 * (slew - self.bg_slew);
            } else if self.last_vad < 0.25 {
                self.bg_slew += 0.0015 * (slew.min(0.04) - self.bg_slew);
            }
            self.bg_slew = self.bg_slew.clamp(0.0004, 0.05);

            let out_s = if declick_active {
                let thresh = self.bg_slew * 6.5 + 0.0045;
                if slew > thresh {
                    let allowed = thresh + (slew - thresh) * (1.0 - 0.82 * strength);
                    self.prev_in + (clean - self.prev_in).signum() * allowed
                } else {
                    clean
                }
            } else {
                clean
            };
            self.prev_in = out_s;
            *s = out_s;
        }

        // 2. Swap through the 480-sample delay line so `aligned_dry` matches the
        // exact time slice emitted by RNNoise's overlap-add synthesis window.
        let mut aligned_dry = [0.0f32; RNNOISE_FRAME_SIZE];
        let dry_slice = &mut aligned_dry[..n];
        dry_slice.copy_from_slice(&self.delay_line);
        self.delay_line.copy_from_slice(frame);

        // 3. Neural spectral noise suppression (RNNoise).
        let raw_vad = self.denoiser.process(frame);

        // 4. Consonant-safe speech detector + residual & high-band static floor trackers.
        let split_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 4600.0 / 48000.0).exp();
        let mut frame_sq = 0.0f32;
        let mut hf_sq = 0.0f32;
        let mut probe_lp = self.dehiss_lp_state;
        let mut band_hi_sq = 0.0f32;
        for &s in frame.iter() {
            frame_sq += s * s;
            let d = s - self.hf_prev;
            self.hf_prev = s;
            hf_sq += d * d;
            probe_lp += split_alpha * (s - probe_lp);
            let hi = s - probe_lp;
            band_hi_sq += hi * hi;
        }
        frame_sq /= n as f32;
        hf_sq /= n as f32;
        band_hi_sq /= n as f32;

        // Update post-RNNoise broadband & >4.6 kHz static hiss floors during non-speech.
        if raw_vad < 0.18 {
            let alpha = if frame_sq < self.residual_floor_sq {
                0.15
            } else {
                0.02
            };
            self.residual_floor_sq += alpha * (frame_sq - self.residual_floor_sq);
            self.residual_floor_sq = self.residual_floor_sq.clamp(1e-10, 1e-2);

            let alpha_hf = if band_hi_sq < self.hf_static_floor_sq {
                0.18
            } else {
                0.03
            };
            self.hf_static_floor_sq += alpha_hf * (band_hi_sq - self.hf_static_floor_sq);
            self.hf_static_floor_sq = self.hf_static_floor_sq.clamp(1e-11, 5e-3);
        }

        let snr_post = frame_sq / (self.residual_floor_sq + 1e-10);
        let hf_snr = band_hi_sq / (self.hf_static_floor_sq + 1e-11);
        let hf_speech_boost = if hf_sq > self.residual_floor_sq * 5.0 && snr_post > 6.0 {
            ((snr_post - 6.0) / 18.0).clamp(0.0, 0.55)
        } else {
            0.0
        };
        let speech_prob = raw_vad.max(hf_speech_boost).clamp(0.0, 1.0);
        self.last_vad = 0.65 * raw_vad + 0.35 * self.last_vad;

        // 5A. Broadband post-neural Wiener residual polish
        let over_sub = 0.95 * strength;
        let wiener_target = if speech_prob > 0.72 {
            1.0
        } else {
            let w = (snr_post / (snr_post + over_sub * 2.6)).sqrt();
            let min_wiener = 1.0 - 0.75 * strength;
            (w + speech_prob * (1.0 - w)).clamp(min_wiener, 1.0)
        };

        // 5B. Continuous Active-Speech High-Band (>4.6 kHz) De-Static Filter:
        // Strips USB mic preamp white-noise static riding *underneath* voiced vowels
        // (preventing Air / High-Boost EQ from amplifying static while speaking!),
        // while opening instantly to 1.0 on genuine sibilants ('s', 'sh', 't', 'k').
        let dehiss_target = if strength <= 0.05 {
            1.0
        } else {
            let w_hi = (hf_snr / (hf_snr + 5.5 * strength)).sqrt();
            let floor_hi = (1.0 - 0.88 * strength).max(0.08);
            w_hi.clamp(floor_hi, 1.0)
        };
        let dehiss_c = if dehiss_target > self.dehiss_gain_smooth {
            1.0 - (-1.0f32 / (0.0006 * 48000.0)).exp() // 0.6 ms instant sibilant open
        } else {
            1.0 - (-1.0f32 / (0.008 * 48000.0)).exp() // 8 ms smooth static clamp
        };

        // 6. Smart VAD soft-knee downward expander (zero-chatter hold + smooth release).
        let hold_reset = 7200usize; // 150 ms @ 48 kHz keeps natural syllable pauses untouched
        let min_gate = if smart_gate {
            // Up to -34 dB additional inter-word silence floor at 100% strength
            10.0f32.powf((-34.0 * strength) / 20.0)
        } else {
            1.0
        };
        let attack_c = 1.0 - (-1.0f32 / (0.0012 * 48000.0)).exp();
        let release_c = 1.0 - (-1.0f32 / (0.085 * 48000.0)).exp();
        let wiener_c = 1.0 - (-1.0f32 / (0.006 * 48000.0)).exp();

        let speech_open = speech_prob >= 0.34;
        if speech_open {
            self.hold_samples = hold_reset;
        }

        let mut dry_energy = 0.0f32;
        let mut out_energy = 0.0f32;

        for i in 0..n {
            let target_gate = if speech_open || self.hold_samples > 0 {
                if !speech_open && self.hold_samples > 0 {
                    self.hold_samples -= 1;
                }
                1.0
            } else {
                let t = ((speech_prob - 0.08) / 0.26).clamp(0.0, 1.0);
                min_gate + (1.0 - min_gate) * (t * t)
            };

            let gc = if target_gate > self.gate_gain {
                attack_c
            } else {
                release_c
            };
            self.gate_gain += gc * (target_gate - self.gate_gain);
            self.post_gain_smooth += wiener_c * (wiener_target - self.post_gain_smooth);
            self.dehiss_gain_smooth += dehiss_c * (dehiss_target - self.dehiss_gain_smooth);

            // Exact phase-coherent split: low + high == raw_wet, with high-band de-static + 16.5 kHz ultrasonic ADC filter
            let s_clean = if strength > 0.15 {
                let lp = self.ultrasonic_lpf.process(frame[i]);
                frame[i] + (lp - frame[i]) * strength
            } else {
                frame[i]
            };
            self.dehiss_lp_state += split_alpha * (s_clean - self.dehiss_lp_state);
            let low = self.dehiss_lp_state;
            let high = (s_clean - low) * self.dehiss_gain_smooth;
            let de_static = low + high;

            let wet = de_static * self.post_gain_smooth * self.gate_gain;
            let d = dry_slice[i];
            let y = d + (wet - d) * strength;
            frame[i] = y;

            dry_energy += d * d;
            out_energy += y * y;
        }

        let dry_rms = (dry_energy / n as f32).sqrt();
        let out_rms = (out_energy / n as f32).sqrt();
        let noise_removed_db = if dry_rms > 3e-5 && out_rms > 1e-9 {
            (20.0 * (dry_rms / out_rms).log10()).clamp(0.0, 48.0)
        } else if dry_rms > 3e-5 && out_rms <= 1e-9 {
            48.0
        } else {
            0.0
        };

        IsolationMetrics {
            vad: speech_prob,
            noise_removed_db,
            gate_gain: self.gate_gain,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_stationary_noise() {
        let mut d = Denoiser::new().unwrap();
        let fs = 48000.0f32;
        let n = d.frame_size();
        assert_eq!(
            n, 480,
            "RNNoise must be built for 48 kHz / 480-sample frames"
        );

        let mut input_noise_db = 0.0f32;
        let mut output_noise_db = 0.0f32;
        let mut state = 0f32;
        let frames = 200; // 2 s
        for f in 0..frames {
            let mut buf = vec![0f32; n];
            for i in 0..n {
                let t = (f * n + i) as f32 / fs;
                state = (state * 16807.0 + 0.317).sin() * 43758.5453;
                let noise = state.fract() * 2.0 - 1.0;
                let voice = if t < 0.5 {
                    (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.2
                } else {
                    0.0
                };
                buf[i] = voice + noise * 0.05;
            }
            let in_rms = (buf.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt();
            let _ = d.process(&mut buf);
            let out_rms = (buf.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt();
            if f >= 60 {
                input_noise_db += in_rms * in_rms;
                output_noise_db += out_rms * out_rms;
            }
        }
        let red_db = 10.0 * (input_noise_db / output_noise_db.max(1e-20)).log10();
        assert!(
            red_db > 8.0,
            "expected >8 dB noise reduction in noise-only segment, got {:.1} dB",
            red_db
        );
    }

    #[test]
    fn voice_isolator_achieves_deep_suppression_and_zero_comb_filtering() {
        let mut iso = VoiceIsolator::new().unwrap();
        let fs = 48000.0f32;
        let n = iso.frame_size();

        // 1. Verify phase-coherent 50% wet/dry blend at 150 Hz and 250 Hz!
        // Without 480-sample delay compensation, 10 ms delay = half-wavelength at
        // 150 Hz & 250 Hz, causing destructive comb-filter cancellation!
        for &hz in &[150.0f32, 250.0f32, 1000.0f32] {
            let mut iso_tone = VoiceIsolator::new().unwrap();
            let mut in_e = 0.0f32;
            let mut out_e = 0.0f32;
            for f in 0..80 {
                let mut buf = vec![0.0f32; n];
                for i in 0..n {
                    let t = (f * n + i) as f32 / fs;
                    buf[i] = 0.2 * (2.0 * std::f32::consts::PI * hz * t).sin();
                }
                if f >= 30 {
                    in_e += buf.iter().map(|v| v * v).sum::<f32>();
                }
                let _ = iso_tone.process(&mut buf, 0.5, false);
                if f >= 30 {
                    out_e += buf.iter().map(|v| v * v).sum::<f32>();
                }
            }
            let delta_db = 10.0 * (out_e / in_e).log10();
            assert!(
                delta_db > -2.0,
                "comb filtering detected at {hz} Hz during 50% blend: {delta_db:.2} dB"
            );
        }

        // 2. Verify deep (>24 dB) noise suppression with smart gate + de-clicker active
        let mut state = 1.234f32;
        let mut in_noise_e = 0.0f32;
        let mut out_noise_e = 0.0f32;
        for f in 0..200 {
            let mut buf = vec![0.0f32; n];
            for i in 0..n {
                let t = (f * n + i) as f32 / fs;
                state = (state * 16807.0 + 0.317).sin() * 43758.5453;
                let noise = (state.fract() * 2.0 - 1.0) * 0.04;
                // Inject periodic keyboard click impulses during silence
                let click = if f >= 80 && f % 25 == 0 && i == 100 {
                    0.35
                } else {
                    0.0
                };
                let voice = if t < 0.5 {
                    0.22 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                        + 0.10 * (2.0 * std::f32::consts::PI * 660.0 * t).sin()
                } else {
                    0.0
                };
                buf[i] = voice + noise + click;
            }
            let raw_e: f32 = buf.iter().map(|s| s * s).sum();
            let _ = iso.process(&mut buf, 1.0, true);
            let clean_e: f32 = buf.iter().map(|s| s * s).sum();
            if f >= 80 {
                in_noise_e += raw_e;
                out_noise_e += clean_e;
            }
        }
        let suppression_db = 10.0 * (in_noise_e / out_noise_e.max(1e-20)).log10();
        assert!(
            suppression_db > 24.0,
            "expected >24 dB hybrid noise + click suppression, got {suppression_db:.1} dB"
        );
    }
}
