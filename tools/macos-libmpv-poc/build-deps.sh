#!/bin/bash
# Build pkgconf, FriBidi, FreeType, HarfBuzz, libass, and libplacebo for the
# experimental macOS libmpv 0.42.0 proof of concept.
# Run inside the x86_64 macOS build VM after fetch-sources.sh.

set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: run this script on macOS" >&2
  exit 1
fi
if [ "$(uname -m)" != "x86_64" ]; then
  echo "error: this proof of concept was built and validated for x86_64 only; got $(uname -m)" >&2
  exit 1
fi

WORK="${MPV_POC_WORK:-$HOME/mpv-151-poc}"
if [ ! -d "$WORK/tools/mesonbuild" ] || [ ! -x "$WORK/tools/bin/ninja" ]; then
  echo "error: build tools are missing from $WORK/tools; run fetch-sources.sh first" >&2
  exit 1
fi
WORK="$(cd "$WORK" && pwd -P)"
JOBS="${JOBS:-3}"

export MACOSX_DEPLOYMENT_TARGET=11.0
export PATH="$WORK/tools/bin:$WORK/prefix/bin:$PATH"
export PYTHONPATH="$WORK/tools"
export PKG_CONFIG_LIBDIR="$WORK/prefix/lib/pkgconfig"
export CFLAGS=-Werror=unguarded-availability-new
export CXXFLAGS=-Werror=unguarded-availability-new
export OBJCFLAGS=-Werror=unguarded-availability-new
prefix="$WORK/prefix"

build() {
  src="$1"
  shift
  if [ ! -d "$WORK/$src" ]; then
    echo "error: missing source tree $WORK/$src; run fetch-sources.sh first" >&2
    exit 1
  fi
  if [ -d "$WORK/b-$src" ]; then
    python3 -m mesonbuild.mesonmain setup --reconfigure \
      "$WORK/b-$src" "$WORK/$src" \
      --prefix="$prefix" --libdir=lib --buildtype=release "$@"
  else
    python3 -m mesonbuild.mesonmain setup \
      "$WORK/b-$src" "$WORK/$src" \
      --prefix="$prefix" --libdir=lib --buildtype=release "$@"
  fi
  ninja -C "$WORK/b-$src" -j"$JOBS" install
}

mkdir -p "$prefix/bin"
build pkgconf-2.5.1 --default-library=static
ln -sfn pkgconf "$prefix/bin/pkg-config"
build fribidi-1.0.16 -Ddocs=false -Dbin=false -Dtests=false
build freetype-2.14.1 -Dharfbuzz=disabled -Dbrotli=disabled -Dbzip2=disabled -Dpng=disabled
build harfbuzz-12.3.2 --auto-features=disabled -Dtests=disabled -Dfreetype=enabled -Dutilities=disabled
build libass-0.17.4 --auto-features=disabled -Dcoretext=enabled
build libplacebo-7.387.0 --auto-features=disabled -Ddemos=false

echo "dependency libraries installed into $prefix"
