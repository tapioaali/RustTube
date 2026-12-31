#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
fixtures="${MPV153_FIXTURES:-$HOME/rt136.oQn1Bs}"
fw="$prior/asm/RustTube.app/Contents/Frameworks"
fixture="$fixtures/1920x1080-60.mp4"
export MACOSX_DEPLOYMENT_TARGET=11.0
clang -O2 -I mpv preroll.c -L "$fw" -lmpv.2 -framework OpenGL \
    -Wl,-headerpad_max_install_names -o nasm/preroll
install_name_tool -change @loader_path/libmpv.2.dylib "$fw/libmpv.2.dylib" nasm/preroll
codesign --force --sign - nasm/preroll
mkdir preroll-logs
for round in 0 1; do
    order=(baseline ordered legacy-no-dither preroll)
    if ((round)); then order=(preroll legacy-no-dither ordered baseline); fi
    for mode in "${order[@]}"; do
        args=()
        case "$mode" in
            preroll) args=(RT_PREROLL=1) ;;
            ordered) args=(RT_DITHER=ordered) ;;
            legacy-no-dither) args=(RT_LEGACY_SCALE=1 RT_DITHER=no) ;;
        esac
        env ${args[@]+"${args[@]}"} DYLD_INSERT_LIBRARIES="$PWD/trace.dylib" nasm/preroll \
            "$fixture" gl videotoolbox 1280 720 15.4 no \
            >"preroll-logs/$round-1920x1080-60-$mode.log" 2>&1
    done
done
