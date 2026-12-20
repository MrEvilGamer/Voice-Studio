# Voice Studio v0.2

Real-time, ultra-low-latency AI microphone enhancement and studio vocal channel strip for Windows. Takes any microphone — from an everyday gaming headset or laptop mic to an XLR dynamic — isolates your voice locally with a phase-aligned hybrid neural + spectral engine, sculpts it through a 7-stage **$10K Studio** vocal chain, lets you monitor yourself live, and routes the 48 kHz processed audio to a virtual microphone for Discord, FiveM, OBS, Zoom, and games.

Built with **Tauri 2 + React/TypeScript** (UI) and **Rust** (MMCSS `"Pro Audio"` real-time audio engine, WASAPI, SIMD windowed-sinc resampling, and vendored Xiph RNNoise compiled with `O2`/`O3` — 100% local, zero cloud, zero telemetry).

## Key Upgrades in v0.2

### 1. Hybrid Zero-Comb-Filter AI Voice Isolation (`src-tauri/src/ai.rs`)
- **45 Hz Infrasonic & DC Pre-Conditioner**: Strips subsonic desk bumps, plosive rumble, and DC offset before neural Bark-band extraction so low-end vibration never ducks your voice.
- **Speech-Protected Transient De-Clicker**: Suppresses sharp mechanical keyboard and mouse switch impulses between words while leaving active speech consonants (`t`, `k`, `p`, `s`) untouched.
- **RNNoise Neural Spectral Masking + High-Band Fix**: Fixes the upstream 20–24 kHz gain-interpolation buffer zeroing bug and runs with full compiler optimization (`< 0.15 ms` per 10 ms frame).
- **Exact 480-Sample (10.0 ms) Phase Alignment**: Compensates RNNoise's overlap-add synthesis window delay on the dry reference path so wet/dry blending (`0–100%`) and `RAW ↔ ENHANCED` switching have **zero comb-filtering** and accurate true-dB noise-removal metering.
- **Post-Neural Wiener Polish & Consonant-Safe Smart VAD Gate**: Tracks residual post-RNNoise hiss during non-speech and applies a fast (`1.2 ms` attack, `150 ms` hold, `95 ms` velvet release) downward expander with unvoiced-consonant onset detection (`s`, `f`, `sh`, `h`), achieving **35–48+ dB** total background suppression without clipping word starts.

### 2. "$10K Studio" 7-Stage Vocal Channel Strip (`src-tauri/src/dsp.rs`)
- **Speech-Aware Broadcast AGC**: Only raises gain during confirmed speech (`VAD ≥ 0.38`), preventing room fans and typing from ever pumping background noise between sentences while protecting sudden loud peaks immediately.
- **Stage 1 — 4th-Order Butterworth Subsonic Cut (24 dB/oct)**: Maximally-flat vocal passband with deep rumble/plosive rejection.
- **Stage 2 — Condenser Chest Resonator & Mud Sculptor**: Adds authoritative large-diaphragm chest weight (`118–135 Hz`) while scooping boxy desk/room resonance (`255–310 Hz`).
- **Stage 3 — Alias-Free Class-A Triode / Transformer Harmonic Exciter**: Envelope-gated asymmetric saturation band-limited below `3.4 kHz` (`3rd harmonic ≤ 10.2 kHz < 24 kHz Nyquist` = **0% aliasing**), generating warm 2nd (even) and dense 3rd (odd) harmonics with zero background hiss boost.
- **Stage 4 — Articulation Presence & 12.5 kHz Silky Condenser Air Shelf**: Open, effortless top-end studio sheen with live **Analog Warmth** and **Condenser Air** controls.
- **Stage 5 — Phase-Coherent Linkwitz-Riley 4th-Order Relative De-Esser**: Focused `7.2 kHz` sibilance ratio sidechain tames harsh `S / SH` whistles without lisping or dulling `12–18 kHz` air.
- **Stage 6 — Dual-Stage Serial Vocal Compression**: Fast `1176`-style FET peak catcher (`1.5 ms` attack) feeding a smooth `CL 1B`-style wide soft-knee Opto vocal leveler (`12 ms` attack, `150 ms` release).
- **Stage 7 — Soft-Knee True-Ceiling Brickwall Limiter (`-1.5 dBFS`)**: Clean polynomial knee + instant peak envelope ceiling protection.

### 3. Ultra-Low-Latency Pro Audio Engine (`src-tauri/src/engine.rs`, `src-tauri/src/vsmic.rs`)
- **Lock-Free Event-Driven Wakeups**: Replaces `thread::sleep(1ms)` polling (which hits Windows' 15.6 ms default timer tick) with direct `Thread::unpark()` wakeups from the capture callback (`< 50 µs` wakeup jitter).
- **Windows MMCSS `"Pro Audio"` Scheduling**: Registers processing and driver-transport threads with `AvSetMmThreadCharacteristicsW("Pro Audio")` so minimized/tray gaming sessions never throttle onto low-priority background scheduling.
- **Sub-Millisecond SIMD Sinc Resampling**: Replaces 26 ms FFT overlap-add resamplers with AVX/SSE-accelerated `SincFixedIn` (`0.67 ms` algorithmic latency) when a device operates at 44.1 kHz or 96 kHz.
- **Configurable Latency Profiles**: **Ultra-low (`5 ms`)**, **Low (`10 ms`)**, **Balanced (`15 ms`)**, and **Safe (`30 ms`)**, requesting matching fixed WASAPI periods on both capture and playback with adaptive proportional clock-drift control and stale-backlog trimming.

### 4. Direct Equalizer APO Live Integration (`src-tauri/src/apo.rs`, `src-tauri/vst/`)
- **Zero-Cable Direct Microphone Engine**: When Equalizer APO is installed on Windows, Voice Studio automatically deploys a self-contained 64-bit native VST2 plugin (`voice_studio_vst.dll`, ~316 KB) into Equalizer APO (`Stage: capture`) so your **real physical microphone** is enhanced directly inside Windows' `audiodg.exe` audio graph — **zero virtual cable needed, zero extra routing latency**, and no need to change your selected mic in Discord, FiveM, or OBS.
- **Nanosecond Live Parameter Sync (Peace-Style Live Editing)**: Uses a lock-free cross-session memory-mapped shared page (`C:\Users\Public\VoiceStudio\live_ipc.bin`) between the desktop UI and `voice_studio_vst.dll` inside `audiodg.exe`, so dragging Noise Suppression, Smart Gate, Presets, Analog Warmth, Condenser Air, or the 10-band Mic EQ updates live in `< 2 ms` without reloading `config.txt` or resetting neural state, while streaming 60 fps `INPUT / OUTPUT / NOISE REMOVED / GR / VAD` telemetry back to the UI.
- **System-Wide Speaker EQ & Peace Isolation**: Edits Equalizer APO's `Stage: pre-mix` biquad filters live so Voice Studio's 10-band Speaker/Headphones EQ shapes **all Windows audio** (Spotify, YouTube, Games, Discord) in real time, and automatically guards `Include: peace.txt` under `Stage: pre-mix post-mix` so Peace speaker curves never bleed onto capture microphones.

## Run & Build

- **Dev**: `npm install`, then `npm run tauri dev` (`build.rs` automatically prepares optional resource directories on fresh clones).
- **Production Build**: `npm run tauri build` → NSIS installer in `src-tauri/target/release/bundle/nsis/`, standalone executable at `src-tauri/target/release/voice-studio.exe`.

## Using with Discord / FiveM / OBS

1. Click **Automatic setup** in the **Virtual Microphone** panel if no virtual device is installed yet (uses the native `VoiceStudioMic` kernel driver when installed, or automatically sets up and routes VB-CABLE).
2. In Discord / FiveM / OBS, select the recording endpoint shown in Voice Studio (`Voice Studio Microphone` or `CABLE Output`).
3. **Discord Pro Tip**: Disable Discord's built-in Krisp Noise Suppression, Echo Cancellation, and Automatic Gain Control so Voice Studio's 48 kHz studio vocal tone reaches listeners untouched.
4. **Listen To Myself** enables real-time monitoring with an independent 10-band headphone/speaker Graphic EQ (headphones recommended).

## Automated Verification

- `cargo test` — Unit, regression, phase-coherence, harmonic-enrichment, EQ headroom, and low-latency backlog tests.
- `cargo run --release --example pipeline_test` — Automatically synthesizes 48 kHz speech via Windows SAPI, mixes fan hiss + 100 Hz hum + mechanical keyboard clicks, runs the full `VoiceIsolator → Speech AGC → 10K Studio` chain, verifies `> 20 dB` noise reduction, voice band preservation, `-1.5 dBFS` true-ceiling limiting, and `< 1.5 ms` CPU per 10 ms frame, and writes `pipeline_in.wav` / `pipeline_out.wav` to `%TEMP%\voice-studio-test`.
- `cargo run --release --example live_test` — Captures 3 s of live microphone audio through the full pipeline into WAVs.

## Presets & Equalizers

- **9 Vocal Presets**: `10K Studio` (Flagship), `Studio`, `Broadcast`, `Podcast`, `Gaming`, `Clarity`, `Warm`, `Natural`, `Meeting`, plus real-time **Analog Warmth** and **Condenser Air** sculpting.
- **Dual 13–31 Band Peace-Compatible Parametric Equalizers**: Independent Microphone and Speaker/Headphone parametric EQs (`5 Hz – 22 kHz`, `±30 dB` gain & preamp, per-band `Quality Q`, `+ / − Band` up to 31 bands, `Flatten`, `Expand`, `Compress`, `Apply to Mic & Speaker`, optional `Auto Headroom`, native `.peace` preset auto-discovery from Equalizer APO's `config\` folder, and `.peace`/`.json` import & export).

## Eye Tracking

Eye Tracking runs locally in the same Flare-styled desktop shell with live webcam preview, eye/head calibration, accuracy checks, gaze overlay, optional mouse control, head smoothing, and local OpenTrack UDP output (`F8` recenter, `F9` pause, `F10` toggle mouse control). Run `powershell -File scripts/build-eye-tracker.ps1` before `npm run tauri build` to bundle the standalone Python runtime, or run directly with local Python in development.
