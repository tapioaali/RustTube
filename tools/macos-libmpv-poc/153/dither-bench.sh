#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
fw="$prior/asm/RustTube.app/Contents/Frameworks"
mkdir -p dither-source
tar -xzf dither-source.tgz -C dither-source
export MACOSX_DEPLOYMENT_TARGET=11.0
clang -O3 -DNDEBUG -I dither-source dither-probe.c dither-source/video/out/dither.c \
    dither-source/ta/{ta,ta_talloc,ta_utils}.c \
    -L "$fw" -lavutil.61 -Wl,-headerpad_max_install_names -o dither-probe
install_name_tool -change @loader_path/libavutil.61.dylib "$fw/libavutil.61.dylib" dither-probe
codesign --force --sign - dither-probe
./dither-probe
