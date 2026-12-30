#!/usr/bin/env python3
"""Query libmpv JSON IPC properties for the IINA comparator."""
import json
import socket
import sys

sock = socket.socket(socket.AF_UNIX)
sock.settimeout(4)
sock.connect(sys.argv[1])
stream = sock.makefile("r")
for i, prop in enumerate(sys.argv[2:]):
    sock.sendall(json.dumps({"command": ["get_property", prop], "request_id": i}).encode() + b"\n")
    while True:
        line = stream.readline()
        if not line:
            print("%s=ipc-closed" % prop)
            break
        reply = json.loads(line)
        if reply.get("request_id") == i:
            print("%s=%s" % (prop, reply.get("data", reply.get("error"))))
            break
