#!/usr/bin/env python3
"""Loopback-only bounded-range fixture server used by the macOS benchmark."""
import http.server
import os
import re
import socketserver
import sys
import urllib.parse

CLIP = sys.argv[1]
SIZE = os.path.getsize(CLIP)


class Fixture(http.server.BaseHTTPRequestHandler):
    def do_CONNECT(self):
        self.send_error(403)

    def do_GET(self):
        target = urllib.parse.urlsplit(self.path)
        if target.path != "/fixture.mp4":
            self.send_error(403)
            return
        start, end = 0, SIZE - 1
        header = self.headers.get("Range")
        if header:
            match = re.match(r"^bytes=(\d+)-(\d*)$", header)
            if not match:
                self.send_error(416)
                return
            start = int(match.group(1))
            if match.group(2):
                end = min(end, int(match.group(2)))
            if start > end:
                self.send_error(416)
                return
        self.send_response(206 if header else 200)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        if header:
            self.send_header("Content-Range", "bytes %d-%d/%d" % (start, end, SIZE))
        self.end_headers()
        with open(CLIP, "rb") as source:
            source.seek(start)
            remaining = end - start + 1
            while remaining:
                chunk = source.read(min(65536, remaining))
                if not chunk:
                    break
                try:
                    self.wfile.write(chunk)
                except (BrokenPipeError, ConnectionResetError):
                    break
                remaining -= len(chunk)


class ThreadedServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


server = ThreadedServer(("127.0.0.1", 0), Fixture)
print(server.server_address[1])
sys.stdout.flush()
server.serve_forever()
