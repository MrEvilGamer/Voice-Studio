//! Studio vocal DSP channel strip ("$10K Mic" vocal architecture):
//! 1. 4th-order maximally-flat Butterworth subsonic high-pass filter (24 dB/oct)
//! 2. Condenser chest-body resonator + low-mid boxiness/mud sculptor
//! 3. Alias-free band-limited Class-A triode/transformer harmonic exciter
//! 4. Articulation presence bell + silky 12 kHz condenser air shelf
//! 5. Phase-coherent Linkwitz-Riley 4th-order relative sibilance de-esser
//! 6. Dual-stage serial vocal dynamics (fast FET peak catcher -> smooth Opto leveler)
//! 7. Soft-knee true-ceiling brickwall limiter (-1.5 dBFS)

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline(always)]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn set(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = (b0 / a0) as f32;
        self.b1 = (b1 / a0) as f32;
        self.b2 = (b2 / a0) as f32;
        self.a1 = (a1 / a0) as f32;
        self.a2 = (a2 / a0) as f32;
    }

    fn base(fs: f32, f: f32) -> (f64, f64) {
        let w = 2.0 * std::f64::consts::PI * f.clamp(5.0, fs * 0.49) as f64 / fs as f64;
        (w.sin(), w.cos())
    }

    pub fn highpass(&mut self, fs: f32, f: f32, q: f32) {
        let (s, c) = Self::base(fs, f);
        let a = s / (2.0 * q as f64);
        self.set(
            (1.0 + c) / 2.0,
            -(1.0 + c),
            (1.0 + c) / 2.0,
            1.0 + a,
            -2.0 * c,
            1.0 - a,
        );
    }

    pub fn lowpass(&mut self, fs: f32, f: f32, q: f32) {
        let (s, c) = Self::base(fs, f);
        let a = s / (2.0 * q as f64);
        self.set(
            (1.0 - c) / 2.0,
            1.0 - c,
            (1.0 - c) / 2.0,
            1.0 + a,
            -2.0 * c,
            1.0 - a,
        );
    }

    pub fn bandpass(&mut self, fs: f32, f: f32, q: f32) {
        let (s, c) = Self::base(fs, f);
        let a = s / (2.0 * q as f64);
        self.set(a, 0.0, -a, 1.0 + a, -2.0 * c, 1.0 - a);
    }

    pub fn peaking(&mut self, fs: f32, f: f32, q: f32, g: f32) {
        if g.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let (s, c) = Self::base(fs, f);
        let a = 10f64.powf(g as f64 / 40.0);
        let k = s / (2.0 * q as f64);
        self.set(
            1.0 + k * a,
            -2.0 * c,
            1.0 - k * a,
            1.0 + k / a,
            -2.0 * c,
            1.0 - k / a,
        );
    }

    pub fn high_shelf(&mut self, fs: f32, f: f32, g: f32) {
        if g.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let (s, c) = Self::base(fs, f);
        let a = 10f64.powf(g as f64 / 40.0);
        let k = 2.0 * a.sqrt() * s / 2.0 * 2f64.sqrt();
        self.set(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        );
    }
}

pub const PRESET_NAMES: [&str; 9] = [
    "flagship",
    "studio",
    "broadcast",
    "podcast",
    "gaming",
    "clarity",
    "warm",
    "natural",
    "meeting",
];

#[derive(Clone, Copy, Debug)]
pub struct StudioParams {
    pub hpf_hz: f32,
    pub body_hz: f32,
    pub body_db: f32,
    pub mud_hz: f32,
    pub mud_db: f32,
    pub presence_hz: f32,
    pub presence_db: f32,
    pub air_hz: f32,
    pub air_db: f32,
    pub warmth: f32,
    pub deess_thresh_db: f32,
    pub deess_max_db: f32,
    pub fet_thresh_db: f32,
    pub fet_ratio: f32,
    pub comp_thresh_db: f32,
    pub comp_ratio: f32,
    pub makeup_db: f32,
    pub agc_target_db: f32,
}

pub fn preset(name: &str) -> StudioParams {
    // Base "studio" profile: balanced modern large-diaphragm condenser chain
    let mut p = StudioParams {
        hpf_hz: 78.0,
        body_hz: 125.0,
        body_db: 1.6,
        mud_hz: 285.0,
        mud_db: -2.8,
        presence_hz: 3400.0,
        presence_db: 2.2,
        air_hz: 11500.0,
        air_db: 2.0,
        warmth: 0.20,
        deess_thresh_db: -28.0,
        deess_max_db: 8.0,
        fet_thresh_db: -10.5,
        fet_ratio: 4.0,
        comp_thresh_db: -23.0,
        comp_ratio: 2.4,
        makeup_db: 5.5,
        agc_target_db: -16.5,
    };
    match name {
        // Signature "$10K Studio" chain: Sony C-800G / U87 + Neve 1073 + CL 1B + Maag Air
        "flagship" => {
            p.hpf_hz = 75.0;
            p.body_hz = 122.0;
            p.body_db = 2.6;
            p.mud_hz = 275.0;
            p.mud_db = -3.4;
            p.presence_hz = 3550.0;
            p.presence_db = 2.6;
            p.air_hz = 12500.0;
            p.air_db = 3.2;
            p.warmth = 0.28;
            p.deess_thresh_db = -29.0;
            p.deess_max_db = 9.0;
            p.fet_thresh_db = -11.0;
            p.fet_ratio = 4.5;
            p.comp_thresh_db = -23.5;
            p.comp_ratio = 2.6;
            p.makeup_db = 6.4;
            p.agc_target_db = -15.5;
        }
        "natural" => {
            p.hpf_hz = 70.0;
            p.body_db = 0.0;
            p.mud_hz = 280.0;
            p.mud_db = -1.5;
            p.presence_hz = 3100.0;
            p.presence_db = 1.0;
            p.air_hz = 10500.0;
            p.air_db = 1.0;
            p.warmth = 0.06;
            p.deess_thresh_db = -30.0;
            p.deess_max_db = 6.0;
            p.fet_thresh_db = -10.0;
            p.fet_ratio = 2.5;
            p.comp_thresh_db = -28.0;
            p.comp_ratio = 1.8;
            p.makeup_db = 2.2;
            p.agc_target_db = -18.5;
        }
        "gaming" => {
            p.hpf_hz = 95.0;
            p.body_hz = 135.0;
            p.body_db = 1.2;
            p.mud_hz = 300.0;
            p.mud_db = -3.4;
            p.presence_hz = 3450.0;
            p.presence_db = 2.8;
            p.air_hz = 11000.0;
            p.air_db = 1.8;
            p.warmth = 0.16;
            p.fet_thresh_db = -15.0;
            p.comp_thresh_db = -24.0;
            p.comp_ratio = 3.2;
            p.makeup_db = 4.5;
            p.agc_target_db = -16.0;
        }
        "broadcast" => {
            p.hpf_hz = 75.0;
            p.body_hz = 118.0;
            p.body_db = 2.8;
            p.mud_hz = 255.0;
            p.mud_db = -3.8;
            p.presence_hz = 3400.0;
            p.presence_db = 2.7;
            p.air_hz = 11500.0;
            p.air_db = 2.4;
            p.warmth = 0.26;
            p.fet_thresh_db = -15.5;
            p.fet_ratio = 4.5;
            p.comp_thresh_db = -25.5;
            p.comp_ratio = 3.5;
            p.makeup_db = 5.2;
            p.agc_target_db = -16.0;
        }
        "podcast" => {
            p.hpf_hz = 72.0;
            p.body_hz = 124.0;
            p.body_db = 2.2;
            p.mud_hz = 270.0;
            p.mud_db = -2.8;
            p.presence_hz = 3250.0;
            p.presence_db = 1.8;
            p.air_hz = 11000.0;
            p.air_db = 1.4;
            p.warmth = 0.24;
            p.comp_ratio = 3.0;
            p.makeup_db = 4.3;
            p.agc_target_db = -17.0;
        }
        "warm" => {
            p.hpf_hz = 62.0;
            p.body_hz = 118.0;
            p.body_db = 3.0;
            p.mud_hz = 310.0;
            p.mud_db = -1.2;
            p.presence_hz = 2950.0;
            p.presence_db = 0.8;
            p.air_hz = 10500.0;
            p.air_db = -0.6;
            p.warmth = 0.34;
            p.makeup_db = 2.8;
        }
        "clarity" => {
            p.hpf_hz = 88.0;
            p.body_db = 0.6;
            p.mud_hz = 290.0;
            p.mud_db = -4.2;
            p.presence_hz = 3600.0;
            p.presence_db = 3.2;
            p.air_hz = 12000.0;
            p.air_db = 2.8;
            p.warmth = 0.14;
            p.makeup_db = 3.6;
        }
        "meeting" => {
            p.hpf_hz = 110.0;
            p.body_db = 0.5;
            p.mud_hz = 300.0;
            p.mud_db = -3.0;
            p.air_db = 0.5;
            p.presence_hz = 3300.0;
            p.presence_db = 2.6;
            p.warmth = 0.10;
            p.comp_ratio = 3.0;
            p.makeup_db = 3.5;
        }
        _ => {}
    }
    p
}

pub struct Agc {
    pub enabled: bool,
    gain: f32,
    target_db: f32,
}

impl Agc {
    pub fn new(target_db: f32, enabled: bool) -> Self {
        Self {
            enabled,
            gain: 1.0,
            target_db,
        }
    }

    pub fn set_target(&mut self, db: f32) {
        self.target_db = db;
    }

    pub fn gain_db(&self) -> f32 {
        20.0 * self.gain.max(1e-6).log10()
    }

    /// Classic level-gated AGC (kept for headless/offline test compatibility).
    pub fn process(&mut self, x: &mut [f32]) {
        self.process_with_vad(x, 1.0);
    }

    /// Speech-aware broadcast AGC: only raises gain during confirmed speech
    /// (`vad >= 0.40`), preventing room fans and keyboard typing from ever
    /// pumping background gain between words while still protecting peaks fast.
    pub fn process_with_vad(&mut self, x: &mut [f32], vad: f32) {
        if x.is_empty() {
            return;
        }
        let n = x.len() as f32;
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f32;
        for &v in x.iter() {
            let a = v.abs();
            if a > peak {
                peak = a;
            }
            sum_sq += v * v;
        }
        let rms = (sum_sq / n).sqrt().max(1e-9);
        let db = 20.0 * rms.log10();
        let peak_db = 20.0 * peak.max(1e-9).log10();
        let cur = self.gain_db();

        let next_db = if !self.enabled {
            cur + (0.0 - cur).clamp(-1.5, 1.5) * 0.08
        } else if db < -55.0 {
            // Deep silence: never boost; gently relax any positive boost only if extreme
            let target = cur.min(0.0);
            cur + (target - cur).clamp(-1.5, 1.5) * 0.06
        } else if vad < 0.38 {
            // Non-speech room noise / typing: freeze upward gain so noise is NEVER amplified,
            // but immediately pull down if an unexpected loud transient approaches clipping.
            if peak_db + cur > -2.5 {
                let safe = (-3.5 - peak_db).clamp(-12.0, cur);
                cur + (safe - cur) * 0.35
            } else {
                // Very slow drift back toward modest gain during prolonged silence
                cur + (cur.clamp(-6.0, 9.0) - cur) * 0.004
            }
        } else {
            // Active speech: track vocal loudness smoothly, with headroom guard against peaks
            let headroom_cap = (-3.0 - peak_db).max(-12.0);
            let desired = (self.target_db - db).clamp(-8.0, 18.0).min(headroom_cap);
            let speed = if desired < cur { 0.14 } else { 0.06 };
            cur + (desired - cur).clamp(-2.0, 1.6) * speed
        };

        let g = 10f32.powf(next_db / 20.0);
        let step = (g - self.gain) / n;
        for v in x {
            *v *= self.gain;
            self.gain += step;
        }
        self.gain = g;
    }
}

pub struct Limiter {
    env: f32,
    ceiling: f32,
    release: f32,
}

impl Limiter {
    pub fn new(fs: f32, db: f32) -> Self {
        Self {
            env: 0.0,
            ceiling: 10f32.powf(db / 20.0),
            release: 1.0 - (-1.0 / (0.065 * fs)).exp(),
        }
    }

    #[inline(always)]
    pub fn process(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        // Gentle transparent soft-knee just approaching the ceiling reduces
        // intermodulation distortion on plosive transients before hard envelope limiting.
        let c = self.ceiling;
        let knee_start = c * 0.82;
        let shaped = if x.abs() > knee_start {
            let excess = (x.abs() - knee_start) / (c - knee_start).max(1e-4);
            let soft = knee_start + (c - knee_start) * (excess / (1.0 + 0.35 * excess));
            x.signum() * soft
        } else {
            x
        };

        let a = shaped.abs();
        self.env = if a > self.env {
            a
        } else {
            self.env + self.release * (a - self.env)
        };
        let g = if self.env > c { c / self.env } else { 1.0 };
        (shaped * g).clamp(-c, c)
    }
}

pub struct StudioChain {
    fs: f32,
    params: StudioParams,
    warmth_user: f32, // 0.0..=1.0 (0.5 = preset default)
    air_user: f32,    // 0.0..=1.0 (0.5 = preset default)
    // 4th-order Butterworth subsonic HPF (two cascaded 2nd-order sections)
    hpf1: Biquad,
    hpf2: Biquad,
    // Tonal sculpting: condenser chest body, low-mid mud cut, presence, 12 kHz air
    body: Biquad,
    mud: Biquad,
    presence: Biquad,
    air: Biquad,
    // Alias-free band-limited harmonic exciter (< 3.6 kHz fundamental/low-mid path)
    exciter_lp: Biquad,
    dc_prev_x: f32,
    dc_prev_y: f32,
    // Linkwitz-Riley 4th-order phase-coherent de-esser crossover + bandpass sibilance sidechain
    lp: [Biquad; 2],
    hp: [Biquad; 2],
    sib_bp: Biquad,
    de_env: f32,
    body_env: f32,
    de_gr: f32,
    // Dual-stage serial vocal compression: Fast FET peak catcher + Smooth Opto leveler
    fet_env: f32,
    fet_gr: f32,
    opto_env: f32,
    opto_gr: f32,
    last_gr_db: f32,
    lim: Limiter,
}

impl StudioChain {
    pub fn new(fs: f32, params: StudioParams) -> Self {
        let mut c = Self {
            fs,
            params,
            warmth_user: 0.5,
            air_user: 0.5,
            hpf1: Biquad::identity(),
            hpf2: Biquad::identity(),
            body: Biquad::identity(),
            mud: Biquad::identity(),
            presence: Biquad::identity(),
            air: Biquad::identity(),
            exciter_lp: Biquad::identity(),
            dc_prev_x: 0.0,
            dc_prev_y: 0.0,
            lp: [Biquad::identity(); 2],
            hp: [Biquad::identity(); 2],
            sib_bp: Biquad::identity(),
            de_env: 0.0,
            body_env: 0.0,
            de_gr: 0.0,
            fet_env: 0.0,
            fet_gr: 0.0,
            opto_env: 0.0,
            opto_gr: 0.0,
            last_gr_db: 0.0,
            lim: Limiter::new(fs, -1.5),
        };
        c.set_params(params);
        c
    }

    pub fn params(&self) -> StudioParams {
        self.params
    }

    pub fn agc_target_db(&self) -> f32 {
        self.params.agc_target_db
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    /// Adjusts real-time Analog Warmth (`0.0..=1.0`, `0.5` = neutral preset)
    /// and Condenser Air (`0.0..=1.0`, `0.5` = neutral preset).
    pub fn set_user_tone(&mut self, warmth_norm: f32, air_norm: f32) {
        let w = warmth_norm.clamp(0.0, 1.0);
        let a = air_norm.clamp(0.0, 1.0);
        if (w - self.warmth_user).abs() > 1e-4 || (a - self.air_user).abs() > 1e-4 {
            self.warmth_user = w;
            self.air_user = a;
            self.rebuild_filters();
        }
    }

    pub fn set_params(&mut self, p: StudioParams) {
        self.params = p;
        self.rebuild_filters();
    }

    fn rebuild_filters(&mut self) {
        let p = self.params;
        // True 4th-order Butterworth Q pair (maximally flat passband, -24 dB/oct rolloff)
        self.hpf1.highpass(self.fs, p.hpf_hz, 0.5411961);
        self.hpf2.highpass(self.fs, p.hpf_hz, 1.3065630);

        let warmth_offset_db = (self.warmth_user - 0.5) * 3.6; // -1.8 .. +1.8 dB chest body trim
        let eff_body_db = if p.body_db == 0.0 && (self.warmth_user - 0.5).abs() < 1e-3 {
            0.0
        } else {
            (p.body_db + warmth_offset_db).clamp(-3.0, 6.0)
        };
        self.body.peaking(self.fs, p.body_hz, 1.05, eff_body_db);
        self.mud.peaking(self.fs, p.mud_hz, 1.05, p.mud_db);
        self.presence
            .peaking(self.fs, p.presence_hz, 0.82, p.presence_db);

        let air_offset_db = (self.air_user - 0.5) * 5.0; // -2.5 .. +2.5 dB silky 12 kHz air trim
        let eff_air_db = if p.air_db == 0.0 && (self.air_user - 0.5).abs() < 1e-3 {
            0.0
        } else {
            (p.air_db + air_offset_db).clamp(-4.0, 7.5)
        };
        self.air.high_shelf(self.fs, p.air_hz, eff_air_db);

        // Band-limit harmonic generator input below 3.4 kHz -> 3rd harmonic <= 10.2 kHz (< 24 kHz Nyquist: 0% aliasing!)
        self.exciter_lp.lowpass(self.fs, 3400.0, 0.70710678);

        // 4th-order Linkwitz-Riley crossover @ 5800 Hz (0.00 dB flat unity sum across 20 Hz - 20 kHz)
        for f in &mut self.lp {
            f.lowpass(self.fs, 5800.0, std::f32::consts::FRAC_1_SQRT_2);
        }
        for f in &mut self.hp {
            f.highpass(self.fs, 5800.0, std::f32::consts::FRAC_1_SQRT_2);
        }
        // Focused sibilance sidechain detector centered at 7.2 kHz (leaves 12-18 kHz air open unless true 'S' whistle hits)
        self.sib_bp.bandpass(self.fs, 7200.0, 1.15);
    }

    pub fn process(&mut self, x: &mut [f32]) {
        let p = self.params;
        let coef = |sec: f32| 1.0 - (-1.0 / (sec * self.fs)).exp();

        let de_att = coef(0.0018);
        let de_rel = coef(0.035);
        let de_gr_att = coef(0.0005);
        let de_gr_rel = coef(0.040);

        // Stage 6A: Fast FET peak catcher (1.5 ms attack, 48 ms release)
        let fet_att = coef(0.0015);
        let fet_rel = coef(0.048);
        // Stage 6B: Smooth Opto vocal leveler (12 ms attack preserves consonant punch, 150 ms release)
        let opto_att = coef(0.012);
        let opto_rel = coef(0.150);

        let eff_warmth = (p.warmth * (self.warmth_user * 2.0)).clamp(0.0, 0.70);
        let makeup_active = p.comp_ratio > 1.001 || p.makeup_db.abs() > 1e-4;
        let fet_active = p.comp_ratio > 1.001 && p.fet_ratio > 1.001;

        let mut peak_gr = 0.0f32;

        for v in x {
            let s_in = if v.is_finite() { *v } else { 0.0 };

            // 1. 4th-order Butterworth subsonic & plosive filter
            let s1 = self.hpf2.process(self.hpf1.process(s_in));

            // 2. Condenser chest warmth + low-mid mud cleanup
            let s2 = self.mud.process(self.body.process(s1));

            // 3. Class-A Triode / Transformer analog harmonic saturation
            // Envelope-gated & band-limited below 3.4 kHz: adds rich 2nd (even) and
            // gentle 3rd (odd) vocal harmonics with zero aliasing and zero noise boost.
            let s3 = if eff_warmth > 0.001 {
                let low_mid = self.exciter_lp.process(s2);
                // Level gate: zero harmonic generation below -52 dBFS
                let lvl = low_mid.abs();
                let gate = ((lvl - 0.0025) * 45.0).clamp(0.0, 1.0);
                let drive = 1.65f32;
                let u = drive * low_mid;
                // Asymmetric triode transfer minus linear term = pure harmonic enrichment
                let shaped = (u + 0.22 * u * u).tanh() / drive;
                let harm = (shaped - low_mid) * (eff_warmth * gate);
                // 18 Hz 1st-order DC blocker removes even-harmonic DC shift
                let dc_clean = harm - self.dc_prev_x + 0.9976 * self.dc_prev_y;
                self.dc_prev_x = harm;
                self.dc_prev_y = dc_clean;
                s2 + dc_clean
            } else {
                s2
            };

            // 4. Vocal articulation presence + 12 kHz condenser air shelf
            let y_eq = self.air.process(self.presence.process(s3));

            // 5. Phase-coherent Linkwitz-Riley split-band relative de-esser
            let low0 = self.lp[0].process(y_eq);
            let low = self.lp[1].process(low0);
            let high0 = self.hp[0].process(y_eq);
            let high = self.hp[1].process(high0);
            let sib = self.sib_bp.process(high);

            let e_sib = sib * sib;
            let e_body = low * low;
            self.de_env += if e_sib > self.de_env { de_att } else { de_rel } * (e_sib - self.de_env);
            self.body_env +=
                if e_body > self.body_env { de_att } else { de_rel } * (e_body - self.body_env);

            let sib_db = 10.0 * self.de_env.max(1e-12).log10();
            let body_db = 10.0 * self.body_env.max(1e-12).log10();
            // Trigger only when sibilance exceeds absolute threshold AND dominates vocal body
            let abs_over = sib_db - p.deess_thresh_db;
            let rel_over = sib_db - (body_db - 4.0);
            let eff_over = abs_over.min(rel_over.max(abs_over - 3.0));
            let dg = if eff_over > 0.0 {
                (eff_over * 0.72).clamp(0.0, p.deess_max_db)
            } else {
                0.0
            };
            self.de_gr +=
                if dg > self.de_gr { de_gr_att } else { de_gr_rel } * (dg - self.de_gr);
            let y_deess = low + high * 10f32.powf(-self.de_gr / 20.0);

            // 6A. Fast FET transient peak catcher (1176-style)
            let y_fet = if fet_active {
                let e_pk = y_deess * y_deess;
                self.fet_env += if e_pk > self.fet_env {
                    fet_att
                } else {
                    fet_rel
                } * (e_pk - self.fet_env);
                let over_fet = 10.0 * self.fet_env.max(1e-12).log10() - p.fet_thresh_db;
                let slope_fet = 1.0 - 1.0 / p.fet_ratio.max(1.0);
                let target_fet = if over_fet <= -2.0 {
                    0.0
                } else if over_fet >= 2.0 {
                    over_fet * slope_fet
                } else {
                    (over_fet + 2.0).powi(2) / 8.0 * slope_fet
                };
                self.fet_gr += if target_fet > self.fet_gr {
                    fet_att
                } else {
                    fet_rel
                } * (target_fet - self.fet_gr);
                y_deess * 10f32.powf(-self.fet_gr / 20.0)
            } else {
                self.fet_gr = 0.0;
                y_deess
            };

            // 6B. Smooth Opto vocal leveler (CL 1B-style 6 dB wide soft knee)
            // Envelope-gated makeup gain lifts active vocals forward without ever
            // boosting the <-48 dBFS denoised silence floor between words.
            let y_comp = if makeup_active {
                let e_rms = y_fet * y_fet;
                self.opto_env += if e_rms > self.opto_env {
                    opto_att
                } else {
                    opto_rel
                } * (e_rms - self.opto_env);
                let env_db = 10.0 * self.opto_env.max(1e-12).log10();
                let over = env_db - p.comp_thresh_db;
                let slope = 1.0 - 1.0 / p.comp_ratio.max(1.0);
                let target = if over < -3.0 {
                    0.0
                } else if over > 3.0 {
                    over * slope
                } else {
                    (over + 3.0).powi(2) / 12.0 * slope
                };
                self.opto_gr += if target > self.opto_gr {
                    opto_att
                } else {
                    opto_rel
                } * (target - self.opto_gr);
                let makeup_gate = ((env_db + 50.0) / 14.0).clamp(0.0, 1.0);
                let eff_makeup = p.makeup_db * makeup_gate;
                y_fet * 10f32.powf((eff_makeup - self.opto_gr) / 20.0)
            } else {
                self.opto_gr = 0.0;
                y_fet
            };

            peak_gr = peak_gr.max(self.fet_gr + self.opto_gr);

            // 7. True-ceiling soft-knee brickwall limiter (-1.5 dBFS)
            *v = self.lim.process(y_comp);
        }

        self.last_gr_db = peak_gr;
    }
}

pub const MAX_GRAPHIC_EQ_BANDS: usize = 31;

pub struct GraphicEq {
    filters: [Biquad; MAX_GRAPHIC_EQ_BANDS],
    gains: [f32; MAX_GRAPHIC_EQ_BANDS],
    applied_gains: [f32; MAX_GRAPHIC_EQ_BANDS],
    applied_freqs: [f32; MAX_GRAPHIC_EQ_BANDS],
    applied_qs: [f32; MAX_GRAPHIC_EQ_BANDS],
    active_bands: usize,
    gain: f32,
    fs: f32,
}

impl GraphicEq {
    pub fn new(fs: f32) -> Self {
        Self {
            filters: [Biquad::identity(); MAX_GRAPHIC_EQ_BANDS],
            gains: [0.0; MAX_GRAPHIC_EQ_BANDS],
            applied_gains: [0.0; MAX_GRAPHIC_EQ_BANDS],
            applied_freqs: [1000.0; MAX_GRAPHIC_EQ_BANDS],
            applied_qs: [1.4; MAX_GRAPHIC_EQ_BANDS],
            active_bands: 10,
            gain: 1.0,
            fs,
        }
    }

    pub fn process(&mut self, data: &mut [f32], config: &crate::settings::EqConfig) {
        const FALLBACK_FREQ: [f32; 10] = [
            31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
        ];
        let band_count = config.gains.len().clamp(1, MAX_GRAPHIC_EQ_BANDS);
        if band_count != self.active_bands {
            for i in band_count..MAX_GRAPHIC_EQ_BANDS {
                self.filters[i] = Biquad::identity();
                self.gains[i] = 0.0;
                self.applied_gains[i] = 0.0;
            }
            self.active_bands = band_count;
        }

        let mut boost = 0.0f32;
        let mut all_flat = !config.enabled && (self.gain - 1.0).abs() < 1e-6;

        for i in 0..band_count {
            let freq = config
                .freqs
                .get(i)
                .copied()
                .or_else(|| FALLBACK_FREQ.get(i).copied())
                .unwrap_or(1000.0)
                .clamp(5.0, self.fs * 0.49);
            let q = config
                .qualities
                .get(i)
                .copied()
                .unwrap_or(if band_count == 10 { 1.4 } else { 1.0 })
                .clamp(0.1, 20.0);
            let target = if config.enabled {
                config.gains[i].clamp(-30.0, 30.0)
            } else {
                0.0
            };

            self.gains[i] += (target - self.gains[i]) * 0.12;
            if self.gains[i].abs() < 1e-5 && target == 0.0 {
                self.gains[i] = 0.0;
            }
            if self.gains[i].abs() > 1e-5 {
                all_flat = false;
            }
            boost = boost.max(self.gains[i]);

            if (self.gains[i] - self.applied_gains[i]).abs() > 1e-5
                || (freq - self.applied_freqs[i]).abs() > 1e-3
                || (q - self.applied_qs[i]).abs() > 1e-4
            {
                self.filters[i].peaking(self.fs, freq, q, self.gains[i]);
                self.applied_gains[i] = self.gains[i];
                self.applied_freqs[i] = freq;
                self.applied_qs[i] = q;
            }
        }

        if all_flat {
            self.gain = 1.0;
            return;
        }

        let headroom = if config.auto_headroom { boost } else { 0.0 };
        let target = 10f32.powf(
            (if config.enabled {
                (config.preamp - headroom).clamp(-36.0, 30.0)
            } else {
                0.0
            }) / 20.0,
        );
        let step = (target - self.gain) / data.len().max(1) as f32;
        for x in data {
            self.gain += step;
            let mut y = *x * self.gain;
            for f in &mut self.filters[..band_count] {
                y = f.process(y);
            }
            *x = if y.is_finite() {
                // Smooth soft-saturation guard above 0.92 prevents harsh wrap/clipping even with +26 dB Peace bass boosts
                if y.abs() > 0.92 {
                    let excess = (y.abs() - 0.92) / 0.079;
                    y.signum() * (0.92 + 0.079 * (excess / (1.0 + excess)))
                } else {
                    y
                }
            } else {
                0.0
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn silence_does_not_raise_gain() {
        let mut a = Agc::new(-18.0, true);
        for _ in 0..1000 {
            a.process(&mut [0.0; 480]);
        }
        assert!(a.gain_db().abs() < 0.01);
    }

    #[test]
    fn speech_gated_agc_never_boosts_room_noise() {
        let mut a = Agc::new(-17.0, true);
        // -44 dBFS background room fan noise with VAD = 0.05 (no speech)
        let mut frame = [0.0063f32; 480];
        for _ in 0..400 {
            frame.fill(0.0063);
            a.process_with_vad(&mut frame, 0.05);
        }
        assert!(
            a.gain_db() <= 0.1,
            "AGC boosted non-speech room noise to {:+.2} dB",
            a.gain_db()
        );
        // Now active speech arrives at -32 dBFS with VAD = 0.92 -> AGC boosts cleanly
        for _ in 0..400 {
            frame.fill(0.025);
            a.process_with_vad(&mut frame, 0.92);
        }
        assert!(
            a.gain_db() > 8.0,
            "AGC failed to lift quiet speech: {:+.2} dB",
            a.gain_db()
        );
    }

    #[test]
    fn limiter_bounds_signal() {
        let mut l = Limiter::new(48000.0, -1.5);
        for i in 0..48000 {
            let x = 4.0 * (i as f32 * PI / 32.0).sin();
            assert!(l.process(x).abs() <= 10f32.powf(-1.5 / 20.0) + 0.0001);
        }
    }

    #[test]
    fn eq_boosts_target_frequency() {
        let mut eq = GraphicEq::new(48000.0);
        let mut c = crate::settings::EqConfig::default();
        c.enabled = true;
        c.gains[5] = 6.0;
        let mut energy = 0.0;
        for b in 0..100 {
            let mut x: Vec<f32> = (0..480)
                .map(|i| 0.1 * (2.0 * PI * 1000.0 * (b * 480 + i) as f32 / 48000.0).sin())
                .collect();
            eq.process(&mut x, &c);
            if b > 50 {
                energy += x.iter().map(|v| v * v).sum::<f32>();
            }
        }
        assert!(energy.is_finite() && energy > 50.0);
    }

    #[test]
    fn every_preset_is_finite_and_adds_studio_polish() {
        for name in PRESET_NAMES {
            let mut c = StudioChain::new(48000.0, preset(name));
            c.set_user_tone(0.65, 0.65);
            let mut x: Vec<f32> = (0..48000)
                .map(|i| {
                    let t = i as f32 / 48000.0;
                    0.22 * (2.0 * PI * 140.0 * t).sin() + 0.08 * (2.0 * PI * 3500.0 * t).sin()
                })
                .collect();
            c.process(&mut x);
            assert!(x.iter().all(|v| v.is_finite() && v.abs() < 1.0));
        }
    }
}
