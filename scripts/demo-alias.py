"""Gives the local test server a presentable name for screenshots: http://quillfish.local → 127.0.0.1:8065.
No /etc/hosts and no root: the name is a Bonjour (mDNS) record for ::1, and this process forwards
[::1]:80 to the Docker server. Only connections from this Mac (::1) are accepted.
  python3 -I scripts/demo-alias.py [name]     (runs until killed; default name quillfish.local)"""
import asyncio, signal, socket, subprocess, sys

NAME = sys.argv[1] if len(sys.argv) > 1 else "quillfish.local"
TARGET = ("127.0.0.1", 8065)


async def pipe(r, w):
    try:
        while data := await r.read(65536):
            w.write(data)
            await w.drain()
    except (ConnectionError, asyncio.CancelledError):
        pass
    finally:
        w.close()


async def handle(cr, cw):
    peer = cw.get_extra_info("peername")[0]
    if peer != "::1":
        cw.close()
        return
    try:
        sr, sw = await asyncio.open_connection(*TARGET)
    except OSError:
        cw.close()
        return
    await asyncio.gather(pipe(cr, sw), pipe(sr, cw))


async def main():
    # macOS lets non-root processes bind port 80 only on the wildcard address; IPv6-only so the
    # IPv4 :80 of other local servers is untouched, and handle() drops anything not from ::1.
    s = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
    s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("::", 80))
    server = await asyncio.start_server(handle, sock=s)
    mdns = subprocess.Popen(["dns-sd", "-P", "rustymatter-demo", "_http._tcp", "local", "80", NAME, "::1"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print(f"http://{NAME} -> {TARGET[0]}:{TARGET[1]}", flush=True)
    try:
        async with server:
            await server.serve_forever()
    finally:
        mdns.terminate()


signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))  # so the mDNS record is withdrawn
try:
    asyncio.run(main())
except KeyboardInterrupt:
    pass
