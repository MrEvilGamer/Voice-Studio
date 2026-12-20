import { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { NavIcon, WindowGlyph } from "./Brand";
import { EyeTracker } from "./EyeTracker";
import { Equalizer } from "./Equalizer";
import { listen } from "@tauri-apps/api/event";
import { api, defaultName } from "./api";
import type { ApoStatus, DeviceLists, DeviceSelection, EngineState, PeacePreset, Settings, Snapshot } from "./types";
import { DeviceSelect, Meter, Modal, Segmented, Slider, Toggle } from "./components";

const STATE_LABEL: Record<EngineState, string> = {
  stopped: "STOPPED",
  starting: "STARTING",
  running: "RUNNING",
  restarting: "RESTARTING",
  error: "ERROR",
};

const PRESET_LIST: { id: string; label: string; hint: string }[] = [
  { id: "flagship", label: "10K Studio", hint: "Flagship large-diaphragm tube condenser + Neve warmth + Opto leveler + 12.5 kHz air" },
  { id: "studio", label: "Studio", hint: "Balanced modern condenser presence and controlled vocal dynamics" },
  { id: "broadcast", label: "Broadcast", hint: "Authoritative radio & streamer chest weight with tight leveling" },
  { id: "podcast", label: "Podcast", hint: "Smooth, intimate spoken-word delivery without ear fatigue" },
  { id: "gaming", label: "Gaming", hint: "Crisp callout intelligibility that cuts cleanly through game mixes" },
  { id: "clarity", label: "Clarity", hint: "Extra articulation and mud removal for dark or muffled mics" },
  { id: "warm", label: "Warm", hint: "Velvet Class-A triode richness and tamed highs for bright USB mics" },
  { id: "natural", label: "Natural", hint: "Transparent conditioning that preserves your raw microphone tone" },
  { id: "meeting", label: "Meeting", hint: "Focused speech band for clean everyday voice calls" },
];

function baseDeviceName(name: string | null): string {
  return (name ?? "").replace(/\(.*?\)/g, "").trim().toLowerCase();
}

function isVirtualCaptureDevice(name: string): boolean {
  const low = name.toLowerCase();
  return (
    low.includes("cable output") ||
    low.includes("voice studio microphone") ||
    low.includes("voice studio (output)")
  );
}

export default function App() {
  const [devices, setDevices] = useState<DeviceLists>({ inputs: [], outputs: [] });
  const [settings, setSettings] = useState<Settings | null>(null);
  const [selection, setSelection] = useState<DeviceSelection | null>(null);
  const [apo, setApo] = useState<ApoStatus | null>(null);
  const [peacePresets, setPeacePresets] = useState<PeacePreset[]>([]);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [page, setPage] = useState("studio");
  const [error, setError] = useState<string | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [showSetup, setShowSetup] = useState(false);
  const [vm, setVm] = useState<{
    status: string;
    backend: string | null;
    selectInApps: string | null;
    message: string;
  } | null>(null);
  const vmReady = vm?.status === "ready";
  const vmInstalling = vm?.status === "installing";
  const vmSelectInApps = vm?.selectInApps ?? null;

  const snapRef = useRef<Snapshot | null>(null);
  const inBar = useRef<HTMLDivElement>(null);
  const outBar = useRef<HTMLDivElement>(null);
  const noiseBar = useRef<HTMLDivElement>(null);
  const inVal = useRef<HTMLSpanElement>(null);
  const outVal = useRef<HTMLSpanElement>(null);
  const noiseVal = useRef<HTMLSpanElement>(null);
  const procText = useRef<HTMLSpanElement>(null);
  const pipeText = useRef<HTMLSpanElement>(null);
  const agcText = useRef<HTMLSpanElement>(null);
  const grText = useRef<HTMLSpanElement>(null);
  const gateText = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    const handle = (event: PromiseRejectionEvent) => {
      event.preventDefault();
      setError(String(event.reason));
      api
        .getUiState()
        .then((ui) => {
          setSettings(ui.settings);
          setSelection(ui.selection);
          setApo(ui.apo);
        })
        .catch(() => {});
    };
    const context = (event: MouseEvent) => event.preventDefault();
    window.addEventListener("unhandledrejection", handle);
    document.addEventListener("contextmenu", context);
    return () => {
      window.removeEventListener("unhandledrejection", handle);
      document.removeEventListener("contextmenu", context);
    };
  }, []);

  const refreshVm = () =>
    api
      .virtualMicStatus()
      .then((s) => setVm(s))
      .catch(() => {});

  // Initial load + event subscriptions
  useEffect(() => {
    let disposed = false;
    (async () => {
      const [ui, presets] = await Promise.all([
        api.getUiState(),
        api.getPeacePresets().catch(() => [] as PeacePreset[]),
      ]);
      if (disposed) return;
      snapRef.current = ui.snapshot;
      setSnap(ui.snapshot);
      setSettings(ui.settings);
      setSelection(ui.selection);
      setDevices(ui.devices);
      setApo(ui.apo);
      setPeacePresets(presets);
    })().catch((e) => setError(String(e)));

    const un1 = listen<Snapshot>("engine-snapshot", (e) => {
      snapRef.current = e.payload;
      const p = e.payload;
      setSnap((old) => {
        if (
          old &&
          old.state === p.state &&
          old.clip === p.clip &&
          old.aiActive === p.aiActive &&
          old.dspActive === p.dspActive &&
          old.message === p.message
        ) {
          return old;
        }
        return p;
      });
    });

    refreshVm();

    const un2 = listen<DeviceLists>("devices-changed", (e) => {
      setDevices(e.payload);
      refreshVm();
    });

    const un3 = listen<{ stage: string; message: string }>("vm-setup", (e) => {
      setVm((old) => ({
        status:
          e.payload.stage === "done"
            ? "ready"
            : e.payload.stage === "error"
              ? "setup-required"
              : "installing",
        backend: old?.backend ?? null,
        selectInApps: old?.selectInApps ?? null,
        message: e.payload.message,
      }));
      if (e.payload.stage === "done") {
        api.getUiState().then((ui) => {
          setSettings(ui.settings);
          setSelection(ui.selection);
          setDevices(ui.devices);
          setApo(ui.apo);
        });
        refreshVm();
      }
    });

    const un4 = listen<ApoStatus>("apo-status", (e) => {
      setApo(e.payload);
      refreshVm();
    });

    return () => {
      disposed = true;
      un1.then((f) => f());
      un2.then((f) => f());
      un3.then((f) => f());
      un4.then((f) => f());
    };
  }, []);

  // 60 fps meter & telemetry updates via DOM refs (zero React re-renders)
  useEffect(() => {
    let raf = 0;
    const dbPct = (db: number) => {
      const c = Math.max(-60, Math.min(0, db));
      return ((c + 60) / 60) * 100;
    };
    const noisePct = (db: number) => Math.max(0, Math.min(100, (db / 36) * 100));
    const fmtDb = (db: number) => (db <= -90 ? "-∞ dB" : db.toFixed(1) + " dB");

    const tick = () => {
      const s = snapRef.current;
      if (s) {
        if (inBar.current) inBar.current.style.width = dbPct(s.inputRmsDb) + "%";
        if (outBar.current) outBar.current.style.width = dbPct(s.outputRmsDb) + "%";
        if (noiseBar.current) noiseBar.current.style.width = noisePct(s.noiseRemovedDb) + "%";
        if (inVal.current) inVal.current.textContent = fmtDb(s.inputRmsDb);
        if (outVal.current) outVal.current.textContent = fmtDb(s.outputRmsDb);
        if (noiseVal.current) {
          noiseVal.current.textContent =
            s.noiseRemovedDb > 0.2 ? "-" + s.noiseRemovedDb.toFixed(1) + " dB" : "0.0 dB";
        }
        if (procText.current) procText.current.textContent = s.procMs.toFixed(2) + " ms";
        if (pipeText.current) pipeText.current.textContent = "≈ " + s.pipelineMs.toFixed(1) + " ms";
        if (agcText.current) {
          agcText.current.textContent = (s.agcDb >= 0 ? "+" : "") + s.agcDb.toFixed(1) + " dB";
        }
        if (grText.current) {
          grText.current.textContent = s.grDb > 0.05 ? "-" + s.grDb.toFixed(1) + " dB" : "0.0 dB";
        }
        if (gateText.current) {
          gateText.current.textContent =
            s.vad >= 0.38 ? "VOICE (" + Math.round(s.vad * 100) + "%)" : s.gateOpen ? "HOLD" : "GATED";
        }
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, []);

  if (!settings) {
    return (
      <div className="loading">
        {error ? `Could not start Voice Studio: ${error}` : "Starting Voice Studio…"}
      </div>
    );
  }

  const physicalInputs = devices.inputs.filter((d) => !isVirtualCaptureDevice(d.name));
  const state = snap?.state ?? "starting";
  const defIn = defaultName(physicalInputs);
  const defOut = defaultName(devices.outputs);
  const inputActive = selection?.input ?? settings.inputDevice ?? null;
  const monitorActive = selection?.monitor ?? settings.monitorDevice ?? null;

  const apoMicLive = Boolean(
    apo?.installed && apo.configLinked && apo.vstDeployed && settings.apoDirectMic && apo.activeMicHasApo
  );
  const apoSpkLive = Boolean(
    apo?.installed && apo.configLinked && settings.apoSystemSpeakerEq && apo.activeSpeakerHasApo
  );

  const strength = settings.noiseStrength;
  const strengthBand =
    strength === 0 ? "off" : strength <= 35 ? "low" : strength <= 70 ? "med" : "high";

  const feedbackRisk =
    settings.monitorEnabled &&
    inputActive !== null &&
    baseDeviceName(inputActive) !== "" &&
    baseDeviceName(inputActive) === baseDeviceName(monitorActive ?? defOut);

  const update = (patch: Partial<Settings>) => setSettings((s) => (s ? { ...s, ...patch } : s));

  const applyApoToggles = async (
    directMic: boolean,
    systemSpeakerEq: boolean,
    overridePeace: boolean
  ) => {
    update({
      apoDirectMic: directMic,
      apoSystemSpeakerEq: systemSpeakerEq,
      apoOverridePeace: overridePeace,
    });
    const nextApo = await api.setApoConfig(directMic, systemSpeakerEq, overridePeace);
    setApo(nextApo);
    refreshVm();
  };

  return (
    <div className="desktop" onContextMenu={(e) => e.preventDefault()}>
      <div className="titlebar">
        <div
          className="titlebar-drag"
          data-tauri-drag-region
          onMouseDown={(e) => {
            if (e.button === 0)
              getCurrentWindow()
                .startDragging()
                .catch((err) => setError(String(err)));
          }}
        >
          VOICE STUDIO
        </div>
        <div className="window-controls">
          {["minimize", "maximize", "close"].map((action) => (
            <button
              key={action}
              aria-label={action}
              className={action}
              onClick={() => {
                const w = getCurrentWindow();
                (action === "minimize"
                  ? w.minimize()
                  : action === "maximize"
                    ? w.toggleMaximize()
                    : w.close()
                ).catch((err) => setError(String(err)));
              }}
            >
              <WindowGlyph kind={action} />
            </button>
          ))}
        </div>
      </div>

      <aside className="sidebar" aria-label="Workspace navigation">
        <div className="rail-brand">
          <img src="/brand/voice-studio-logo.png" alt="Voice Studio" />
          <div className="rail-wordmark">
            VOICE STUDIO <small>0.2.0</small>
          </div>
        </div>
        <nav aria-label="Main navigation">
          <button
            className={page === "studio" ? "selected" : ""}
            aria-label="Dashboard"
            aria-current={page === "studio" ? "page" : undefined}
            title="Dashboard"
            onClick={() => setPage("studio")}
          >
            <NavIcon kind="studio" />
            <span className="nav-label">Dashboard</span>
          </button>
          <button
            className={page === "equalizer" ? "selected" : ""}
            aria-label="Equalizers"
            aria-current={page === "equalizer" ? "page" : undefined}
            title="Equalizers"
            onClick={() => setPage("equalizer")}
          >
            <NavIcon kind="equalizer" />
            <span className="nav-label">Equalizers</span>
          </button>
          <button
            className={page === "eyes" ? "selected" : ""}
            aria-label="Eye Tracking"
            aria-current={page === "eyes" ? "page" : undefined}
            title="Eye Tracking"
            onClick={() => setPage("eyes")}
          >
            <NavIcon kind="eyes" />
            <span className="nav-label">Eye Tracking</span>
          </button>
          <button aria-label="Settings" title="Settings" onClick={() => setShowSettings(true)}>
            <NavIcon kind="settings" />
            <span className="nav-label">Settings</span>
          </button>
        </nav>
        <div className="rail-local" title="Audio processing runs 100% locally on this computer">
          <span className="dot ok" />
          <span className="nav-label">{apoMicLive ? "Direct APO Live" : "Local Pro Audio"}</span>
        </div>
      </aside>

      <main className={"app page-" + page}>
        <header className="header">
          <div className="brand">
            <h1>{page === "studio" ? "Dashboard" : page === "eyes" ? "Eye Tracking" : "Equalizers"}</h1>
          </div>
          <div className="header-right">
            {apoMicLive && <span className="pill running">EQUALIZER APO LIVE · 0 MS CABLE</span>}
            <span className="local-badge">
              <i /> 48 KHZ · PRO AUDIO
            </span>
            <span className={"pill " + state}>{STATE_LABEL[state]}</span>
            <button className="icon-btn" onClick={() => setShowSettings(true)} aria-label="Settings">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                <circle cx="12" cy="12" r="3" />
                <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
              </svg>
            </button>
            <div className="top-identity">
              <div>
                <b>Voice Studio</b>
                <small>YOUR SOUND. YOUR WAY.</small>
              </div>
              <img src="/brand/voice-studio-logo.png" alt="" />
            </div>
          </div>
        </header>

        <div className="page-scroll">
          {error && (
            <div className="banner error" role="alert">
              {error}{" "}
              <button className="link" onClick={() => setError(null)}>
                Dismiss
              </button>
            </div>
          )}
          {state === "error" && (
            <div className="banner error">
              {snap?.message ?? "Audio engine error"} — plug in a microphone or pick another device below.
            </div>
          )}
          {state !== "error" && snap?.message && <div className="banner warn">{snap.message}</div>}
          {snap?.clip && (
            <div className="banner error">
              MICROPHONE CLIPPING — reduce your Windows microphone gain. Software cannot repair clipped audio.
            </div>
          )}
          {feedbackRisk && (
            <div className="banner warn">
              Headphones recommended for live monitoring — your monitoring output is being picked up by this microphone.
            </div>
          )}

          <div className="studio-grid" hidden={page !== "studio"}>
            <section className="card">
              <p className="eyebrow">RECORDING & AI ISOLATION</p>
              <div className="row">
                <span className="row-label">Microphone</span>
                <span className={"dot " + (state === "running" ? "ok" : state === "error" ? "err" : "dim")} />
              </div>
              <DeviceSelect
                devices={physicalInputs}
                value={settings.inputDevice}
                placeholder={"Windows default" + (defIn ? ` (${defIn})` : "")}
                onChange={(v) => {
                  update({ inputDevice: v });
                  api.setInputDevice(v);
                }}
              />

              <div className="row spaced">
                <span className="row-label">
                  AI Noise Suppression
                  <span className="sub">phase-aligned neural + spectral isolation</span>
                </span>
                <span className="row-value">{strength}%</span>
              </div>
              <Segmented
                options={[
                  { label: "OFF", value: "off" },
                  { label: "LOW", value: "low" },
                  { label: "MED", value: "med" },
                  { label: "MAX", value: "high" },
                ]}
                value={strengthBand}
                onChange={(v) => {
                  const val = v === "off" ? 0 : v === "low" ? 35 : v === "med" ? 70 : 100;
                  update({ noiseStrength: val });
                  api.setNoiseStrength(val);
                }}
              />
              <Slider
                value={strength}
                min={0}
                max={100}
                onChange={(v) => {
                  update({ noiseStrength: v });
                  api.setNoiseStrength(v);
                }}
              />

              <div className="row spaced">
                <span className="row-label">
                  Smart Gate & De-Click
                  <span className="sub">tames keyboard clicks & silence floor between words</span>
                </span>
                <Toggle
                  on={settings.smartGate}
                  onChange={(on) => {
                    update({ smartGate: on });
                    api.setSmartGate(on);
                  }}
                />
              </div>

              <div className="row spaced">
                <span className="row-label">
                  Studio Vocal Chain
                  <span className="sub">triode warmth · EQ · de-esser · dual FET/Opto comp · limiter</span>
                </span>
                <Toggle
                  on={settings.studioEnhance}
                  onChange={(on) => {
                    update({ studioEnhance: on });
                    api.setStudio(on);
                  }}
                />
              </div>

              <div className="presets">
                {PRESET_LIST.map((p) => (
                  <button
                    key={p.id}
                    title={p.hint}
                    className={
                      "chip" +
                      (settings.preset === p.id ? " active" : "") +
                      (p.id === "flagship" ? " flagship-chip" : "")
                    }
                    onClick={() => {
                      update({ preset: p.id });
                      api.setPreset(p.id);
                    }}
                  >
                    {p.label}
                  </button>
                ))}
              </div>

              {settings.studioEnhance && (
                <div className="tone-sculpt">
                  <div className="row spaced compact">
                    <span className="row-label">
                      Analog Warmth
                      <span className="sub">condenser chest body & Class-A triode harmonics</span>
                    </span>
                    <span className="row-value">{settings.warmth}%</span>
                  </div>
                  <Slider
                    value={settings.warmth}
                    min={0}
                    max={100}
                    onChange={(v) => {
                      update({ warmth: v });
                      api.setWarmth(v);
                    }}
                  />
                  <div className="row spaced compact">
                    <span className="row-label">
                      Condenser Air
                      <span className="sub">silky 12 kHz studio sheen & vocal openness</span>
                    </span>
                    <span className="row-value">{settings.airBoost}%</span>
                  </div>
                  <Slider
                    value={settings.airBoost}
                    min={0}
                    max={100}
                    onChange={(v) => {
                      update({ airBoost: v });
                      api.setAirBoost(v);
                    }}
                  />
                </div>
              )}
            </section>

            <section className="card signal-panel">
              <p className="eyebrow">REAL-TIME SIGNAL</p>
              <h2 className="panel-title">Levels & telemetry</h2>
              <div className="signal-surface">
                <Meter label="INPUT" barRef={inBar} valueRef={inVal} accent="var(--accent)" />
                <Meter label="OUTPUT" barRef={outBar} valueRef={outVal} accent="var(--accent2)" />
                <Meter label="NOISE REMOVED" barRef={noiseBar} valueRef={noiseVal} accent="var(--ok)" />
                <div className="stats">
                  <span>
                    Frame DSP: <b ref={procText}>—</b>
                  </span>
                  <span>
                    Pipeline latency: <b ref={pipeText}>—</b>
                  </span>
                  <span>
                    Speech AGC: <b ref={agcText}>—</b>
                  </span>
                  <span>
                    Dynamics GR: <b ref={grText}>—</b>
                  </span>
                  <span>
                    VAD / Gate: <b ref={gateText}>—</b>
                  </span>
                  <span className={snap?.aiActive ? "ok" : "warn"}>
                    {apoMicLive
                      ? "● Direct Equalizer APO VST live in Windows audiodg"
                      : snap?.aiActive
                        ? "● Hybrid AI + Studio DSP active"
                        : "● Studio DSP fallback"}
                  </span>
                </div>
              </div>
              <div className="mode-compare">
                <Segmented
                  large
                  options={[
                    { label: "RAW MIC", value: "raw" },
                    { label: "ENHANCED STUDIO", value: "enhanced" },
                  ]}
                  value={settings.modeEnhanced ? "enhanced" : "raw"}
                  onChange={(v) => {
                    const enhanced = v === "enhanced";
                    update({ modeEnhanced: enhanced });
                    api.setMode(enhanced);
                  }}
                />
              </div>
            </section>

            <section className="card">
              <p className="eyebrow">PLAYBACK</p>
              <div className="row">
                <span className="row-label">Monitoring</span>
              </div>
              <div className="row spaced">
                <span className="row-label">
                  Listen To Myself
                  <span className="sub">hear the processed signal live</span>
                </span>
                <Toggle
                  on={settings.monitorEnabled}
                  onChange={(on) => {
                    update({ monitorEnabled: on });
                    api.setMonitorEnabled(on);
                  }}
                />
              </div>
              <DeviceSelect
                devices={devices.outputs}
                value={settings.monitorDevice}
                placeholder={"Windows default" + (defOut ? ` (${defOut})` : "")}
                onChange={(v) => {
                  update({ monitorDevice: v });
                  api.setMonitorDevice(v);
                }}
              />
              <div className="row spaced">
                <span className="row-label">Volume</span>
                <span className="row-value">{settings.monitorVolume}%</span>
              </div>
              <Slider
                value={settings.monitorVolume}
                min={0}
                max={100}
                onChange={(v) => {
                  update({ monitorVolume: v });
                  api.setMonitorVolume(v);
                }}
              />
              <p className="hint">Headphones recommended for live monitoring.</p>

              <div className="row spaced">
                <span className="row-label">
                  Latency Profile
                  <span className="sub">WASAPI + engine ring target</span>
                </span>
              </div>
              <Segmented
                options={[
                  { label: "ULTRA", value: "ultra" },
                  { label: "LOW", value: "low" },
                  { label: "BAL", value: "balanced" },
                  { label: "SAFE", value: "safe" },
                ]}
                value={settings.quality}
                onChange={(v) => {
                  update({ quality: v });
                  api.setSetting("quality", v);
                }}
              />
            </section>

            <section className="card routing-panel">
              <p className="eyebrow">LIVE WINDOWS AUDIO ENGINE & APP ROUTING</p>

              {apo?.installed && (
                <div className="apo-live-box">
                  <div className="row">
                    <span className="row-label">
                      Equalizer APO Live Connection (Peace-style Direct Engine)
                    </span>
                    <span className={"dot " + (apoMicLive ? "ok pulse" : "dim")} />
                    <span className={"status-text " + (apoMicLive ? "ok" : "warn")}>
                      {apoMicLive ? "DIRECT APO LIVE · 0 MS CABLE" : "AVAILABLE"}
                    </span>
                  </div>
                  <p className="hint">
                    {apoMicLive
                      ? "Voice Studio's native 64-bit VST2 engine is running directly inside Windows Equalizer APO on your physical microphone — every slider updates live in nanoseconds with zero virtual cable needed!"
                      : "Equalizer APO is installed on this PC. Enable Direct Mic Engine below (or attach Equalizer APO to this microphone) for zero-cable live processing."}
                  </p>

                  <div className="apo-toggles">
                    <div className="row spaced compact">
                      <span className="row-label">
                        Direct Microphone APO Engine
                        <span className="sub">
                          {apo.hookedMics.length > 0
                            ? `Hooked on: ${apo.hookedMics.join(", ")}`
                            : "No microphone hooked yet — click Configure APO Devices"}
                        </span>
                      </span>
                      <Toggle
                        on={settings.apoDirectMic}
                        onChange={(on) =>
                          applyApoToggles(on, settings.apoSystemSpeakerEq, settings.apoOverridePeace)
                        }
                      />
                    </div>

                    <div className="row spaced compact">
                      <span className="row-label">
                        System-Wide Speaker EQ via Equalizer APO
                        <span className="sub">
                          {apo.hookedSpeakers.length > 0
                            ? `Shapes all Windows audio live on: ${apo.hookedSpeakers.join(", ")}`
                            : "No speaker hooked yet — click Configure APO Devices"}
                        </span>
                      </span>
                      <Toggle
                        on={settings.apoSystemSpeakerEq}
                        onChange={(on) =>
                          applyApoToggles(settings.apoDirectMic, on, settings.apoOverridePeace)
                        }
                      />
                    </div>

                    {apo.peaceDetected && (
                      <div className="row spaced compact">
                        <span className="row-label">
                          Pause Peace Speaker Curve
                          <span className="sub">
                            {apo.peaceIsolatedFromMic
                              ? "Peace is already isolated from your mic; toggle on to replace Peace on speakers too"
                              : "Isolate or replace Peace's speaker EQ curve"}
                          </span>
                        </span>
                        <Toggle
                          on={settings.apoOverridePeace}
                          onChange={(on) =>
                            applyApoToggles(settings.apoDirectMic, settings.apoSystemSpeakerEq, on)
                          }
                        />
                      </div>
                    )}
                  </div>

                  <div className="row apo-actions">
                    <button
                      className="chip vm-button"
                      onClick={() => api.openApoDeviceSelector().catch((e) => setError(String(e)))}
                    >
                      Configure APO Devices
                    </button>
                      <button
                        className="chip"
                        onClick={() => setPage("equalizer")}
                      >
                        Open Live Peace Equalizers (13–31 Band) →
                      </button>
                    </div>

                    {settings.apoDirectMic && apo.discordRawBypassDetected && (
                      <div className="discord-raw-alert">
                        <strong>Discord &ldquo;Bypass System Audio Input Processing&rdquo; Detected</strong>
                        <p>
                          Discord is opening your microphone in Windows <code>RAW</code> mode, which skips
                          Equalizer APO and boosts raw USB mic static (<code>+15 dB</code> via Discord AGC)
                          when Krisp is turned off.
                        </p>
                        <p>
                          <b>10-Second Fix:</b> In <b>Discord → User Settings → Voice &amp; Video</b>, turn{" "}
                          <b>OFF</b> <b>Bypass System Audio Input Processing</b> (and turn <b>OFF</b>{" "}
                          <b>Automatic Gain Control</b>), or select <b>Voice Studio Virtual Microphone</b>.
                        </p>
                      </div>
                    )}
                  </div>
                )}

              <div className="row">
                <span className="row-label">
                  {vm?.backend === "equalizer-apo" ? "App Microphone Selection" : "Virtual Microphone Fallback"}
                </span>
                <span className={"dot " + (vmReady ? "ok pulse" : vmInstalling ? "dim pulse" : "dim")} />
                <span className={"status-text " + (vmReady ? "ok" : "warn")}>
                  {vmInstalling
                    ? "SETTING UP…"
                    : vm?.backend === "equalizer-apo"
                      ? "ZERO-CABLE READY"
                      : vmReady
                        ? "READY"
                        : "SETUP REQUIRED"}
                </span>
              </div>
              <p className="hint">
                {vm?.message ?? "Feeds everything the app processes into a microphone other apps can select."}
              </p>
              {vmSelectInApps && vmReady && (
                <p className="hint">
                  Select <b>{vmSelectInApps}</b> as your microphone in Discord / FiveM / OBS.
                </p>
              )}
              {!vmReady && !vmInstalling && (
                <button className="chip vm-button" onClick={() => api.virtualMicSetup()}>
                  Automatic virtual cable setup
                </button>
              )}
              <button className="link" onClick={() => setShowSetup((s) => !s)}>
                {showSetup ? "Hide details" : "How to use in Discord / FiveM / OBS"}
              </button>
              {showSetup && (
                <div className="setup">
                  <p>
                    <b>With Equalizer APO Direct Mode:</b> Simply keep your real microphone selected in Discord,
                    FiveM, OBS, and games — Windows enhances your real mic directly in-place with zero virtual
                    cable lag!
                  </p>
                  <p>
                    <b>Discord Static Fix (Important):</b> In <b>Discord → Voice &amp; Video</b>, turn{" "}
                    <b>OFF</b> <b>Bypass System Audio Input Processing</b> (otherwise Discord requests Windows{" "}
                    <code>RAW</code> capture and bypasses Equalizer APO!), and turn <b>OFF</b> Discord&apos;s
                    Krisp &amp; Automatic Gain Control so your 48 kHz 10K Studio vocal chain reaches listeners
                    untouched.
                  </p>
                  <p className="dim">All processing is 100% local.</p>
                </div>
              )}
            </section>
          </div>

          {page === "eyes" && <EyeTracker />}
          {page === "equalizer" && (
            <div className="equalizer-page">
              {(["mic", "speaker"] as const).map((target) => (
                <Equalizer
                  key={target}
                  target={target}
                  peacePresets={peacePresets}
                  apoLive={target === "mic" ? apoMicLive : apoSpkLive}
                  config={target === "mic" ? settings.micEq : settings.speakerEq}
                  onChange={async (config) => {
                    update(target === "mic" ? { micEq: config } : { speakerEq: config });
                    await api.setEqualizer(target, config);
                  }}
                  onApplyBoth={async (config) => {
                    update({ micEq: config, speakerEq: config });
                    await api.setEqualizer("mic", config);
                    await api.setEqualizer("speaker", config);
                  }}
                />
              ))}
            </div>
          )}

          <Modal open={showSettings} onClose={() => setShowSettings(false)}>
            <div className="setting-row">
              <span>Start with Windows</span>
              <Toggle
                on={settings.startWithWindows}
                onChange={(on) => {
                  update({ startWithWindows: on });
                  api.setSetting("startWithWindows", on);
                }}
              />
            </div>
            <div className="setting-row">
              <span>Close to tray</span>
              <Toggle
                on={settings.minimizeToTray}
                onChange={(on) => {
                  update({ minimizeToTray: on });
                  api.setSetting("minimizeToTray", on);
                }}
              />
            </div>
            <div className="setting-row">
              <span>Launch minimized</span>
              <Toggle
                on={settings.launchMinimized}
                onChange={(on) => {
                  update({ launchMinimized: on });
                  api.setSetting("launchMinimized", on);
                }}
              />
            </div>
            <div className="setting-row">
              <span>
                Speech-aware auto gain
                <span className="sub">levels voice without boosting room noise</span>
              </span>
              <Toggle
                on={settings.autoGain}
                onChange={(on) => {
                  update({ autoGain: on });
                  api.setAutoGain(on);
                }}
              />
            </div>
            <div className="setting-row col">
              <span>Latency / buffer profile</span>
              <Segmented
                options={[
                  { label: "Ultra (5ms)", value: "ultra" },
                  { label: "Low (10ms)", value: "low" },
                  { label: "Balanced", value: "balanced" },
                  { label: "Safe", value: "safe" },
                ]}
                value={settings.quality}
                onChange={(v) => {
                  update({ quality: v });
                  api.setSetting("quality", v);
                }}
              />
              <span className="sub">WASAPI & ring prefill depth — restarts audio streams when changed</span>
            </div>
            <p className="hint">All processing runs locally with Pro Audio scheduling. No audio ever leaves this machine.</p>
          </Modal>
        </div>
      </main>
    </div>
  );
}
