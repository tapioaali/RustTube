#!/bin/bash
set -euo pipefail
cd "${MPV153_DIR:-$HOME/mpv-153}"
prior="${MPV152_DIR:-$HOME/mpv-152}"
iina_fw="${MPV153_IINA_STACK:-$HOME/rt133.4yNdUv/stack}"
asm_fw="$prior/asm/RustTube.app/Contents/Frameworks"
tar -xzf headers.tgz
mkdir -p iina nasm
export MACOSX_DEPLOYMENT_TARGET=11.0
clang -O2 -dynamiclib trace.c -framework OpenGL -framework CoreVideo -framework IOSurface \
    -framework VideoToolbox -o trace.dylib
for variant in iina nasm; do
    if [[ $variant == iina ]]; then
        fw="$iina_fw"
    else
        fw="$asm_fw"
    fi
    clang -O2 -I mpv probe.c -L "$fw" -lmpv.2 -framework OpenGL \
        -Wl,-headerpad_max_install_names,-rpath,"$fw" -o "$variant/probe"
    if [[ $variant == nasm ]]; then
        install_name_tool -change @loader_path/libmpv.2.dylib "$fw/libmpv.2.dylib" "$variant/probe"
    fi
    codesign --force --sign - "$variant/probe"
    otool -L "$variant/probe"
done
