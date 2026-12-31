#!/usr/bin/env python3
"""Export benchmark results and last matched telemetry sample as CSV."""
import argparse
import csv
import pathlib
import re
import sys

parser = argparse.ArgumentParser()
parser.add_argument("logs", type=pathlib.Path)
args = parser.parse_args()

fields = (
    "file", "CPU", "RSS", "frames", "gap_p50", "gap_p95", "call_p50",
    "call_p95", "hwdec-current", "video-params/pixelformat",
    "frame-drop-count", "decoder-frame-drop-count",
)
writer = csv.DictWriter(sys.stdout, fieldnames=fields, extrasaction="ignore", lineterminator="\n")
writer.writeheader()
logs = sorted(args.logs.glob("*.log"))
if not logs:
    sys.exit(f"no logs found under {args.logs}")
for log in logs:
    data = log.read_text(errors="replace")
    sample = re.findall(r"^SAMPLE .*$", data, re.MULTILINE)
    result = re.findall(r"^RESULT .*$", data, re.MULTILINE)
    if not sample or len(result) != 1:
        sys.exit(f"missing or ambiguous result in {log}")
    pairs = re.findall(r"(\S+)=([^ ]+)", sample[-1] + " " + result[0])
    metrics = dict(pairs)
    missing = set(fields[1:]) - metrics.keys()
    if missing:
        sys.exit(f"missing fields in {log}: {sorted(missing)}")
    writer.writerow({"file": log.name, **metrics})
