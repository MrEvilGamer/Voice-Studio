export type EngineState = "stopped" | "starting" | "running" | "restarting" | "error";

export interface Snapshot {
  state: EngineState;
  inputRmsDb: number;
  inputPeakDb: number;
  outputRmsDb: number;
  outputPeakDb: number;
  clip: boolean;
  noiseRemovedDb: number;
  grDb: number;
  gateOpen: boolean;
  procMs: number;
  pipelineMs: number;
  aiActive: boolean;
  dspActive: boolean;
  agcDb: number;
  vad: number;
  message: string | null;
}

export interface DevInfo {
  name: string;
  isDefault: boolean;
}

export interface DeviceLists {
  inputs: DevInfo[];
  outputs: DevInfo[];
}

export interface DeviceSelection {
  input: string | null;
  monitor: string | null;
  virtualOut: string | null;
  bufferFrames: number;
}

export interface ApoStatus {
  installed: boolean;
  installPath: string | null;
  configPath: string | null;
  configWritable: boolean;
  vstDeployed: boolean;
  vstStreamingLive: boolean;
  configLinked: boolean;
  peaceDetected: boolean;
  peaceIsolatedFromMic: boolean;
  hookedMics: string[];
  hookedSpeakers: string[];
  activeMicHasApo: boolean;
  activeSpeakerHasApo: boolean;
  discordRawBypassDetected?: boolean;
}

export interface Settings {
  inputDevice: string | null;
  monitorDevice: string | null;
  virtualOutput: string | null;
  noiseStrength: number;
  smartGate: boolean;
  studioEnhance: boolean;
  preset: string;
  warmth: number;
  airBoost: number;
  monitorEnabled: boolean;
  monitorVolume: number;
  autoGain: boolean;
  modeEnhanced: boolean;
  startWithWindows: boolean;
  minimizeToTray: boolean;
  launchMinimized: boolean;
  quality: string;
  apoDirectMic: boolean;
  apoSystemSpeakerEq: boolean;
  apoOverridePeace: boolean;
  micEq: EqConfig;
  speakerEq: EqConfig;
}

export interface UiState {
  snapshot: Snapshot | null;
  settings: Settings;
  selection: DeviceSelection;
  devices: DeviceLists;
  apo: ApoStatus;
}

export interface EqConfig {
  enabled: boolean;
  preamp: number;
  autoHeadroom: boolean;
  presetName?: string | null;
  freqs: number[];
  gains: number[];
  qualities: number[];
}

export interface PeacePreset {
  name: string;
  config: EqConfig;
}
