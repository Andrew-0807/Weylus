import { createSignal, onMount, onCleanup, For, Show, Switch, Match } from "solid-js";
import {
  type ServerStatus,
  type DeviceInfo,
  getStatus,
  listDevices,
  startServer,
  stopServer,
  openDeviceApp,
  onDeviceChanged,
  onServerStatusChanged,
  onServerError,
} from "./api";
import { Section, Button, Notice, say, errText } from "./components/ui";
import { ProfileEditor } from "./components/ProfileEditor";
import { FirstContactPrompt } from "./components/FirstContactPrompt";
import { SettingsSheet } from "./components/SettingsSheet";

type Tab = "devices" | "settings";

/** adb's device states, in words someone can act on. */
const STATE_HINT: Record<string, string> = {
  device: "ready",
  unauthorized: "accept the usb debugging prompt on the tablet",
  offline: "offline, replug the cable",
};

export default function App() {
  // The tab lives in the URL hash, so a reload keeps your place.
  const [tab, setTabSignal] = createSignal<Tab>(location.hash === "#settings" ? "settings" : "devices");
  const setTab = (t: Tab) => {
    setTabSignal(t);
    history.replaceState(null, "", `#${t}`);
  };
  const [status, setStatus] = createSignal<ServerStatus>({ running: false, url: null, access_code: null });
  const [devices, setDevices] = createSignal<DeviceInfo[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [selected, setSelected] = createSignal<string | null>(null);
  const [toggling, setToggling] = createSignal(false);
  const [opening, setOpening] = createSignal<string | null>(null);

  // Escape always leads back to the main view, so no screen can strand you.
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    // Blur first so a half-typed field fires its change (and saves) before the tab unmounts it.
    (document.activeElement as HTMLElement | null)?.blur();
    setTab("devices");
  };
  window.addEventListener("keydown", onKey);
  onCleanup(() => window.removeEventListener("keydown", onKey));

  onMount(async () => {
    const applyDevices = (d: DeviceInfo[]) => {
      setDevices(d);
      if (!d.some((x) => x.serial === selected())) setSelected(d[0]?.serial ?? null);
    };
    // Subscribe first, each on its own: one failing call must not leave the window empty.
    const unlisten = await Promise.all([
      onDeviceChanged(applyDevices),
      onServerStatusChanged(() => getStatus().then(setStatus)),
      onServerError((message) => say(message, false)),
    ]);
    onCleanup(() => unlisten.forEach((u) => u()));
    getStatus()
      .then(setStatus)
      .catch((e) => say(errText(e), false));
    // A device plugged in before the panel subscribed emits no change event.
    listDevices()
      .then(applyDevices)
      .catch((e) => say(errText(e), false))
      .finally(() => setLoaded(true));
  });

  const toggleServer = async () => {
    setToggling(true);
    try {
      setStatus(await (status().running ? stopServer() : startServer()));
    } catch (e) {
      say(errText(e), false);
    } finally {
      setToggling(false);
    }
  };

  const openApp = async (serial: string) => {
    setOpening(serial);
    try {
      setStatus(await openDeviceApp(serial));
      say("opened weylus on the tablet");
    } catch (e) {
      say(errText(e), false);
    } finally {
      setOpening(null);
    }
  };

  const current = () => devices().find((d) => d.serial === selected());

  const tabButton = (t: Tab) => (
    <button
      type="button"
      role="tab"
      id={`tab-${t}`}
      aria-selected={tab() === t}
      aria-controls="panel"
      class="tab"
      onClick={() => setTab(t)}
    >
      {t}
    </button>
  );

  return (
    <div class="app">
      <header class="bar">
        <div class="brand">
          <img src="/weylus-mark.png" alt="" width="24" height="24" />
          <span>weylus</span>
        </div>
        <nav class="tabs" role="tablist" aria-label="Panel">
          {tabButton("devices")}
          {tabButton("settings")}
        </nav>
      </header>

      <main id="panel" role="tabpanel" aria-labelledby={`tab-${tab()}`} class="page">
        <Switch>
          <Match when={tab() === "settings"}>
            <SettingsSheet selectedSerial={selected()} />
          </Match>
          <Match when={tab() === "devices"}>
            <section class="stream" aria-label="Server">
              <div class="stream__text">
                <p class="stream__state">{status().running ? "streaming" : "stopped"}</p>
                <Show
                  when={status().running && status().url}
                  fallback={
                    <p class="stream__where">Start the server, or open the app on a plugged-in tablet.</p>
                  }
                >
                  {/* Not a link: following it would navigate this window away from the panel. */}
                  <p class="stream__where">
                    Open <span class="stream__url num">{status().url}</span> on any tablet on this network.{" "}
                    <button
                      type="button"
                      class="link"
                      onClick={() =>
                        navigator.clipboard
                          .writeText(status().url!)
                          .then(() => say("address copied"), (e) => say(errText(e), false))
                      }
                    >
                      copy
                    </button>
                  </p>
                </Show>
              </div>
              <Button
                variant={status().running ? "quiet" : "primary"}
                busy={toggling()}
                onClick={toggleServer}
              >
                {status().running ? "stop server" : "start server"}
              </Button>
            </section>

            <Section title="devices">
              <Switch>
                <Match when={!loaded()}>
                  <div class="row row--skeleton" aria-label="Looking for tablets" />
                </Match>
                <Match when={!devices().length}>
                  <p class="empty">Plug in a tablet with usb debugging on. It shows up here the moment it connects.</p>
                </Match>
                <Match when={devices().length}>
                  <ul class="devices">
                    <For each={devices()}>
                      {(d) => (
                        <li class="device" classList={{ "is-selected": d.serial === selected() }}>
                          <Show
                            when={d.known}
                            fallback={
                              <FirstContactPrompt
                                device={d}
                                onResolved={() =>
                                  setDevices((ds) =>
                                    ds.map((x) => (x.serial === d.serial ? { ...x, known: true } : x)),
                                  )
                                }
                              />
                            }
                          >
                            <button
                              type="button"
                              class="device__pick"
                              aria-pressed={d.serial === selected()}
                              onClick={() => setSelected(d.serial)}
                            >
                              <span class="device__name">{d.label}</span>
                              <span class="device__meta">
                                {d.serial}, {STATE_HINT[d.state] ?? d.state}
                              </span>
                            </button>
                            <Button
                              disabled={d.state !== "device"}
                              busy={opening() === d.serial}
                              onClick={() => openApp(d.serial)}
                            >
                              {opening() === d.serial ? "opening" : "open app"}
                            </Button>
                          </Show>
                        </li>
                      )}
                    </For>
                  </ul>
                </Match>
              </Switch>
            </Section>

            <Show when={current()?.known && current()}>{(d) => <ProfileEditor device={d()} />}</Show>
          </Match>
        </Switch>
      </main>

      <Notice />
    </div>
  );
}
