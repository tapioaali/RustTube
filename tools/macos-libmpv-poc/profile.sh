#!/bin/bash
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: $0 1080P60_FIXTURE NEW_LOG_DIR PROBE [PROBE ...]" >&2
  exit 2
fi

fixture="$1"
logs="$2"
shift 2
mkdir "$logs"

index=0
for probe in "$@"; do
  stem="$logs/$index-$(basename "$(dirname "$probe")")"
  "$probe" "$fixture" gl videotoolbox 1280 720 15.4 no >"$stem.playback.log" 2>&1 &
  pid=$!
  sleep 3
  sample_status=0
  /usr/bin/sample "$pid" 8 5 -file "$stem.sample.txt" >"$stem.sample.log" 2>&1 || sample_status=$?
  wait "$pid"
  if [ "$sample_status" != 0 ]; then
    cat "$stem.sample.log" >&2
    exit "$sample_status"
  fi
  index=$((index + 1))
done
