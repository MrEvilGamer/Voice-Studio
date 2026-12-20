import { invoke } from "@tauri-apps/api/core";
import type { ApoStatus, DeviceLists, EqConfig, PeacePreset, UiState } from "./types";

export const api = {
  setEqualizer: (target: string, config: EqConfig) => invoke("set_equalizer", { target, config }),
  getPeacePresets: () => invoke<PeacePreset[]>("get_peace_presets"),
  importPeacePreset: (name: string, content: string) =>
    invoke<EqConfig>("import_peace_preset", { name, content }),
  getDevices: () => invoke<DeviceLists>("get_devices"),
  getUiState: () => invoke<UiState>("get_ui_state"),
  getApoStatus: () => invoke<ApoStatus>("get_apo_status"),
  setApoConfig: (directMic: boolean, systemSpeakerEq: boolean, overridePeace: boolean) =>
    invoke<ApoStatus>("set_apo_config", { directMic, systemSpeakerEq, overridePeace }),
  openApoDeviceSelector: () => invoke("open_apo_device_selector"),

  setInputDevice: (name: string | null) => invoke("set_input_device", { name }),
  setMonitorDevice: (name: string | null) => invoke("set_monitor_device", { name }),
  setVirtualOutput: (name: string | null) => invoke("set_virtual_output", { name }),

  setMode: (enhanced: boolean) => invoke("set_mode", { enhanced }),
  setNoiseStrength: (value: number) => invoke("set_noise_strength", { value }),
  setSmartGate: (on: boolean) => invoke("set_smart_gate", { on }),
  setStudio: (on: boolean) => invoke("set_studio", { on }),
  setPreset: (name: string) => invoke("set_preset", { name }),
  setWarmth: (value: number) => invoke("set_warmth", { value }),
  setAirBoost: (value: number) => invoke("set_air_boost", { value }),
  setMonitorEnabled: (on: boolean) => invoke("set_monitor_enabled", { on }),
  setMonitorVolume: (value: number) => invoke("set_monitor_volume", { value }),
  setAutoGain: (on: boolean) => invoke("set_auto_gain", { on }),

  setSetting: (key: string, value: unknown) => invoke("set_setting", { key, value }),
  virtualMicStatus: () =>
    invoke<{ status: string; backend: string | null; selectInApps: string | null; message: string }>(
      "virtual_mic_status"
    ),
  virtualMicSetup: () => invoke("virtual_mic_setup"),
};

export function defaultName(devs: { name: string; isDefault: boolean }[]): string | null {
  return devs.find((d) => d.isDefault)?.name ?? null;
}
