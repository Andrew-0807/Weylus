import { createSignal, onMount, onCleanup, For, Show } from "solid-js";
import {
  type ServerStatus,
  type DeviceInfo,
  type QualitySettings,
  getStatus,
  getQuality,
  getVirtualDisplay,
  listDevices,
  startServer,
  stopServer,
  setQuality,
  openDeviceApp,
  onDeviceChanged,
  onServerStatusChanged,
  onServerError,
} from "./api";
import { Sheet, Well, Row, Button, StatusPill } from "./components/ui";
import { ProfileEditor } from "./components/ProfileEditor";
import { FirstContactPrompt } from "./components/FirstContactPrompt";
import { SettingsSheet } from "./components/SettingsSheet";

export default function App() {
  const [status, setStatus] = createSignal<ServerStatus>({
    running: false,
    url: null,
    access_code: null,
  });
  const [devices, setDevices] = createSignal<DeviceInfo[]>([]);
  const [selected, setSelected] = createSignal<string | null>(null);
  const [code, setCode] = createSignal("");
  const [quality, setQ] = createSignal<QualitySettings>({ usb_link: false });
  const [vd, setVd] = createSignal(false);
  const [vdMsg, setVdMsg] = createSignal("");
  const [settingsOpen, setSettingsOpen] = createSignal(false);

  onMount(async () => {
    // The virtual monitor's on/off state lives in the OS (a disable persists across reboots),
    // so read it rather than defaulting the toggle to off and lying about it.
    const [s, q, vdOn] = await Promise.all([getStatus(), getQuality(), getVirtualDisplay()]);
    setStatus(s);
    setCode(s.access_code ?? "");
    setQ(q);
    setVd(vdOn);

    const applyDevices = (d: DeviceInfo[]) => {
      setDevices(d);
      if (!selected() && d.length) setSelected(d[0].serial);
    };
    const unlistenDev = await onDeviceChanged(applyDevices);
    // A device plugged in before the panel subscribed emits no change event.
    applyDevices(await listDevices());
    const unlistenSrv = await onServerStatusChanged(async () => setStatus(await getStatus()));
    const unlistenErr = await onServerError(setServerError);
    onCleanup(() => {
      unlistenDev();
      unlistenSrv();
      unlistenErr();
    });
  });

  const [serverError, setServerError] = createSignal<string | null>(null);

  const toggleServer = async () => {
    setServerError(null);
    try {
      if (status().running) {
        setStatus(await stopServer());
      } else {
        setStatus(await startServer());
      }
    } catch (err: any) {
      setServerError(typeof err === "string" ? err : err?.message ?? "Failed to start server");
    }
  };

  const [opening, setOpening] = createSignal(false);
  const [openError, setOpenError] = createSignal<string | null>(null);

  const openApp = async () => {
    const serial = selected();
    if (!serial) return;
    setOpening(true);
    setOpenError(null);
    try {
      setStatus(await openDeviceApp(serial));
    } catch (err: any) {
      setOpenError(typeof err === "string" ? err : err?.message ?? "Failed to open the app");
    } finally {
      setOpening(false);
    }
  };

  const patchQuality = (p: Partial<QualitySettings>) => {
    const next = { ...quality(), ...p };
    setQ(next);
    setQuality(next).catch((e) => setServerError(String(e)));
  };

  const current = () => devices().find((d) => d.serial === selected());
  const unknown = () => devices().filter((d) => !d.known);

  const serverPill = () =>
    status().running
      ? { state: "ok" as const, label: "Running" }
      : { state: "idle" as const, label: "Stopped" };

  return (
    <Sheet>
      {/* Header */}
      <header class="flex items-center justify-between">
        <div class="flex items-center gap-2">
          <img src="/weylus-mark.png" alt="" class="h-6 w-6" />
          <span class="text-base font-semibold">Weylus</span>
        </div>
        <div class="flex items-center gap-2">
          <StatusPill {...serverPill()} />
          <button
            aria-label="Settings"
            class="text-fg-muted hover:text-fg transition-colors duration-200"
            onClick={() => setSettingsOpen(true)}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor"
              stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
          </button>
        </div>
      </header>

      <Show when={settingsOpen()}>
        <SettingsSheet
          onClose={() => setSettingsOpen(false)}
          selectedSerial={selected()}
          code={code()}
          setCode={setCode}
          quality={quality()}
          patchQuality={patchQuality}
          vd={vd()}
          setVd={setVd}
          vdMsg={vdMsg()}
          setVdMsg={setVdMsg}
        />
      </Show>

      {/* First-contact prompts (D8) */}
      <For each={unknown()}>
        {(d) => (
          <FirstContactPrompt
            device={d}
            onResolved={() =>
              setDevices((ds) => ds.map((x) => (x.serial === d.serial ? { ...x, known: true } : x)))
            }
          />
        )}
      </For>

      {/* Server and Devices sit side by side when the column is wide and stack
          when it is narrow (auto-fit, no breakpoints). Profile stays full width. */}
      <div class="grid grid-cols-[repeat(auto-fit,minmax(min(300px,100%),1fr))] gap-x-8 gap-y-6">
      {/* Server */}
      <Well title="Server">
        <Row label="Weylus server" sub={status().running ? "streaming" : "idle"}>
          <Button variant={status().running ? "danger" : "primary"} onClick={toggleServer}>
            {status().running ? "Stop" : "Start"}
          </Button>
        </Row>
        <Show when={serverError()}>
          <div class="flex items-center justify-between py-2 text-xs text-err">
            <span class="break-all">{serverError()}</span>
            <button class="ml-2 hover:opacity-75 font-bold cursor-pointer" onClick={() => setServerError(null)}>✕</button>
          </div>
        </Show>
        <Show when={status().running && status().url}>
          <Row label="Connect at">
            <a class="break-all text-sm font-medium text-accent tnum" href={status().url!}>
              {status().url}
            </a>
          </Row>
          {/* ponytail: QR image dropped — the URL is the load-bearing connect
              info and the tablet client renders its own QR. Add an offline QR
              here (e.g. `qrcode` npm) only if scanning off the desktop panel is
              actually wanted. */}
        </Show>
      </Well>

      {/* Devices + per-device profile */}
      <Well title="Devices">
        <Show
          when={devices().length}
          fallback={
            <Row sub="Plug in a device with USB debugging on — it appears here instantly." />
          }
        >
          <Row label="Device">
            <select
              class="max-w-full rounded-small bg-well px-2 py-1 text-sm text-fg"
              value={selected() ?? ""}
              onChange={(e) => setSelected(e.currentTarget.value)}
            >
              <For each={devices()}>
                {(d) => <option value={d.serial}>{d.label}</option>}
              </For>
            </select>
            <Button
              variant="primary"
              disabled={opening() || current()?.state !== "device"}
              onClick={openApp}
            >
              {opening() ? "Opening..." : "Open app"}
            </Button>
          </Row>
          <Show when={openError()}>
            <div class="break-all py-2 text-xs text-err">{openError()}</div>
          </Show>
        </Show>
      </Well>
      </div>

      <Show when={current()}>
        {(d) => <ProfileEditor device={d()} />}
      </Show>
    </Sheet>
  );
}
