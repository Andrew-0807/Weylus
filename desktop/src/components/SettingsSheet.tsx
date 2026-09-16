/** Consolidated Settings overlay (Luminous Glass): startup, virtual display /
 *  driver + barrier status, Android app install, plus access code & quality. */
import { createSignal, onCleanup, onMount, Show, type JSX } from "solid-js";
import {
  type BarrierStatus,
  type QualitySettings,
  installApk,
  uninstallApk,
  installDriver,
  uninstallDriver,
  getAutoStart,
  setAutoStart,
  getLaunchOnLogin,
  setLaunchOnLogin,
  getStartMinimized,
  setStartMinimized,
  setVirtualDisplay,
  setAccessCode,
  getBarrierStatus,
  getWebPort,
  setWebPort,
} from "../api";
import { Well, Row, Button, Toggle, StatusPill } from "./ui";

/** Button that awaits an async op, shows an in-flight/disabled state, and
 *  surfaces the resolved string (or error) inline below the row. */
function AsyncButton(props: {
  variant?: "primary" | "ghost" | "danger";
  disabled?: boolean;
  label: string;
  run: () => Promise<string>;
  onResult: (msg: string, ok: boolean) => void;
}) {
  const [busy, setBusy] = createSignal(false);
  const click = async () => {
    setBusy(true);
    try {
      props.onResult(await props.run(), true);
    } catch (e) {
      props.onResult(String((e as any)?.message ?? e), false);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button variant={props.variant ?? "ghost"} disabled={busy() || props.disabled} onClick={click}>
      {busy() ? "…" : props.label}
    </Button>
  );
}

/** Small inline result line under an action group. */
function Feedback(props: { msg: string; ok: boolean }) {
  return (
    <Show when={props.msg}>
      <div class={`px-3 pb-2 text-xs ${props.ok ? "text-ok" : "text-err"}`}>{props.msg}</div>
    </Show>
  );
}

export function SettingsSheet(props: {
  onClose: () => void;
  selectedSerial: string | null;
  code: string;
  setCode: (v: string) => void;
  quality: QualitySettings;
  patchQuality: (p: Partial<QualitySettings>) => void;
  vd: boolean;
  setVd: (v: boolean) => void;
  vdMsg: string;
  setVdMsg: (v: string) => void;
}) {
  const [launchLogin, setLaunchLogin] = createSignal(false);
  const [autoStart, setAuto] = createSignal(false);
  const [startMin, setStartMin] = createSignal(false);
  const [port, setPort] = createSignal(1701);
  const [portError, setPortError] = createSignal<string | null>(null);

  const [driverMsg, setDriverMsg] = createSignal({ msg: "", ok: true });
  const [apkMsg, setApkMsg] = createSignal({ msg: "", ok: true });
  const [barrier, setBarrier] = createSignal<BarrierStatus | null>(null);

  onMount(async () => {
    setLaunchLogin(await getLaunchOnLogin());
    setAuto(await getAutoStart());
    setStartMin(await getStartMinimized());
    setPort(await getWebPort());

    const poll = async () => setBarrier(await getBarrierStatus());
    poll();
    const id = setInterval(poll, 1500);
    onCleanup(() => clearInterval(id));
  });

  const barrierLine = (): JSX.Element => {
    if (!props.vd) return <span class="text-fg-muted">No virtual display active.</span>;
    const b = barrier();
    if (!b) return <span class="text-fg-muted">Checking cursor barrier…</span>;
    if (b.active) return <StatusPill state="ok" label="Cursor locked to real displays" />;
    // armed but the hook thread hasn't installed yet — transient, not a failure.
    if (b.armed) return <span class="text-fg-muted">Arming cursor barrier…</span>;
    // not armed with no error = intentionally off (e.g. a device is streaming).
    if (!b.last_error) return <span class="text-fg-muted">Cursor barrier inactive.</span>;
    return (
      <span class="inline-flex items-center gap-1.5 text-xs font-medium text-warn">
        <span class="h-2 w-2 rounded-full bg-current" />
        Not armed — {b.last_error}
      </span>
    );
  };

  return (
    <div
      class="fixed inset-0 z-50 flex items-start justify-center p-3 overflow-y-auto
             bg-black/30 backdrop-blur-sm"
      onClick={props.onClose}
    >
      <div
        class="w-full max-w-md rounded-sheet bg-glass shadow-sheet
               p-4 flex flex-col gap-3 backdrop-blur-glass backdrop-saturate-150 my-3"
        style={{ animation: "sheet-in 440ms cubic-bezier(0.32,0.72,0,1)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <header class="flex items-center justify-between px-1">
          <span class="text-base font-semibold">Settings</span>
          <button
            class="text-fg-muted hover:text-fg text-xl leading-none"
            aria-label="Close settings"
            onClick={props.onClose}
          >
            ×
          </button>
        </header>

        {/* Startup */}
        <Well title="Startup">
          <Row label="Start on login" sub="launch the app on Windows login">
            <Toggle
              checked={launchLogin()}
              onChange={(v) => {
                setLaunchLogin(v);
                setLaunchOnLogin(v);
              }}
            />
          </Row>
          <Row label="Start server automatically" sub="begin streaming when the app opens">
            <Toggle
              checked={autoStart()}
              onChange={(v) => {
                setAuto(v);
                setAutoStart(v);
              }}
            />
          </Row>
          <Row label="Start minimized to tray" sub="launch hidden; open from the tray icon">
            <Toggle
              checked={startMin()}
              onChange={(v) => {
                setStartMin(v);
                setStartMinimized(v);
              }}
            />
          </Row>
        </Well>

        {/* Virtual display / driver */}
        <Well title="Virtual display">
          <Row
            label="Virtual monitor"
            sub={props.vdMsg || "off detaches it from the desktop; driver stays installed"}
          >
            <Toggle
              checked={props.vd}
              onChange={async (v) => {
                props.setVd(v);
                try {
                  props.setVdMsg(await setVirtualDisplay(v));
                } catch (e) {
                  props.setVd(!v); // command rejected (e.g. driver absent) — revert
                  props.setVdMsg(String((e as any)?.message ?? e));
                }
              }}
            />
          </Row>
          <Row label="Display driver" sub="required for the virtual monitor">
            <div class="flex gap-2">
              <AsyncButton
                variant="primary"
                label="Install"
                run={installDriver}
                onResult={(msg, ok) => setDriverMsg({ msg, ok })}
              />
              <AsyncButton
                variant="danger"
                label="Uninstall"
                run={uninstallDriver}
                onResult={(msg, ok) => setDriverMsg({ msg, ok })}
              />
            </div>
          </Row>
          <Feedback msg={driverMsg().msg} ok={driverMsg().ok} />
          <div class="px-3 pb-2.5 pt-1 text-xs">{barrierLine()}</div>
        </Well>

        {/* Android app */}
        <Well title="Android app">
          <Row
            label="Weylus APK"
            sub={props.selectedSerial ? "install on the selected device" : "select a device first"}
          >
            <div class="flex gap-2">
              <AsyncButton
                variant="primary"
                label="Install"
                disabled={!props.selectedSerial}
                run={() => installApk(props.selectedSerial!)}
                onResult={(msg, ok) => setApkMsg({ msg, ok })}
              />
              <AsyncButton
                variant="danger"
                label="Uninstall"
                disabled={!props.selectedSerial}
                run={() => uninstallApk(props.selectedSerial!)}
                onResult={(msg, ok) => setApkMsg({ msg, ok })}
              />
            </div>
          </Row>
          <Feedback msg={apkMsg().msg} ok={apkMsg().ok} />
        </Well>

        {/* Network & Access */}
        <Well title="Network & Access">
          <Row label="Server port" sub="web streaming & USB tunnel port">
            <input
              type="number"
              min="1024"
              max="65535"
              class="w-24 rounded-small bg-well px-2 py-1 text-sm text-fg"
              value={port()}
              onInput={(e) => setPort(Number(e.currentTarget.value))}
              onChange={async () => {
                setPortError(null);
                try {
                  await setWebPort(port());
                } catch (e: any) {
                  setPortError(typeof e === "string" ? e : e?.message ?? "Invalid port");
                }
              }}
            />
          </Row>
          <Show when={portError()}>
            <div class="text-xs text-danger">{portError()}</div>
          </Show>
          <Row label="Access code" sub="blank = open access">
            <input
              type="text"
              class="w-32 rounded-small bg-well px-2 py-1 text-sm text-fg"
              placeholder="none"
              value={props.code}
              onInput={(e) => props.setCode(e.currentTarget.value)}
              onChange={() => setAccessCode(props.code || null)}
            />
          </Row>
        </Well>

        {/* Quality */}
        <Well title="Quality">
          <Row label="USB link" sub="steady high quality, adaptive off">
            <Toggle
              checked={props.quality.usb_link}
              onChange={(v) =>
                props.patchQuality({ usb_link: v, adaptive: v ? false : props.quality.adaptive })
              }
            />
          </Row>
          <Row label="Adaptive quality" sub="scale to bandwidth">
            <Toggle
              checked={props.quality.adaptive}
              disabled={props.quality.usb_link}
              onChange={(v) => props.patchQuality({ adaptive: v })}
            />
          </Row>
          {/* Resolution / fps live in the per-device Profile editor — the single
              home for the video axis. No read-only echo here (it could silently
              disagree with the active device's Profile). */}
        </Well>
      </div>
    </div>
  );
}
