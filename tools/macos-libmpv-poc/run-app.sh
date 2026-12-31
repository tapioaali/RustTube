#!/bin/bash
# Launch the scratch RustTube.app bundle on the physical Big Sur Mac with a
# disposable profile, capture app/mpv logs and mapped libraries, and stop the
# test process afterward. Experimental validation helper for tapioaali/random#151.
#
# Usage:
#   POC_ROOT=/path/to/scratch bash run-app.sh gpu|default|fallback|youtube
#
# gpu/default: plays POC_H264_CLIP over a loopback-only fixture server.
# fallback:    plays POC_VP9_CLIP (VP9, no audio) over the loopback server.
# youtube:     plays POC_YOUTUBE_URL over the ordinary network (visionOS route).
#
# Required fixture helpers in BENCH_TOOLS_DIR (copy tools/macos-gpu-benchmark/
# inventory.py and loopback.py from the repo, keep inventory.py executable):
#   inventory.py, loopback.py

set -euo pipefail

MODE="${1:-}"
case "$MODE" in
  gpu|default|fallback|youtube) ;;
  *)
    echo "usage: $0 gpu|default|fallback|youtube" >&2
    exit 2
    ;;
esac

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
POC_ROOT="${POC_ROOT:-$SCRIPT_DIR}"
POC_ROOT="$(cd "$POC_ROOT" && pwd -P)"
APP="${POC_APP:-$POC_ROOT/RustTube.app}"
PYTHON="${PYTHON:-/usr/bin/python3}"
BENCH_TOOLS_DIR="${BENCH_TOOLS_DIR:-$POC_ROOT}"
INVENTORY="$BENCH_TOOLS_DIR/inventory.py"
LOOPBACK="$BENCH_TOOLS_DIR/loopback.py"
H264_CLIP="${POC_H264_CLIP:-$POC_ROOT/fixtures/1280x720-60.mp4}"
VP9_CLIP="${POC_VP9_CLIP:-$POC_ROOT/fixtures/640x360-30.mp4}"
RUN_DIR="${POC_RUN_DIR:-$POC_ROOT/app-$MODE}"
RUN_SECONDS="${POC_RUN_SECONDS:-60}"

case "$RUN_SECONDS" in
  ''|*[!0-9]*) echo "error: POC_RUN_SECONDS must be an integer" >&2; exit 2 ;;
esac
if [ "$RUN_SECONDS" -lt 1 ]; then
  echo "error: POC_RUN_SECONDS must be positive" >&2
  exit 2
fi

if [ ! -d "$APP" ]; then
  echo "error: missing app bundle: $APP" >&2
  exit 2
fi
if [ ! -x "$INVENTORY" ] || [ ! -f "$LOOPBACK" ]; then
  echo "error: fixture helpers missing; copy inventory.py (executable) and loopback.py into $BENCH_TOOLS_DIR" >&2
  exit 2
fi
if [ -e "$RUN_DIR" ]; then
  echo "error: run directory already exists: $RUN_DIR (choose a new POC_RUN_DIR)" >&2
  exit 2
fi

is_port() {
  case "$1" in
    ''|*[!0-9]*) return 1 ;;
    *) return 0 ;;
  esac
}

port=0
pid=0
server=0
profiler=0
cleanup() {
  if [ "$profiler" != "0" ]; then
    kill "$profiler" 2>/dev/null || true
    wait "$profiler" 2>/dev/null || true
  fi
  if [ "$pid" != "0" ] &&
     [ "$(ps -ww -p "$pid" -o comm= 2>/dev/null || true)" = "$APP/Contents/MacOS/rusttube" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  if [ "$server" != "0" ]; then
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
  fi
}
trap cleanup EXIT

mkdir "$RUN_DIR"
mkdir "$RUN_DIR/profile" "$RUN_DIR/home"
clip="$H264_CLIP"
duration="${POC_H264_DURATION:-15}"

if [ "$MODE" = "youtube" ]; then
  if [ -z "${POC_YOUTUBE_URL:-}" ]; then
    echo "error: set POC_YOUTUBE_URL to the owner-approved YouTube fixture URL for youtube mode" >&2
    exit 2
  fi
  url="$POC_YOUTUBE_URL"
  printf '{"stream_backend":"visionos","codec_pref":"h264","macos_gpu_composition":true,"ambient_mode":false,"autoplay_next":false}\n' \
    > "$RUN_DIR/profile/settings.json"
else
  if [ "$MODE" = "fallback" ]; then
    clip="$VP9_CLIP"
    duration=15
    vcodec=vp9
    acodec=none
  else
    vcodec=avc1.42C02A
    acodec=aac
  fi
  if [ ! -f "$clip" ]; then
    echo "error: missing fixture clip: $clip" >&2
    exit 2
  fi
  url='https://www.youtube.com/watch?v=rt136local0'
  "$PYTHON" "$LOOPBACK" "$clip" > "$RUN_DIR/server.log" 2>&1 &
  server=$!
  for _ in $(seq 1 30); do
    port="$(head -n1 "$RUN_DIR/server.log" 2>/dev/null || true)"
    if is_port "$port"; then
      break
    fi
    sleep .1
  done
  if ! is_port "$port"; then
    echo "error: fixture server did not start" >&2
    exit 3
  fi
  gpu=false
  if [ "$MODE" = "gpu" ] || [ "$MODE" = "fallback" ]; then
    gpu=true
  fi
  printf '{"proxy":"http://127.0.0.1:%s","ytdlp_path":"%s","stream_backend":"ytdlp","codec_pref":"h264","hwdec":"auto-copy","macos_gpu_composition":%s,"ambient_mode":false,"autoplay_next":false}\n' \
    "$port" "$INVENTORY" "$gpu" > "$RUN_DIR/profile/settings.json"
  vcodec="${vcodec:-avc1.42C02A}"
  acodec="${acodec:-aac}"
fi

if [ "$MODE" = "youtube" ]; then
  clip="$H264_CLIP"
  vcodec=avc1.42C02A
  acodec=aac
fi

/usr/bin/open -n -g -a "$APP" \
  --stdout "$RUN_DIR/app.log" --stderr "$RUN_DIR/app.log" \
  --env "RUSTTUBE_DATA_DIR=$RUN_DIR/profile" \
  --env "CFFIXED_USER_HOME=$RUN_DIR/home" \
  --env "STREAMTUBE_PERF=1" \
  --env "STREAMTUBE_BENCH=1" \
  --env "STREAMTUBE_PLAYBACK_TIMING=1" \
  --env "POC_VCODEC=$vcodec" \
  --env "POC_ACODEC=$acodec" \
  --env "POC_CLIP_DURATION=$duration" \
  --env "STREAMTUBE_MPV_LOG=$RUN_DIR/mpv.log" \
  --env "RT_TEST_CLIP=$clip" \
  --env "RT_TEST_PORT=$port" \
  --args "$url"

for _ in $(seq 1 40); do
  pid="$(pgrep -f "^$APP/Contents/MacOS/rusttube" | head -n1 || true)"
  if is_port "$pid"; then
    break
  fi
  pid=0
  sleep .25
done
if [ "$pid" = "0" ]; then
  echo "error: RustTube.app process did not appear" >&2
  exit 4
fi

for i in $(seq 1 "$RUN_SECONDS"); do
  if ! ps -p "$pid" -o pid=,pcpu=,rss= >> "$RUN_DIR/process.txt"; then
    break
  fi
  /usr/sbin/lsof -p "$pid" 2>/dev/null \
    | grep -E 'libmpv|libav|libplacebo|libass|libsw' \
    > "$RUN_DIR/loaded-$i.txt" || true
  if [ "$MODE" = gpu ] && [ -n "${POC_SEEK_HELPER:-}" ]; then
    case "$i" in
      14) "$POC_SEEK_HELPER" "$pid" forward ;;
      24) "$POC_SEEK_HELPER" "$pid" backward ;;
    esac
  fi
  if [ "$i" = 8 ] && [ "${POC_PROFILE:-0}" = 1 ]; then
    /usr/bin/sample "$pid" 8 5 -file "$RUN_DIR/app.sample.txt" \
      >"$RUN_DIR/sample.log" 2>&1 &
    profiler=$!
  fi
  sleep 1
done

if [ "$profiler" != "0" ]; then
  wait "$profiler"
  profiler=0
fi

echo "run artifacts: $RUN_DIR"
echo "app log: $RUN_DIR/app.log"
echo "mpv log: $RUN_DIR/mpv.log"
