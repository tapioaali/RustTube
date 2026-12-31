#!/bin/bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 ARCHIVE CHECKSUM NEW_PHYSICAL_SCRATCH_SUBDIRECTORY" >&2
  exit 2
fi

archive="$1"
checksum="$2"
dir="$3"
probe_dir="${POC_PROBE_BIN_DIR:-}"
if [ -z "$probe_dir" ] || [ ! -d "$probe_dir" ]; then
  echo "error: set POC_PROBE_BIN_DIR to a directory containing probe and probe-validation" >&2
  exit 2
fi
for binary in probe probe-validation; do
  if [ ! -x "$probe_dir/$binary" ]; then
    echo "error: missing executable $probe_dir/$binary" >&2
    exit 2
  fi
done
expected="$(awk 'NR == 1 {print $1; exit}' "$checksum")"
actual="$(shasum -a 256 "$archive" | awk 'NR == 1 {print $1; exit}')"
if [ "$actual" != "$expected" ]; then
  echo "error: variant archive checksum mismatch" >&2
  exit 1
fi

mkdir "$dir"
tar -xzf "$archive" -C "$dir"
codesign --verify --deep --strict "$dir/RustTube.app"
for binary in probe probe-validation; do
  # Reuse the same #151 Intel probe for each stack; its @loader_path edge is
  # relative to the scratch app inside this variant directory.
  cp "$probe_dir/$binary" "$dir/$binary"
done
