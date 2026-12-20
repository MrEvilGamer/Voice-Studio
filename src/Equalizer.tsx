import { useRef, useState } from "react";
import { api } from "./api";
import { Toggle } from "./components";
import type { EqConfig, PeacePreset } from "./types";

const PEACE_13_FREQS = [10, 21, 42, 83, 166, 333, 577, 1000, 2000, 4000, 8000, 16000, 20000];

const BUILTIN_CURVES: Record<string, EqConfig> = {
  "Peace · Bass and High Boost* (Custom)": {
    enabled: true,
    preamp: 0,
    autoHeadroom: false,
    presetName: "Peace · Bass and High Boost* (Custom)",
    freqs: [...PEACE_13_FREQS],
    gains: [21.3, 26.3, 16.1, 7.8, -0.5, -2.1, -3.7, -3.7, -0.5, 0.8, 2.3, 5.7, 4.7],
    qualities: [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0.5, 1],
  },
  "10K Studio Vocal (13-Band)": {
    enabled: true,
    preamp: 0,
    autoHeadroom: false,
    presetName: "10K Studio Vocal (13-Band)",
    freqs: [...PEACE_13_FREQS],
    gains: [-12, -10, -4, 1.5, 2.4, -2.8, -1.2, 0.5, 1.8, 2.8, 2.2, 3.6, 2.5],
    qualities: [1, 1, 1, 1.1, 1.1, 1.2, 1.2, 1, 0.9, 0.9, 0.8, 0.6, 1],
  },
  "Flat (13-Band Peace Grid)": {
    enabled: true,
    preamp: 0,
    autoHeadroom: false,
    presetName: "Flat (13-Band Peace Grid)",
    freqs: [...PEACE_13_FREQS],
    gains: Array(13).fill(0),
    qualities: Array(13).fill(1.41),
  },
};

export function Equalizer({
  target,
  config,
  peacePresets,
  apoLive,
  onChange,
  onApplyBoth,
}: {
  target: "mic" | "speaker";
  config: EqConfig;
  peacePresets: PeacePreset[];
  apoLive?: boolean;
  onChange: (c: EqConfig) => Promise<void>;
  onApplyBoth: (c: EqConfig) => Promise<void>;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [message, setMessage] = useState("");

  const freqs =
    config.freqs && config.freqs.length === config.gains.length
      ? config.freqs
      : PEACE_13_FREQS.slice(0, config.gains.length);
  const qualities =
    config.qualities && config.qualities.length === config.gains.length
      ? config.qualities
      : Array(config.gains.length).fill(1);

  const normalized = (patch: Partial<EqConfig>): EqConfig => ({
    enabled: config.enabled,
    preamp: config.preamp,
    autoHeadroom: config.autoHeadroom ?? false,
    presetName: config.presetName ?? null,
    freqs: [...freqs],
    gains: [...config.gains],
    qualities: [...qualities],
    ...patch,
  });

  const apply = (c: EqConfig) => {
    setMessage("");
    onChange(c).catch((e) => setMessage(String(e)));
  };

  const allPresets: PeacePreset[] = [
    ...peacePresets,
    ...Object.entries(BUILTIN_CURVES)
      .filter(([name]) => !peacePresets.some((p) => p.name.toLowerCase() === name.toLowerCase()))
      .map(([name, cfg]) => ({ name, config: cfg })),
  ];

  const flatten = () =>
    apply(
      normalized({
        gains: config.gains.map(() => 0),
        presetName: "Flat",
      })
    );

  const scaleGains = (factor: number) =>
    apply(
      normalized({
        gains: config.gains.map((g) =>
          Math.max(-30, Math.min(30, Math.round(g * factor * 10) / 10))
        ),
      })
    );

  const addBand = () => {
    if (config.gains.length >= 31) return;
    const lastF = freqs[freqs.length - 1] ?? 1000;
    const nextF = Math.min(20000, Math.round(lastF * 1.25));
    apply(
      normalized({
        freqs: [...freqs, nextF],
        gains: [...config.gains, 0],
        qualities: [...qualities, 1],
      })
    );
  };

  const removeBand = () => {
    if (config.gains.length <= 1) return;
    apply(
      normalized({
        freqs: freqs.slice(0, -1),
        gains: config.gains.slice(0, -1),
        qualities: qualities.slice(0, -1),
      })
    );
  };

  const exportFile = () => {
    const blob = new Blob(
      [JSON.stringify({ format: "voice-studio-eq", version: 2, target, config: normalized({}) }, null, 2)],
      { type: "application/json" }
    );
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `voice-studio-${target}-eq.json`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    setMessage("Equalizer exported.");
  };

  const subtitle =
    target === "mic"
      ? apoLive
        ? "Connected live to Equalizer APO via shared memory — full Peace parametric bands (±30 dB, custom Hz & Q) edit your microphone in real time."
        : "Parametric microphone equalizer (±30 dB, custom Hz & Q) for monitoring and connected apps."
      : apoLive
        ? "Connected live to Equalizer APO — full Peace parametric bands (±30 dB, custom Hz & Q) shape ALL Windows system audio in real time."
        : "Parametric speaker/headphones equalizer (±30 dB, custom Hz & Q).";

  return (
    <section className="card eq-card">
      <div className="row spaced">
        <div>
          <div className="row">
            <h2>{target === "mic" ? "Microphone" : "Speaker / headphones"} parametric equalizer</h2>
            {apoLive && (
              <span className="pill running">
                {target === "mic" ? "APO LIVE · 0 MS" : "SYSTEM-WIDE APO LIVE"}
              </span>
            )}
            {config.presetName && <span className="pill">{config.presetName}</span>}
          </div>
          <p className="hint">{subtitle}</p>
        </div>
        <div className="row">
          <button
            className="chip"
            title="Apply this exact preset and curve to both Microphone and Speaker equalizers"
            onClick={() => {
              setMessage("");
              onApplyBoth(normalized({ enabled: true }))
                .then(() => setMessage("Applied to both Microphone & Speaker equalizers."))
                .catch((e) => setMessage(String(e)));
            }}
          >
            Apply to Mic &amp; Speaker
          </button>
          <button
            className={"chip" + (config.enabled ? " active" : "")}
            onClick={() => apply(normalized({ enabled: !config.enabled }))}
          >
            {config.enabled ? "Enabled" : "Bypassed"}
          </button>
        </div>
      </div>

      <div className="eq-tools">
        <select
          aria-label={`${target} Peace / EQ preset`}
          value=""
          onChange={(e) => {
            const picked = allPresets.find((p) => p.name === e.target.value);
            if (picked) {
              apply({
                ...picked.config,
                enabled: true,
                presetName: picked.name,
              });
            }
          }}
        >
          <option value="">
            {config.presetName ? `Preset: ${config.presetName} (choose to switch)` : "Choose a Peace or Studio preset…"}
          </option>
          {allPresets.map((p) => (
            <option key={p.name} value={p.name}>
              {p.name} ({p.config.gains.length} bands)
            </option>
          ))}
        </select>
        <button className="chip" onClick={flatten} title="Zero all band gains">
          Flatten
        </button>
        <button className="chip" onClick={() => scaleGains(1.15)} title="Expand EQ curve (+15%)">
          Expand
        </button>
        <button className="chip" onClick={() => scaleGains(0.85)} title="Compress EQ curve (-15%)">
          Compress
        </button>
        <button className="chip" onClick={addBand} disabled={config.gains.length >= 31} title="Add parametric band">
          + Band
        </button>
        <button className="chip" onClick={removeBand} disabled={config.gains.length <= 1} title="Remove last band">
          − Band
        </button>
        <button className="chip" onClick={() => input.current?.click()} title="Import .peace or .json preset">
          Import .peace
        </button>
        <button className="chip" onClick={exportFile}>
          Export
        </button>
      </div>

      <div className="preamp-bar">
        <label className="preamp">
          <span>Pre Amplifying</span>
          <input
            aria-label={`${target} preamp`}
            type="range"
            min={-30}
            max={30}
            step={0.1}
            value={config.preamp}
            onChange={(e) => apply(normalized({ preamp: Number(e.target.value) }))}
          />
          <input
            type="number"
            className="eq-num preamp-num"
            min={-30}
            max={30}
            step={0.1}
            value={Number(config.preamp.toFixed(1))}
            onChange={(e) => {
              const v = Number(e.target.value);
              if (Number.isFinite(v)) apply(normalized({ preamp: Math.max(-30, Math.min(30, v)) }));
            }}
          />
          <span className="unit">dB</span>
        </label>
        <div className="headroom-toggle" title="Off = exact Peace raw gain (0 dB preamp); On = automatically subtracts max positive boost to prevent digital clipping">
          <span>Auto Headroom</span>
          <Toggle
            on={Boolean(config.autoHeadroom)}
            onChange={(on) => apply(normalized({ autoHeadroom: on }))}
          />
        </div>
      </div>

      <div className="eq-bands-scroll">
        <div
          className="eq-bands peace-grid"
          style={{ gridTemplateColumns: `repeat(${config.gains.length}, minmax(54px, 1fr))` }}
        >
          {config.gains.map((gain, i) => (
            <div className="eq-col" key={i}>
              <input
                type="number"
                className="eq-num freq-num"
                aria-label={`${target} band ${i + 1} frequency Hz`}
                title="Frequency (Hz)"
                min={5}
                max={22000}
                step={1}
                value={Math.round(freqs[i] ?? 1000)}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v) && v >= 5 && v <= 22000) {
                    const nextF = [...freqs];
                    nextF[i] = v;
                    apply(normalized({ freqs: nextF }));
                  }
                }}
              />
              <input
                aria-label={`${target} ${freqs[i]} Hz gain`}
                type="range"
                min={-30}
                max={30}
                step={0.1}
                value={gain}
                onChange={(e) => {
                  const nextG = [...config.gains];
                  nextG[i] = Number(e.target.value);
                  apply(normalized({ gains: nextG }));
                }}
              />
              <input
                type="number"
                className="eq-num gain-num"
                aria-label={`${target} band ${i + 1} gain dB`}
                title="Gain (dB)"
                min={-30}
                max={30}
                step={0.1}
                value={Number(gain.toFixed(1))}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) {
                    const nextG = [...config.gains];
                    nextG[i] = Math.max(-30, Math.min(30, v));
                    apply(normalized({ gains: nextG }));
                  }
                }}
              />
              <input
                type="number"
                className="eq-num q-num"
                aria-label={`${target} band ${i + 1} quality Q`}
                title="Quality (Q)"
                min={0.1}
                max={20}
                step={0.05}
                value={Number((qualities[i] ?? 1).toFixed(2))}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v) && v >= 0.1 && v <= 20) {
                    const nextQ = [...qualities];
                    nextQ[i] = v;
                    apply(normalized({ qualities: nextQ }));
                  }
                }}
              />
            </div>
          ))}
        </div>
        <div className="eq-row-legend">
          <span>Top: Frequency (Hz)</span>
          <span>Middle: Gain (−30 to +30 dB)</span>
          <span>Bottom: Quality (Q)</span>
        </div>
      </div>

      <input
        hidden
        ref={input}
        type="file"
        accept=".peace,.json,application/json,text/plain"
        onChange={async (e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file) return;
          try {
            if (file.size > 131072) throw Error("Preset file is too large.");
            const rawText = await file.text();
            if (file.name.toLowerCase().endsWith(".peace") || rawText.includes("[Frequencies]")) {
              const stem = file.name.replace(/\.peace$/i, "");
              const parsed = await api.importPeacePreset(stem, rawText);
              await onChange(parsed);
              setMessage(`Imported Peace preset "${stem}".`);
            } else {
              const p = JSON.parse(rawText);
              const c = p.config;
              if (!c || typeof c.enabled !== "boolean" || !Array.isArray(c.gains)) {
                throw Error("Invalid Voice Studio EQ preset file.");
              }
              const imported: EqConfig = {
                enabled: c.enabled,
                preamp: Number(c.preamp ?? 0),
                autoHeadroom: Boolean(c.autoHeadroom ?? false),
                presetName: c.presetName ?? file.name.replace(/\.json$/i, ""),
                freqs: Array.isArray(c.freqs) ? c.freqs : PEACE_13_FREQS.slice(0, c.gains.length),
                gains: c.gains,
                qualities: Array.isArray(c.qualities) ? c.qualities : Array(c.gains.length).fill(1),
              };
              await onChange(imported);
              setMessage("Equalizer preset imported.");
            }
          } catch (err) {
            setMessage(String(err));
          }
        }}
      />
      {message && (
        <p role="status" className="hint">
          {message}
        </p>
      )}
    </section>
  );
}
