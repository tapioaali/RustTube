#!/bin/bash
set -euo pipefail

if [ "$#" -lt 4 ]; then
  echo "usage: $0 FIXTURE_DIR NEW_LOG_DIR FIRST_PROBE SECOND_PROBE [THIRD_PROBE ...]" >&2
  exit 2
fi

fixtures="$1"
logs="$2"
shift 2
mkdir "$logs"
pmset -g powerstate IODisplayWrangler >"$logs/display-state.txt"
pmset -g therm >"$logs/thermal-start.txt"
sysctl machdep.cpu.brand_string machdep.cpu.features machdep.cpu.leaf7_features >"$logs/cpu.txt"
shasum -a 256 "$fixtures"/{1280x720-30,1920x1080-30,1280x720-60,1920x1080-60}.mp4 >"$logs/fixtures.sha256"

probes=("$@")
count="${#probes[@]}"
for (( round=0; round<count; round++ )); do
  for clip in 1280x720-30 1920x1080-30 1280x720-60 1920x1080-60; do
    for (( order=0; order<count; order++ )); do
      index=$(( (order + round) % count ))
      exe="${probes[$index]}"
      log="$logs/$round-$clip-$order-$(basename "$(dirname "$exe")").log"
      printf '%s %s\n' "$(date -u +%FT%TZ)" "$exe" >>"$logs/order.txt"
      "$exe" "$fixtures/$clip.mp4" gl videotoolbox 1280 720 15.4 no >"$log" 2>&1
      grep '^RESULT' "$log"
    done
  done
done
pmset -g therm >"$logs/thermal-end.txt"
