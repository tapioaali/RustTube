#!/bin/bash
# Build and package RustTube for Intel macOS with the verified Big Sur configuration.
# Run inside the macOS guest from a clean RustTube checkout. Does not clean target/.

set -euo pipefail

if [[ "$(uname -m)" != "x86_64" ]]; then
  echo "error: Intel x86_64 build required; got $(uname -m)" >&2
  exit 1
fi

# Serialize builds in the shared guest; fail instead of waiting on a stale lock.
LOCK_DIR="$HOME/.rusttube-build.lock"
if [[ "${RUSTTUBE_LOCK_HELD:-}" == "1" ]]; then
  # Lock already acquired by the caller and held across checkout and retrieval.
  if [[ ! -d "$LOCK_DIR" ]]; then
    echo "error: RUSTTUBE_LOCK_HELD=1 but lock directory $LOCK_DIR does not exist" >&2
    exit 1
  fi
else
  if ! mkdir "$LOCK_DIR"; then
    echo "error: build already running or stale lock at $LOCK_DIR" >&2
    exit 1
  fi
  trap 'rmdir "$LOCK_DIR" 2>/dev/null || true' EXIT
fi

cd "$(git rev-parse --show-toplevel)"
if ! status=$(git status --porcelain); then
  echo "error: git status failed" >&2
  exit 1
fi
if [[ -n "$status" ]]; then
  echo "error: working tree is not clean; checkout the requested commit first" >&2
  exit 1
fi

SOURCE_SHA="$(git rev-parse HEAD)"
if [[ -z "$SOURCE_SHA" ]]; then
  echo "error: could not resolve HEAD" >&2
  exit 1
fi

verify_source_sha() {
  if ! current_sha=$(git rev-parse HEAD); then
    echo "error: git rev-parse HEAD failed" >&2
    exit 1
  fi
  if [[ "$current_sha" != "$SOURCE_SHA" ]]; then
    echo "error: checkout changed during build (HEAD=$current_sha, expected $SOURCE_SHA)" >&2
    exit 1
  fi
}

verify_notice_bundle() {
  notice_dir="$1"
  manifest="$notice_dir/MANIFEST.tsv"
  if [[ ! -f "$manifest" || -L "$manifest" ]]; then
    echo "error: missing third-party notice manifest: $manifest" >&2
    exit 1
  fi
  if ! bad_entry=$(find "$notice_dir" ! -type f ! -type d); then
    echo "error: could not inspect notice bundle: $notice_dir" >&2
    exit 1
  fi
  if [[ -n "$bad_entry" ]]; then
    echo "error: notice bundle contains links or special files: $bad_entry" >&2
    exit 1
  fi
  if ! {
    IFS= read -r header
    if [[ "$header" != $'path\tbytes\tsha256' ]]; then
      echo "error: unexpected notice manifest header" >&2
      exit 1
    fi
    while IFS=$'\t' read -r relpath expected_bytes expected_sha; do
      [[ -n "$relpath" ]] || continue
      case "$relpath" in
        /*|../*|*/../*|*/..|*\\*) echo "error: unsafe notice manifest path: $relpath" >&2; exit 1 ;;
      esac
      file="$notice_dir/$relpath"
      if [[ ! -f "$file" || -L "$file" ]]; then
        echo "error: missing notice bundle file: $relpath" >&2
        exit 1
      fi
      actual_bytes=$(wc -c < "$file" | tr -d ' ')
      actual_sha=$(shasum -a 256 "$file" | awk '{ print $1 }')
      if [[ "$actual_bytes" != "$expected_bytes" || "$actual_sha" != "$expected_sha" ]]; then
        echo "error: notice bundle file does not match manifest: $relpath" >&2
        exit 1
      fi
    done
  } < "$manifest"; then
    echo "error: notice bundle verification failed" >&2
    exit 1
  fi
  manifest_lines=$(wc -l < "$manifest" | tr -d ' ')
  actual_files=$(find "$notice_dir" -type f | wc -l | tr -d ' ')
  if [[ "$manifest_lines" != "$actual_files" ]]; then
    echo "error: notice bundle has unexpected or missing files (manifest=$manifest_lines, files=$actual_files)" >&2
    exit 1
  fi
  echo "Verified third-party notice bundle: $actual_files files"
}

# Clear stale artifacts before building so a failed build cannot leave an old archive.
rm -rf dist

export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
export RUST_TARGET="${RUST_TARGET:-x86_64-apple-darwin}"
export RUST_TOOLCHAIN="${RUST_TOOLCHAIN:-1.101.0}"
export RUNNER_TEMP="${RUNNER_TEMP:-$(mktemp -d "${TMPDIR:-/tmp}/rusttube-build.XXXXXX")}"

if [[ "$MACOSX_DEPLOYMENT_TARGET" != "11.0" ]]; then
  echo "error: this workflow requires MACOSX_DEPLOYMENT_TARGET=11.0" >&2
  exit 1
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found; install the pinned toolchain as described in DOCKER-BUILD.md" >&2
  exit 1
fi

echo "HEAD=$SOURCE_SHA"
echo "macOS $(sw_vers -productVersion) $(uname -m)"
echo "SDK $(xcrun --show-sdk-version)"
echo "clang: $(xcrun clang --version | awk 'NR == 1')"
rustc "+$RUST_TOOLCHAIN" -vV | awk 'NR == 1'
cargo "+$RUST_TOOLCHAIN" -V

cargo "+$RUST_TOOLCHAIN" tree --locked --target "$RUST_TARGET" \
  -e features -i gpui-pre-apple | tee "$RUNNER_TEMP/gpui-apple-features.txt"
grep -F 'gpui-pre-apple feature "runtime_shaders"' "$RUNNER_TEMP/gpui-apple-features.txt"

time -p cargo "+$RUST_TOOLCHAIN" build --release --locked --target "$RUST_TARGET"

# Assemble and verify app bundle (same checks as macos-intel.yml).
app=dist/RustTube.app
plist="$app/Contents/Info.plist"
executable="$app/Contents/MacOS/rusttube"
built_binary="$CARGO_TARGET_DIR/$RUST_TARGET/release/rusttube"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$built_binary" "$executable"
cp packaging/macos/Info.plist "$plist"
cp packaging/macos/rusttube.icns LICENSE "$app/Contents/Resources/"
cp third_party/smarttube-subtitles/LICENSE-* "$app/Contents/Resources/"
verify_notice_bundle third_party/notices
notice_dest="$app/Contents/Resources/THIRD-PARTY-NOTICES"
mkdir -p "$notice_dest"
cp -R third_party/notices/. "$notice_dest/"
verify_notice_bundle "$notice_dest"

version=$(grep -m1 '^version = ' Cargo.toml | cut -d'"' -f2)
cmp "$built_binary" "$executable"
plutil -lint "$plist"
test "$(plutil -extract CFBundleExecutable raw -o - "$plist")" = rusttube
test "$(plutil -extract CFBundlePackageType raw -o - "$plist")" = APPL
test "$(plutil -extract CFBundleIconFile raw -o - "$plist")" = rusttube.icns
test "$(plutil -extract CFBundleShortVersionString raw -o - "$plist")" = "$version"
test "$(plutil -extract CFBundleVersion raw -o - "$plist")" = "$version"
test "$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")" = "$MACOSX_DEPLOYMENT_TARGET"

file "$executable"
test "$(lipo -archs "$executable")" = x86_64
xcrun vtool -show-build "$executable" | tee "$RUNNER_TEMP/rusttube-build-version.txt"
awk -v target="$MACOSX_DEPLOYMENT_TARGET" '
  $1 == "platform" && $2 == "MACOS" { macos = 1 }
  $1 == "minos" && $2 == target { minimum = 1 }
  END { exit !(macos && minimum) }
' "$RUNNER_TEMP/rusttube-build-version.txt"

# libmpv is loaded at runtime and must be supplied separately for playback.
otool -L "$executable" | tee "$RUNNER_TEMP/rusttube-dependencies.txt"
awk '
  NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// {
    print "Unexpected linked dependency: " $0
    failed = 1
  }
  END { exit (NR < 2 || failed) }
' "$RUNNER_TEMP/rusttube-dependencies.txt"

verify_source_sha
cd dist
archive=RustTube-macos-x86_64.tar.gz
printf '%s\n' "$SOURCE_SHA" > RustTube.app/Contents/Resources/SOURCE_SHA
COPYFILE_DISABLE=1 tar --format ustar -czf "$archive" RustTube.app
shasum -a 256 "$archive" > "$archive.sha256"
shasum -a 256 -c "$archive.sha256"
verify_source_sha
printf '%s\n' "$SOURCE_SHA" > SOURCE_SHA
test "$(cat SOURCE_SHA)" = "$SOURCE_SHA"
ls -lh "$archive" "$archive.sha256" SOURCE_SHA
df -h .
echo "ARTIFACT=$PWD/$archive"
