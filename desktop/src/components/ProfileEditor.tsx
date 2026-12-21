/** Per-device profile: source, input and video (profile.rs), with the
 *  three presets (Drawing, Second Display, Custom). */
import { createSignal, For, Show, createEffect, onCleanup, onMount } from "solid-js";
import {
  type Profile,
  type Source,
  type Input,
  type DeviceInfo,
  type MonitorInfo,
  getPresets,
  saveCustomPreset,
  getProfile,
  setProfile,
  applyProfile,
  onProfileChanged,
  listMonitors,
  getPanelSize,
  setAutoConnect,
} from "../api";
import { Section, Row, Button, Segmented, Toggle, say, errText } from "./ui";

const SOURCES: { v: Source; label: string }[] = [
  { v: "primary", label: "Mirror monitor" },
  { v: "virtual", label: "Virtual (extend)" },
  { v: "virtual-sole", label: "Virtual only (headless)" },
];
const DOWNSCALE: { v: string; label: string }[] = [
  { v: "1", label: "native" },
  { v: "1.5", label: "1.5× smaller" },
  { v: "2", label: "2× smaller" },
];

/** Panel size divided by `factor`, rounded to even pixels (video codecs need even sizes). */
const scaled = ([w, h]: [number, number], factor: number) => ({
  width: Math.round(w / factor / 2) * 2,
  height: Math.round(h / factor / 2) * 2,
});

const INPUTS: { v: Input; label: string }[] = [
  { v: "none", label: "None (passive)" },
  { v: "pointer", label: "Touch / pointer" },
  { v: "stylus", label: "Stylus (pressure)" },
];

export function ProfileEditor(props: { device: DeviceInfo }) {
  const [profile, setLocal] = createSignal<Profile>(getPresets().Drawing);
  const [monitors, setMonitors] = createSignal<MonitorInfo[]>([]);
  const [panel, setPanel] = createSignal<[number, number] | null>(null);
  const [saved, setSaved] = createSignal(false);
  const [customSaved, setCustomSaved] = createSignal(false);
  const [live, setLive] = createSignal({ msg: "", ok: true });
  let liveTimer: ReturnType<typeof setTimeout> | undefined;

  onMount(async () => {
    const unlisten = await onProfileChanged((serial) => {
      if (serial !== props.device.serial) return;
      clearTimeout(liveTimer);
      getProfile(serial).then(setLocal, (e) => say(errText(e), false));
      setLive({ msg: "Updated from the tablet", ok: true });
    });
    onCleanup(unlisten);
    try {
      const mons = await listMonitors();
      setMonitors(mons);
    } catch (e) {
      say(`Could not list monitors: ${errText(e)}`, false);
    }
  });
  onCleanup(() => clearTimeout(liveTimer));

  // Reload the device's profile whenever the selected device changes.
  createEffect(() => {
    const serial = props.device.serial;
    clearTimeout(liveTimer);
    setLive({ msg: "", ok: true });
    getProfile(serial).then(setLocal, (e) => say(errText(e), false));
    setPanel(null);
    getPanelSize(serial)
      .then(setPanel)
      .catch((e) => say(`Could not read the tablet's screen size: ${errText(e)}`, false));
  });

  // The Downscale option the current size matches, or "" for a custom size.
  const downscale = () => {
    const p = panel();
    const { width, height } = profile().video;
    return (
      DOWNSCALE.find((d) => {
        const s = p && scaled(p, +d.v);
        return s && s.width === width && s.height === height;
      })?.v ?? ""
    );
  };

  // Waits for typing to pause so a half-entered number never reaches the stream.
  const scheduleLiveApply = () => {
    clearTimeout(liveTimer);
    const serial = props.device.serial;
    const next = profile();
    const { width, height, fps } = next.video;
    if (width < 640 || width > 4096 || height < 480 || height > 2160 || fps < 1 || fps > 244) {
      setLive({ msg: "Use 640-4096 x 480-2160 at 1-244 fps", ok: false });
      return;
    }
    setLive({ msg: "", ok: true });
    liveTimer = setTimeout(async () => {
      try {
        const applied = await applyProfile(serial, next);
        setLive({ msg: applied ? "Applied to the running stream" : "", ok: true });
      } catch (e) {
        setLive({ msg: String(e), ok: false });
      }
    }, 700);
  };

  const patch = (p: Partial<Profile>) => {
    setLocal({ ...profile(), ...p });
    setSaved(false);
    setCustomSaved(false);
    scheduleLiveApply();
  };
  const patchVideo = (v: Partial<Profile["video"]>) =>
    patch({ video: { ...profile().video, ...v } });

  const applyPreset = (name: string) => {
    const presets = getPresets();
    if (presets[name]) {
      setLocal({ ...presets[name], auto_connect: profile().auto_connect });
      setSaved(false);
      setCustomSaved(false);
      scheduleLiveApply();
    }
  };

  const save = async () => {
    try {
      await setProfile(props.device.serial, profile());
      setSaved(true);
      setTimeout(() => setSaved(false), 2500);
    } catch (e) {
      say(errText(e), false);
    }
  };

  const saveAsCustom = () => {
    saveCustomPreset(profile());
    setCustomSaved(true);
    setTimeout(() => setCustomSaved(false), 2500);
  };

  const num = (id: string, label: string, value: number, set: (n: number) => void) => (
    <input
      id={id}
      name={id}
      type="number"
      inputmode="numeric"
      aria-label={label}
      class="field field--num num"
      value={value}
      onInput={(e) => set(+e.currentTarget.value)}
    />
  );

  return (
    <Section
      title={
        <>
          profile for <span class="proper">{props.device.label}</span>
        </>
      }
    >
      <Row label="Open the app when plugged in" sub="Off: nothing is sent to this device until you press open app.">
        <Toggle
          label="Open the app when plugged in"
          checked={profile().auto_connect ?? true}
          onChange={(on) => {
            const was = profile().auto_connect;
            setLocal({ ...profile(), auto_connect: on });
            setAutoConnect(props.device.serial, on).catch((e) => {
              setLocal({ ...profile(), auto_connect: was });
              say(errText(e), false);
            });
          }}
        />
      </Row>

      <Row label="Start from" sub="Fills in the settings below.">
        <For each={Object.keys(getPresets())}>
          {(name) => <Button onClick={() => applyPreset(name)}>{name}</Button>}
        </For>
      </Row>

      <Row label="Source">
        <Segmented name="source" label="Source" value={profile().source} options={SOURCES} onChange={(v) => patch({ source: v })} />
      </Row>

      <Show when={profile().source === "primary" && monitors().length > 0}>
        <Row label="Monitor to mirror" for="monitor">
          <select
            id="monitor"
            name="monitor"
            class="field"
            value={profile().monitor ?? monitors()[0]?.id}
            onChange={(e) => patch({ monitor: e.currentTarget.value })}
          >
            <For each={monitors()}>{(m) => <option value={m.id}>{m.label}</option>}</For>
          </select>
        </Row>
      </Show>

      <Row label="Input">
        <Segmented name="input" label="Input" value={profile().input} options={INPUTS} onChange={(v) => patch({ input: v })} />
      </Row>

      <Row label="Resolution" for="width">
        {num("width", "Width", profile().video.width, (width) => patchVideo({ width }))}
        <span class="times" aria-hidden="true">×</span>
        {num("height", "Height", profile().video.height, (height) => patchVideo({ height }))}
      </Row>

      <Show when={panel()}>
        {(p) => (
          <Row label="Scale" sub={`The tablet's panel is ${p()[0]}×${p()[1]}. Smaller streams faster.`}>
            <Segmented
              name="scale"
              label="Scale"
              value={downscale()}
              options={DOWNSCALE}
              onChange={(v) => patchVideo(scaled(p(), +v))}
            />
          </Row>
        )}
      </Show>

      <Row label="Frame rate" sub="Frames per second." for="fps">
        {num("fps", "Frame rate", profile().video.fps, (fps) => patchVideo({ fps }))}
      </Row>

      <div class="row row--actions">
        <p role="status" class="row__sub" classList={{ "text-error": !live().ok }}>
          {live().msg}
        </p>
        <div class="row__ctl">
          <Button onClick={saveAsCustom}>{customSaved() ? "saved as custom" : "save as custom preset"}</Button>
          <Button variant="primary" onClick={save}>
            {saved() ? "profile saved" : "save profile"}
          </Button>
        </div>
      </div>
    </Section>
  );
}
