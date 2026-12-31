#!/bin/bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 PACKAGE_DIR" >&2
  exit 2
fi

app="$1/RustTube.app"
executable="$app/Contents/MacOS/rusttube"
fw="$app/Contents/Frameworks"
codesign --verify --deep --strict "$app"
test "$(lipo -archs "$executable")" = x86_64
vtool -show-build "$executable"
for binary in "$executable" "$fw"/*.dylib; do
  otool -L "$binary"
  if otool -l "$binary" | grep 'cmd LC_RPATH' >/dev/null; then
    echo "error: unexpected rpath in $binary" >&2
    exit 1
  fi
done
du -sk "$fw"
