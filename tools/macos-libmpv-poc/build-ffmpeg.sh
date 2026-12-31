#!/bin/bash
# Build FFmpeg 9.1 for the experimental macOS libmpv 0.42.0 proof of concept.
# Run inside the x86_64 macOS build VM after fetch-sources.sh.
# Uses the validated minimal configuration (including --disable-x86asm).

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

./configure \
  --prefix="$WORK/prefix" \
  --enable-shared \
  --disable-static \
  --disable-autodetect \
  --enable-videotoolbox \
  --enable-securetransport \
  --enable-zlib \
  --disable-x86asm \
  --disable-doc \
  --disable-debug \
  --extra-cflags=-Werror=unguarded-availability-new

make -j"$JOBS"
make install

echo "FFmpeg installed into $WORK/prefix"
