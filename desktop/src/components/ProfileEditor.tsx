/** Per-device Profile editor: source × input × video axes (profile.rs),
 *  with the three presets (Drawing / Second Display / Custom). */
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
} from "../api";
import { Well, Row, Button, Toggle } from "./ui";

const SOURCES: { v: Source; label: string }[] = [
  { v: "primary", label: "Mirror monitor" },
  { v: "virtual", label: "Virtual (extend)" },
  { v: "virtual-sole", label: "Virtual only (headless)" },
];
const DOWNSCALE: { v: string; label: string }[] = [
  { v: "1", label: "None" },
  { v: "1.5", label: "1.5x" },
  { v: "2", label: "2x" },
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

function Segmented<T extends string>(props: {
  value: T;
  options: { v: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <div class="flex flex-wrap gap-1.5">
      <For each={props.options}>
        {(o) => (
          <button
            onClick={() => props.onChange(o.v)}
            class={`rounded-small px-2.5 py-1.5 text-xs transition-colors duration-200 ${
              props.value === o.v ? "bg-accent text-white" : "bg-well text-fg hover:bg-well-hover"
            }`}
          >
            {o.label}
          </button>
        )}
      </For>
    </div>
  );
}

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
      getProfile(serial).then(setLocal);
      setLive({ msg: "Updated from the tablet", ok: true });
    });
    onCleanup(unlisten);
    try {
      const mons = await listMonitors();
      setMonitors(mons);
    } catch (e) {
      console.warn("Failed to load monitors", e);
    }
  });
  onCleanup(() => clearTimeout(liveTimer));

  // Reload the device's profile whenever the selected device changes.
  createEffect(() => {
    const serial = props.device.serial;
    clearTimeout(liveTimer);
    setLive({ msg: "", ok: true });
    getProfile(serial).then(setLocal);
    setPanel(null);
    getPanelSize(serial)
      .then(setPanel)
      .catch((e) => console.warn("Failed to read the tablet panel size", e));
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
      setLocal({ ...presets[name] });
      setSaved(false);
      setCustomSaved(false);
      scheduleLiveApply();
    }
  };

  const save = async () => {
    await setProfile(props.device.serial, profile());
    setSaved(true);
    setTimeout(() => setSaved(false), 2500);
  };

  const saveAsCustom = () => {
    saveCustomPreset(profile());
    setCustomSaved(true);
    setTimeout(() => setCustomSaved(false), 2500);
  };

  const currentPresets = () => getPresets();

  return (
    <Well title={`Profile — ${props.device.label}`}>
      <Row label="Preset" sub="quick starting points">
        <div class="flex flex-wrap gap-1.5">
          <For each={Object.keys(currentPresets())}>
            {(name) => (
              <Button variant="ghost" onClick={() => applyPreset(name)}>
                {name}
              </Button>
            )}
          </For>
        </div>
      </Row>

      <div class="flex flex-col gap-1.5 py-2.5">
        <span class="text-sm text-fg">Source</span>
        <Segmented value={profile().source} options={SOURCES} onChange={(v) => patch({ source: v })} />
      </div>

      <Show when={profile().source === "primary" && monitors().length > 0}>
        <Row label="Target monitor" sub="select which physical display to mirror">
          <select
            class="max-w-full rounded-small bg-well px-2 py-1 text-sm text-fg"
            value={profile().monitor ?? (monitors()[0]?.id || "DISPLAY1")}
            onChange={(e) => patch({ monitor: e.currentTarget.value })}
          >
            <For each={monitors()}>
              {(m) => (
                <option value={m.id}>
                  {m.label}
                </option>
              )}
            </For>
          </select>
        </Row>
      </Show>

      <div class="flex flex-col gap-1.5 py-2.5">
        <span class="text-sm text-fg">Input</span>
        <Segmented value={profile().input} options={INPUTS} onChange={(v) => patch({ input: v })} />
      </div>

      <Row label="Resolution">
        <input
          type="number"
          class="tnum w-16 rounded-small bg-well px-2 py-1 text-right text-sm text-fg"
          value={profile().video.width}
          onInput={(e) => patchVideo({ width: +e.currentTarget.value })}
        />
        <span class="text-fg-muted">×</span>
        <input
          type="number"
          class="tnum w-16 rounded-small bg-well px-2 py-1 text-right text-sm text-fg"
          value={profile().video.height}
          onInput={(e) => patchVideo({ height: +e.currentTarget.value })}
        />
      </Row>

      <Show when={panel()}>
        {(p) => (
          <>
            <Row label="Native" sub="the tablet's panel size">
              <Button variant="ghost" onClick={() => patchVideo(scaled(p(), 1))}>
                {`Native (${p()[0]}×${p()[1]})`}
              </Button>
            </Row>
            <Row label="Downscale" sub="same aspect ratio, faster stream">
              <Segmented
                value={downscale()}
                options={DOWNSCALE}
                onChange={(v) => patchVideo(scaled(p(), +v))}
              />
            </Row>
          </>
        )}
      </Show>

      <Row label="Frame rate" sub="target fps">
        <input
          type="number"
          class="tnum w-16 rounded-small bg-well px-2 py-1 text-right text-sm text-fg"
          value={profile().video.fps}
          onInput={(e) => patchVideo({ fps: +e.currentTarget.value })}
        />
      </Row>

      <Row label="Preserve aspect ratio" sub="letterbox to prevent distortion">
        <Toggle
          checked={profile().video.letterbox}
          onChange={(v) => patchVideo({ letterbox: v })}
        />
      </Row>

      <Show when={live().msg}>
        <div role="status" class={`py-2 text-xs ${live().ok ? "text-ok" : "text-err"}`}>
          {live().msg}
        </div>
      </Show>

      <div class="flex flex-wrap items-center justify-between gap-2 py-2.5">
        <Button variant="ghost" onClick={saveAsCustom}>
          <Show when={customSaved()} fallback="Save as Custom preset">
            Custom preset saved ✓
          </Show>
        </Button>

        <Button variant="primary" onClick={save}>
          <Show when={saved()} fallback="Save profile">
            Profile saved ✓
          </Show>
        </Button>
      </div>
    </Well>
  );
}
