#!/bin/bash
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 BASELINE_FFMPEG ASM_FFMPEG 1080P60_FIXTURE NEW_LOG_DIR" >&2
  exit 2
fi

baseline="$1"
asm="$2"
fixture="$3"
logs="$4"
mkdir "$logs"

for round in 0 1 2; do
  variants=(baseline assembly masked)
  for (( order=0; order<3; order++ )); do
    variant="${variants[$(((round + order) % 3))]}"
    ffmpeg="$asm"
    flags=()
    case "$variant" in
      baseline) ffmpeg="$baseline" ;;
      masked) flags=(-cpuflags -avx2-fma3) ;;
    esac
    log="$logs/$round-$variant.log"
    "$ffmpeg" -nostdin -hide_banner -nostats -benchmark ${flags[@]+"${flags[@]}"} \
      -hwaccel none -threads 1 -i "$fixture" -map 0:v:0 -an -sn -f null - >"$log" 2>&1
    grep -E '^frame=|^bench:' "$log"
  done
done
