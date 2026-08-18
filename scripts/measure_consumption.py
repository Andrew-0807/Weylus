import os
import sys
import time
import json
import socket
import struct
import base64
import select
import subprocess
import threading
from pathlib import Path

PORT = 1701
HOST = "127.0.0.1"
EXE = r"G:\projects\Weylus\target\release\weylus.exe"

def kill_weylus():
    subprocess.run(["powershell", "-Command", "Get-Process weylus -ErrorAction SilentlyContinue | Stop-Process -Force"], capture_output=True)
    time.sleep(0.5)

def get_overall_gpu():
    cmd = ["nvidia-smi", "--query-gpu=utilization.gpu,utilization.encoder,memory.used,memory.total", "--format=csv,noheader,nounits"]
    res = subprocess.run(cmd, capture_output=True, text=True)
    for line in res.stdout.strip().splitlines():
        parts = [p.strip() for p in line.split(",")]
        if len(parts) >= 4:
            return {
                "gpu_util_pct": float(parts[0]),
                "nvenc_util_pct": float(parts[1]),
                "vram_used_mb": float(parts[2]),
                "vram_total_mb": float(parts[3]),
            }
    return {"gpu_util_pct": 0, "nvenc_util_pct": 0, "vram_used_mb": 0, "vram_total_mb": 0}

def get_process_metrics(sample_seconds=3.0):
    ps_cmd = f"""
    $p = Get-Process weylus -ErrorAction SilentlyContinue
    if (-not $p) {{ Write-Output "0,0,0,0,0"; exit }}
    $t1 = $p.TotalProcessorTime.TotalMilliseconds
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Milliseconds {int(sample_seconds * 1000)}
    $sw.Stop()
    $p.Refresh()
    $t2 = $p.TotalProcessorTime.TotalMilliseconds
    $cores = [Environment]::ProcessorCount
    $cpu_total = (($t2 - $t1) / ($sw.ElapsedMilliseconds * $cores)) * 100
    $cpu_1core = (($t2 - $t1) / $sw.ElapsedMilliseconds) * 100
    $ws_mb = $p.WorkingSet64 / 1MB
    $pm_mb = $p.PrivateMemorySize64 / 1MB
    $handles = $p.HandleCount
    Write-Output "$cpu_total,$cpu_1core,$ws_mb,$pm_mb,$handles"
    """
    res = subprocess.run(["powershell", "-Command", ps_cmd], capture_output=True, text=True)
    parts = res.stdout.strip().splitlines()[-1].split(",")
    if len(parts) >= 5:
        return {
            "cpu_total_pct": round(float(parts[0]), 2),
            "cpu_1core_pct": round(float(parts[1]), 2),
            "ram_workingset_mb": round(float(parts[2]), 1),
            "ram_private_mb": round(float(parts[3]), 1),
            "handles": int(parts[4]),
        }
    return {"cpu_total_pct": 0, "cpu_1core_pct": 0, "ram_workingset_mb": 0, "ram_private_mb": 0, "handles": 0}

class WebSocketClient:
    def __init__(self, host=HOST, port=PORT, path="/ws?role=display&link=usb"):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.settimeout(2.0)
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

    def drain_for(self, duration_s=3.0):
        t_end = time.perf_counter() + duration_s
        frames = 0
        total_bytes = 0
        self.sock.setblocking(False)
        while time.perf_counter() < t_end:
            r, _, _ = select.select([self.sock], [], [], 0.1)
            if r:
                try:
                    data = self.sock.recv(65536)
                    if not data:
                        break
                    total_bytes += len(data)
                    frames += 1
                except Exception:
                    pass
        return frames, total_bytes

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass

def main():
    print("=" * 70, flush=True)
    print("        WEYLUS PASSIVE vs ACTIVE CONSUMPTION BENCHMARK", flush=True)
    print("=" * 70, flush=True)

    kill_weylus()
    
    # 1. Start Weylus Server
    server = subprocess.Popen([EXE, "--no-gui", "--auto-start", "--try-nvenc", "--web-port", str(PORT)],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(2.0)

    # -------------------------------------------------------------
    # State 1: Server Idle (No Client Connected)
    # -------------------------------------------------------------
    print("\n[STATE 1] Server Idle (Baseline, No Client Connected)", flush=True)
    metrics_idle = get_process_metrics(sample_seconds=3.0)
    gpu_idle = get_overall_gpu()
    print(f"  CPU Total:         {metrics_idle['cpu_total_pct']}% (normalized across 16 cores)", flush=True)
    print(f"  CPU Single Core:   {metrics_idle['cpu_1core_pct']}% of 1 core", flush=True)
    print(f"  RAM (Working Set): {metrics_idle['ram_workingset_mb']} MB", flush=True)
    print(f"  RAM (Private):     {metrics_idle['ram_private_mb']} MB", flush=True)
    print(f"  GPU NVENC Active:  {gpu_idle['nvenc_util_pct']}%", flush=True)

    # -------------------------------------------------------------
    # State 2: PASSIVE Consumption (Client connected, static screen)
    # -------------------------------------------------------------
    print("\n[STATE 2] PASSIVE Consumption (Client connected, static/idle desktop)", flush=True)
    ws_passive = WebSocketClient()
    ws_passive.send_json("GetCapturableList")
    time.sleep(0.5)
    ws_passive.send_json({
        "Config": {
            "capturable_id": 0,
            "capture_cursor": False,
            "max_width": 2560,
            "max_height": 1440,
            "frame_rate": 60
        }
    })
    
    # Let connection establish
    time.sleep(1.0)

    # Sample metrics while client drains socket
    drain_thread = threading.Thread(target=ws_passive.drain_for, args=(4.0,))
    drain_thread.start()
    metrics_passive = get_process_metrics(sample_seconds=3.5)
    gpu_passive = get_overall_gpu()
    drain_thread.join()

    print(f"  CPU Total:         {metrics_passive['cpu_total_pct']}% (normalized across 16 cores)", flush=True)
    print(f"  CPU Single Core:   {metrics_passive['cpu_1core_pct']}% of 1 core (event-driven park)", flush=True)
    print(f"  RAM (Working Set): {metrics_passive['ram_workingset_mb']} MB", flush=True)
    print(f"  RAM (Private):     {metrics_passive['ram_private_mb']} MB", flush=True)
    print(f"  GPU NVENC Active:  {gpu_passive['nvenc_util_pct']}%", flush=True)
    ws_passive.close()

    # -------------------------------------------------------------
    # State 3: ACTIVE Consumption (Client connected, active 60 FPS animation)
    # -------------------------------------------------------------
    print("\n[STATE 3] ACTIVE Consumption (Client connected, active 60 FPS motion)", flush=True)
    anim_file = Path(r"G:\projects\Weylus\scripts\perf_animate.html").resolve()
    subprocess.run(["powershell", "-Command", f"Start-Process '{anim_file}'"], capture_output=True)
    time.sleep(1.5)

    ws_active = WebSocketClient()
    ws_active.send_json("GetCapturableList")
    time.sleep(0.5)
    ws_active.send_json({
        "Config": {
            "capturable_id": 0,
            "capture_cursor": False,
            "max_width": 2560,
            "max_height": 1440,
            "frame_rate": 60
        }
    })
    time.sleep(1.0)

    drain_thread2 = threading.Thread(target=ws_active.drain_for, args=(4.0,))
    drain_thread2.start()
    metrics_active = get_process_metrics(sample_seconds=3.5)
    gpu_active = get_overall_gpu()
    drain_thread2.join()

    print(f"  CPU Total:         {metrics_active['cpu_total_pct']}% (normalized across 16 cores)", flush=True)
    print(f"  CPU Single Core:   {metrics_active['cpu_1core_pct']}% of 1 core", flush=True)
    print(f"  RAM (Working Set): {metrics_active['ram_workingset_mb']} MB", flush=True)
    print(f"  RAM (Private):     {metrics_active['ram_private_mb']} MB", flush=True)
    print(f"  GPU NVENC Active:  {gpu_active['nvenc_util_pct']}%", flush=True)
    ws_active.close()

    kill_weylus()

    # -------------------------------------------------------------
    # Comparison Summary Table
    # -------------------------------------------------------------
    print("\n" + "=" * 75, flush=True)
    print("                    RESOURCE CONSUMPTION BREAKDOWN", flush=True)
    print("=" * 75, flush=True)
    print(f"{'Metric':<25} | {'Idle (No Client)':<16} | {'Passive (Static)':<18} | {'Active (60fps motion)'}", flush=True)
    print("-" * 75, flush=True)
    print(f"{'CPU (% of 1 Core)':<25} | {metrics_idle['cpu_1core_pct']:>13.1f}% | {metrics_passive['cpu_1core_pct']:>15.1f}% | {metrics_active['cpu_1core_pct']:>18.1f}%", flush=True)
    print(f"{'CPU (% Total System)':<25} | {metrics_idle['cpu_total_pct']:>13.2f}% | {metrics_passive['cpu_total_pct']:>15.2f}% | {metrics_active['cpu_total_pct']:>18.2f}%", flush=True)
    print(f"{'RAM Working Set (RSS)':<25} | {metrics_idle['ram_workingset_mb']:>13.1f}MB | {metrics_passive['ram_workingset_mb']:>15.1f}MB | {metrics_active['ram_workingset_mb']:>18.1f}MB", flush=True)
    print(f"{'RAM Private Memory':<25} | {metrics_idle['ram_private_mb']:>13.1f}MB | {metrics_passive['ram_private_mb']:>15.1f}MB | {metrics_active['ram_private_mb']:>18.1f}MB", flush=True)
    print(f"{'GPU NVENC Load':<25} | {gpu_idle['nvenc_util_pct']:>13.0f}% | {gpu_passive['nvenc_util_pct']:>15.0f}% | {gpu_active['nvenc_util_pct']:>18.0f}%", flush=True)
    print("=" * 75, flush=True)

if __name__ == "__main__":
    main()
