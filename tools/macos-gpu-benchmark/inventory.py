#!/usr/bin/env python3
"""yt-dlp-compatible local inventory entry for the RustTube benchmark."""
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
    "title": "Synthetic local H.264 " + stem,
    "duration": 15,
    "formats": [{
        "url": "http://127.0.0.1:%s/fixture.mp4" % os.environ["RT_TEST_PORT"],
        "protocol": "http",
        "vcodec": "avc1.42C02A",
        "acodec": "aac",
        "ext": "mp4",
        "width": width,
        "height": height,
        "fps": fps,
        "format_id": "136",
        "filesize": os.stat(clip).st_size,
    }],
}))
