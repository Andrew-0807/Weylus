# CONTEXT — docs/

> Planning-doc index for Weylus. Part of Weylus — see /AGENTS.md and /BUILD-SPEC.md.

## What's here

- **[`REMAINING.md`](REMAINING.md)** — **The single, authoritative tracker for all remaining work** (Installer/Driver bundling, auto-resolution snapping filter, 2.5K@90 hardware verification, release automation).
- **[`battery-saver-handoff.md`](battery-saver-handoff.md)** — Battery Saver (client toggle + OS-saver-gated Android perf hints). Feature built & verified; the power A/B is paused on a locked tablet, and picture quality + the second-display path are unreviewed.
- **[`archive/`](archive/)** — Historical planning documents, contracts, test reports, and the master architectural archive:
  - **[`archive/COMPLETED_CHANGES.md`](archive/COMPLETED_CHANGES.md)** — Master changelog and architectural log of all landed features across Desktop, Android, Core, Transport, and Web layers.
  - `archive/modernization-plan.md` — Initial 5-phase modernization roadmap (Phases 1–5 landed).
  - `archive/frontend-redesign-orchestration.md` — Multi-agent tablet UI redesign plan (Completed).
  - `archive/redesign-contract.md` — Luminous Glass design token & DOM ID contract (Frozen).
  - `archive/virtual-display-driver.md` — Virtual display driver design (Landed via MTT VDD `idd_ipc.rs`).
  - `archive/android-shell-plan.md` — Standalone Android WebView container plan (Built in `android/`).
  - `archive/auto-resolution.md` — Viewport auto-matching specification (P1 & P2 built & verified).
  - `archive/second-display-perf-audit.md` — Initial performance audit report (1080p120 verified).
  - `archive/settings-unification.md` — Cross-surface settings audit + PC→client Profile sync + dead-control removal + release build (Landed 2026-08-16).

## How it fits

- **/BUILD-SPEC.md (repo root)** is the primary product intention and specification.
- **`docs/REMAINING.md`** is the active, unified execution checklist.
- All historical research, phase plans, and test runs are preserved under **`docs/archive/`** for full reference.
