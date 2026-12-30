#!/usr/bin/env python3
"""Summarize macOS GPU benchmark runs into a compact CSV-like table."""
import glob
import os
import re
import statistics
import sys


def parse_rusttube(path):
    text = open(path, errors="replace").read() if os.path.exists(path) else ""
    bench = re.findall(
        r"\[bench\] video logical=([0-9.]+)x([0-9.]+) backing=(\d+)x(\d+) scale=([0-9.]+)",
        text,
    )
    backing = (int(bench[-1][2]), int(bench[-1][3])) if bench else None
    scale = float(bench[-1][4]) if bench else None
    renderers = re.findall(r"\[renderer\]([^\n]*)", text)
    renderer = renderers[-1].strip() if renderers else ""
    renderer_first = renderers[0].strip() if renderers else ""
    perf = re.findall(r"\[perf\] mpv ([0-9.]+) fps \(([0-9.]+) ms/render\).*?gl_finish ([0-9.]+) ms/frame", text)
    fps = [float(x[0]) for x in perf]
    renders = [float(x[1]) for x in perf]
    glfinish = [float(x[2]) for x in perf]
    metal = re.findall(
        r"\[perf\] .*Metal command-buffer completions ([0-9.]+)/s \| drawable presentation callbacks ([0-9.]+)/s",
        text,
    )
    hw = re.search(r"decoder=(\S+)", renderer)
    pf = re.search(r"pixelformat=(\S+)", renderer)
    dec = re.search(r"decoder_drops=(\d+)", renderer)
    vo = re.search(r"vo_drops=(\d+)", renderer)
    mailbox = re.search(r"mailbox_drops=(\d+)", renderer)
    pool = re.search(r"pool_skips=(\d+)", renderer)
    return {
        "backing": backing,
        "scale": scale,
        "hwdec": hw.group(1) if hw else "",
        "pixelformat": pf.group(1) if pf else "",
        "decoder_drops": int(dec.group(1)) if dec else None,
        "vo_drops": int(vo.group(1)) if vo else None,
        "mailbox_drops": int(mailbox.group(1)) if mailbox else None,
        "pool_skips": int(pool.group(1)) if pool else None,
        "fps_mean": statistics.mean(fps) if fps else None,
        "render_ms_mean": statistics.mean(renders) if renders else None,
        "gl_finish_ms_mean": statistics.mean(glfinish) if glfinish else None,
        "metal_completed_per_s": statistics.mean([float(a) for a, _ in metal]) if metal else None,
        "metal_presented_per_s": statistics.mean([float(b) for _, b in metal]) if metal else None,
        "renderer_first": renderer_first,
        "renderer": renderer,
    }


def parse_iina(run_dir):
    text = open(os.path.join(run_dir, "ipc.txt"), errors="replace").read() if os.path.exists(os.path.join(run_dir, "ipc.txt")) else ""
    osd = re.findall(r"osd-dimensions=\{([^}]*)\}", text)
    backing = None
    if osd:
        w = re.search(r"'w':\s*(\d+)", osd[-1])
        h = re.search(r"'h':\s*(\d+)", osd[-1])
        if w and h:
            backing = (int(w.group(1)), int(h.group(1)))
    hw = re.findall(r"hwdec-current=(\S+)", text)
    dec = re.findall(r"decoder-frame-drop-count=(\d+)", text)
    vo = re.findall(r"frame-drop-count=(\d+)", text)
    times = re.findall(r"time-pos=([0-9.]+)", text)
    return {
        "backing": backing,
        "scale": None,
        "hwdec": hw[-1] if hw else "",
        "pixelformat": "",
        "decoder_drops": int(dec[-1]) if dec else None,
        "vo_drops": int(vo[-1]) if vo else None,
        "mailbox_drops": None,
        "pool_skips": None,
        "fps_mean": None,
        "render_ms_mean": None,
        "gl_finish_ms_mean": None,
        "metal_completed_per_s": None,
        "metal_presented_per_s": None,
        "time_pos": float(times[-1]) if times else None,
        "renderer_first": "",
        "renderer": "",
    }


def process_stats(run_dir):
    path = os.path.join(run_dir, "process.txt")
    rows = []
    if os.path.exists(path):
        for line in open(path):
            parts = line.split()
            if len(parts) == 3:
                try:
                    rows.append((float(parts[1]), float(parts[2])))
                except ValueError:
                    pass
    # Keep steady-state samples after 3 seconds (roughly 5 samples).
    steady = rows[6:] if len(rows) > 8 else rows
    cpu = statistics.mean([r[0] for r in steady]) if steady else None
    rss = max([r[1] for r in rows]) / 1024.0 if rows else None
    return cpu, rss


def main():
    out = sys.argv[1]
    runs = sorted(glob.glob(os.path.join(out, "runs", "*")))
    rows = []
    mismatches = []
    for run_dir in runs:
        name = os.path.basename(run_dir)
        if name == "calibration":
            continue
        m = re.match(r"(gpu|default|iina)-(.+)-r(\d+)$", name)
        if not m:
            continue
        app, fixture, repeat = m.groups()
        if app == "iina":
            data = parse_iina(run_dir)
        else:
            data = parse_rusttube(os.path.join(run_dir, "app.log"))
        cpu, rss = process_stats(run_dir)
        data.update({"app": app, "fixture": fixture, "repeat": int(repeat), "cpu_pct": cpu, "rss_mib": rss})
        rows.append(data)
    fields = [
        "app", "fixture", "repeat", "backing", "hwdec", "pixelformat",
        "cpu_pct", "rss_mib", "fps_mean", "render_ms_mean", "gl_finish_ms_mean",
        "metal_completed_per_s", "metal_presented_per_s", "decoder_drops", "vo_drops",
        "mailbox_drops", "pool_skips",
    ]
    print(",".join(fields))
    for row in rows:
        vals = []
        for field in fields:
            value = row.get(field)
            if isinstance(value, tuple):
                value = "%dx%d" % value
            if value is None:
                value = ""
            vals.append(str(value))
        print(",".join(vals))
    by_key = {}
    for row in rows:
        by_key.setdefault((row["fixture"], row["repeat"]), {})[row["app"]] = row["backing"]
    for key, apps in sorted(by_key.items()):
        if "gpu" in apps and "default" in apps and "iina" in apps:
            if not (apps["gpu"] == apps["default"] == apps["iina"]):
                mismatches.append((key, apps))
    if mismatches:
        print("# backing rectangle mismatches:", file=sys.stderr)
        for key, apps in mismatches:
            print("#  %s %s" % (key, apps), file=sys.stderr)
        sys.exit(4)


if __name__ == "__main__":
    main()
