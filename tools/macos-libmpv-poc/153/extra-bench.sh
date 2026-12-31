#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
export MACOSX_DEPLOYMENT_TARGET=11.0
clang -O2 -dynamiclib trace-extra.c -framework OpenGL -framework CoreVideo -framework IOSurface \
    -framework VideoToolbox -o trace-extra.dylib
mkdir extra-logs
for variant in nasm iina; do
    DYLD_INSERT_LIBRARIES="$PWD/trace-extra.dylib" "$variant/probe" \
        "$fixtures/1920x1080-60.mp4" gl videotoolbox 1280 720 15.4 no \
        >"extra-logs/$variant.log" 2>&1
done
