#!/bin/bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 ASSEMBLY_PROBE 1080P60_FIXTURE NEW_LOG_DIR" >&2
  exit 2
fi

probe="$1"
fixture="$2"
logs="$3"
mkdir "$logs"

for round in 1 2; do
  variants=(native masked)
  if [ "$round" = 2 ]; then
    variants=(masked native)
  fi
  for variant in "${variants[@]}"; do
    for decoder in videotoolbox no; do
      render=gl
      if [ "$decoder" = no ]; then
        render=sw
      fi
      log="$logs/$round-$variant-$decoder.log"
      POC_DISPATCH="$variant" "$probe" "$fixture" "$render" "$decoder" 1280 720 15.4 no \
        >"$log" 2>&1
      grep -E '^CPU_DISPATCH|^RESULT' "$log"
    done
  done
done
