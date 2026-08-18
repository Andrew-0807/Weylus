// Minimal Weylus WS client to exercise the real capture→encode→send pipeline.
// Usage: node wsprobe.mjs <seconds> [capturable_id] [frame_rate]
const secs = Number(process.argv[2] ?? 4);
const capId = Number(process.argv[3] ?? 0);
const fps = Number(process.argv[4] ?? 30);

const port = process.env.WEYLUS_PORT ?? "1701";
const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`);
ws.binaryType = "arraybuffer";

let frames = 0, bytes = 0, firstFrameMs = null, configOkMs = null;
const t0 = performance.now();
const log = (...a) => console.error(...a);

ws.onopen = () => { log("open"); ws.send(JSON.stringify("GetCapturableList")); };

ws.onmessage = (ev) => {
  if (typeof ev.data === "string") {
    const msg = JSON.parse(ev.data);
    // Unit enum variants arrive as bare strings ("ConfigOk", "NewVideo"); data-carrying
    // ones as single-key objects ({"CapturableList": [...]}).
    if (typeof msg === "string") {
      if (msg === "ConfigOk") {
        configOkMs = performance.now() - t0;
        log("ConfigOk @", configOkMs.toFixed(0), "ms");
      } else {
        log("msg:", msg);
      }
    } else if (msg.CapturableList) {
      log("capturables:", msg.CapturableList.length, "-> using id", capId);
      ws.send(JSON.stringify({ Config: {
        capturable_id: capId, capture_cursor: false,
        max_width: 1920, max_height: 1080,
        client_name: "probe", frame_rate: fps,
      }}));
    } else {
      log("msg:", Object.keys(msg)[0]);
    }
  } else {
    frames++; bytes += ev.data.byteLength;
    if (firstFrameMs === null) firstFrameMs = performance.now() - t0;
  }
};

ws.onerror = (e) => log("error:", e.message ?? e);

setTimeout(() => {
  const dur = (performance.now() - t0) / 1000;
  console.log(JSON.stringify({
    seconds: +dur.toFixed(2),
    frames, bytes,
    fps_received: +(frames / dur).toFixed(1),
    kb_per_s: +(bytes / 1024 / dur).toFixed(1),
    first_frame_ms: firstFrameMs === null ? null : +firstFrameMs.toFixed(0),
    config_ok_ms: configOkMs === null ? null : +configOkMs.toFixed(0),
  }));
  ws.close();
  process.exit(0);
}, secs * 1000 + 500);
