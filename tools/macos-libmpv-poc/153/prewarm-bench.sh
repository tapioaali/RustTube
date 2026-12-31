#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
fw="$prior/asm/RustTube.app/Contents/Frameworks"
fixture="$fixtures/1920x1080-60.mp4"
mkdir prewarm prewarm-logs
ditto "$fw" prewarm/Frameworks
cp libmpv.2.dylib prewarm/Frameworks/
cp nasm/probe prewarm/probe
install_name_tool -change "$fw/libmpv.2.dylib" \
    @loader_path/Frameworks/libmpv.2.dylib prewarm/probe
codesign --force --sign - prewarm/probe
for round in 0 1; do
    order=(nasm prewarm)
    if ((round)); then order=(prewarm nasm); fi
    for mode in "${order[@]}"; do
        DYLD_INSERT_LIBRARIES="$PWD/trace.dylib" "$mode/probe" \
            "$fixture" gl videotoolbox 1280 720 15.4 no \
            >"prewarm-logs/$round-1920x1080-60-$mode.log" 2>&1
    done
done
