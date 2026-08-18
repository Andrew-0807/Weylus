/** First-contact prompt (D8): "New device <name> — [Drawing] [Second Display] [Custom]".
 *  Shown once per unknown device; the choice is saved as its Profile and never
 *  asked again. Dismissible. */
import { getPresets, resolveNewDevice, type DeviceInfo } from "../api";
import { Button } from "./ui";

export function FirstContactPrompt(props: {
  device: DeviceInfo;
  onResolved: () => void;
}) {
  const choose = async (preset: string) => {
    const presets = getPresets();
    const target = presets[preset] ?? presets.Drawing;
    // Persist the preset AND re-launch the shell in that role (watcher).
    await resolveNewDevice(props.device.serial, target);
    props.onResolved();
  };

  return (
    <div class="rounded-well bg-accent-dim p-3 flex flex-col gap-2.5">
      <div class="flex items-start justify-between gap-2">
        <div class="flex flex-col">
          <span class="text-sm font-medium text-fg">New device</span>
          <span class="text-xs text-fg-secondary">{props.device.label}</span>
        </div>
        <button
          class="text-fg-muted hover:text-fg text-lg leading-none"
          aria-label="Dismiss"
          onClick={props.onResolved}
        >
          ×
        </button>
      </div>
      <div class="flex flex-wrap gap-2">
        <Button variant="primary" onClick={() => choose("Drawing")}>
          Drawing
        </Button>
        <Button variant="ghost" onClick={() => choose("Second Display")}>
          Second Display
        </Button>
        <Button variant="ghost" onClick={() => choose("Custom")}>
          Custom
        </Button>
      </div>
    </div>
  );
}
