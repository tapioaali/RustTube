#!/bin/bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 BUILD_PREFIX NEW_PROBE_DIRECTORY" >&2
  exit 2
fi

prefix="$(cd "$1" && pwd -P)"
output="$2"
mkdir "$output"
cp -L "$prefix/bin/ffmpeg" "$output/ffmpeg"
for name in libavdevice.63 libavfilter.12 libavformat.63 libavcodec.63 \
  libavutil.61 libswresample.7 libswscale.10; do
  cp -L "$prefix/lib/$name.dylib" "$output/$name.dylib"
done

for binary in "$output/ffmpeg" "$output"/*.dylib; do
  args=()
  old_id=""
  if [[ "$binary" = *.dylib ]]; then
    old_id="$(otool -D "$binary" | sed -n '2p')"
    args+=(-id "@loader_path/$(basename "$binary")")
  fi
  while IFS= read -r edge; do
    if [ "$edge" = "$old_id" ]; then
      continue
    fi
    case "$edge" in
      "$prefix"/lib/*)
        name="$(basename "$edge")"
        test -f "$output/$name"
        args+=(-change "$edge" "@loader_path/$name")
        ;;
      /usr/lib/*|/System/Library/*) ;;
      *) echo "error: unexpected FFmpeg probe dependency: $edge" >&2; exit 1 ;;
    esac
  done < <(otool -L "$binary" | awk 'NR > 1 {print $1}')
  install_name_tool "${args[@]}" "$binary"
  codesign --force --sign - "$binary"
  codesign --verify --strict "$binary"
done
