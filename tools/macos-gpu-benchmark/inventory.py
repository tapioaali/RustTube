#!/usr/bin/env python3
"""Advertise the isolated loopback fixture to RustTube's yt-dlp adapter."""
import json
import os
import sys

if "--version" in sys.argv:
    print("local benchmark fixture")
    sys.exit(0)
if not any("watch?v=rt136local0" in arg for arg in sys.argv[1:]):
    sys.exit(1)

clip = os.environ["RT_TEST_CLIP"]
stem = os.path.basename(clip)
width, height = map(int, stem.split("-")[0].split("x"))
fps = int(stem.rsplit("-", 1)[1].split(".")[0])
print(json.dumps({
    "title": "Synthetic local fixture " + stem,
    "duration": float(os.environ.get("POC_CLIP_DURATION", "15")),
    "formats": [{
        "url": "http://127.0.0.1:%s/fixture.mp4" % os.environ["RT_TEST_PORT"],
        "protocol": "http",
        "vcodec": os.environ.get("POC_VCODEC", "avc1.42C02A"),
        "acodec": os.environ.get("POC_ACODEC", "aac"),
        "ext": "mp4",
        "width": width,
        "height": height,
        "fps": fps,
        "format_id": "136",
        "filesize": os.stat(clip).st_size,
    }],
}))
