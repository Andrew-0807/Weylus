/** Per-device Profile editor: source × input × video axes (profile.rs),
 *  with the three presets (Drawing / Second Display / Custom). */
import { createSignal, For, Show, createEffect, onMount } from "solid-js";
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
  listMonitors,
} from "../api";
import { Well, Row, Button, Toggle } from "./ui";

const SOURCES: { v: Source; label: string }[] = [
  { v: "primary", label: "Mirror monitor" },
  { v: "virtual", label: "Virtual (extend)" },
  { v: "virtual-sole", label: "Virtual only (headless)" },
];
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
  const [saved, setSaved] = createSignal(false);
  const [customSaved, setCustomSaved] = createSignal(false);

  onMount(async () => {
    try {
      const mons = await listMonitors();
      setMonitors(mons);
    } catch (e) {
      console.warn("Failed to load monitors", e);
    }
  });

  // Reload the device's profile whenever the selected device changes.
  createEffect(() => {
    const serial = props.device.serial;
    getProfile(serial).then(setLocal);
  });

  const patch = (p: Partial<Profile>) => {
    setLocal({ ...profile(), ...p });
    setSaved(false);
    setCustomSaved(false);
  };
  const patchVideo = (v: Partial<Profile["video"]>) =>
    patch({ video: { ...profile().video, ...v } });

  const applyPreset = (name: string) => {
    const presets = getPresets();
    if (presets[name]) {
      setLocal({ ...presets[name] });
      setSaved(false);
      setCustomSaved(false);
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

      <div class="flex flex-col gap-1.5 px-3 py-2.5">
        <span class="text-sm text-fg">Source</span>
        <Segmented value={profile().source} options={SOURCES} onChange={(v) => patch({ source: v })} />
      </div>

      <Show when={profile().source === "primary" && monitors().length > 0}>
        <Row label="Target monitor" sub="select which physical display to mirror">
          <select
            class="rounded-small bg-well px-2 py-1 text-sm text-fg"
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

      <div class="flex flex-col gap-1.5 px-3 py-2.5">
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

      <div class="flex flex-wrap items-center justify-between gap-2 px-3 py-2.5">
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
