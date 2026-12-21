/** First-contact prompt (D8): a new device asks once what it is for; the choice is saved
 *  as its Profile and never asked again. Dismissible. */
import { createSignal, For } from "solid-js";
import { getPresets, resolveNewDevice, type DeviceInfo } from "../api";
import { Button, say, errText } from "./ui";

export function FirstContactPrompt(props: { device: DeviceInfo; onResolved: () => void }) {
  const [busy, setBusy] = createSignal<string | null>(null);

  const choose = async (preset: string) => {
    const presets = getPresets();
    setBusy(preset);
    try {
      // Persist the preset AND re-launch the shell in that role (watcher).
      await resolveNewDevice(props.device.serial, presets[preset] ?? presets.Drawing);
      props.onResolved();
    } catch (e) {
      say(errText(e), false);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div class="first-contact">
      <p class="device__pick">
        <span class="device__name">{props.device.label}</span>
        <span class="device__meta">New tablet. What is it for?</span>
      </p>
      <div class="first-contact__choices">
        <For each={["Drawing", "Second Display", "Custom"]}>
          {(name) => (
            <Button disabled={!!busy()} busy={busy() === name} onClick={() => choose(name)}>
              {name}
            </Button>
          )}
        </For>
        <button type="button" class="link" onClick={props.onResolved}>
          not now
        </button>
      </div>
    </div>
  );
}
