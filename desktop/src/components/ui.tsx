/** Luminous Glass primitives: the shared vocabulary from DESIGN.md.
 *  Window-filling page, divided sections, iOS pill toggles, accent buttons. */
import { type JSX, type ParentProps, splitProps } from "solid-js";

/** Centered, readable content column shared by the main view and Settings. */
export const pageColumn = "mx-auto flex w-full max-w-[720px] flex-col gap-6 px-5 py-4";

/** The window's scrolling surface. */
export function Sheet(props: ParentProps) {
  return (
    <div class="h-full overflow-y-auto">
      <div class={pageColumn}>{props.children}</div>
    </div>
  );
}

/** A titled section whose rows are separated by hairlines. */
export function Well(props: ParentProps<{ title?: string }>) {
  return (
    <section class="flex min-w-0 flex-col gap-2">
      {props.title && <h2 class="text-sm font-semibold text-fg">{props.title}</h2>}
      <div class="divide-y divide-hairline border-t border-hairline">{props.children}</div>
    </section>
  );
}

/** A single labelled row inside a section. Controls wrap below the label when space runs out. */
export function Row(props: ParentProps<{ label?: string; sub?: string }>) {
  return (
    <div class="flex min-h-[44px] flex-wrap items-center justify-between gap-x-3 gap-y-2 py-2.5">
      <div class="flex min-w-[min(100%,10rem)] flex-1 flex-col">
        {props.label && <span class="text-sm text-fg">{props.label}</span>}
        {props.sub && <span class="text-xs text-fg-muted">{props.sub}</span>}
      </div>
      <div class="flex min-w-0 max-w-full flex-wrap items-center justify-end gap-2">{props.children}</div>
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
      class={`relative h-[26px] w-[44px] shrink-0 rounded-full transition-colors duration-200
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
  const color = () =>
    ({
      ok: "text-ok",
      warn: "text-warn",
      err: "text-err",
      idle: "text-fg-muted",
    })[props.state];
  return (
    <span class={`inline-flex items-center gap-1.5 text-xs font-medium ${color()}`}>
      <span class={`h-2 w-2 rounded-full bg-current ${props.state === "warn" ? "animate-pulse" : ""}`} />
      {props.label}
    </span>
  );
}
