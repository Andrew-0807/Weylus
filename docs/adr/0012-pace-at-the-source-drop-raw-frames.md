# 0012: Pace at the source and drop only raw frames

Date: 2026-12-18

## Context

The client asks for a frame rate. `videorate` as the limiter dropped about 10% of frames on
timestamp jitter in every mode tried. An encoder that falls behind must not build a queue of
frames, or latency grows without bound. Dropping encoded frames breaks the P-frame chain.

## Decision

The pipeline puts `video/x-raw(ANY),max-framerate=N/1` after `pipewiresrc`, so the portal itself
copies at most N fps. A leaky single-buffer queue before the encoder is the only place frames are
dropped, so only raw frames are ever lost. The appsink holds one encoded frame without dropping.
The websocket loop pulls as soon as a frame is ready and adds no timer of its own.

## Consequences

- Latency never grows past one frame, and the decoder never sees a gap in the P-frame chain.
- The cap depends on xdph honouring `max-framerate`. The caps value must fixate with what xdph
  advertises, which is why `max_fps = 0` breaks negotiation (ADR 0010).
- xdph paces roughly, so asking for less than the refresh can deliver a bit more (45 asked gave
  about 57).
