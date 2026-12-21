/** Graphite amber primitives (DESIGN.md): hairline sections, pill controls, one shared notice line. */
import { createSignal, For, type JSX, type ParentProps, Show, splitProps } from "solid-js";

/** Readable text of whatever a Tauri command rejected with. */
export const errText = (e: unknown) => (typeof e === "string" ? e : String((e as any)?.message ?? e));

// One status line for the whole window, so a failed save is never silent.
const [notice, setNotice] = createSignal<{ msg: string; ok: boolean } | null>(null);
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
export function say(msg: string, ok = true) {
  clearTimeout(noticeTimer);
  setNotice({ msg, ok });
  if (ok) noticeTimer = setTimeout(() => setNotice(null), 4000);
}
/** Runs a fire-and-forget command; reports a rejection instead of dropping it. */
export const report = (p: Promise<unknown>) => p.catch((e) => say(errText(e), false));

export function Notice() {
  return (
    <div class="notice" role="status" aria-live="polite">
      <Show when={notice()}>
        {(n) => (
          <p class="notice__line" classList={{ "is-error": !n().ok }}>
            <span>{n().msg}</span>
            <button type="button" class="link" onClick={() => setNotice(null)}>
              dismiss
            </button>
          </p>
        )}
      </Show>
    </div>
  );
}

/** A titled group of rows parted by hairlines. */
export function Section(props: ParentProps<{ title: JSX.Element; aside?: JSX.Element }>) {
  return (
    <section class="section">
      <header class="section__head">
        <h2>{props.title}</h2>
        {props.aside}
      </header>
      <div class="rows">{props.children}</div>
    </section>
  );
}

/** A labelled row; the control sits right and wraps under the label when the window is narrow. */
export function Row(props: ParentProps<{ label?: string; sub?: JSX.Element; for?: string }>) {
  return (
    <div class="row">
      <div class="row__text">
        <Show when={props.label}>
          {props.for ? (
            <label class="row__label" for={props.for}>
              {props.label}
            </label>
          ) : (
            <span class="row__label">{props.label}</span>
          )}
        </Show>
        <Show when={props.sub}>
          <span class="row__sub">{props.sub}</span>
        </Show>
      </div>
      <div class="row__ctl">{props.children}</div>
    </div>
  );
}

interface BtnProps extends JSX.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "quiet" | "danger";
  busy?: boolean;
}
export function Button(props: BtnProps) {
  const [local, rest] = splitProps(props, ["variant", "busy", "class", "children", "disabled"]);
  return (
    <button
      type="button"
      class={`btn btn--${local.variant ?? "quiet"} ${local.class ?? ""}`}
      aria-busy={local.busy || undefined}
      disabled={local.disabled || local.busy}
      {...rest}
    >
      {local.children}
    </button>
  );
}

/** Button that awaits a command, shows it is working, and reports the result on the notice line. */
export function AsyncButton(props: {
  variant?: "primary" | "quiet" | "danger";
  disabled?: boolean;
  label: string;
  busyLabel: string;
  run: () => Promise<string>;
}) {
  const [busy, setBusy] = createSignal(false);
  const click = async () => {
    setBusy(true);
    try {
      say(await props.run());
    } catch (e) {
      say(errText(e), false);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button variant={props.variant} disabled={props.disabled} busy={busy()} onClick={click}>
      {busy() ? props.busyLabel : props.label}
    </Button>
  );
}

/** On/off switch drawn as a pill. */
export function Toggle(props: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      class="switch"
      aria-checked={props.checked}
      aria-label={props.label}
      disabled={props.disabled}
      onClick={() => props.onChange(!props.checked)}
    >
      <span class="switch__thumb" />
    </button>
  );
}

/** One choice from a few, as a row of pills (native radios underneath). */
export function Segmented<T extends string>(props: {
  name: string;
  label: string;
  value: T;
  options: { v: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <fieldset class="seg">
      <legend class="visually-hidden">{props.label}</legend>
      <For each={props.options}>
        {(o) => (
          <label class="seg__opt">
            <input
              type="radio"
              name={props.name}
              value={o.v}
              checked={props.value === o.v}
              onChange={() => props.onChange(o.v)}
            />
            <span>{o.label}</span>
          </label>
        )}
      </For>
    </fieldset>
  );
}
