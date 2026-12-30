#!/usr/bin/env python3
"""Forward stdio to the macOS guest SSH port through the Dockurr container.

Copy this file into the container's persistent storage:
    docker cp tools/macos-vm/stdio_proxy.py macos:/storage/stdio_proxy.py

Then use it from the Docker Desktop host in ~/.ssh/config:
    ProxyCommand docker exec -i macos python3 /storage/stdio_proxy.py
"""

import os
import select
import socket
import sys

HOST = os.environ.get("GUEST_HOST", "172.30.0.2")
PORT = int(os.environ.get("GUEST_PORT", "22"))


def write_all(fd, data):
    view = memoryview(data)
    while view:
        try:
            written = os.write(fd, view)
        except InterruptedError:
            continue
        except BlockingIOError:
            select.select([], [fd], [])
            continue
        if written == 0:
            raise OSError(f"short write to file descriptor {fd}")
        view = view[written:]


def main():
    try:
        sock = socket.create_connection((HOST, PORT), timeout=10)
    except OSError as exc:
        print(f"stdio_proxy: cannot connect to {HOST}:{PORT}: {exc}", file=sys.stderr)
        return 1

    stdin_open = True
    try:
        while True:
            readable, _, _ = select.select(
                [sock] + ([0] if stdin_open else []), [], []
            )
            if 0 in readable:
                data = os.read(0, 65536)
                if not data:
                    stdin_open = False
                    try:
                        sock.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass
                else:
                    sock.sendall(data)
            if sock in readable:
                data = sock.recv(65536)
                if not data:
                    break
                write_all(1, data)
    finally:
        sock.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
