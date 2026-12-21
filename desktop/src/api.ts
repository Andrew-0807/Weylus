/**
 * Typed bridge to the Rust command layer (src-tauri/src/commands.rs).
 * The types here MUST match those serde structs. When this crate joins the
 * workspace and the stubs call the real core, only the Rust side changes —
 * these signatures are the stable contract the UI codes against.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Source = "primary" | "virtual" | "virtual-sole";
export type Input = "none" | "pointer" | "stylus";

export interface VideoConfig {
  width: number;
  height: number;
  fps: number;
}

export interface Profile {
  source: Source;
  input: Input;
  video: VideoConfig;
  monitor?: string;
  /** Open the app when this device plugs in. */
  auto_connect?: boolean;
}

export interface MonitorInfo {
  id: string;
  label: string;
  is_virtual: boolean;
}

export interface ServerStatus {
  running: boolean;
  url: string | null;
  access_code: string | null;
}

export interface QualitySettings {
  usb_link: boolean;
}

export interface DeviceInfo {
  serial: string;
  label: string;
  state: string;
  known: boolean;
}

export interface BarrierStatus {
  armed: boolean;
  active: boolean;
  last_error: string | null;
}

// ── Presets (Drawing / Second Display / Custom) ──────────────────────────────
export const CUSTOM_PRESET_KEY = "weylus_custom_preset";

export function defaultVideo(): VideoConfig {
  return { width: 2560, height: 1440, fps: 90 };
}

export function loadCustomPreset(): Profile {
  try {
    const saved = localStorage.getItem(CUSTOM_PRESET_KEY);
    if (saved) {
      const parsed = JSON.parse(saved);
      if (parsed && parsed.source && parsed.input && parsed.video) {
        return parsed;
      }
    }
  } catch (e) {
    console.warn("Failed to load custom preset from localStorage", e);
  }
  return { source: "virtual", input: "pointer", video: defaultVideo() };
}

export function saveCustomPreset(profile: Profile): void {
  try {
    localStorage.setItem(CUSTOM_PRESET_KEY, JSON.stringify(profile));
    PRESETS.Custom = { ...profile };
  } catch (e) {
    console.warn("Failed to save custom preset to localStorage", e);
  }
}

export const PRESETS: Record<string, Profile> = {
  Drawing: { source: "primary", input: "stylus", video: defaultVideo() },
  "Second Display": { source: "virtual", input: "none", video: defaultVideo() },
  Custom: loadCustomPreset(),
};

export function getPresets(): Record<string, Profile> {
  PRESETS.Custom = loadCustomPreset();
  return PRESETS;
}

// ── Commands ─────────────────────────────────────────────────────────────────
export const getStatus = () => invoke<ServerStatus>("get_status");
export const startServer = () => invoke<ServerStatus>("start_server");
export const stopServer = () => invoke<ServerStatus>("stop_server");
export const setAccessCode = (code: string | null) =>
  invoke<void>("set_access_code", { code });
export const getProfile = (serial: string) =>
  invoke<Profile>("get_profile", { serial });
export const setProfile = (serial: string, profile: Profile) =>
  invoke<void>("set_profile", { serial, profile });
/** First-contact resolve: persist the preset AND re-launch the shell in that
 *  role (watcher::resolve_new_device). Use this from the first-contact prompt. */
export const resolveNewDevice = (serial: string, preset: Profile) =>
  invoke<void>("resolve_new_device", { serial, preset });
export const setAutoConnect = (serial: string, on: boolean) =>
  invoke<void>("set_auto_connect", { serial, on });
/** The tablet's physical panel size as `[width, height]`, landscape order. */
export const getPanelSize = (serial: string) =>
  invoke<[number, number]>("get_panel_size", { serial });
/** Applies a profile to the running stream. Resolves `false` when none is running. */
export const applyProfile = (serial: string, profile: Profile) =>
  invoke<boolean>("apply_profile", { serial, profile });
/** Fires with the serial whose profile a connected tablet changed. */
export const onProfileChanged = (cb: (serial: string) => void): Promise<UnlistenFn> =>
  listen<string>("profile-changed", (e) => cb(e.payload));
/** Starts the server if needed and opens the tablet app on `serial`. */
export const openDeviceApp = (serial: string) =>
  invoke<ServerStatus>("open_device_app", { serial });
export const getQuality = () =>
  invoke<QualitySettings>("get_quality");
export const setQuality = (quality: QualitySettings) =>
  invoke<void>("set_quality", { quality });
export const getWebPort = () => invoke<number>("get_web_port");
export const setWebPort = (port: number) => invoke<void>("set_web_port", { port });
export const setVirtualDisplay = (enabled: boolean) =>
  invoke<string>("set_virtual_display", { enabled });
/** Real OS state of the virtual monitor — a disable persists across restarts/reboots. */
export const getVirtualDisplay = () => invoke<boolean>("get_virtual_display");
export const listDevices = () => invoke<DeviceInfo[]>("list_devices");
export const listMonitors = () => invoke<MonitorInfo[]>("list_monitors");
export const getStartMinimized = () => invoke<boolean>("get_start_minimized");
export const setStartMinimized = (value: boolean) =>
  invoke<void>("set_start_minimized", { value });

// ── Hardware-touching ops (slow; the UI shows in-flight + result/error) ───────
export const installApk = (serial: string) =>
  invoke<string>("install_apk", { serial });
export const uninstallApk = (serial: string) =>
  invoke<string>("uninstall_apk", { serial });
export const installDriver = () => invoke<string>("install_driver");
export const uninstallDriver = () => invoke<string>("uninstall_driver");

// Start the Weylus SERVER automatically.
export const getAutoStart = () => invoke<boolean>("get_auto_start");
export const setAutoStart = (value: boolean) =>
  invoke<void>("set_auto_start", { value });

// Launch the APP on Windows login.
export const getLaunchOnLogin = () => invoke<boolean>("get_launch_on_login");
export const setLaunchOnLogin = (value: boolean) =>
  invoke<void>("set_launch_on_login", { value });

export const getBarrierStatus = () => invoke<BarrierStatus>("get_barrier_status");

// ── Events (D8: push-based, no Refresh) ───────────────────────────────────────
/** Fires on every adb plug/unplug once task #3 wires `adb track-devices`. */
export const onDeviceChanged = (cb: (devices: DeviceInfo[]) => void): Promise<UnlistenFn> =>
  listen<DeviceInfo[]>("device-changed", (e) => cb(e.payload));

/** Fires when the server starts/stops from the tray menu. */
export const onServerStatusChanged = (cb: (running: boolean) => void): Promise<UnlistenFn> =>
  listen<boolean>("server-status-changed", (e) => cb(e.payload));

/** Fires with the reason when a start from the tray menu fails. */
export const onServerError = (cb: (message: string) => void): Promise<UnlistenFn> =>
  listen<string>("server-error", (e) => cb(e.payload));

/** Fires once when an unknown device first connects (first-contact, D8).
 *  Payload is `[serial, label]`. The prompt is also derivable from the
 *  `device-changed` snapshot's `known:false` flag; this is the explicit signal. */
export const onNewDevice = (cb: (serial: string, label: string) => void): Promise<UnlistenFn> =>
  listen<[string, string]>("new-device", (e) => cb(e.payload[0], e.payload[1]));
