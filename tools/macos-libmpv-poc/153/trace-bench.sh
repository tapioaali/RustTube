#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
mkdir trace-logs
for round in 0 1; do
    order=(iina:base nasm:trace nasm:base iina:trace)
    if ((round)); then order=(iina:trace nasm:base nasm:trace iina:base); fi
    for clip in 1920x1080-60; do
        for config in "${order[@]}"; do
            variant=${config%:*}
            mode=${config#*:}
            inject=()
            if [[ $mode == trace ]]; then inject=(DYLD_INSERT_LIBRARIES="$PWD/trace.dylib"); fi
            log="trace-logs/$round-$clip-$variant-$mode.log"
            env ${inject[@]+"${inject[@]}"} "$variant/probe" \
                "$fixtures/$clip.mp4" gl videotoolbox 1280 720 15.4 no >"$log" 2>&1
            grep '^RESULT' "$log"
            if [[ $mode == trace ]]; then grep -m1 '^TRACE ' "$log"; fi
        done
    done
done
# Diagnostic only: simpler scaling, and separately force the simplest renderer.
for round in 0 1; do
    order=(nasm:dumb iina:dumb nasm:legacy)
    if ((round)); then order=(nasm:legacy iina:dumb nasm:dumb); fi
    for config in "${order[@]}"; do
        variant=${config%:*}
        mode=${config#*:}
        option=RT_DUMB
        if [[ $mode == legacy ]]; then option=RT_LEGACY_SCALE; fi
        env "$option=1" DYLD_INSERT_LIBRARIES="$PWD/trace.dylib" "$variant/probe" \
            "$fixtures/1920x1080-60.mp4" gl videotoolbox 1280 720 15.4 no \
            >"trace-logs/$round-1920x1080-60-$variant-$mode.log" 2>&1
    done
done
