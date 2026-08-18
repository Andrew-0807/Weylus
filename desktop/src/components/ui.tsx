/** Luminous Glass primitives — the shared vocabulary from DESIGN.md.
 *  Frosted sheet, inset wells, iOS pill toggles, accent buttons. */
import { type JSX, type ParentProps, splitProps } from "solid-js";

/** The floating frosted Control Center sheet. */
export function Sheet(props: ParentProps) {
  return (
    <div
      class="w-full max-w-[760px] h-full rounded-sheet bg-glass shadow-sheet
             p-4 flex flex-col gap-3 overflow-y-auto
             backdrop-blur-glass backdrop-saturate-150"
      style={{ animation: "sheet-in 440ms cubic-bezier(0.32,0.72,0,1)" }}
    >
      {props.children}
    </div>
  );
}

/** A recessed grouped well (iOS settings list), optional title. */
export function Well(props: ParentProps<{ title?: string }>) {
  return (
    <section class="flex flex-col gap-1">
      {props.title && (
        <h2 class="px-1 text-xs font-semibold uppercase tracking-wide text-fg-secondary">
          {props.title}
        </h2>
      )}
      <div class="rounded-well bg-well divide-y divide-hairline">{props.children}</div>
    </section>
  );
}

/** A single labelled row inside a well. */
export function Row(props: ParentProps<{ label?: string; sub?: string }>) {
  return (
    <div class="flex items-center justify-between gap-3 px-3 py-2.5 min-h-[44px]">
      <div class="flex flex-col">
        {props.label && <span class="text-sm text-fg">{props.label}</span>}
        {props.sub && <span class="text-xs text-fg-muted">{props.sub}</span>}
      </div>
      <div class="flex items-center gap-2">{props.children}</div>
    </div>
  );
}

interface BtnProps extends JSX.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "ghost" | "danger";
}
export function Button(props: BtnProps) {
  const [local, rest] = splitProps(props, ["variant", "class", "children"]);
  const styles = {
    primary: "bg-accent text-white hover:bg-accent-hover active:bg-accent-active",
    ghost: "bg-well text-fg hover:bg-well-hover",
    danger: "bg-[var(--err)] text-white hover:brightness-110",
  };
  return (
    <button
      class={`rounded-control px-3.5 py-2 text-sm font-medium transition-colors duration-200
              disabled:opacity-40 disabled:pointer-events-none ${styles[local.variant ?? "ghost"]} ${local.class ?? ""}`}
      {...rest}
    >
      {local.children}
    </button>
  );
}

/** iOS-style pill toggle, fills accent when on. */
export function Toggle(props: { checked: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  return (
    <button
      role="switch"
      aria-checked={props.checked}
      disabled={props.disabled}
      onClick={() => props.onChange(!props.checked)}
      class={`relative h-[26px] w-[44px] rounded-full transition-colors duration-200
              disabled:opacity-40 ${props.checked ? "bg-accent" : "bg-well-hover"}`}
    >
      <span
        class="absolute top-[3px] h-5 w-5 rounded-full bg-white shadow transition-all duration-200 ease-ios"
        style={{ left: props.checked ? "21px" : "3px" }}
      />
    </button>
  );
}

/** Status pill (connected / connecting / disconnected). */
export function StatusPill(props: { state: "ok" | "warn" | "err" | "idle"; label: string }) {
  const color = {
    ok: "text-ok",
    warn: "text-warn",
    err: "text-err",
    idle: "text-fg-muted",
  }[props.state];
  return (
    <span class={`inline-flex items-center gap-1.5 text-xs font-medium ${color}`}>
      <span class={`h-2 w-2 rounded-full bg-current ${props.state === "warn" ? "animate-pulse" : ""}`} />
      {props.label}
    </span>
  );
}
