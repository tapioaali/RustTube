#!/bin/bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 BIG_SUR_SCRATCH VARIANT SYNTHETIC_TONE_CLIP" >&2
  exit 2
fi

scratch="$(cd "$1" && pwd -P)"
variant="$2"
clip="$3"
dir="$scratch/$variant"
logs="$dir/validation"
mkdir "$logs" "$logs/cache"
cd "$dir"
codesign --verify --deep --strict RustTube.app
pmset -g powerstate IODisplayWrangler >"$logs/display-state.txt"
pmset -g therm >"$logs/thermal.txt"

export POC_ROOT="$dir"
export BENCH_TOOLS_DIR="${BENCH_TOOLS_DIR:-$scratch/helpers}"
export POC_H264_CLIP="$clip"
export POC_H264_DURATION="${POC_H264_DURATION:-90.474333}"
export POC_VP9_CLIP="${POC_VP9_CLIP:-$BENCH_TOOLS_DIR/640x360-30.mp4}"
sw_clip="${POC_SW_CLIP:-$BENCH_TOOLS_DIR/1920x1080-60.mp4}"
if [ ! -f "$sw_clip" ]; then
  echo "error: missing 1080p60 software-render fixture: $sw_clip" >&2
  exit 2
fi
for mode in gpu default fallback youtube; do
  seconds=25
  if [ "$mode" = gpu ]; then
    seconds=70
  fi
  POC_RUN_SECONDS="$seconds" bash "$scratch/run-app.sh" "$mode" \
    >"$logs/app-$mode.log" 2>&1 || printf 'app-%s failed\n' "$mode" >&2
done

POC_CACHE_DIR="$logs/cache" ./probe-validation "$clip" gl videotoolbox 1280 720 30 yes \
  >"$logs/seek-and-cache.log" 2>&1
for hwdec in videotoolbox-copy no; do
  ./probe-validation "$sw_clip" sw "$hwdec" 1280 720 15.4 no \
    >"$logs/$hwdec.log" 2>&1
done
