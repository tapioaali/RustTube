"""Summarize #153 probe logs; report per-run rather than pooled medians."""
import csv
import pathlib
import re
import statistics
import sys


def groups(pattern, data):
    match = re.search(pattern, data, re.MULTILINE)
    if not match:
        raise ValueError(f"missing {pattern}")
    return match.groups()


def triple(text):
    return tuple(map(int, text.split("/")))


def trace_row(line):
    fields = line.split()
    return dict(
        time=float(fields[2]), render=int(fields[3]), flush=int(fields[4]),
        cpu=int(fields[5]), pixel_buffer=int(fields[6], 16), plane0=int(fields[7]),
        plane1=int(fields[8]), errors=int(fields[9]), attachments=int(fields[10]),
        attach_ns=int(fields[11]),
        **{key: triple(value) for key, value in (x.split("=") for x in fields[12:])},
    )


def ms(ns):
    return round(ns / 1e6, 4)


def summarize(path):
    data = path.read_text(errors="replace")
    offset, first_ms = groups(r"^FRAME 0 (\S+) (\S+)", data)
    cpu, rss, steady = groups(r"^RESULT .*CPU=(\S+)% RSS=(\S+)MiB .*call_p50=(\S+)ms", data)
    samples = re.findall(r"^SAMPLE .+? frame-drop-count=(\d+) decoder-frame-drop-count=(\d+)",
                         data, re.MULTILINE)
    direct = "hwdec-current=videotoolbox video-params/pixelformat=videotoolbox" in data
    _, decoder = samples[-1]
    row = dict(file=path.name, cpu_pct=cpu, rss_mib=rss, render_first_s=offset,
               first_ms=first_ms, median_ms=steady, startup_drops=samples[0][0],
               later_drops=int(samples[-1][0]) - int(samples[0][0]),
               decoder_drops=decoder, direct_vt=direct)
    trace = [trace_row(line) for line in data.splitlines() if line.startswith("TRACE ")]
    if not trace:
        return row
    first = trace[0]
    mid = [event for event in trace if 2 <= event["time"] < 14]
    mapped = [event for event in mid if event["map"][0]]
    row.update(
        context_ms=groups(r"^CONTEXT (\S+) ms", data)[0],
        first_attachment_calls=first["attachments"],
        first_attachment_ms=ms(first["attach_ns"]),
        mid_attachment_calls=mid[-1]["attachments"] - mid[0]["attachments"],
        mid_attachment_ms=ms(mid[-1]["attach_ns"] - mid[0]["attach_ns"]),
        map_errors=sum(event["errors"] for event in trace),
        mid_mapped_frames=len(mapped),
        mid_surfaces=len({event["plane0"] for event in mapped}),
        mid_pixel_buffers=len({event["pixel_buffer"] for event in mapped}),
        mid_plane_mismatches=sum(event["plane0"] != event["plane1"] for event in mapped),
        mid_consecutive_surface_reuses=sum(a["plane0"] == b["plane0"]
                                           for a, b in zip(mapped, mapped[1:])),
    )
    for key in ("render", "flush", "cpu"):
        row[f"first_{key}_ms"] = ms(first[key])
        row[f"mid_{key}_ms"] = ms(statistics.median(event[key] for event in mid))
    for key in ("map", "surface", "attach", "gen", "bind", "compile", "link", "alloc", "draw", "finish"):
        row[f"first_{key}_calls"], elapsed, cpu = first[key]
        row[f"first_{key}_ms"] = ms(elapsed)
        row[f"first_{key}_cpu_ms"] = ms(cpu)
        row[f"mid_{key}_calls"] = statistics.median(event[key][0] for event in mid)
        row[f"mid_{key}_ms"] = ms(statistics.median(event[key][1] for event in mid))
        row[f"mid_{key}_cpu_ms"] = ms(statistics.median(event[key][2] for event in mid))
    for key in ("decode", "wait"):
        row[f"first_vt_{key}_calls"] = first[key][0]
        row[f"first_vt_{key}_ms"] = ms(first[key][1])
        row[f"mid_vt_{key}_calls"] = mid[-1][key][0] - mid[0][key][0]
        row[f"mid_vt_{key}_ms"] = ms(mid[-1][key][1] - mid[0][key][1])
    return row


rows = [summarize(path) for directory in sys.argv[1:]
        for path in sorted(pathlib.Path(directory).glob("*.log"))]
if not rows:
    sys.exit("pass one or more probe log directories")
columns = list(dict.fromkeys(key for row in rows for key in row))
writer = csv.DictWriter(sys.stdout, columns, lineterminator="\n")
writer.writeheader()
writer.writerows(rows)
