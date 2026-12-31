#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
mkdir -p full-app/fixtures
clip="$PWD/full-app/fixtures/1920x1080-60.mp4"
"$prior/codec-probes/asm/ffmpeg" -v error -nostdin -stream_loop 5 \
    -i "$fixtures/1920x1080-60.mp4" -i "$prior/tone-long.mp4" \
    -map 0:v:0 -map 1:a:0 -c copy -shortest -movflags +faststart "$clip"
shasum -a 256 "$clip" > full-app/fixture.sha256
tar -xzf "$prior/RustTube-mpv152.tar.gz" -C full-app
export POC_APP="$PWD/full-app/RustTube.app"
codesign --verify --deep --strict "$POC_APP"
pmset -g powerstate IODisplayWrangler > full-app/display-state.txt
export POC_ROOT="$PWD/full-app" BENCH_TOOLS_DIR="$prior/helpers"
export POC_H264_CLIP="$clip" POC_H264_DURATION=90
export POC_VP9_CLIP="$prior/helpers/640x360-30.mp4"
POC_RUN_SECONDS=70 POC_PROFILE=1 bash "$prior/run-app.sh" gpu
POC_RUN_SECONDS=20 bash "$prior/run-app.sh" default
POC_RUN_SECONDS=20 bash "$prior/run-app.sh" fallback
POC_RUN_SECONDS=25 POC_YOUTUBE_URL='https://www.youtube.com/watch?v=jNQXAC9IVRw' \
    bash "$prior/run-app.sh" youtube
mkdir full-app/cache
POC_CACHE_DIR="$PWD/full-app/cache" "$prior/asm/probe-validation" \
    "$clip" gl videotoolbox 1280 720 30 yes >full-app/seek-and-cache.log 2>&1
for hwdec in videotoolbox-copy no; do
    "$prior/asm/probe-validation" "$fixtures/1920x1080-60.mp4" sw "$hwdec" \
        1280 720 15.4 no >"full-app/$hwdec.log" 2>&1
done
