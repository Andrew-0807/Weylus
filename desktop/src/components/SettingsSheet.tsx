/** Settings tab: startup, virtual display and driver, Android app, network and access, quality. */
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
  getVirtualDisplay,
  setVirtualDisplay,
  getStatus,
  setAccessCode,
  getQuality,
  setQuality,
  getBarrierStatus,
  getWebPort,
  setWebPort,
} from "../api";
import { Section, Row, Toggle, AsyncButton, say, report, errText } from "./ui";

export function SettingsSheet(props: { selectedSerial: string | null }) {
  const [launchLogin, setLaunchLogin] = createSignal(false);
  const [autoStart, setAuto] = createSignal(false);
  const [startMin, setStartMin] = createSignal(false);
  const [vd, setVd] = createSignal(false);
  const [vdMsg, setVdMsg] = createSignal("");
  const [port, setPort] = createSignal(1701);
  let portTimer: ReturnType<typeof setTimeout> | undefined;
  const [code, setCode] = createSignal("");
  const [quality, setQ] = createSignal<QualitySettings | null>(null);
  const [barrier, setBarrier] = createSignal<BarrierStatus | null>(null);

  onMount(() => {
    // The barrier only matters while a virtual monitor is attached; it is quiet otherwise.
    const poll = () => vd() && getBarrierStatus().then(setBarrier, () => setBarrier(null));
    // All at once, each on its own: one slow or failing read must not hold back the rest.
    const load = <T,>(p: Promise<T>, set: (v: T) => void) =>
      p.then(set).catch((e) => say(errText(e), false));
    load(getLaunchOnLogin(), setLaunchLogin);
    load(getAutoStart(), setAuto);
    load(getStartMinimized(), setStartMin);
    load(getVirtualDisplay(), (v) => {
      setVd(v);
      poll();
    });
    load(getWebPort(), setPort);
    load(getStatus(), (s) => setCode(s.access_code ?? ""));
    load(getQuality(), setQ);

    const id = setInterval(poll, 1500);
    onCleanup(() => clearInterval(id));
  });

  /** A switch whose new value is shown at once and rolled back if saving fails. */
  const saveToggle =
    (set: (v: boolean) => void, save: (v: boolean) => Promise<unknown>) => (v: boolean) => {
      set(v);
      save(v).catch((e) => {
        set(!v);
        say(errText(e), false);
      });
    };

  const barrierLine = (): JSX.Element => {
    const b = barrier();
    if (!b) return "Checking the cursor barrier.";
    if (b.active) return "The cursor stays on your real displays.";
    // armed but the hook thread hasn't installed yet: transient, not a failure.
    if (b.armed) return "Arming the cursor barrier.";
    // not armed with no error = intentionally off (e.g. a device is streaming).
    if (!b.last_error) return "The cursor barrier is off while a tablet streams.";
    return <span class="text-warn">The cursor barrier is not armed: {b.last_error}</span>;
  };

  return (
    <>
      <Section title="startup">
        <Row label="Start on login" sub="Open this panel when you sign in.">
          <Toggle label="Start on login" checked={launchLogin()} onChange={saveToggle(setLaunchLogin, setLaunchOnLogin)} />
        </Row>
        <Row label="Start the server automatically" sub="Begin streaming as soon as the panel opens.">
          <Toggle label="Start the server automatically" checked={autoStart()} onChange={saveToggle(setAuto, setAutoStart)} />
        </Row>
        <Row label="Start minimized to the tray" sub="Launch hidden; open it from the tray icon.">
          <Toggle label="Start minimized to the tray" checked={startMin()} onChange={saveToggle(setStartMin, setStartMinimized)} />
        </Row>
      </Section>

      <Section title="virtual display">
        <Row
          label="Virtual monitor"
          sub={vdMsg() || (vd() ? barrierLine() : "Off detaches it from the desktop. The driver stays installed.")}
        >
          <Toggle
            label="Virtual monitor"
            checked={vd()}
            onChange={async (v) => {
              setVd(v);
              try {
                setVdMsg(await setVirtualDisplay(v));
              } catch (e) {
                setVd(!v); // command rejected (e.g. driver absent): revert
                setVdMsg(errText(e));
              }
            }}
          />
        </Row>
        <Row label="Display driver" sub="Needed for the virtual monitor.">
          <AsyncButton label="install" busyLabel="installing" run={installDriver} />
          <AsyncButton variant="danger" label="uninstall" busyLabel="removing" run={uninstallDriver} />
        </Row>
      </Section>

      <Section title="android app">
        <Row
          label="Weylus for Android"
          sub={props.selectedSerial ? "Installs on the tablet picked under devices." : "Pick a tablet under devices first."}
        >
          <AsyncButton
            label="install"
            busyLabel="installing"
            disabled={!props.selectedSerial}
            run={() => installApk(props.selectedSerial!)}
          />
          <AsyncButton
            variant="danger"
            label="uninstall"
            busyLabel="removing"
            disabled={!props.selectedSerial}
            run={() => uninstallApk(props.selectedSerial!)}
          />
        </Row>
      </Section>

      <Section title="network and access">
        <Row label="Server port" sub="Used for streaming and the usb tunnel." for="port">
          <input
            id="port"
            name="port"
            type="number"
            inputmode="numeric"
            min="1024"
            max="65535"
            class="field field--num num"
            value={port()}
            onInput={(e) => {
              const p = Number(e.currentTarget.value);
              setPort(p);
              // Saved on a typing pause: `change` never fires if the window is hidden or the app quit first.
              clearTimeout(portTimer);
              if (Number.isInteger(p) && p >= 1024 && p <= 65535)
                portTimer = setTimeout(
                  () => setWebPort(p).then(() => say("port saved"), (e) => say(errText(e), false)),
                  700,
                );
            }}
          />
        </Row>
        <Row label="Access code" sub="Leave blank to let any tablet connect." for="code">
          <input
            id="code"
            name="access-code"
            type="text"
            autocomplete="off"
            class="field"
            placeholder="none"
            value={code()}
            onInput={(e) => setCode(e.currentTarget.value)}
            onChange={() => setAccessCode(code() || null).then(() => say("access code saved"), (e) => say(errText(e), false))}
          />
        </Row>
      </Section>

      <Show when={quality()}>
        {(q) => (
          <Section title="quality">
            <Row label="USB link" sub="Steady high quality over the cable; adaptive quality off.">
              <Toggle
                label="USB link"
                checked={q().usb_link}
                onChange={(v) => {
                  const next = { ...q(), usb_link: v };
                  setQ(next);
                  report(setQuality(next));
                }}
              />
            </Row>
            {/* Resolution and fps live in the device's profile: one home for the video settings. */}
          </Section>
        )}
      </Show>
    </>
  );
}
