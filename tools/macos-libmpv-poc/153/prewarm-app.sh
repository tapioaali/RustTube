#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
mkdir prewarm-app prewarm-app/cache
ditto full-app/RustTube.app prewarm-app/RustTube.app
cp libmpv.2.dylib prewarm-app/RustTube.app/Contents/Frameworks/
codesign --force --sign - prewarm-app/RustTube.app
codesign --verify --deep --strict prewarm-app/RustTube.app
cp "$prior/asm/probe-validation" prewarm-app/
export POC_ROOT="$PWD/prewarm-app" BENCH_TOOLS_DIR="$prior/helpers"
export POC_H264_CLIP="$PWD/full-app/fixtures/1920x1080-60.mp4" POC_H264_DURATION=90
export POC_VP9_CLIP="$prior/helpers/640x360-30.mp4"
pmset -g powerstate IODisplayWrangler >prewarm-app/display-state.txt
POC_RUN_SECONDS=25 bash "$prior/run-app.sh" gpu
POC_RUN_SECONDS=15 bash "$prior/run-app.sh" fallback
POC_CACHE_DIR="$POC_ROOT/cache" "$POC_ROOT/probe-validation" \
    "$POC_H264_CLIP" gl videotoolbox 1280 720 12 yes >prewarm-app/seek-and-cache.log 2>&1
for hwdec in videotoolbox-copy no; do
    "$POC_ROOT/probe-validation" "$fixtures/1920x1080-60.mp4" sw "$hwdec" \
        1280 720 4 no >"prewarm-app/$hwdec.log" 2>&1
done
