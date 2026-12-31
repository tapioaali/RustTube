#!/bin/bash
# Download, verify, and unpack the pinned sources for the experimental
# macOS libmpv 0.42.0 proof of concept (tapioaali/random#151).
#
# Usage: MPV_POC_WORK="$HOME/mpv-151-poc" bash fetch-sources.sh
# Existing downloads are verified and reused; existing extracted trees are
# left alone. Nothing outside MPV_POC_WORK is created or modified.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
MANIFEST="$SCRIPT_DIR/SOURCES.sha256"
WORK="${MPV_POC_WORK:-$HOME/mpv-151-poc}"

for tool in curl shasum tar unzip python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: required tool not found: $tool" >&2
    exit 1
  fi
done

mkdir -p "$WORK/downloads" "$WORK/wheels" "$WORK/tools/bin"
WORK="$(cd "$WORK" && pwd -P)"
cd "$WORK"

fetch() {
  url="$1"
  dest="$2"
  if [ -f "$dest" ]; then
    return 0
  fi
  mkdir -p "$(dirname "$dest")"
  tmp="$dest.part.$$"
  rm -f "$tmp"
  echo "fetching $dest"
  if ! curl --fail --location --silent --show-error --retry 2 "$url" -o "$tmp"; then
    rm -f "$tmp"
    echo "error: download failed: $url" >&2
    exit 1
  fi
  mv "$tmp" "$dest"
}

fetch "https://codeload.github.com/mpv-player/mpv/tar.gz/refs/tags/v0.42.0" "mpv-0.42.0.tar.gz"
fetch "https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz" "ffmpeg-9.1.tar.xz"
fetch "https://codeload.github.com/haasn/libplacebo/tar.gz/refs/tags/v7.387.0" "libplacebo.tar.gz"
fetch "https://codeload.github.com/fastfloat/fast_float/tar.gz/97b54ca9e75f5303507699d27c6b4f4efe4641a1" "downloads/fast_float-97b54ca.tar.gz"
fetch "https://codeload.github.com/KhronosGroup/Vulkan-Headers/tar.gz/74d8a6cb930c68ef617b202c3ff3c59d919e086b" "downloads/vulkan-headers-74d8a6c.tar.gz"
fetch "https://distfiles.ariadne.space/pkgconf/pkgconf-2.5.1.tar.xz" "downloads/pkgconf-2.5.1.tar.xz"
fetch "https://github.com/fribidi/fribidi/releases/download/v1.0.16/fribidi-1.0.16.tar.xz" "downloads/fribidi-1.0.16.tar.xz"
fetch "https://download.savannah.gnu.org/releases/freetype/freetype-2.14.1.tar.xz" "downloads/freetype-2.14.1.tar.xz"
fetch "https://github.com/harfbuzz/harfbuzz/releases/download/12.3.2/harfbuzz-12.3.2.tar.xz" "downloads/harfbuzz-12.3.2.tar.xz"
fetch "https://github.com/libass/libass/releases/download/0.17.4/libass-0.17.4.tar.xz" "downloads/libass-0.17.4.tar.xz"

wheels_present=1
for wheel in \
  "wheels/jinja2-3.1.6-py3-none-any.whl" \
  "wheels/markupsafe-3.0.3-cp39-cp39-macosx_10_9_x86_64.whl" \
  "wheels/meson-1.10.2-py3-none-any.whl" \
  "wheels/ninja-1.13.0-py3-none-macosx_10_9_universal2.whl"
do
  if [ ! -f "$wheel" ]; then
    wheels_present=0
  fi
done
if [ "$wheels_present" != "1" ]; then
  echo "downloading pinned build-tool wheels"
  python3 -m pip --disable-pip-version-check download --no-cache-dir \
    --only-binary=:all: --no-deps -d "$WORK/wheels" \
    meson==1.10.2 ninja==1.13.0 jinja2==3.1.6 markupsafe==3.0.3
fi

echo "verifying pinned inputs against $MANIFEST"
if ! shasum -a 256 -c "$MANIFEST"; then
  echo "error: one or more pinned inputs failed verification; remove the bad file and retry" >&2
  exit 1
fi

extract_tree() {
  archive="$1"
  dir="$2"
  if [ -d "$WORK/$dir" ] && [ -n "$(ls -A "$WORK/$dir")" ]; then
    return 0
  fi
  echo "extracting $archive"
  rm -rf "$WORK/$dir"
  tar -xf "$WORK/$archive" -C "$WORK"
  if [ ! -d "$WORK/$dir" ] || [ -z "$(ls -A "$WORK/$dir")" ]; then
    echo "error: unexpected archive layout for $archive (expected $dir)" >&2
    exit 1
  fi
}

extract_tree "mpv-0.42.0.tar.gz" "mpv-0.42.0"
extract_tree "ffmpeg-9.1.tar.xz" "ffmpeg-9.1"
extract_tree "libplacebo.tar.gz" "libplacebo-7.387.0"
extract_tree "downloads/pkgconf-2.5.1.tar.xz" "pkgconf-2.5.1"
extract_tree "downloads/fribidi-1.0.16.tar.xz" "fribidi-1.0.16"
extract_tree "downloads/freetype-2.14.1.tar.xz" "freetype-2.14.1"
extract_tree "downloads/harfbuzz-12.3.2.tar.xz" "harfbuzz-12.3.2"
extract_tree "downloads/libass-0.17.4.tar.xz" "libass-0.17.4"

ensure_submodule() {
  archive="$1"
  dest="$2"
  probe="$3"
  if [ -f "$dest/$probe" ]; then
    return 0
  fi
  if [ -d "$dest" ] && [ -n "$(ls -A "$dest")" ]; then
    echo "error: $dest exists without $probe; remove it and retry" >&2
    exit 1
  fi
  echo "extracting $archive into $dest"
  rm -rf "$dest"
  mkdir -p "$dest"
  tar -xf "$WORK/$archive" -C "$dest" --strip-components=1
  if [ ! -f "$dest/$probe" ]; then
    echo "error: unexpected archive layout for $archive (missing $probe in $dest)" >&2
    exit 1
  fi
}

ensure_submodule "downloads/fast_float-97b54ca.tar.gz" \
  "libplacebo-7.387.0/3rdparty/fast_float" "include/fast_float/fast_float.h"
ensure_submodule "downloads/vulkan-headers-74d8a6c.tar.gz" \
  "libplacebo-7.387.0/3rdparty/Vulkan-Headers" "include/vulkan/vulkan.h"

echo "unpacking build-tool wheels"
for wheel in "$WORK"/wheels/*.whl; do
  [ -f "$wheel" ] || continue
  unzip -oq "$wheel" -d "$WORK/tools"
done
if [ ! -d "$WORK/tools/mesonbuild" ]; then
  echo "error: meson was not unpacked into $WORK/tools" >&2
  exit 1
fi

ninja_target="$WORK/tools/ninja-1.13.0.data/scripts/ninja"
if [ ! -f "$ninja_target" ]; then
  echo "error: unexpected ninja wheel layout (missing $ninja_target)" >&2
  exit 1
fi
chmod +x "$ninja_target"
ln -sfn ../ninja-1.13.0.data/scripts/ninja "$WORK/tools/bin/ninja"
if ! "$WORK/tools/bin/ninja" --version >/dev/null 2>&1; then
  echo "error: unpacked ninja at $WORK/tools/bin/ninja does not run" >&2
  exit 1
fi

echo "sources ready in $WORK"
echo "next: bash $SCRIPT_DIR/build-ffmpeg.sh && bash $SCRIPT_DIR/build-deps.sh && bash $SCRIPT_DIR/build-mpv.sh"
