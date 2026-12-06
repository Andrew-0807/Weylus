# 0005: Draw the cursor with GPU shaders

Date: 2026-11-23

## Context

Desktop Duplication excludes the cursor from captured frames. The zero-copy path drew it with
`DrawIconEx` through GDI interop, which synchronizes the GPU with GDI on every frame. The native
client therefore left the cursor off by default.

## Decision

- Use Desktop Duplication's pointer shape and position.
- Convert a shape on the CPU only when it changes, and store it in an immutable texture.
- Draw two quads per frame with D3D11 shaders: an alpha-blended pass and an invert pass.
- Compile the shaders at runtime with the in-box `d3dcompiler_47.dll`, loaded only from System32,
  so the build keeps no new dependency or toolchain.
- Keep the GDI path as the fallback when shaders or pointer data are unavailable.
- Turn the cursor on by default in the native client.

## Consequences

- Cursor movement on a static desktop still encodes frames, because the cursor is in the video.
- Rotated outputs are not handled by the shader path.
