import { useRef, useState } from "react";
import type { EqConfig } from "./types";

const frequencies = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
const presets: Record<string, number[]> = {
  Flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  "10K Studio": [-4, -2, 2, -3, 0, 1, 2, 3, 2, 3],
  Warm: [2, 3, 2, 1, 0, 0, -1, -1, -2, -2],
  Clarity: [-3, -2, -2, -1, 0, 1, 3, 3, 2, 1],
  Vocal: [-5, -3, -1, 0, 1, 2, 3, 2, 0, -1],
  Bass: [5, 4, 3, 1, 0, 0, 0, -1, -1, 0],
  Gaming: [-3, -2, -1, 0, 0, 1, 3, 4, 2, 0],
  Podcast: [-4, -3, -1, 1, 1, 2, 2, 0, -1, -2],
};

export function Equalizer({
  target,
  config,
  apoLive,
  onChange,
}: {
  target: string;
  config: EqConfig;
  apoLive?: boolean;
  onChange: (c: EqConfig) => Promise<void>;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [message, setMessage] = useState("");
  const apply = (c: EqConfig) => {
    setMessage("");
    onChange(c).catch((e) => setMessage(String(e)));
  };
  const exportFile = () => {
    const blob = new Blob(
      [JSON.stringify({ format: "voice-studio-eq", version: 1, target, config }, null, 2)],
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
        ? "Connected live to Equalizer APO via shared memory — edits your physical Windows microphone in real time with zero reload."
        : "Shapes your voice for monitoring and connected apps. Automatic boost headroom protects against clipping."
      : apoLive
        ? "Connected live to Equalizer APO (Peace-style) — shapes ALL Windows system audio (Spotify, YouTube, Games, Discord) in real time."
        : "Shapes your live monitoring output. Enable Equalizer APO on your speakers for system-wide Windows audio EQ.";

  return (
    <section className="card eq-card">
      <div className="row spaced">
        <div>
          <div className="row">
            <h2>{target === "mic" ? "Microphone" : "Speaker / headphones"} equalizer</h2>
            {apoLive && (
              <span className="pill running">
                {target === "mic" ? "APO LIVE · 0 MS" : "SYSTEM-WIDE APO LIVE"}
              </span>
            )}
          </div>
          <p className="hint">{subtitle}</p>
        </div>
        <button
          className={"chip" + (config.enabled ? " active" : "")}
          onClick={() => apply({ ...config, enabled: !config.enabled })}
        >
          {config.enabled ? "Enabled" : "Bypassed"}
        </button>
      </div>
      <div className="eq-tools">
        <select
          aria-label={`${target} EQ preset`}
          value=""
          onChange={(e) => {
            if (e.target.value)
              apply({ ...config, enabled: true, gains: [...presets[e.target.value]] });
          }}
        >
          <option value="">Choose an EQ preset</option>
          {Object.keys(presets).map((p) => (
            <option key={p}>{p}</option>
          ))}
        </select>
        <button
          className="chip"
          onClick={() => apply({ enabled: config.enabled, gains: Array(10).fill(0), preamp: 0 })}
        >
          Reset
        </button>
        <button className="chip" onClick={() => input.current?.click()}>
          Import
        </button>
        <button className="chip" onClick={exportFile}>
          Export
        </button>
      </div>
      <div className="eq-bands">
        {config.gains.map((gain, i) => (
          <label key={i}>
            <output>
              {gain > 0 ? "+" : ""}
              {gain.toFixed(1)}
            </output>
            <input
              aria-label={`${target} ${frequencies[i]} Hz gain`}
              type="range"
              min={-12}
              max={12}
              step={0.5}
              value={gain}
              onChange={(e) => {
                const gains = [...config.gains];
                gains[i] = Number(e.target.value);
                apply({ ...config, gains });
              }}
            />
            <span>{frequencies[i]}</span>
          </label>
        ))}
      </div>
      <label className="preamp">
        Preamp{" "}
        <input
          aria-label={`${target} preamp`}
          type="range"
          min={-12}
          max={12}
          step={0.5}
          value={config.preamp}
          onChange={(e) => apply({ ...config, preamp: Number(e.target.value) })}
        />
        <output>
          {config.preamp > 0 ? "+" : ""}
          {config.preamp.toFixed(1)} dB
        </output>
      </label>
      <input
        hidden
        ref={input}
        type="file"
        accept=".json,application/json"
        onChange={async (e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file) return;
          try {
            if (file.size > 65536) throw Error("Preset file is too large.");
            const p = JSON.parse(await file.text());
            const c = p.config;
            if (
              p.format !== "voice-studio-eq" ||
              p.version !== 1 ||
              !c ||
              typeof c.enabled !== "boolean" ||
              !Array.isArray(c.gains) ||
              c.gains.length !== 10 ||
              !c.gains.every(
                (v: unknown) => typeof v === "number" && Number.isFinite(v) && Math.abs(v) <= 12
              ) ||
              typeof c.preamp !== "number" ||
              !Number.isFinite(c.preamp) ||
              Math.abs(c.preamp) > 12
            )
              throw Error("Invalid Voice Studio EQ preset. Gains must be within ±12 dB.");
            await onChange(c);
            setMessage("Equalizer imported.");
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
