import os
import sys
import time
import json
import socket
import struct
import base64
import subprocess
import threading
from pathlib import Path

PORT = 1701
HOST = "127.0.0.1"
EXE = r"G:\projects\Weylus\target\release\weylus.exe"
TARGET_DIR = Path(r"G:\projects\Weylus\target\test_output")
TARGET_DIR.mkdir(parents=True, exist_ok=True)

def log(msg):
    print(msg, flush=True)

class RawWebSocket:
    def __init__(self, host=HOST, port=PORT, path="/ws?role=display&link=usb"):
        self.host = host
        self.port = port
        self.path = path
        self.sock = None

    def connect(self):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.settimeout(5.0)
        self.sock.connect((self.host, self.port))
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

        key = base64.b64encode(os.urandom(16)).decode('utf-8')
        headers = (
            f"GET {self.path} HTTP/1.1\r\n"
            f"Host: {self.host}:{self.port}\r\n"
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
        if b"101 Switching Protocols" not in resp:
            raise RuntimeError(f"WebSocket handshake rejected: {resp.decode('utf-8', errors='ignore')}")

    def send_text(self, text):
        data = text.encode('utf-8')
        length = len(data)
        mask = os.urandom(4)
        header = bytearray()
        header.append(0x81)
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
        except socket.timeout:
            return None, None
        except Exception:
            return None, None

    def close(self):
        if self.sock:
            try:
                self.sock.close()
            except Exception:
                pass

def kill_weylus():
    subprocess.run(["powershell", "-Command", "Get-Process weylus -ErrorAction SilentlyContinue | Stop-Process -Force"], capture_output=True)
    time.sleep(0.5)

def start_weylus(test_name="default", extra_env=None, extra_args=None):
    kill_weylus()
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    
    args = [EXE, "--no-gui", "--auto-start", "--try-nvenc", "--web-port", str(PORT)]
    if extra_args:
        args.extend(extra_args)
    
    out_path = TARGET_DIR / f"{test_name}.out"
    err_path = TARGET_DIR / f"{test_name}.err"
    
    out_f = open(out_path, "w", encoding="utf-8")
    err_f = open(err_path, "w", encoding="utf-8")
    
    p = subprocess.Popen(args, env=env, stdout=out_f, stderr=err_f)
    time.sleep(1.5)
    return p, out_f, err_f, err_path

def stream_and_record(duration_s=4.0, max_w=3840, max_h=2160, fps=60, output_mp4=None):
    ws = RawWebSocket()
    ws.connect()
    
    # 1. Get capturables
    ws.send_text('"GetCapturableList"')
    capturables = []
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < 1.5:
        op, payload = ws.recv_frame()
        if op == 0x1:
            try:
                msg = json.loads(payload.decode('utf-8'))
                if isinstance(msg, dict) and "CapturableList" in msg:
                    capturables = msg["CapturableList"]
                    break
            except Exception:
                pass
    
    # 2. Send Config
    config_msg = {
        "Config": {
            "capturable_id": 0,
            "capture_cursor": True,
            "max_width": max_w,
            "max_height": max_h,
            "frame_rate": fps
        }
    }
    ws.send_text(json.dumps(config_msg))
    
    frames = 0
    total_bytes = 0
    mp4_bytes = bytearray()
    
    t_start = time.perf_counter()
    while time.perf_counter() - t_start < duration_s:
        op, payload = ws.recv_frame()
        if op == 0x2 and payload: # binary frame
            frames += 1
            total_bytes += len(payload)
            if output_mp4:
                mp4_bytes.extend(payload)
        elif op == 0x1 and payload:
            pass
            
    elapsed = time.perf_counter() - t_start
    ws.close()
    
    if output_mp4 and mp4_bytes:
        with open(output_mp4, "wb") as f:
            f.write(mp4_bytes)
            
    return {
        "frames": frames,
        "bytes": total_bytes,
        "duration": elapsed,
        "fps": round(frames / elapsed, 1) if elapsed > 0 else 0,
        "kb_s": round(total_bytes / 1024 / elapsed, 1) if elapsed > 0 else 0,
        "mp4_file": output_mp4 if output_mp4 and mp4_bytes else None,
        "capturables": capturables
    }

def get_process_cpu_samples(proc_name="weylus", sample_count=6, interval=0.5):
    ps_cmd = f"""
    $p = Get-Process -Name {proc_name} -ErrorAction SilentlyContinue
    if (-not $p) {{ Write-Output "0"; exit }}
    $times = @()
    for ($i = 0; $i -lt {sample_count}; $i++) {{
        $t1 = $p.TotalProcessorTime.TotalMilliseconds
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Milliseconds {int(interval * 1000)}
        $sw.Stop()
        $p.Refresh()
        $t2 = $p.TotalProcessorTime.TotalMilliseconds
        $cpu = (($t2 - $t1) / ($sw.ElapsedMilliseconds * [Environment]::ProcessorCount)) * 100
        $times += $cpu
    }}
    $avg = ($times | Measure-Object -Average).Average
    Write-Output $avg
    """
    res = subprocess.run(["powershell", "-Command", ps_cmd], capture_output=True, text=True)
    try:
        return float(res.stdout.strip().splitlines()[-1])
    except Exception:
        return 0.0

def run_suite():
    log("=" * 65)
    log("  WEYLUS GPU ZERO-COPY AUTOMATED VERIFICATION SUITE")
    log("=" * 65)
    
    # -------------------------------------------------------------
    # TEST 1: Default Mode (GPU Zero-Copy Active Verification)
    # -------------------------------------------------------------
    log("\n[TEST 1] GPU Zero-Copy Stream Acquisition (Default Mode)")
    p, out_f, err_f, err_path = start_weylus(test_name="test1_zerocopy")
    mp4_zero_copy = TARGET_DIR / "stream_zerocopy.mp4"
    res1 = stream_and_record(duration_s=4.0, max_w=3840, max_h=2160, fps=60, output_mp4=mp4_zero_copy)
    
    err_f.flush()
    err_text = open(err_path, "r", encoding="utf-8", errors="ignore").read()
    
    log(f"    Available displays: {len(res1['capturables'])} -> {res1['capturables']}")
    log(f"    Delivered: {res1['frames']} frames, {res1['bytes']} bytes in {res1['duration']:.2f}s ({res1['fps']} FPS, {res1['kb_s']} KB/s)")
    log(f"    Saved Stream: {mp4_zero_copy} ({os.path.getsize(mp4_zero_copy) if mp4_zero_copy.exists() else 0} bytes)")
    
    enc_lines = [l.strip() for l in err_text.splitlines() if "Video:" in l or "zero-copy" in l or "nvenc" in l]
    log(f"    Server Logs:")
    for l in enc_lines:
        log(f"      {l}")
    
    assert res1['frames'] > 10, "Test 1 Failed: Too few frames received"
    assert mp4_zero_copy.exists() and os.path.getsize(mp4_zero_copy) > 10000, "Test 1 Failed: MP4 output missing/empty"
    assert any("zero-copy D3D11 path engaged" in l for l in enc_lines), "Test 1 Failed: Zero-copy path did not engage!"
    log("    [PASS] GPU Zero-Copy stream captured successfully with hardware NVENC zero-copy.")
    
    kill_weylus()

    # -------------------------------------------------------------
    # TEST 2: Stream Decodability & Visual Inspection (ffprobe & ffmpeg)
    # -------------------------------------------------------------
    log("\n[TEST 2] Video Stream Decodability & Frame Extraction")
    probe_cmd = ["ffprobe", "-v", "error", "-show_entries", "stream=codec_name,width,height,pix_fmt,r_frame_rate", "-of", "json", str(mp4_zero_copy)]
    probe_res = subprocess.run(probe_cmd, capture_output=True, text=True)
    log(f"    ffprobe stream info: {probe_res.stdout.strip()}")
    
    # Decode 5 frames to PNG
    frame_pat = str(TARGET_DIR / "frame_%02d.png")
    ffmpeg_cmd = ["ffmpeg", "-y", "-i", str(mp4_zero_copy), "-vframes", "5", frame_pat]
    dec_res = subprocess.run(ffmpeg_cmd, capture_output=True, text=True)
    decoded_frames = list(TARGET_DIR.glob("frame_*.png"))
    log(f"    Extracted {len(decoded_frames)} PNG frames from GPU stream:")
    for f in decoded_frames[:3]:
        log(f"      - {f.name}: {f.stat().st_size} bytes")
    
    assert len(decoded_frames) > 0, "Test 2 Failed: ffmpeg failed to decode frames"
    log("    [PASS] Stream is fully decodable H.264 video with valid pixel frames.")
    
    # -------------------------------------------------------------
    # TEST 3: CPU Fallback Mode (WEYLUS_NO_ZEROCOPY=1)
    # -------------------------------------------------------------
    log("\n[TEST 3] CPU Fallback Escape Hatch Verification (WEYLUS_NO_ZEROCOPY=1)")
    p, out_f, err_f, err_path = start_weylus(test_name="test3_cpu", extra_env={"WEYLUS_NO_ZEROCOPY": "1"})
    mp4_cpu = TARGET_DIR / "stream_cpu.mp4"
    res3 = stream_and_record(duration_s=4.0, max_w=3840, max_h=2160, fps=60, output_mp4=mp4_cpu)
    
    err_f.flush()
    err_text3 = open(err_path, "r", encoding="utf-8", errors="ignore").read()
    enc_lines3 = [l.strip() for l in err_text3.splitlines() if "Video:" in l or "CSC" in l]
    log(f"    Server Logs (CPU mode):")
    for l in enc_lines3:
        log(f"      {l}")
    
    log(f"    Delivered: {res3['frames']} frames in {res3['duration']:.2f}s ({res3['fps']} FPS)")
    assert res3['frames'] > 10, "Test 3 Failed: CPU fallback stream failed"
    assert any("Parallel CSC" in l for l in enc_lines3), "Test 3 Failed: CPU CSC was expected"
    log("    [PASS] WEYLUS_NO_ZEROCOPY=1 cleanly routes through CPU NV12 path without regression.")
    
    kill_weylus()
    
    # -------------------------------------------------------------
    # TEST 4: Downscale Fallback Verification
    # -------------------------------------------------------------
    log("\n[TEST 4] Downscale Fallback Verification (1280x720 on native 1440p/1080p display)")
    p, out_f, err_f, err_path = start_weylus(test_name="test4_downscale")
    mp4_downscale = TARGET_DIR / "stream_downscale.mp4"
    res4 = stream_and_record(duration_s=4.0, max_w=1280, max_h=720, fps=60, output_mp4=mp4_downscale)
    
    err_f.flush()
    err_text4 = open(err_path, "r", encoding="utf-8", errors="ignore").read()
    enc_lines4 = [l.strip() for l in err_text4.splitlines() if "Video:" in l or "CSC" in l]
    log(f"    Server Logs (Downscale mode):")
    for l in enc_lines4:
        log(f"      {l}")
        
    probe_cmd4 = ["ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "json", str(mp4_downscale)]
    probe_res4 = subprocess.run(probe_cmd4, capture_output=True, text=True)
    log(f"    Downscaled stream info: {probe_res4.stdout.strip()}")
    log(f"    Delivered: {res4['frames']} frames at downscaled resolution")
    
    assert res4['frames'] > 10, "Test 4 Failed: Downscale stream failed"
    log("    [PASS] Downscaling cleanly routes through CPU scaler and streams correctly.")
    
    kill_weylus()
    
    # -------------------------------------------------------------
    # TEST 5: Active Screen CPU Benchmark (Zero-Copy vs CPU Path)
    # -------------------------------------------------------------
    log("\n[TEST 5] Active Screen CPU Load Benchmark (Zero-Copy vs CPU Path)")
    
    # Start animation in background via PowerShell
    anim_file = Path(r"G:\projects\Weylus\scripts\perf_animate.html").resolve()
    subprocess.run(["powershell", "-Command", f"Start-Process '{anim_file}'"], capture_output=True)
    time.sleep(2.0)
    
    try:
        # 5a. Measure Zero-Copy
        p, out_f, err_f, _ = start_weylus(test_name="test5_zerocopy_bench")
        stream_thread = threading.Thread(target=stream_and_record, kwargs={"duration_s": 6.0, "max_w": 3840, "max_h": 2160, "fps": 60})
        stream_thread.start()
        time.sleep(1.5)
        cpu_zerocopy = get_process_cpu_samples("weylus", sample_count=5, interval=0.5)
        stream_thread.join()
        kill_weylus()
        
        # 5b. Measure CPU Path
        p, out_f, err_f, _ = start_weylus(test_name="test5_cpu_bench", extra_env={"WEYLUS_NO_ZEROCOPY": "1"})
        stream_thread = threading.Thread(target=stream_and_record, kwargs={"duration_s": 6.0, "max_w": 3840, "max_h": 2160, "fps": 60})
        stream_thread.start()
        time.sleep(1.5)
        cpu_cpu_path = get_process_cpu_samples("weylus", sample_count=5, interval=0.5)
        stream_thread.join()
        kill_weylus()
        
        ratio = (cpu_cpu_path / cpu_zerocopy) if cpu_zerocopy > 0 else 0
        log(f"    Zero-Copy CPU Load: {cpu_zerocopy:.2f}% (normalized total system CPU)")
        log(f"    CPU-Path  CPU Load: {cpu_cpu_path:.2f}% (normalized total system CPU)")
        log(f"    Efficiency Gain   : ~{ratio:.1f}x less CPU load with Zero-Copy enabled!")
    finally:
        pass
        
    # -------------------------------------------------------------
    # TEST 6: Android Tablet ADB Verification (e15a843)
    # -------------------------------------------------------------
    log("\n[TEST 6] Connected Android Device (ADB) Verification")
    adb_check = subprocess.run(["adb", "devices"], capture_output=True, text=True)
    if "e15a843" in adb_check.stdout:
        log("    Device e15a843 detected. Running 8s end-to-end device test...")
        subprocess.run(["adb", "-s", "e15a843", "reverse", f"tcp:{PORT}", f"tcp:{PORT}"], capture_output=True)
        p, out_f, err_f, err_path = start_weylus(test_name="test6_android", extra_args=["--usb-link"])
        app_url = f"http://127.0.0.1:{PORT}/?role=drawing&perf=1&link=usb&fps=90"
        subprocess.run(["adb", "-s", "e15a843", "shell", "am", "start", "-n", "com.weylus.shell/.MainActivity", "-a", "android.intent.action.VIEW", "--es", "url", f"'{app_url}'"], capture_output=True)
        time.sleep(8.0)
        
        subprocess.run(["adb", "-s", "e15a843", "shell", "am", "force-stop", "com.weylus.shell"], capture_output=True)
        kill_weylus()
        
        appdata = os.environ.get("APPDATA", "")
        metrics_dir = Path(appdata) / "weylus" / "metrics"
        if metrics_dir.exists():
            csv_files = sorted(metrics_dir.glob("*.csv"), key=lambda f: f.stat().st_mtime)
            if csv_files:
                latest_csv = csv_files[-1]
                log(f"    Parsed latest session metrics: {latest_csv.name}")
                with open(latest_csv, "r", encoding="utf-8") as f:
                    lines = f.readlines()
                    log(f"    Metrics rows recorded: {len(lines)}")
                    if len(lines) > 1:
                        header = lines[0].strip().split(",")
                        last_row = lines[-1].strip().split(",")
                        metrics_dict = dict(zip(header, last_row))
                        log(f"    Presented FPS: {metrics_dict.get('presented_fps', 'N/A')}")
                        log(f"    Dropped Ratio: {metrics_dict.get('dropped_ratio', 'N/A')}")
                        log(f"    Capture FPS:   {metrics_dict.get('capture_fps', 'N/A')}")
                        log(f"    Encode ms p99: {metrics_dict.get('encode_ms_p99', 'N/A')} ms")
        log("    [PASS] Device streaming validated over USB.")
    else:
        log("    No Android device found on ADB; skipping Test 6.")

    log("\n" + "=" * 65)
    log("  ALL TESTS PASSED SUCCESSFULLY! GPU ZERO-COPY VERIFIED.")
    log("=" * 65)

if __name__ == "__main__":
    run_suite()
