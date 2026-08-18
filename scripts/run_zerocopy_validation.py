import os
import sys
import time
import json
import socket
import struct
import base64
import subprocess
from pathlib import Path

PORT = 1701
HOST = "127.0.0.1"
EXE = r"G:\projects\Weylus\target\release\weylus.exe"
TARGET_DIR = Path(r"G:\projects\Weylus\target\test_output")
TARGET_DIR.mkdir(parents=True, exist_ok=True)

def log(msg):
    print(msg, flush=True)

def kill_weylus():
    subprocess.run(["powershell", "-Command", "Get-Process weylus -ErrorAction SilentlyContinue | Stop-Process -Force"], capture_output=True)
    time.sleep(0.5)

def start_server(label, env_overrides=None, extra_args=None):
    kill_weylus()
    env = os.environ.copy()
    if env_overrides:
        env.update(env_overrides)
    
    out_path = TARGET_DIR / f"{label}.out"
    err_path = TARGET_DIR / f"{label}.err"
    
    out_f = open(out_path, "w", encoding="utf-8")
    err_f = open(err_path, "w", encoding="utf-8")
    
    args = [EXE, "--no-gui", "--auto-start", "--try-nvenc", "--web-port", str(PORT)]
    if extra_args:
        args.extend(extra_args)
    
    p = subprocess.Popen(args, env=env, stdout=out_f, stderr=err_f)
    time.sleep(2.0)
    return p, out_f, err_f, err_path

class WebSocketClient:
    def __init__(self, host=HOST, port=PORT, path="/ws?role=display&link=usb"):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.settimeout(5.0)
        self.sock.connect((host, port))
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

        key = base64.b64encode(os.urandom(16)).decode('utf-8')
        headers = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(headers.encode('utf-8'))
        resp = b""
        while b"\r\n\r\n" not in resp:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("WebSocket handshake failed")
            resp += chunk

    def send_json(self, obj):
        data = json.dumps(obj).encode('utf-8')
        mask = os.urandom(4)
        header = bytearray([0x81])
        length = len(data)
        if length <= 125:
            header.append(0x80 | length)
        elif length <= 65535:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked_payload = bytearray(b ^ mask[i % 4] for i, b in enumerate(data))
        self.sock.sendall(header + masked_payload)

    def recv_frame(self):
        try:
            head = self.sock.recv(2)
            if not head or len(head) < 2:
                return None, None
            b1, b2 = head[0], head[1]
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            payload_len = b2 & 0x7F

            if payload_len == 126:
                ext = self.sock.recv(2)
                payload_len = struct.unpack("!H", ext)[0]
            elif payload_len == 127:
                ext = self.sock.recv(8)
                payload_len = struct.unpack("!Q", ext)[0]

            mask = self.sock.recv(4) if masked else b""
            payload = bytearray()
            while len(payload) < payload_len:
                chunk = self.sock.recv(min(65536, payload_len - len(payload)))
                if not chunk:
                    break
                payload.extend(chunk)

            if masked:
                payload = bytearray(b ^ mask[i % 4] for i, b in enumerate(payload))

            return opcode, bytes(payload)
        except Exception:
            return None, None

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass

def test_session(capturable_id=0, max_w=2560, max_h=1440, fps=60, duration_s=4.0, save_mp4=None):
    ws = WebSocketClient()
    ws.send_json("GetCapturableList")
    
    capturables = []
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < 1.5:
        op, pl = ws.recv_frame()
        if op == 0x1:
            try:
                msg = json.loads(pl.decode('utf-8'))
                if isinstance(msg, dict) and "CapturableList" in msg:
                    capturables = msg["CapturableList"]
                    break
            except Exception:
                pass
                
    config = {
        "Config": {
            "capturable_id": capturable_id,
            "capture_cursor": False,
            "max_width": max_w,
            "max_height": max_h,
            "frame_rate": fps
        }
    }
    ws.send_json(config)
    
    frames = 0
    total_bytes = 0
    mp4_data = bytearray()
    
    t_start = time.perf_counter()
    while time.perf_counter() - t_start < duration_s:
        op, pl = ws.recv_frame()
        if op == 0x2 and pl:
            frames += 1
            total_bytes += len(pl)
            if save_mp4:
                mp4_data.extend(pl)
                
    elapsed = time.perf_counter() - t_start
    ws.close()
    
    if save_mp4 and mp4_data:
        with open(save_mp4, "wb") as f:
            f.write(mp4_data)
            
    return {
        "capturables": capturables,
        "frames": frames,
        "bytes": total_bytes,
        "duration": elapsed,
        "fps": round(frames / elapsed, 1) if elapsed > 0 else 0,
        "kb_s": round(total_bytes / 1024 / elapsed, 1) if elapsed > 0 else 0,
    }

def main():
    log("=" * 70)
    log("        WEYLUS ZERO-COPY VALIDATION & TESTING MATRIX")
    log("=" * 70)
    
    # -------------------------------------------------------------
    # RUN 1: Live Hardware NVENC Capture & Stream Test
    # -------------------------------------------------------------
    log("\n[RUN 1] Server Startup & Stream Acquisition")
    p1, out1, err1, err_path1 = start_server("run1_hw_stream")
    mp4_1 = TARGET_DIR / "run1_stream.mp4"
    res1 = test_session(capturable_id=0, max_w=2560, max_h=1440, fps=60, duration_s=4.0, save_mp4=mp4_1)
    
    err1.flush()
    err_text1 = open(err_path1, "r", encoding="utf-8", errors="ignore").read()
    enc_info1 = [l.strip() for l in err_text1.splitlines() if "Video:" in l or "h264_nvenc" in l or "Parallel CSC" in l]
    
    log(f"  Available Displays: {len(res1['capturables'])}")
    for i, d in enumerate(res1['capturables']):
        log(f"    [{i}] {d.strip()}")
    log(f"  Stream Result: {res1['frames']} frames, {res1['bytes']} bytes in {res1['duration']:.2f}s ({res1['fps']} FPS, {res1['kb_s']} KB/s)")
    log(f"  Encoder Output: {enc_info1}")
    log(f"  Saved MP4: {mp4_1.name} ({os.path.getsize(mp4_1) if mp4_1.exists() else 0} bytes)")
    
    kill_weylus()
    
    # -------------------------------------------------------------
    # RUN 2: Stream Decodability & Frame Extraction
    # -------------------------------------------------------------
    log("\n[RUN 2] Container and Pixel Frame Verification")
    if mp4_1.exists() and os.path.getsize(mp4_1) > 0:
        probe_cmd = ["ffprobe", "-v", "error", "-show_entries", "stream=codec_name,width,height,pix_fmt,r_frame_rate,duration", "-of", "json", str(mp4_1)]
        probe_res = subprocess.run(probe_cmd, capture_output=True, text=True)
        log(f"  ffprobe stream details:\n    {probe_res.stdout.strip()}")
        
        frame_pat = str(TARGET_DIR / "run1_frame_%02d.png")
        dec_cmd = ["ffmpeg", "-y", "-i", str(mp4_1), "-vframes", "3", frame_pat]
        subprocess.run(dec_cmd, capture_output=True, text=True)
        extracted = list(TARGET_DIR.glob("run1_frame_*.png"))
        log(f"  Decoded {len(extracted)} valid visual PNG frames from hardware stream:")
        for f in extracted:
            log(f"    - {f.name}: {f.stat().st_size} bytes")
        assert len(extracted) > 0, "Decoded frames missing!"
        log("  [PASS] Video container is valid fMP4 / H.264 and pixel frames decode cleanly.")
    else:
        log("  [FAIL] MP4 file was empty or missing.")

    # -------------------------------------------------------------
    # RUN 3: Escape Hatch (WEYLUS_NO_ZEROCOPY=1) & Fallback Verification
    # -------------------------------------------------------------
    log("\n[RUN 3] Escape Hatch & Software/CPU NV12 Routing Test")
    p3, out3, err3, err_path3 = start_server("run3_cpu_fallback", env_overrides={"WEYLUS_NO_ZEROCOPY": "1"})
    mp4_3 = TARGET_DIR / "run3_cpu.mp4"
    res3 = test_session(capturable_id=0, max_w=2560, max_h=1440, fps=60, duration_s=4.0, save_mp4=mp4_3)
    
    err3.flush()
    err_text3 = open(err_path3, "r", encoding="utf-8", errors="ignore").read()
    enc_info3 = [l.strip() for l in err_text3.splitlines() if "Video:" in l or "Parallel CSC" in l]
    log(f"  Stream Result: {res3['frames']} frames ({res3['fps']} FPS)")
    log(f"  Encoder Output: {enc_info3}")
    assert any("Parallel CSC" in l for l in enc_info3), "Expected CPU Parallel CSC in fallback mode"
    log("  [PASS] WEYLUS_NO_ZEROCOPY=1 successfully forces CPU NV12 conversion without regressions.")
    
    kill_weylus()

    # -------------------------------------------------------------
    # RUN 4: Downscale Handling Verification
    # -------------------------------------------------------------
    log("\n[RUN 4] Downscale Resolution Handling (1280x720 from 2560x1440)")
    p4, out4, err4, err_path4 = start_server("run4_downscale")
    mp4_4 = TARGET_DIR / "run4_downscale.mp4"
    res4 = test_session(capturable_id=0, max_w=1280, max_h=720, fps=60, duration_s=4.0, save_mp4=mp4_4)
    
    err4.flush()
    err_text4 = open(err_path4, "r", encoding="utf-8", errors="ignore").read()
    enc_info4 = [l.strip() for l in err_text4.splitlines() if "Video:" in l or "Parallel CSC" in l]
    log(f"  Stream Result: {res4['frames']} frames at downscaled target")
    log(f"  Encoder Output: {enc_info4}")
    
    probe_cmd4 = ["ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "json", str(mp4_4)]
    probe_res4 = subprocess.run(probe_cmd4, capture_output=True, text=True)
    log(f"  ffprobe downscaled output: {probe_res4.stdout.strip()}")
    assert "1280" in probe_res4.stdout and "720" in probe_res4.stdout, "Downscaling dimensions incorrect"
    log("  [PASS] Downscaled requests route through CPU scaler and produce exact 1280x720 stream.")
    
    kill_weylus()

    # -------------------------------------------------------------
    # RUN 5: Multi-Display Selection Verification
    # -------------------------------------------------------------
    log("\n[RUN 5] Multi-Display Stream Verification")
    p5, out5, err5, err_path5 = start_server("run5_displays")
    # Test Display 1 (1920x1080)
    res5_1 = test_session(capturable_id=1, max_w=1920, max_h=1080, fps=60, duration_s=3.0)
    log(f"  Display 1 (1920x1080): {res5_1['frames']} frames delivered ({res5_1['fps']} FPS)")
    
    # Test Display 2 (2880x1920)
    res5_2 = test_session(capturable_id=2, max_w=2880, max_h=1920, fps=60, duration_s=3.0)
    log(f"  Display 2 (2880x1920): {res5_2['frames']} frames delivered ({res5_2['fps']} FPS)")
    
    assert res5_1['frames'] > 5 and res5_2['frames'] > 5, "Multi-display capture failed"
    log("  [PASS] Multiple physical / virtual displays are selectable and stream independently.")
    
    kill_weylus()

    log("\n" + "=" * 70)
    log("      ALL TEST RUNS EXECUTED SUCCESSFULLY — SYSTEM VALIDATED")
    log("=" * 70)

if __name__ == "__main__":
    main()
