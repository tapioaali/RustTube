#!/bin/bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 VARIANT_DIR MPV_SOURCE FFmpeg_SOURCE" >&2
  exit 2
fi

script_dir="$(cd "$(dirname "$0")" && pwd -P)"
dir="$(cd "$1" && pwd -P)"
mpv="$(cd "$2" && pwd -P)"
ffmpeg="$(cd "$3" && pwd -P)"
fw="$dir/RustTube.app/Contents/Frameworks"
src="$script_dir/probes"
export MACOSX_DEPLOYMENT_TARGET=11.0

for name in probe probe-validation; do
  clang -O2 -I "$mpv/include/mpv" "$src/$name.c" -L "$fw" -lmpv.2 \
    -Wl,-headerpad_max_install_names -framework OpenGL -o "$dir/$name"
  install_name_tool -change @loader_path/libmpv.2.dylib \
    @loader_path/RustTube.app/Contents/Frameworks/libmpv.2.dylib "$dir/$name"
  codesign --force --sign - "$dir/$name"
done

clang -O2 -DPOC_TEST_DISPATCH -I "$src" -I "$mpv/include/mpv" -I "$ffmpeg" \
  "$src/probe.c" -L "$fw" -lmpv.2 -Wl,-headerpad_max_install_names \
  -framework OpenGL -o "$dir/probe-dispatch"
install_name_tool -change @loader_path/libmpv.2.dylib \
  @loader_path/RustTube.app/Contents/Frameworks/libmpv.2.dylib "$dir/probe-dispatch"
codesign --force --sign - "$dir/probe-dispatch"
