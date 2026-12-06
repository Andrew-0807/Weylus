# 0007: Drop the perf pin when the tablet is idle

Date: 2026-12-06

## Context

The Android shell holds sustained performance mode and the fastest refresh rate for the whole
session, and releases them only when the OS battery saver is on. A tablet left streaming with
nobody touching it burns power for frames no one interacts with.

## Decision

`IdleWatcher` marks the tablet idle after 15 s with no `onUserInteraction()` call, checked on a
5 s poll instead of rescheduling a callback per touch event. `PerfMode.apply(activity, idle)`
treats idle like battery saver: the pin holds only when neither is active. Resuming the activity
counts as an interaction and restarts the countdown. The battery-saver receiver reads the
watcher's state through `isIdle`, so toggling the saver off while idle does not re-pin.

## Consequences

- The panel drops to its default mode and refresh rate after 15 to 20 s without input, and
  returns to the pinned state on the next touch.
- Pen hover and PC-side activity do not count as interaction. A user who only watches the stream
  sees the lower refresh rate.
- Power savings are not measured yet. `scripts/measure_idle_ab.py` ran only while charging,
  where `dumpsys battery` reports near-zero current.
