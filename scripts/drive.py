#!/usr/bin/env python3 -I
"""Send commands to a running Rustymatter started with RUSTYMATTER_DRIVE=<socket> (see src/devdrive.rs).
Usage: scripts/drive.py [-s SOCKET] 'click 300 200' 'type hello' 'key enter'
Each command prints its reply. Default socket: $RUSTYMATTER_DRIVE or /tmp/rm-drive.sock."""
import os, socket, sys
args = sys.argv[1:]
path = os.environ.get("RUSTYMATTER_DRIVE", "/tmp/rm-drive.sock")
if args[:1] == ["-s"]:
    path, args = args[1], args[2:]
s = socket.socket(socket.AF_UNIX); s.settimeout(30); s.connect(path)
f = s.makefile("rw")
for cmd in args:
    f.write(cmd + "\n"); f.flush()
    print(f"{cmd} -> {f.readline().strip()}")
