#!/bin/bash
# Reproducible matched macOS GPU vs default RustTube vs IINA 1.3.5 benchmark.
# Runs only on the target Mac (uses its read-only IINA libmpv stack and local
# ffmpeg/clang); does not install anything or change system settings.
set -euo pipefail

command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 2; }
command -v sandbox-exec >/dev/null || { echo "sandbox-exec is required" >&2; exit 2; }
if [[ "$(uname -s)" != Darwin ]]; then echo "run this on macOS" >&2; exit 2; fi

HERE="$(cd "$(dirname "$0")" && pwd)"
STACK="${STACK:-$HOME/rt133.4yNdUv/stack}"
IINA_BIN="${IINA_BIN:-$HOME/Applications/IINA.app/Contents/MacOS/IINA}"
FFMPEG="${FFMPEG:-/usr/local/bin/ffmpeg}"
RUSTTUBE_GPU_BIN="${RUSTTUBE_GPU_BIN:?set RUSTTUBE_GPU_BIN to the macOS GPU build executable}"
RUSTTUBE_DEFAULT_BIN="${RUSTTUBE_DEFAULT_BIN:?set RUSTTUBE_DEFAULT_BIN to the default/copy-back build executable}"
OUT="${OUT:-$PWD/macos-gpu-bench-results}"
DURATION="${DURATION:-15}"
RUN_SECONDS="${RUN_SECONDS:-16}"
REPEATS="${REPEATS:-2}"
WINDOW_SIZE="${WINDOW_SIZE:-1440x900}"
BENCH_AUDIO="${BENCH_AUDIO:-1}"
PYTHON="${PYTHON:-/usr/bin/python3}"

[[ -x "$RUSTTUBE_GPU_BIN" ]] || { echo "missing GPU binary: $RUSTTUBE_GPU_BIN" >&2; exit 2; }
[[ -x "$RUSTTUBE_DEFAULT_BIN" ]] || { echo "missing default binary: $RUSTTUBE_DEFAULT_BIN" >&2; exit 2; }
[[ -x "$IINA_BIN" ]] || { echo "missing IINA binary: $IINA_BIN" >&2; exit 2; }
[[ -d "$STACK" ]] || { echo "missing IINA libmpv stack: $STACK" >&2; exit 2; }
[[ -x "$FFMPEG" ]] || { echo "missing ffmpeg: $FFMPEG" >&2; exit 2; }

mkdir -p "$OUT/fixtures" "$OUT/runs"
chmod +x "$HERE/loopback.py" "$HERE/inventory.py" "$HERE/query_mpv.py" "$HERE/benchmark.sh"

# Record and check the IINA comparator provenance before any measurement.
IINA_APP="${IINA_APP:-$(cd "$(dirname "$IINA_BIN")/../.." 2>/dev/null && pwd || true)}"
IINA_EXPECTED_VERSION="${IINA_EXPECTED_VERSION:-1.3.5}"
snapshot_provenance() {
  local file="$1"
  {
    echo "time=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "iina_bin=$IINA_BIN"
    echo "iina_app=$IINA_APP"
    echo "iina_expected_version=$IINA_EXPECTED_VERSION"
    echo "stack=$STACK"
    if [[ -n "$IINA_APP" && -f "$IINA_APP/Contents/Info.plist" ]]; then
      /usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$IINA_APP/Contents/Info.plist" 2>/dev/null | sed 's/^/iina_version=/' || true
      /usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$IINA_APP/Contents/Info.plist" 2>/dev/null | sed 's/^/iina_build=/' || true
      codesign -dv --verbose=4 "$IINA_APP" 2>&1 | sed 's/^/codesign=/' || true
      find "$IINA_APP" \( -name 'libmpv*.dylib' -o -name 'libavcodec*.dylib' -o -name 'libavformat*.dylib' -o -name 'libavutil*.dylib' \) -type f -exec shasum -a 256 {} \; 2>/dev/null | sed 's/^/bundle_sha256=/' || true
    fi
    codesign -dv --verbose=4 "$STACK/libmpv.2.dylib" 2>&1 | sed 's/^/stack_codesign=/' || true
    shasum -a 256 "$STACK"/*.dylib 2>/dev/null | sed 's/^/stack_sha256=/' || true
    otool -L "$STACK/libmpv.2.dylib" 2>/dev/null | sed 's/^/libmpv_link=/' || true
  } > "$file"
  local actual
  actual="$(sed -n 's/^iina_version=//p' "$file" | head -n 1)"
  if [[ -n "$IINA_EXPECTED_VERSION" && -n "$actual" && "$actual" != "$IINA_EXPECTED_VERSION" ]]; then
    echo "IINA version $actual does not match expected $IINA_EXPECTED_VERSION; set IINA_EXPECTED_VERSION to override" >&2
    exit 2
  fi
  local bundle_libmpv bundle_hash stack_hash
  bundle_libmpv="$(find "$IINA_APP" -name 'libmpv*.dylib' -type f -print -quit 2>/dev/null || true)"
  if [[ -n "$bundle_libmpv" && -f "$STACK/libmpv.2.dylib" ]]; then
    bundle_hash="$(shasum -a 256 "$bundle_libmpv" | awk '{print $1}')"
    stack_hash="$(shasum -a 256 "$STACK/libmpv.2.dylib" | awk '{print $1}')"
    {
      echo "bundle_libmpv=$bundle_libmpv"
      echo "bundle_libmpv_sha256=$bundle_hash"
      echo "stack_libmpv_sha256=$stack_hash"
    } >> "$file"
    if [[ "$bundle_hash" != "$stack_hash" && "${ALLOW_STACK_MISMATCH:-0}" != 1 ]]; then
      echo "IINA libmpv provenance mismatch between bundle and stack; set ALLOW_STACK_MISMATCH=1 to proceed after recording it" >&2
      exit 2
    fi
  fi
}
snapshot_provenance "$OUT/provenance.txt"
echo "Recorded IINA/library provenance in $OUT/provenance.txt"

# Generate four local H.264 fixtures with a 440 Hz generated tone burst every
# second, matching the duration and cadence matrix reviewed in #137.
for dim in 1280x720 1920x1080; do
  for rate in 30 60; do
    clip="$OUT/fixtures/${dim}-${rate}.mp4"
    if [[ ! -f "$clip" ]]; then
      "$FFMPEG" -nostdin -hide_banner -loglevel error \
        -f lavfi -i "testsrc2=size=${dim}:rate=${rate}" \
        -f lavfi -i 'aevalsrc=0.25*sin(2*PI*440*t)*lt(mod(t\,1)\,0.12):s=48000' \
        -t "$DURATION" -c:v libx264 -preset ultrafast -crf 23 -pix_fmt yuv420p \
        -g "$((2 * rate))" -c:a aac -ac 2 -b:a 128k -shortest -y "$clip"
    fi
  done
done
shasum -a 256 "$OUT"/fixtures/*.mp4 > "$OUT/fixtures.sha256"

snapshot_environment() {
  local file="$1"
  {
    echo "time=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    sw_vers
    uname -m
    pmset -g batt || true
    pmset -g therm || true
    pmset -g powerstate IODisplayWrangler || true
    pmset -g assertions || true
  } > "$file"
}
snapshot_environment "$OUT/environment-start.txt"

profile_settings() {
  local profile="$1" port="$2" gpu="$3"
  "$PYTHON" - "$profile/settings.json" "$port" "$HERE/inventory.py" "$gpu" "$BENCH_AUDIO" <<'PY'
import json, sys
path, port, inventory, gpu, audio = sys.argv[1:]
settings = {
    "proxy": "http://127.0.0.1:%s" % port,
    "ytdlp_path": inventory,
    "stream_backend": "ytdlp",
    "codec_pref": "h264",
    "hwdec": "auto-copy",
    "macos_gpu_composition": gpu == "1",
    "autoplay_next": False,
    "ambient_mode": False,
    "full_resolution": False,
    "resume_playback": False,
    "sponsorblock": False,
    "annotations": False,
    "dearrow_titles": False,
    "dearrow_thumbnails": False,
    "volume": 80.0 if audio == "1" else 0.0,
}
with open(path, "w") as f:
    json.dump(settings, f)
PY
}

# Calibrate the RustTube video backing rectangle once so IINA is launched with
# the same logical geometry. IINA's mpv geometry is in points; its reported
# osd-dimensions is the backing rectangle in pixels.
CAL_LOGDIR="$OUT/runs/calibration"
mkdir -p "$CAL_LOGDIR/home"
port=0
"$PYTHON" "$HERE/loopback.py" "$OUT/fixtures/1280x720-30.mp4" > "$CAL_LOGDIR/server.log" 2>&1 &
server=$!
for _ in $(seq 1 50); do
  port="$(head -n 1 "$CAL_LOGDIR/server.log" 2>/dev/null || true)"
  [[ "$port" =~ ^[0-9]+$ ]] && break
  sleep 0.1
done
[[ "$port" =~ ^[0-9]+$ ]] || { echo "fixture server did not start" >&2; exit 3; }
profile_settings "$CAL_LOGDIR/home" "$port" 1
RT_TEST_CLIP="$OUT/fixtures/1280x720-30.mp4" RT_TEST_PORT="$port" \
  RUSTTUBE_DATA_DIR="$CAL_LOGDIR/home" STREAMTUBE_PERF=1 STREAMTUBE_BENCH=1 \
  STREAMTUBE_WINDOW_SIZE="$WINDOW_SIZE" STREAMTUBE_PLAYBACK_TIMING=1 \
  STREAMTUBE_MPV_LOG="$CAL_LOGDIR/mpv.log" \
  /usr/bin/sandbox-exec -p '(version 1) (allow default) (deny network-outbound (remote ip "*:*")) (allow network-outbound (remote ip "localhost:*"))' \
  /usr/bin/env DYLD_LIBRARY_PATH="$STACK" "$RUSTTUBE_GPU_BIN" \
  'https://www.youtube.com/watch?v=rt136local0' > "$CAL_LOGDIR/app.log" 2>&1 &
pid=$!
sleep 5
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
kill "$server" 2>/dev/null || true
wait "$server" 2>/dev/null || true

read -r IINA_GEOM GEOM_W GEOM_H GEOM_SCALE < <("$PYTHON" - "$CAL_LOGDIR/app.log" <<'PY'
import re, sys
text = open(sys.argv[1], errors="replace").read()
m = re.findall(r"\[bench\] video logical=[0-9.]+x[0-9.]+ backing=(\d+)x(\d+) scale=([0-9.]+)", text)
if not m:
    print("1280x720 1280 720 1.0")
else:
    w, h, s = int(m[-1][0]), int(m[-1][1]), float(m[-1][2])
    print("%dx%d %d %d %s" % (round(w / s), round(h / s), w, h, s))
PY
)
echo "Calibrated RustTube video backing ${GEOM_W}x${GEOM_H} at scale ${GEOM_SCALE}; IINA geometry ${IINA_GEOM}"

run_rusttube() {
  local app="$1" clip="$2" run_dir="$3" gpu="$4"
  local profile="$run_dir/home"
  mkdir -p "$profile"
  snapshot_environment "$run_dir/display-before.txt"
  local port=0
  "$PYTHON" "$HERE/loopback.py" "$clip" > "$run_dir/server.log" 2>&1 &
  local server=$!
  for _ in $(seq 1 50); do
    port="$(head -n 1 "$run_dir/server.log" 2>/dev/null || true)"
    [[ "$port" =~ ^[0-9]+$ ]] && break
    sleep 0.1
  done
  [[ "$port" =~ ^[0-9]+$ ]] || { echo "fixture server did not start" >&2; return 3; }
  profile_settings "$profile" "$port" "$gpu"
  local bin="$RUSTTUBE_DEFAULT_BIN"
  [[ "$app" == gpu ]] && bin="$RUSTTUBE_GPU_BIN"
  local start
  start="$(date +%s)"
  RT_TEST_CLIP="$clip" RT_TEST_PORT="$port" \
    RUSTTUBE_DATA_DIR="$profile" STREAMTUBE_PERF=1 STREAMTUBE_BENCH=1 \
    STREAMTUBE_WINDOW_SIZE="$WINDOW_SIZE" STREAMTUBE_PLAYBACK_TIMING=1 \
    STREAMTUBE_MPV_LOG="$run_dir/mpv.log" \
    /usr/bin/sandbox-exec -p '(version 1) (allow default) (deny network-outbound (remote ip "*:*")) (allow network-outbound (remote ip "localhost:*"))' \
    /usr/bin/env DYLD_LIBRARY_PATH="$STACK" "$bin" \
    'https://www.youtube.com/watch?v=rt136local0' > "$run_dir/app.log" 2>&1 &
  local pid=$!
  : > "$run_dir/process.txt"
  while kill -0 "$pid" 2>/dev/null; do
    ps -p "$pid" -o pid=,pcpu=,rss= >> "$run_dir/process.txt" || true
    if (( $(date +%s) - start >= RUN_SECONDS )); then break; fi
    sleep 0.5
  done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  kill "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
  snapshot_environment "$run_dir/display-after.txt"
}

run_iina() {
  local clip="$1" run_dir="$2"
  local media="$run_dir/media"
  mkdir -p "$run_dir/home" "$media"
  ln -f "$clip" "$media/$(basename "$clip")" 2>/dev/null || cp "$clip" "$media/"
  snapshot_environment "$run_dir/display-before.txt"
  local sock="$run_dir/ipc"
  local audio=()
  if [[ "$BENCH_AUDIO" == 1 ]]; then audio=(--mpv-volume=80); else audio=(--mpv-audio=no); fi
  HOME="$run_dir/home" CFFIXED_USER_HOME="$run_dir/home" \
    "$IINA_BIN" --mpv-config=no --mpv-ytdl=no "${audio[@]}" \
    --mpv-hwdec=videotoolbox --mpv-geometry="$IINA_GEOM" --mpv-keep-open=always \
    "--mpv-log-file=$run_dir/mpv.log" "--mpv-input-ipc-server=$sock" \
    "$media/$(basename "$clip")" > "$run_dir/app.log" 2>&1 &
  local pid=$!
  local start
  start="$(date +%s)"
  : > "$run_dir/process.txt"
  : > "$run_dir/ipc.txt"
  while kill -0 "$pid" 2>/dev/null; do
    ps -p "$pid" -o pid=,pcpu=,rss= >> "$run_dir/process.txt" || true
    if [[ -S "$sock" ]]; then
      "$PYTHON" "$HERE/query_mpv.py" "$sock" \
        path hwdec-current current-vo vo-configured osd-dimensions time-pos \
        frame-drop-count decoder-frame-drop-count \
        >> "$run_dir/ipc.txt" 2>&1 || true
    fi
    if (( $(date +%s) - start >= RUN_SECONDS )); then break; fi
    sleep 0.5
  done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  snapshot_environment "$run_dir/display-after.txt"
}

APPS=(gpu default iina)
FIXTURES=(1280x720-30 1920x1080-30 1280x720-60 1920x1080-60)
for repeat in $(seq 1 "$REPEATS"); do
  for fixture in "${FIXTURES[@]}"; do
    clip="$OUT/fixtures/${fixture}.mp4"
    order="$("$PYTHON" - "$repeat" "$fixture" "${APPS[@]}" <<'PY'
import random, sys
seed = "%s:%s" % (sys.argv[1], sys.argv[2])
apps = sys.argv[3:]
r = random.Random(seed)
r.shuffle(apps)
print(" ".join(apps))
PY
)"
    echo "repeat=$repeat fixture=$fixture order=$order"
    for app in $order; do
      run_dir="$OUT/runs/${app}-${fixture}-r${repeat}"
      rm -rf "$run_dir"
      mkdir -p "$run_dir"
      echo "  running $app..."
      case "$app" in
        gpu) run_rusttube gpu "$clip" "$run_dir" 1 ;;
        default) run_rusttube default "$clip" "$run_dir" 0 ;;
        iina) run_iina "$clip" "$run_dir" ;;
      esac
    done
  done
done
snapshot_environment "$OUT/environment-end.txt"
"$PYTHON" "$HERE/summarize.py" "$OUT" | tee "$OUT/summary.txt"
