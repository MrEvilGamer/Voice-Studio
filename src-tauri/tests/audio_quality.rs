use voice_studio::ai::VoiceIsolator;
use voice_studio::dsp::{preset, Agc, Biquad, GraphicEq, StudioChain};
use voice_studio::settings::{quality_buffer, quality_prefill, EqConfig};

fn tone(hz: f32, amplitude: f32) -> Vec<f32> {
    (0..48000)
        .map(|i| amplitude * (2.0 * std::f32::consts::PI * hz * i as f32 / 48000.0).sin())
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn highpass_removes_rumble_without_harming_voice() {
    let mut filter = Biquad::identity();
    filter.highpass(48000.0, 80.0, 0.707);
    let low: Vec<f32> = tone(25.0, 0.5)
        .into_iter()
        .map(|v| filter.process(v))
        .collect();
    filter.reset();
    let mid: Vec<f32> = tone(1000.0, 0.5)
        .into_iter()
        .map(|v| filter.process(v))
        .collect();
    let reference = 0.5 / 2f32.sqrt();
    assert!(20.0 * (reference / rms(&low[24000..])).log10() > 15.0);
    assert!((20.0 * (rms(&mid[24000..]) / reference).log10()).abs() < 0.5);
}

#[test]
fn deesser_unity_crossover_is_flat() {
    let mut params = preset("natural");
    params.body_db = 0.0;
    params.mud_db = 0.0;
    params.presence_db = 0.0;
    params.air_db = 0.0;
    params.warmth = 0.0;
    params.deess_thresh_db = 20.0;
    params.comp_ratio = 1.0;
    params.makeup_db = 0.0;
    let mut chain = StudioChain::new(48000.0, params);
    for hz in [500.0, 2000.0, 5800.0, 6200.0, 12000.0] {
        let mut signal = tone(hz, 0.1);
        let before = rms(&signal[24000..]);
        chain.process(&mut signal);
        let delta = 20.0 * (rms(&signal[24000..]) / before).log10();
        assert!(
            delta.abs() < 0.1,
            "crossover gain at {hz} Hz was {delta} dB"
        );
    }
}

#[test]
fn flagship_10k_studio_chain_enriches_harmonics_and_controls_peaks() {
    let mut chain = StudioChain::new(48000.0, preset("flagship"));
    chain.set_user_tone(0.65, 0.65);

    // Measure 2nd-harmonic warmth generated on a clean 130 Hz vocal fundamental
    let mut signal = tone(130.0, 0.18);
    chain.process(&mut signal);
    let steady = &signal[24000..];
    assert!(steady.iter().all(|s| s.is_finite() && s.abs() <= 0.85));

    // DFT bin check at 260 Hz (2nd harmonic) vs 130 Hz fundamental
    let n = steady.len();
    let goertzel = |freq: f32| -> f32 {
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (i, &s) in steady.iter().enumerate() {
            let ang = 2.0 * std::f64::consts::PI * freq as f64 * i as f64 / 48000.0;
            re += s as f64 * ang.cos();
            im += s as f64 * ang.sin();
        }
        ((re * re + im * im).sqrt() / n as f64) as f32
    };
    let f1 = goertzel(130.0);
    let f2 = goertzel(260.0);
    let ratio_db = 20.0 * (f2 / f1.max(1e-9)).log10();
    // Subtle studio tube warmth should sit nicely between -48 dB and -18 dB relative to fundamental
    assert!(
        ratio_db > -52.0 && ratio_db < -16.0,
        "unexpected 2nd-harmonic warmth ratio: {ratio_db:.2} dB"
    );
}

#[test]
fn disabling_auto_gain_returns_to_unity() {
    let mut gain = Agc::new(-18.0, true);
    for _ in 0..1000 {
        gain.process(&mut [0.01; 480]);
    }
    assert!(gain.gain_db() > 10.0);
    gain.enabled = false;
    for _ in 0..1000 {
        gain.process(&mut [0.01; 480]);
    }
    assert!(gain.gain_db().abs() < 0.05);
}

#[test]
fn bypassed_eq_preserves_signal() {
    let mut signal = tone(1000.0, 0.1);
    let original = signal.clone();
    GraphicEq::new(48000.0).process(&mut signal, &EqConfig::default());
    assert!(signal
        .iter()
        .zip(original)
        .all(|(a, b)| (*a - b).abs() < 1e-6));
}

fn eq_response(eq: &mut GraphicEq, config: &EqConfig, hz: f32) -> f32 {
    let mut energy = 0.0;
    let mut reference = 0.0;
    for block in 0..300 {
        let mut samples: Vec<f32> = (0..480)
            .map(|i| {
                0.02 * (2.0 * std::f32::consts::PI * hz * (block * 480 + i) as f32 / 48000.0).sin()
            })
            .collect();
        if block >= 200 {
            reference += samples.iter().map(|v| v * v).sum::<f32>();
        }
        eq.process(&mut samples, config);
        if block >= 200 {
            energy += samples.iter().map(|v| v * v).sum::<f32>();
        }
    }
    10.0 * (energy / reference).log10()
}

#[test]
fn every_equalizer_band_has_measured_response() {
    for (band, hz) in [
        31., 62., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
    ]
    .into_iter()
    .enumerate()
    {
        let mut config = EqConfig::default();
        config.enabled = true;
        config.gains[band] = -12.0;
        let cut = eq_response(&mut GraphicEq::new(48000.0), &config, hz);
        config.gains[band] = 12.0;
        let boost = eq_response(&mut GraphicEq::new(48000.0), &config, hz);
        assert!((cut + 12.0).abs() < 0.2, "{hz} Hz cut: {cut}");
        assert!(
            boost.abs() < 0.2,
            "{hz} Hz headroom-adjusted boost: {boost}"
        );
    }
}

#[test]
fn equalizer_preamp_and_bypass_work_after_changes() {
    let mut eq = GraphicEq::new(48000.0);
    let mut config = EqConfig::default();
    config.enabled = true;
    config.preamp = 6.0;
    let preamp = eq_response(&mut eq, &config, 1000.0);
    assert!((preamp - 6.0).abs() < 0.05);
    config.gains[5] = -12.0;
    assert!((eq_response(&mut eq, &config, 1000.0) + 6.0).abs() < 0.1);
    config.enabled = false;
    let bypass = eq_response(&mut eq, &config, 1000.0);
    assert!(bypass.abs() < 0.05);
}

#[test]
fn latency_profiles_and_voice_isolator_meet_realtime_targets() {
    assert_eq!(quality_buffer("ultra"), 240);
    assert_eq!(quality_buffer("low"), 480);
    assert_eq!(quality_prefill(240, 48000), 240); // 5 ms prefill in Ultra-low

    let mut iso = VoiceIsolator::new().unwrap();
    let mut buf = [0.05f32; 480];
    let t0 = std::time::Instant::now();
    for _ in 0..100 {
        let _ = iso.process(&mut buf, 0.85, true);
    }
    let avg_ms = t0.elapsed().as_secs_f32() * 1000.0 / 100.0;
    assert!(
        avg_ms < 2.0,
        "VoiceIsolator took {avg_ms:.3} ms per 10 ms frame"
    );
}

#[test]
fn apo_shared_memory_ipc_roundtrips_live_params() {
    let m1 = voice_studio::apo_ipc::SharedMmap::open_or_create().expect("open mmap 1");
    let m2 = voice_studio::apo_ipc::SharedMmap::open_or_create().expect("open mmap 2");
    m1.state()
        .blend_permille
        .store(920, std::sync::atomic::Ordering::Release);
    m1.state()
        .warmth_permille
        .store(640, std::sync::atomic::Ordering::Release);
    assert_eq!(
        m2.state()
            .blend_permille
            .load(std::sync::atomic::Ordering::Acquire),
        920
    );
    assert_eq!(
        m2.state()
            .warmth_permille
            .load(std::sync::atomic::Ordering::Acquire),
        640
    );
}

#[test]
fn parses_13_band_peace_preset_accurately() {
    let sample = "\
[Frequencies]
Frequency1=10
Frequency2=21
Frequency12=16000
Frequency13=20000
[Gains]
Gain1=21.3
Gain2=26.3
Gain12=5.7
Gain13=4.7
[Qualities]
Quality1=1
Quality2=1
Quality12=0.5
Quality13=1
[General]
Preamp=0
";
    let cfg = voice_studio::apo::parse_peace_ini("Test Peace", sample).expect("parse .peace");
    assert!(cfg.enabled);
    assert!(!cfg.auto_headroom);
    assert_eq!(cfg.freqs, vec![10.0, 21.0, 16000.0, 20000.0]);
    assert_eq!(cfg.gains, vec![21.3, 26.3, 5.7, 4.7]);
    assert_eq!(cfg.qualities, vec![1.0, 1.0, 0.5, 1.0]);
}
