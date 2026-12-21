# 0013: Signal host standby to clients

Date: 2026-12-21

## Context

PR #1 adds a standby screen to the browser client. One mode follows the PC: when the PC
sleeps or turns its displays off, the tablet blanks and pauses video. The client has no way
to observe the host's power state, so the server has to tell it.

## Decision

- The server sends `MessageOutbound::HostStandby(bool)` (`{"HostStandby":true}`) once per
  connection on start and on every change. Clients that do not know the message ignore it.
- On Windows, `src/host_power.rs` owns one message-only window per process. It registers for
  `GUID_CONSOLE_DISPLAY_STATE` and for suspend/resume with
  `RegisterSuspendResumeNotification`, because message-only windows get no broadcasts.
- Each video thread polls the shared state. An idle thread (paused, no recorder) wakes every
  500 ms for this, so the change reaches a paused client.
- Linux sends nothing; the client treats a missing message as "awake".

## Consequences

- One 500 ms wakeup per idle connection on Windows.
- The pause/resume decision stays on the client: the server only reports state.
- Whether display-off also covers the MTT virtual monitor is unverified on hardware.
