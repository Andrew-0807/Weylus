import os
import sys
import time
import json
import socket
import struct
import base64
import subprocess

def kill_weylus():
    subprocess.run(["powershell", "-Command", "Get-Process weylus -ErrorAction SilentlyContinue | Stop-Process -Force"], capture_output=True)
    time.sleep(0.5)

def probe():
    kill_weylus()
    p = subprocess.Popen([r"G:\projects\Weylus\target\release\weylus.exe", "--no-gui", "--auto-start", "--try-nvenc", "--web-port", "1701"])
    time.sleep(2.0)
    
    sock = socket.socket()
    sock.connect(("127.0.0.1", 1701))
    key = base64.b64encode(os.urandom(16)).decode('utf-8')
    headers = f"GET /ws?role=display HTTP/1.1\r\nHost: 127.0.0.1:1701\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    sock.sendall(headers.encode())
    while b"\r\n\r\n" not in sock.recv(4096): pass
    
    # Get capturables
    msg = '"GetCapturableList"'.encode()
    mask = os.urandom(4)
    head = bytearray([0x81, 0x80 | len(msg)]) + mask
    sock.sendall(head + bytearray(b ^ mask[i % 4] for i, b in enumerate(msg)))
    
    # Read until capturable list
    time.sleep(0.5)
    data = sock.recv(4096)
    print("Received raw:", data[:100])
    sock.close()
    
    kill_weylus()

probe()
