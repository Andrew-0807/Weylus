// Browser-only preview backend: `npm run dev` outside Tauri has no IPC, so every
// command would reject. Never bundled into the app (main.tsx imports it in DEV only).
// `?empty` shows the no-device state, `?new` adds a first-contact device, `?running` starts streaming.
import { mockIPC } from "@tauri-apps/api/mocks";

const q = new URLSearchParams(location.search);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let running = q.has("running");
let vd = true;

const devices = q.has("empty")
  ? []
  : [
      { serial: "R52W70ABC", label: "Galaxy Tab S9", state: "device", known: true },
      ...(q.has("new") ? [{ serial: "HT7A1B", label: "Pixel Tablet", state: "device", known: false }] : []),
    ];
const status = () => ({
  running,
  url: running ? "http://192.168.1.42:1701" : null,
  access_code: null,
});
const profile = {
  source: "virtual",
  input: "stylus",
  video: { width: 2560, height: 1600, fps: 120, letterbox: true },
};

mockIPC(
  async (cmd, args: any) => {
    switch (cmd) {
      case "get_status":
        return status();
      case "start_server":
        await sleep(400);
        running = true;
        return status();
      case "stop_server":
        running = false;
        return status();
      case "open_device_app":
        await sleep(900);
        running = true;
        return status();
      case "list_devices":
        return devices;
      case "list_monitors":
        return [
          { id: "DISPLAY1", label: "Display 1 (2560×1440)", is_virtual: false },
          { id: "DISPLAY2", label: "Display 2 (2560×1600) [Virtual Display]", is_virtual: true },
        ];
      case "get_profile":
        return structuredClone(profile);
      case "get_panel_size":
        return [2560, 1600];
      case "apply_profile":
        return running;
      case "get_quality":
        return { usb_link: true, adaptive: false, width: 2560, height: 1600, fps: 120 };
      case "get_virtual_display":
        return vd;
      case "set_virtual_display":
        vd = args.enabled;
        return vd ? "Virtual monitor attached" : "Virtual monitor detached";
      case "get_barrier_status":
        return { armed: true, active: true, last_error: null };
      case "get_web_port":
        return 1701;
      case "get_launch_on_login":
      case "get_auto_start":
        return true;
      case "get_start_minimized":
        return false;
      case "install_apk":
      case "install_driver":
        await sleep(1500);
        return "Installed";
      case "uninstall_apk":
      case "uninstall_driver":
        await sleep(1000);
        throw "Not installed";
      default:
        return null;
    }
  },
  { shouldMockEvents: true },
);
