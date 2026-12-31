#!/usr/bin/env python3
"""Extract first-render cost and startup versus final drops from probe logs."""
import argparse
import csv
import pathlib
import re
import sys

parser = argparse.ArgumentParser()
parser.add_argument("logs", type=pathlib.Path)
args = parser.parse_args()
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(["file", "first_render_s", "first_render_ms", "drops_at_1s", "drops_final"])
for path in sorted(args.logs.glob("*1920x1080-60*.log")):
    data = path.read_text(errors="replace")
    first = re.search(r"^FRAME 0 (\S+) (\S+)", data, re.MULTILINE)
    drops = re.findall(r"^SAMPLE .+? frame-drop-count=(\d+)", data, re.MULTILINE)
    if not first or not drops:
        sys.exit(f"incomplete startup evidence: {path}")
    writer.writerow([path.name, *first.groups(), drops[0], drops[-1]])
