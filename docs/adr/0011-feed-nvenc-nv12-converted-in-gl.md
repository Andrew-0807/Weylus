# 0011: Feed NVENC NV12 converted in GL, not RGB

Date: 2026-12-18

## Context

The portal hands Weylus `AR24` DMA-BUFs. `nvh265enc` accepts BGRA/RGBA directly, so the
`glcolorconvert` pass to NV12 looks removable. No CUDA DMA-BUF import is available in the installed
GStreamer (1.28), so GL is the only zero-copy entry point.

## Decision

The NVENC chain stays `glupload ! glcolorconvert ! NV12 ! nvh26xenc`. Measured at 3000x2120@144
on the RTX 3060 with a synthetic `gltestsrc` source: GL conversion plus NVENC is sm 19%, NVENC 59-60%.
RGBA straight into NVENC is sm 20%, NVENC 59%, because NVENC then converts on the GPU itself. In
Weylus the RGBA variant also fell to about 94 fps. `glupload` will not label the imported texture
as BGRA at all.

## Consequences

- NVENC's 59-60% at 916 Mpix/s is the hardware floor for full motion at preset p1. GPU use only
  drops by encoding fewer frames: a static desktop costs about sm 5%, NVENC 9%, driven by whatever
  keeps redrawing (animated wallpaper, bar).
- Revisit if GStreamer gains CUDA DMA-BUF import, which could skip the GL hop.
