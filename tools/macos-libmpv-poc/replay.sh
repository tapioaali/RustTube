#!/bin/bash
set -euo pipefail

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
  echo "usage: $0 NEW_WORK_DIR PINNED_CACHE RUSTTUBE_ARCHIVE [NASM]" >&2
  exit 2
fi

script_dir="$(cd "$(dirname "$0")" && pwd -P)"
poc="$script_dir"
work="$1"
cache="$(cd "$2" && pwd -P)"
input="$(cd "$(dirname "$3")" && pwd -P)/$(basename "$3")"
NASM="${4:-}"
if [ -n "$NASM" ]; then
  case "$NASM" in /*) ;; *) echo "NASM must be an absolute path" >&2; exit 2;; esac
  "$NASM" -v
fi
export NASM

# Fail rather than reuse an extracted source, build tree or installed prefix.
mkdir "$work"
cd "$work"
export MPV_POC_WORK="$PWD"
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
export LC_ALL=C
unset CFLAGS CXXFLAGS OBJCFLAGS CPPFLAGS LDFLAGS PKG_CONFIG_PATH DYLD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH

while read -r hash file; do
  if [ -f "$cache/$file" ]; then
    mkdir -p "$(dirname "$file")"
    cp "$cache/$file" "$file"
  fi
done < "$poc/SOURCES.sha256"

{
  sw_vers
  uname -m
  xcrun --show-sdk-version
  clang --version
  python3 --version
} >toolchain.log

for stage in fetch-sources build-ffmpeg build-deps build-mpv; do
  if ! /usr/bin/time -p /bin/bash "$poc/$stage.sh" >"$stage.log" 2>&1; then
    tail -60 "$stage.log" >&2
    exit 1
  fi
  tail -3 "$stage.log"
done
/usr/bin/time -p python3 "$poc/package.py" --input "$input" >package.log 2>&1 || {
  tail -60 package.log >&2
  exit 1
}
tar -czf RustTube-mpv152.tar.gz -C package RustTube.app
shasum -a 256 RustTube-mpv152.tar.gz >RustTube-mpv152.tar.gz.sha256
