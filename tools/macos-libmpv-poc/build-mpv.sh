#!/bin/bash
# Apply the embedded-macOS build patch to mpv 0.42.0 and build the minimal
# libmpv profile for the experimental macOS proof of concept.
# Run inside the x86_64 macOS build VM after build-ffmpeg.sh and build-deps.sh.

set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: run this script on macOS" >&2
  exit 1
fi
if [ "$(uname -m)" != "x86_64" ]; then
  echo "error: this proof of concept was built and validated for x86_64 only; got $(uname -m)" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PATCH_FILE="$SCRIPT_DIR/mpv-0.42.0-embedded-macos.patch"
WORK="${MPV_POC_WORK:-$HOME/mpv-151-poc}"

if [ ! -d "$WORK/mpv-0.42.0" ]; then
  echo "error: missing $WORK/mpv-0.42.0; run fetch-sources.sh first" >&2
  exit 1
fi
WORK="$(cd "$WORK" && pwd -P)"
mpv_src="$WORK/mpv-0.42.0"
JOBS="${JOBS:-3}"

if [ ! -f "$PATCH_FILE" ]; then
  echo "error: missing patch file: $PATCH_FILE" >&2
  exit 1
fi

if grep -qF "dependency('appleframeworks', modules: 'IOSurface')" "$mpv_src/meson.build"; then
  echo "mpv embedded macOS patch already applied"
else
  if grep -q "player/clipboard/clipboard-mac.m" "$mpv_src/meson.build" \
     && ! grep -q "HAVE_COCOA && HAVE_SWIFT" "$mpv_src/input/input.c" \
     && ! grep -q "HAVE_COCOA && HAVE_SWIFT" "$mpv_src/player/clipboard/clipboard.c"; then
    echo "applying $PATCH_FILE"
    patch -d "$mpv_src" -p1 < "$PATCH_FILE"
  else
    echo "error: unexpected mpv source state; refusing to apply patch blindly" >&2
    exit 1
  fi
fi

# Verify every expected hunk is present before building.
grep -qF "dependency('appleframeworks', modules: 'IOSurface')" "$mpv_src/meson.build"
if grep -q "player/clipboard/clipboard-mac.m" "$mpv_src/meson.build"; then
  echo "error: clipboard-mac.m is still listed in mpv meson.build" >&2
  exit 1
fi
grep -q "HAVE_COCOA && HAVE_SWIFT" "$mpv_src/input/input.c"
grep -q "HAVE_COCOA && HAVE_SWIFT" "$mpv_src/player/main.c"
grep -q "HAVE_COCOA && HAVE_SWIFT" "$mpv_src/player/clipboard/clipboard.c"

export MACOSX_DEPLOYMENT_TARGET=11.0
export PATH="$WORK/tools/bin:$WORK/prefix/bin:$PATH"
export PYTHONPATH="$WORK/tools"
export PKG_CONFIG_LIBDIR="$WORK/prefix/lib/pkgconfig"
export PKG_CONFIG_SYSTEM_INCLUDE_PATH=/usr/include
export PKG_CONFIG_SYSTEM_LIBRARY_PATH=/usr/lib
export CFLAGS=-Werror=unguarded-availability-new
export CXXFLAGS=-Werror=unguarded-availability-new
export OBJCFLAGS=-Werror=unguarded-availability-new
export LDFLAGS=-Wl,-headerpad_max_install_names

if [ -d "$WORK/b-mpv" ]; then
  python3 -m mesonbuild.mesonmain setup --reconfigure \
    "$WORK/b-mpv" "$mpv_src" \
    --prefix="$WORK/prefix" --libdir=lib --buildtype=release --auto-features=disabled \
    -Dcplayer=false -Dlibmpv=true -Dgpl=false -Db_lundef=true -Dbuild-date=false \
    -Dcocoa=enabled -Dgl=enabled -Dgl-cocoa=enabled -Dvideotoolbox-gl=enabled \
    -Dcoreaudio=enabled -Dswift-build=disabled
else
  python3 -m mesonbuild.mesonmain setup \
    "$WORK/b-mpv" "$mpv_src" \
    --prefix="$WORK/prefix" --libdir=lib --buildtype=release --auto-features=disabled \
    -Dcplayer=false -Dlibmpv=true -Dgpl=false -Db_lundef=true -Dbuild-date=false \
    -Dcocoa=enabled -Dgl=enabled -Dgl-cocoa=enabled -Dvideotoolbox-gl=enabled \
    -Dcoreaudio=enabled -Dswift-build=disabled
fi
ninja -C "$WORK/b-mpv" -j"$JOBS" install

dylib="$WORK/prefix/lib/libmpv.2.dylib"
if [ ! -f "$dylib" ]; then
  echo "error: expected $dylib after install" >&2
  exit 1
fi

tmp_nm="$WORK/.mpv-undefined.$$"
if ! nm -m -u "$dylib" > "$tmp_nm"; then
  rm -f "$tmp_nm"
  echo "error: nm failed on $dylib" >&2
  exit 1
fi
unbound="$(grep -E '^[[:space:]]*\(undefined\) external ' "$tmp_nm" | grep -v '(from ' || true)"
rm -f "$tmp_nm"
if [ -n "$unbound" ]; then
  echo "error: libmpv has unexpectedly unbound undefined symbols:" >&2
  printf '%s\n' "$unbound" >&2
  exit 1
fi

echo "libmpv built: $dylib"
