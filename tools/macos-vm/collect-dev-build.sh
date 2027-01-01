#!/bin/bash
# Run inside rusttube-vm. stdout carries only the outer transfer archive.
set -euo pipefail
sha=$1
[[ "$sha" =~ ^[a-f0-9]{40}$ ]]
cd "$HOME/rusttube"
lock="$HOME/.rusttube-build.lock"
for ((attempt=0; ; attempt++)); do
  if mkdir "$lock" 2>/dev/null; then break; fi
  if ((attempt >= 30)); then
    echo "Intel build lock busy or stale: $lock" >&2
    exit 1
  fi
  sleep 2
done
trap 'rmdir "$lock"' EXIT
trap 'exit 1' HUP INT TERM
test -z "$(git status --porcelain)"
git fetch https://github.com/tapioaali/RustTube.git refs/heads/main >&2
git checkout --detach "$sha" >&2
test "$(git rev-parse HEAD)" = "$sha"
RUSTTUBE_LOCK_HELD=1 bash tools/macos-vm/build-intel.sh >&2
cd dist
test "$(cat SOURCE_SHA)" = "$sha"
archive=RustTube-macos-x86_64.tar.gz
shasum -a 256 -c "$archive.sha256" >&2
COPYFILE_DISABLE=1 tar -cf - SOURCE_SHA "$archive" "$archive.sha256"
