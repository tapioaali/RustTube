#!/bin/bash
# Build FFmpeg 9.1 for the experimental macOS libmpv 0.42.0 proof of concept.
# Run inside the x86_64 macOS build VM after fetch-sources.sh.
# Default: #151 baseline. Pass an absolute NASM path for the assembly variant.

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
if [ ! -d "$WORK/ffmpeg-9.1" ]; then
  echo "error: missing $WORK/ffmpeg-9.1; run fetch-sources.sh with the same MPV_POC_WORK first" >&2
  exit 1
fi
WORK="$(cd "$WORK" && pwd -P)"
JOBS="${JOBS:-3}"

cd "$WORK/ffmpeg-9.1"
export MACOSX_DEPLOYMENT_TARGET=11.0
asm_flag=--disable-x86asm
if [ -n "${NASM:-}" ]; then
  "$NASM" -v
  asm_flag="--x86asmexe=$NASM"
fi

./configure \
  --prefix="$WORK/prefix" \
  --enable-shared \
  --disable-static \
  --disable-autodetect \
  --enable-videotoolbox \
  --enable-securetransport \
  --enable-zlib \
  "$asm_flag" \
  --disable-doc \
  --disable-debug \
  --extra-cflags=-Werror=unguarded-availability-new

make -j"$JOBS"
make install

echo "FFmpeg installed into $WORK/prefix"
