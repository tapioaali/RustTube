#!/bin/bash
# Remote half of tools/macos-vm/deploy-bigsur.sh.
# Runs on the physical Intel Big Sur Mac as the ordinary desktop user.
# Must stay compatible with the stock macOS 11 bash 3.2 and require no sudo.
#
# Usage (normally invoked by deploy-bigsur.sh over SSH):
#   bash -s -- preflight
#   bash -s -- prepare
#   bash -s -- cleanup --stage DIR
#   bash -s -- deploy --stage DIR --archive-name NAME --commit SHA [--launch 0|1]
#   bash -s -- rollback [--launch 0|1]
#   bash -s -- status
#
# Shutdown timeout overrides (validated before any signal):
#   RUSTTUBE_DEPLOY_CLOSE_TIMEOUT  graceful SIGTERM wait (default 10s, 1..60)
#   RUSTTUBE_DEPLOY_FORCE_TIMEOUT  SIGKILL verification wait (default 5s, 1..30)

set -euo pipefail
umask 022

DEV_APP="$HOME/Applications/RustTube Dev.app"
DEV_EXECUTABLE="$DEV_APP/Contents/MacOS/rusttube"
STATE_ROOT="$HOME/Library/Application Support/RustTube Deploy"
PREV_DIR="$STATE_ROOT/previous"
PREV_APP="$PREV_DIR/RustTube Dev.app"
CURRENT_META="$STATE_ROOT/current.meta"
PREVIOUS_META="$STATE_ROOT/previous.meta"
TRANSACTION="$STATE_ROOT/transaction"
LOCK_FILE="$HOME/Library/.rusttube-deploy.lock"
CACHE_ROOT="$HOME/Library/Caches"
STAGE_PREFIX="$CACHE_ROOT/rusttube-deploy."
EXPECTED_BUNDLE_ID="io.github.rusttube.RustTube"

ACTIVE_STATUS="error-remote"
STAGE_TO_CLEAN=""
WORK_DIR=""
RECOVERED=no
EXPECT_CURRENT=""

die() {
  echo "ERROR: $*" >&2
  echo "DEPLOY_STATUS=$ACTIVE_STATUS"
  exit 1
}

fail() {
  ACTIVE_STATUS="$1"
  shift
  die "$*"
}

cleanup_stage_dir() {
  stage="$1"
  case "$stage" in
    "$STAGE_PREFIX"*) ;;
    *) echo "ERROR: refusing to remove non-deployment path: $stage" >&2; return 1 ;;
  esac
  case "$stage" in
    *[!A-Za-z0-9._/@+-]*)
      echo "ERROR: refusing to remove unsafe stage path: $stage" >&2
      return 1
      ;;
  esac
  if [ -e "$stage" ]; then
    rm -rf "$stage" || return 1
  fi
  return 0
}

cleanup_on_exit() {
  if [ -n "$WORK_DIR" ]; then
    rm -rf "$WORK_DIR" || true
  fi
  if [ -n "${STAGE_TO_CLEAN:-}" ]; then
    cleanup_stage_dir "$STAGE_TO_CLEAN" >/dev/null 2>&1 || true
  fi
}
trap cleanup_on_exit EXIT
trap 'exit 1' HUP INT TERM

validate_commit() {
  commit="$1"
  case "$commit" in
    ''|*[!0-9a-f]*) fail "$ACTIVE_STATUS" "invalid commit '$commit': expected 40 lowercase hex characters" ;;
  esac
  if [ "${#commit}" -ne 40 ]; then
    fail "$ACTIVE_STATUS" "invalid commit '$commit': expected 40 hex characters"
  fi
}

validate_archive_name() {
  name="$1"
  case "$name" in
    ''|*[!A-Za-z0-9._+-]*) fail "$ACTIVE_STATUS" "unsafe archive name '$name'" ;;
  esac
  case "$name" in
    *.tar.gz) ;;
    *) fail "$ACTIVE_STATUS" "archive name must end in .tar.gz: '$name'" ;;
  esac
}

validate_stage_path() {
  stage="$1"
  case "$stage" in
    "$STAGE_PREFIX"*) ;;
    *) fail "$ACTIVE_STATUS" "stage path is not a deployment temporary directory: $stage" ;;
  esac
  case "$stage" in
    *[!A-Za-z0-9._/@+-]*) fail "$ACTIVE_STATUS" "unsafe stage path: $stage" ;;
  esac
  if [ "$stage" = "$STAGE_PREFIX" ]; then
    fail "$ACTIVE_STATUS" "unsafe stage path: $stage"
  fi
}

meta_get() {
  file="$1"
  key="$2"
  if [ ! -f "$file" ]; then
    return 0
  fi
  awk -F= -v k="$key" '$1 == k { sub(/^[^=]*=/, ""); print; exit }' "$file"
}

plist_get() {
  /usr/libexec/PlistBuddy -c "Print :$2" "$1" 2>/dev/null
}

verify_notice_bundle() {
  app="$1"
  label="$2"
  legacy_notices="${3:-0}"
  notice_dir="$app/Contents/Resources/THIRD-PARTY-NOTICES"
  manifest="$notice_dir/MANIFEST.tsv"
  if [ ! -e "$notice_dir" ] && [ ! -L "$notice_dir" ]; then
    if [ "$legacy_notices" = 1 ]; then
      return 0
    fi
    echo "VERIFY_ERROR[$label]: missing or linked third-party notice directory" >&2
    return 1
  fi
  if [ ! -d "$notice_dir" ] || [ -L "$notice_dir" ]; then
    echo "VERIFY_ERROR[$label]: missing or linked third-party notice directory" >&2
    return 1
  fi
  for required in "$manifest" "$notice_dir/THIRD-PARTY-NOTICES.txt" "$notice_dir/COMPONENTS.tsv"; do
    if [ ! -f "$required" ] || [ -L "$required" ]; then
      echo "VERIFY_ERROR[$label]: missing or linked third-party notice file: ${required#$app/}" >&2
      return 1
    fi
  done
  if ! bad_entry="$(find "$notice_dir" ! -type f ! -type d)"; then
    echo "VERIFY_ERROR[$label]: could not inspect third-party notice bundle" >&2
    return 1
  fi
  if [ -n "$bad_entry" ]; then
    echo "VERIFY_ERROR[$label]: third-party notice bundle contains a link/special file: $bad_entry" >&2
    return 1
  fi
  table="$(mktemp -d "${TMPDIR:-/tmp}/rusttube-notice-verify.XXXXXX")" || {
    echo "VERIFY_ERROR[$label]: could not create notice verification workspace" >&2
    return 1
  }
  expected="$table/expected"
  actual="$table/actual"
  printf '%s\n' "MANIFEST.tsv" > "$expected"
  if ! (
    IFS= read -r header || [ -n "$header" ]
    header_expected="$(printf 'path\tbytes\tsha256')"
    if [ "$header" != "$header_expected" ]; then
      echo "VERIFY_ERROR[$label]: invalid third-party notice manifest header" >&2
      exit 1
    fi
    while IFS=$'\t' read -r relpath expected_bytes expected_sha || [ -n "$relpath" ]; do
      if [ -z "$relpath" ]; then
        echo "VERIFY_ERROR[$label]: empty third-party notice manifest row" >&2
        exit 1
      fi
      case "$relpath" in
        MANIFEST.tsv|/|/*|..|../*|*/../*|*/..|./*|*/./*|*/.|*//*|*\\*)
          echo "VERIFY_ERROR[$label]: unsafe third-party notice manifest path: $relpath" >&2
          exit 1
          ;;
      esac
      case "$expected_bytes" in
        ''|*[!0-9]*) echo "VERIFY_ERROR[$label]: invalid notice size for $relpath" >&2; exit 1 ;;
      esac
      if [ "${#expected_sha}" -ne 64 ]; then
        echo "VERIFY_ERROR[$label]: invalid notice hash for $relpath" >&2
        exit 1
      fi
      case "$expected_sha" in
        *[!0-9a-f]*) echo "VERIFY_ERROR[$label]: invalid notice hash for $relpath" >&2; exit 1 ;;
      esac
      file="$notice_dir/$relpath"
      if [ ! -f "$file" ] || [ -L "$file" ]; then
        echo "VERIFY_ERROR[$label]: missing or linked third-party notice file: $relpath" >&2
        exit 1
      fi
      actual_bytes="$(wc -c < "$file" | tr -d ' ')"
      if command -v shasum >/dev/null 2>&1; then
        actual_sha="$(shasum -a 256 "$file" | awk '{ print tolower($1) }')"
      else
        actual_sha="$(sha256sum "$file" | awk '{ print tolower($1) }')"
      fi
      if [ "$actual_bytes" != "$expected_bytes" ] || [ "$actual_sha" != "$expected_sha" ]; then
        echo "VERIFY_ERROR[$label]: third-party notice does not match manifest: $relpath" >&2
        exit 1
      fi
      printf '%s\n' "$relpath" >> "$expected"
    done
  ) < "$manifest"; then
    rm -rf "$table"
    return 1
  fi
  if ! (cd "$notice_dir" && find . -type f -print) | sed 's|^\./||' | sort > "$actual"; then
    echo "VERIFY_ERROR[$label]: could not list third-party notice files" >&2
    rm -rf "$table"
    return 1
  fi
  if ! sort "$expected" > "$expected.sorted" || ! cmp -s "$expected.sorted" "$actual"; then
    echo "VERIFY_ERROR[$label]: third-party notice bundle inventory does not match manifest" >&2
    rm -rf "$table"
    return 1
  fi
  rm -rf "$table"
  return 0
}

verify_bundle() {
  app="$1"
  label="$2"
  legacy_notices="${3:-0}"
  if [ ! -d "$app" ] || [ -L "$app" ]; then
    echo "VERIFY_ERROR[$label]: missing or linked bundle directory: $app" >&2
    return 1
  fi
  for rel in Contents Contents/MacOS Contents/Resources; do
    if [ ! -d "$app/$rel" ] || [ -L "$app/$rel" ]; then
      echo "VERIFY_ERROR[$label]: missing or linked bundle directory $rel" >&2
      return 1
    fi
  done
  plist="$app/Contents/Info.plist"
  exe="$app/Contents/MacOS/rusttube"
  for rel in Contents/Info.plist Contents/MacOS/rusttube Contents/Resources/rusttube.icns Contents/Resources/LICENSE; do
    if [ ! -f "$app/$rel" ] || [ -L "$app/$rel" ]; then
      echo "VERIFY_ERROR[$label]: missing or linked bundle file $rel" >&2
      return 1
    fi
  done
  verify_notice_bundle "$app" "$label" "$legacy_notices" || return 1
  if [ ! -x "$exe" ]; then
    echo "VERIFY_ERROR[$label]: executable is missing execute permission" >&2
    return 1
  fi
  if ! plutil -lint "$plist" >/dev/null 2>&1; then
    echo "VERIFY_ERROR[$label]: Info.plist failed plutil lint" >&2
    return 1
  fi
  for pair in \
    "CFBundleExecutable:rusttube" \
    "CFBundlePackageType:APPL" \
    "CFBundleIconFile:rusttube.icns" \
    "CFBundleIdentifier:$EXPECTED_BUNDLE_ID" \
    "CFBundleName:RustTube" \
    "CFBundleDisplayName:RustTube" \
    "LSMinimumSystemVersion:11.0"
  do
    key="${pair%%:*}"
    expected="${pair#*:}"
    if ! actual="$(plist_get "$plist" "$key")"; then
      echo "VERIFY_ERROR[$label]: missing Info.plist key $key" >&2
      return 1
    fi
    if [ "$actual" != "$expected" ]; then
      echo "VERIFY_ERROR[$label]: Info.plist $key='$actual', expected '$expected'" >&2
      return 1
    fi
  done

  if ! archs="$(lipo -archs "$exe" 2>/dev/null)"; then
    echo "VERIFY_ERROR[$label]: lipo failed" >&2
    return 1
  fi
  if [ "$archs" != "x86_64" ]; then
    echo "VERIFY_ERROR[$label]: architecture is '$archs', expected x86_64" >&2
    return 1
  fi

  if ! build_version="$(vtool -show-build "$exe" 2>/dev/null)"; then
    echo "VERIFY_ERROR[$label]: vtool -show-build failed" >&2
    return 1
  fi
  if ! printf '%s\n' "$build_version" | awk '
    $1 == "platform" && $2 == "MACOS" { macos = 1 }
    $1 == "minos" && $2 == "11.0" { minimum = 1 }
    END { exit !(macos && minimum) }
  '; then
    echo "VERIFY_ERROR[$label]: missing macOS 11.0 deployment target in LC_BUILD_VERSION" >&2
    return 1
  fi

  if ! deps="$(otool -L "$exe" 2>/dev/null)"; then
    echo "VERIFY_ERROR[$label]: otool -L failed" >&2
    return 1
  fi
  if ! bad_deps="$(printf '%s\n' "$deps" | awk '
    NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// { print $0; failed = 1 }
    END { exit (NR < 2 || failed) }
  ')"; then
    if [ -n "$bad_deps" ]; then
      echo "VERIFY_ERROR[$label]: unexpected linked dependency: $bad_deps" >&2
    else
      echo "VERIFY_ERROR[$label]: otool returned no dynamic dependencies" >&2
    fi
    return 1
  fi
  return 0
}

validate_archive_members() {
  archive="$1"
  listing="$2"
  verbose="$3"
  if ! tar -tzf "$archive" > "$listing" 2>/dev/null; then
    fail "$ACTIVE_STATUS" "could not list archive members"
  fi
  if [ ! -s "$listing" ]; then
    fail "$ACTIVE_STATUS" "archive is empty"
  fi
  while IFS= read -r entry || [ -n "$entry" ]; do
    case "$entry" in
      RustTube.app|RustTube.app/) ;;
      RustTube.app/*)
        case "/$entry/" in
          */../*|*/./*) fail "$ACTIVE_STATUS" "unsafe archive member path: $entry" ;;
        esac
        case "$entry" in
          *//*|*\\*) fail "$ACTIVE_STATUS" "unsafe archive member path: $entry" ;;
        esac
        ;;
      *)
        fail "$ACTIVE_STATUS" "archive member outside RustTube.app/: $entry"
        ;;
    esac
  done < "$listing"
  if ! tar -tvzf "$archive" > "$verbose" 2>/dev/null; then
    fail "$ACTIVE_STATUS" "could not inspect archive member types"
  fi
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      [-d]*) ;;
      *) fail "$ACTIVE_STATUS" "archive contains a non-regular/non-directory member: $line" ;;
    esac
  done < "$verbose"
}

# Print verified development app processes as one "PID LSTART" record per line.
# A record is emitted only when the process belongs to the current UID and its
# exact executable path equals DEV_EXECUTABLE. LSTART is ps' stable process start
# identity used to detect PID reuse/exec before each signal. Returns 0 for a
# successful scan (including a confirmed empty match set) and non-zero on any
# inspection error; callers must never treat an error as "not running".
scan_dev_processes() {
  my_uid="$(id -u 2>/dev/null)" || {
    echo "ERROR: could not determine current user UID" >&2
    return 1
  }
  case "$my_uid" in
    ''|*[!0-9]*)
      echo "ERROR: invalid current user UID '$my_uid'" >&2
      return 1
      ;;
  esac
  if ! ps_output="$(ps -axww -o pid=,uid=,lstart=,comm= 2>/dev/null)"; then
    echo "ERROR: process inspection with ps failed" >&2
    return 1
  fi
  if scan_out="$(printf '%s\n' "$ps_output" | awk -v target="$DEV_EXECUTABLE" -v myuid="$my_uid" '
    function strip_ws(s) {
      gsub(/[ \t]+/, "", s)
      return s
    }
    BEGIN {
      target_ws = strip_ws(target)
    }
    {
      line = $0
      sub(/^[ \t]+/, "", line)
      sub(/[ \t]+$/, "", line)
      if (line == "") next
      seen = 1
      if (line !~ /^[0-9]+[ \t]+[0-9]+[ \t]+/) { bad = 1; next }
      pid = line
      sub(/[ \t].*$/, "", pid)
      rest = line
      sub(/^[^ \t]+[ \t]+/, "", rest)
      uid = rest
      sub(/[ \t].*$/, "", uid)
      if (split(line, fields, /[ \t]+/) >= 8) {
        comm = line
        for (i = 0; i < 7; i++) {
          if (!sub(/^[^ \t]+[ \t]+/, "", comm)) { bad = 1; next }
        }
        # Padded ps columns can leave residual whitespace before comm.
        sub(/^[ \t]+/, "", comm)
        if (uid == myuid) {
          if (comm == target) {
            lstart = fields[3] " " fields[4] " " fields[5] " " fields[6] " " fields[7]
            print pid " " lstart
          } else if (strip_ws(comm) == target_ws) {
            # A whitespace-only path difference is ambiguous formatting, not a
            # safe non-match; treat it as malformed inspection output.
            bad = 1
            next
          }
        }
        next
      }
      # Non-target processes rarely lack a start time (for example kernel
      # tasks), so skip them. A matching target without a complete 5-token
      # start identity is an inspection error, never a silent match.
      if (uid == myuid && length(line) > length(target)) {
        suffix = substr(line, length(line) - length(target) + 1)
        if (suffix == target) {
          prefix = substr(line, 1, length(line) - length(target))
          if (prefix ~ /[ \t]$/) { bad = 1; next }
        }
      }
    }
    END {
      if (bad) exit 2
      if (!seen) exit 3
    }
  ')"; then
    printf '%s\n' "$scan_out"
    return 0
  else
    scan_rc=$?
  fi
  case "$scan_rc" in
    2) echo "ERROR: malformed process inspection output from ps" >&2 ;;
    3) echo "ERROR: process inspection returned no process records" >&2 ;;
    *) echo "ERROR: process inspection failed" >&2 ;;
  esac
  return 1
}

record_present() {
  records="$1"
  wanted="$2"
  case "
$records
" in
    *"
$wanted
"*) return 0 ;;
  esac
  return 1
}

list_record_pids() {
  printf '%s\n' "$1" | awk 'NF { print $1 }' | tr '\n' ' '
}

validate_timeout() {
  timeout_name="$1"
  timeout_value="$2"
  timeout_min="$3"
  timeout_max="$4"
  case "$timeout_value" in
    ''|*[!0-9]*)
      echo "ERROR: invalid $timeout_name='$timeout_value': expected integer seconds" >&2
      return 1
      ;;
  esac
  case "$timeout_value" in
    0?*)
      echo "ERROR: invalid $timeout_name='$timeout_value': leading zeros are not accepted" >&2
      return 1
      ;;
  esac
  if [ "${#timeout_value}" -gt 4 ] || [ "$timeout_value" -lt "$timeout_min" ] || [ "$timeout_value" -gt "$timeout_max" ]; then
    echo "ERROR: $timeout_name=$timeout_value is outside the allowed range ${timeout_min}..${timeout_max} seconds" >&2
    return 1
  fi
  return 0
}

# Stop only verified instances of DEV_EXECUTABLE: graceful SIGTERM with a bounded
# wait, then SIGKILL for surviving verified instances with bounded verification.
# Prints DEV_SHUTDOWN=not-running|graceful|forced or unconfirmed. Returns:
#   0  all Dev instances stopped (or none were running)
#   20 a verified Dev instance remains after bounded forced termination (defer)
#   21 timeout validation, process inspection or identity/termination check error
close_dev_app() {
  grace_timeout="${RUSTTUBE_DEPLOY_CLOSE_TIMEOUT:-10}"
  force_timeout="${RUSTTUBE_DEPLOY_FORCE_TIMEOUT:-5}"
  if ! validate_timeout RUSTTUBE_DEPLOY_CLOSE_TIMEOUT "$grace_timeout" 1 60; then
    echo "DEV_SHUTDOWN=unconfirmed"
    return 21
  fi
  if ! validate_timeout RUSTTUBE_DEPLOY_FORCE_TIMEOUT "$force_timeout" 1 30; then
    echo "DEV_SHUTDOWN=unconfirmed"
    return 21
  fi

  if ! initial_records="$(scan_dev_processes)"; then
    echo "DEV_SHUTDOWN=unconfirmed"
    return 21
  fi
  if [ -z "$initial_records" ]; then
    echo "RUNNING_DEV_APP=none"
    echo "DEV_SHUTDOWN=not-running"
    return 0
  fi
  echo "RUNNING_DEV_APP_PIDS=$(list_record_pids "$initial_records")"

  while IFS= read -r record; do
    [ -n "$record" ] || continue
    pid="${record%% *}"
    lstart="${record#* }"
    if ! current_records="$(scan_dev_processes)"; then
      echo "DEV_SHUTDOWN=unconfirmed"
      return 21
    fi
    if ! record_present "$current_records" "$pid $lstart"; then
      continue
    fi
    if ! kill -TERM "$pid" 2>/dev/null; then
      if ! current_records="$(scan_dev_processes)"; then
        echo "DEV_SHUTDOWN=unconfirmed"
        return 21
      fi
      if record_present "$current_records" "$pid $lstart"; then
        echo "WARNING: SIGTERM could not be delivered to dev app pid $pid; will verify and escalate if it remains" >&2
      fi
    fi
  done <<EOF
$initial_records
EOF

  waited=0
  while :; do
    if ! current_records="$(scan_dev_processes)"; then
      echo "DEV_SHUTDOWN=unconfirmed"
      return 21
    fi
    if [ -z "$current_records" ]; then
      echo "CLOSED_DEV_APP=yes"
      echo "DEV_SHUTDOWN=graceful"
      return 0
    fi
    if [ "$waited" -ge "$grace_timeout" ]; then
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done

  while IFS= read -r record; do
    [ -n "$record" ] || continue
    pid="${record%% *}"
    lstart="${record#* }"
    if ! latest_records="$(scan_dev_processes)"; then
      echo "DEV_SHUTDOWN=unconfirmed"
      return 21
    fi
    if ! record_present "$latest_records" "$pid $lstart"; then
      continue
    fi
    if ! kill -KILL "$pid" 2>/dev/null; then
      if ! latest_records="$(scan_dev_processes)"; then
        echo "DEV_SHUTDOWN=unconfirmed"
        return 21
      fi
      if record_present "$latest_records" "$pid $lstart"; then
        echo "WARNING: SIGKILL could not be delivered to dev app pid $pid; will verify termination" >&2
      fi
    fi
  done <<EOF
$current_records
EOF

  waited=0
  while :; do
    if ! current_records="$(scan_dev_processes)"; then
      echo "DEV_SHUTDOWN=unconfirmed"
      return 21
    fi
    if [ -z "$current_records" ]; then
      echo "CLOSED_DEV_APP=yes"
      echo "DEV_SHUTDOWN=forced"
      return 0
    fi
    if [ "$waited" -ge "$force_timeout" ]; then
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done

  remaining_pids="$(list_record_pids "$current_records")"
  echo "SURVIVING_DEV_APP_PIDS=$remaining_pids"
  echo "DEV_SHUTDOWN=unconfirmed"
  echo "ERROR: development app is still running after forced termination within ${force_timeout}s (pids: $remaining_pids)" >&2
  return 20
}

# Last-chance scan immediately before a bundle/metadata transaction. Any live Dev
# instance (including a relaunch) defers without changing bundles or metadata.
ensure_dev_app_stopped_before_replace() {
  if ! guard_records="$(scan_dev_processes)"; then
    echo "DEV_SHUTDOWN=unconfirmed"
    return 21
  fi
  if [ -n "$guard_records" ]; then
    guard_pids="$(list_record_pids "$guard_records")"
    echo "RUNNING_DEV_APP_PIDS=$guard_pids"
    echo "DEV_SHUTDOWN=unconfirmed"
    echo "ERROR: development app is running before bundle replacement (pids: $guard_pids)" >&2
    return 20
  fi
  return 0
}

launch_dev_app() {
  local deadline accepted=no diagnostic='' records remaining
  deadline=0
  while :; do
    if ! records="$(scan_dev_processes)"; then
      [ -z "$diagnostic" ] || printf '%s\n' "$diagnostic" >&2
      echo "ERROR: could not inspect processes while waiting for launched app" >&2
      return 1
    fi
    if [ -n "$records" ]; then
      echo "LAUNCH_STATUS=started"
      echo "LAUNCHED_PID=$(printf '%s\n' "$records" | awk 'NR == 1 { print $1 }')"
      return 0
    fi
    if [ "$deadline" -eq 0 ]; then
      deadline=$((SECONDS + launch_timeout))
      remaining="$launch_timeout"
    else
      remaining=$((deadline - SECONDS))
    fi
    [ "$remaining" -gt 0 ] || break
    if [ "$accepted" = no ]; then
      if [ ! -f "$DEV_EXECUTABLE" ] || [ ! -x "$DEV_EXECUTABLE" ]; then
        echo "ERROR: cannot launch missing or non-executable $DEV_EXECUTABLE" >&2
        return 1
      fi
      # Bound open itself as well as retries. exec preserves the alarm.
      if diagnostic="$(perl -e 'alarm shift; exec @ARGV or die "open: $!\n"' "$remaining" open "$DEV_APP" 2>&1)"; then
        accepted=yes
      else
        case "$diagnostic" in
          *-10827*|*kLSNoExecutableErr*) ;;
          *) break ;;
        esac
      fi
    fi
    [ "$SECONDS" -lt "$deadline" ] || continue
    sleep 1
  done
  [ -z "$diagnostic" ] || printf '%s\n' "$diagnostic" >&2
  if [ "$accepted" = yes ]; then
    echo "ERROR: launched app process did not appear within ${launch_timeout}s" >&2
  else
    echo "ERROR: open failed for $DEV_APP" >&2
  fi
  return 1
}

# These paths are checked before any bundle/metadata mutation. Do not follow
# links, even dangling ones. Use rename(2), which cannot fall back to copying.
exists() {
  [ -e "$1" ] || [ -L "$1" ]
}

check_path() {
  local path="$1" kind="$2"
  if ! exists "$path"; then
    return 0
  fi
  if [ ! -L "$path" ]; then
    case "$kind" in
      dir) [ ! -d "$path" ] || return 0 ;;
      file) [ ! -f "$path" ] || return 0 ;;
    esac
  fi
  die "unexpected $kind path: $path"
}

path_identity() {
  # Perl stat uses the same device/inode fields on Big Sur and in the harness.
  perl -e 'my @s = lstat shift; @s or die "stat: $!\n"; print "$s[0]:$s[1]\n"' "$1"
}

live_rename() {
  if exists "$2"; then
    die "rename destination already exists: $2"
  fi
  perl -e 'rename $ARGV[0], $ARGV[1] or die "rename: $!\n"' "$1" "$2" || die "could not rename $1 to $2"
}

check_device() {
  local path identity app_device
  identity="$(path_identity "$HOME/Applications")" || die "could not inspect Applications volume"
  app_device="${identity%%:*}"
  for path in "$@"; do
    if exists "$path"; then
      identity="$(path_identity "$path")" || die "could not inspect filesystem for $path"
      [ "${identity%%:*}" = "$app_device" ] || die "deployment paths are on different filesystems: $path"
    fi
  done
}

lock_deployment() {
  check_path "$HOME/Library" dir
  mkdir -p "$HOME/Library" || die "could not create Library"
  check_path "$LOCK_FILE" file
  # The shell and its children retain the open file description; the kernel
  # releases the lock even after SIGKILL. Never unlink the lock file.
  exec 9>>"$LOCK_FILE" || die "could not open deployment lock"
  perl -MFcntl=:flock -e 'open my $lock, ">&=9" or die "lock fd: $!\n"; flock($lock, LOCK_EX|LOCK_NB) or die "flock: $!\n"' ||
    die "another deployment transaction is active or the lock is unavailable"
}

# Path indices: stable, previous, parked current, parked previous, incoming.
# Build one move plan and use it for forward execution and reverse recovery.
plan_moves() {
  local mode="$1" current="$2" previous="$3"
  if [ "$mode" = rollback ]; then
    MOVE_FROM=(0 1 2)
    MOVE_TO=(2 0 1)
  elif [ "$current" = - ]; then
    MOVE_FROM=(4)
    MOVE_TO=(0)
  elif [ "$previous" = - ]; then
    MOVE_FROM=(0 4 2)
    MOVE_TO=(2 0 1)
  else
    MOVE_FROM=(1 0 4 2)
    MOVE_TO=(3 2 0 1)
  fi
}

inspect_layout() {
  local path identity observed=() expected=() step from to extra
  RECOVERY=none
  TXN_PATHS=("$DEV_APP" "$PREV_APP" "$TRANSACTION/parked-current.app"
    "$TRANSACTION/parked-previous.app" "$TRANSACTION/incoming.app")
  for path in "$HOME/Applications" "$HOME/Library" "$HOME/Library/Application Support" "$STATE_ROOT" "$PREV_DIR" "$TRANSACTION" "${TXN_PATHS[@]}"; do
    check_path "$path" dir
  done
  for path in "$CURRENT_META" "$PREVIOUS_META"; do
    check_path "$path" file
  done
  for path in "${TXN_PATHS[@]}"; do
    identity=-
    if exists "$path"; then
      identity="$(path_identity "$path")" || die "could not identify $path"
    fi
    observed+=("$identity")
  done
  CURRENT_ID="${observed[0]}"
  PREVIOUS_ID="${observed[1]}"
  # Older helpers left PID-named evidence without a reliable identity record.
  for path in "$STATE_ROOT"/txn.* "$STATE_ROOT"/rollback.* "$HOME/Applications"/.RustTube\ Dev.app.incoming.*; do
    if exists "$path"; then
      RECOVERY=ambiguous
      RECOVERY_DETAIL="legacy transaction evidence: $path"
      break
    fi
  done
  if [ "$RECOVERY" = none ] && [ -d "$TRANSACTION" ]; then
    RECOVERY=ambiguous
    RECOVERY_DETAIL="transaction intent does not match the observed bundle paths"
    check_path "$TRANSACTION/intent" file
    check_path "$TRANSACTION/verified" dir
    check_path "$TRANSACTION/next-current.meta" file
    check_path "$TRANSACTION/next-previous.meta" file
    if [ -f "$TRANSACTION/intent" ] && IFS=' ' read -r TXN_MODE OLD_CURRENT OLD_PREVIOUS INCOMING HAS_CURRENT_META HAS_PREVIOUS_META extra < "$TRANSACTION/intent" &&
      [[ -z "$extra" && "$HAS_CURRENT_META" =~ ^[01]$ && "$HAS_PREVIOUS_META" =~ ^[01]$ ]] &&
      [[ "$OLD_CURRENT" =~ ^(-|[0-9]+:[0-9]+)$ && "$OLD_PREVIOUS" =~ ^(-|[0-9]+:[0-9]+)$ ]] &&
      { [[ "$TXN_MODE" = deploy && "$INCOMING" =~ ^[0-9]+:[0-9]+$ && "$HAS_CURRENT_META" = 1 ]] ||
        [[ "$TXN_MODE" = rollback && "$OLD_CURRENT" != - && "$OLD_PREVIOUS" != - && "$INCOMING" = - ]]; } &&
      { [ "$HAS_CURRENT_META" = 0 ] || [ -f "$TRANSACTION/next-current.meta" ]; } &&
      { [ "$HAS_PREVIOUS_META" = 0 ] || [ -f "$TRANSACTION/next-previous.meta" ]; }; then
      plan_moves "$TXN_MODE" "$OLD_CURRENT" "$OLD_PREVIOUS"
      expected=("$OLD_CURRENT" "$OLD_PREVIOUS" - - "$INCOMING")
      TXN_STEP=-1
      for ((step = 0; step <= ${#MOVE_FROM[@]}; step++)); do
        if [ "${observed[*]}" = "${expected[*]}" ]; then
          TXN_STEP="$step"
          break
        fi
        [ "$step" -lt "${#MOVE_FROM[@]}" ] || break
        from="${MOVE_FROM[step]}"
        to="${MOVE_TO[step]}"
        expected[to]="${expected[from]}"
        expected[from]=-
      done
      if [ -d "$TRANSACTION/verified" ]; then
        if [ "$TXN_STEP" -eq "${#MOVE_FROM[@]}" ]; then
          RECOVERY=publish
        fi
      elif [ "$TXN_STEP" -ge 0 ]; then
        RECOVERY=restore
      fi
    fi
  elif [ "$RECOVERY" = none ]; then
    if { [ "$CURRENT_ID" = - ] && exists "$CURRENT_META"; } ||
      { [ "$PREVIOUS_ID" = - ] && exists "$PREVIOUS_META"; } ||
      { [ "$CURRENT_ID" = - ] && exists "$PREVIOUS_META"; }; then
      RECOVERY=ambiguous
      RECOVERY_DETAIL="legacy bundle/metadata mismatch; cannot establish which record belongs to the retained bundle"
    elif [ "$CURRENT_ID" = - ] && [ "$PREVIOUS_ID" != - ]; then
      RECOVERY=legacy
    fi
  fi
  if [ "$RECOVERY" != none ]; then
    echo "RECOVERY_REQUIRED=yes"
    echo "RECOVERY_LAYOUT=current:${observed[0]} previous:${observed[1]} parked_current:${observed[2]} parked_previous:${observed[3]} incoming:${observed[4]}"
    echo "RECOVERY_ACTION=$RECOVERY"
  else
    echo "RECOVERY_REQUIRED=no"
  fi
  if [ "$RECOVERY" = ambiguous ]; then
    die "$RECOVERY_DETAIL; preserving recovery evidence"
  fi
}

publish_meta() {
  local slot="$1" present="$2" target="$3" scratch="$WORK_DIR/publish-$1.meta"
  check_path "$target" file
  if [ "$present" = 1 ]; then
    cp -p "$TRANSACTION/next-$slot.meta" "$scratch" && mv -f "$scratch" "$target" ||
      die "could not publish $slot metadata; transaction retained"
  else
    rm -f "$target" || die "could not remove $slot metadata; transaction retained"
  fi
}

retire_transaction() {
  # Remove the journal from discovery atomically before deleting its contents.
  live_rename "$TRANSACTION" "$WORK_DIR/completed-$RECOVERED"
}

finish_publication() {
  publish_meta current "$HAS_CURRENT_META" "$CURRENT_META"
  publish_meta previous "$HAS_PREVIOUS_META" "$PREVIOUS_META"
  retire_transaction
}

shutdown_for_mutation() {
  local rc=0
  # close_dev_app deliberately handles failures with errexit disabled.
  set +e
  close_dev_app
  rc=$?
  set -e
  case "$rc" in
    0) ;;
    20)
      echo "DEPLOY_STATUS=deferred-running"
      echo "DEFERRED_REASON=development app is still running after bounded graceful and forced shutdown"
      exit 2 ;;
    *) die "could not close running development app safely (rc=$rc)" ;;
  esac
}

rescan_before_mutation() {
  local rc=0
  ensure_dev_app_stopped_before_replace || rc=$?
  case "$rc" in
    0) ;;
    20)
      if [ "$RECOVERED" = yes ]; then
        die "recovery completed but development app relaunched before replacement"
      fi
      echo "DEPLOY_STATUS=deferred-running"
      echo "DEFERRED_REASON=development app started or remained running before bundle replacement"
      exit 2 ;;
    *) die "could not verify development app is stopped before bundle replacement (rc=$rc)" ;;
  esac
}

recover_transaction() {
  local step from to
  case "$RECOVERY" in
    none) return 0 ;;
    legacy) live_rename "$PREV_APP" "$DEV_APP" ;;
    publish) finish_publication ;;
    restore)
      for ((step = TXN_STEP - 1; step >= 0; step--)); do
        from="${MOVE_TO[step]}"
        to="${MOVE_FROM[step]}"
        live_rename "${TXN_PATHS[from]}" "${TXN_PATHS[to]}"
      done
      retire_transaction ;;
  esac
  RECOVERED=yes
  echo "RECOVERY_COMPLETED=yes"
}

verify_launch_option() {
  case "$LAUNCH" in
    0) ;;
    1)
      launch_timeout="${RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT:-15}"
      validate_timeout RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT "$launch_timeout" 1 60 || die "invalid launch timeout" ;;
    *) die "invalid --launch value '$LAUNCH'" ;;
  esac
}

prepare_mutation() {
  lock_deployment
  inspect_layout
  mkdir -p "$HOME/Applications" "$HOME/Library/Application Support" ||
    die "could not create deployment parent directories"
  mkdir -p -m 700 "$STATE_ROOT" "$PREV_DIR" || die "could not create deployment state directories"
  check_device "$STATE_ROOT" "$PREV_DIR" "$TRANSACTION" "${TXN_PATHS[@]}" "$CURRENT_META" "$PREVIOUS_META"
  WORK_DIR="$(mktemp -d "$STATE_ROOT/work.XXXXXX")" || die "could not create transaction workspace"
  check_device "$WORK_DIR"
}

# Verify the original bundle that will be restored, or the committed bundle
# that will remain. Never signal processes at these parked paths.
verify_recoverable_current() {
  local path="$DEV_APP"
  case "$RECOVERY" in
    legacy) path="$PREV_APP" ;;
    restore)
      if [ "$OLD_CURRENT" = - ]; then return 0; fi
      if [ "$CURRENT_ID" != "$OLD_CURRENT" ]; then
        if [ "$PREVIOUS_ID" = "$OLD_CURRENT" ]; then
          path="$PREV_APP"
        else
          path="$TRANSACTION/parked-current.app"
        fi
      fi ;;
  esac
  if exists "$path"; then
    # Existing/previous deployments may predate the notice bundle; validate it
    # fully whenever present, but tolerate absence only in legacy recovery paths.
    verify_bundle "$path" existing 1 || die "existing development app failed verification"
  fi
}

swap_bundles() {
  local mode="$1" draft="$WORK_DIR/draft" incoming_id=- deployed_at step from to
  local next_current=0 next_previous=0 previous_source="$CURRENT_META"
  if [ "$mode" = deploy ]; then
    incoming_id="$(path_identity "$draft/incoming.app")" || die "could not identify incoming bundle"
    deployed_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)" || die "could not determine deployment time"
    printf 'COMMIT=%s\nSHA256=%s\nDEPLOYED_AT=%s\n' "$COMMIT" "$actual_sha" "$deployed_at" > "$draft/next-current.meta" ||
      die "could not stage new deployment metadata"
    next_current=1
    if [ "$CURRENT_ID" = - ]; then
      previous_source="$PREVIOUS_META"
    elif [ -f "$PREVIOUS_META" ]; then
      cp -p "$PREVIOUS_META" "$draft/old-previous.meta" || die "could not snapshot outgoing previous metadata"
    fi
  elif [ -f "$PREVIOUS_META" ]; then
    cp -p "$PREVIOUS_META" "$draft/next-current.meta" || die "could not snapshot previous metadata"
    next_current=1
  fi
  if [ -f "$previous_source" ]; then
    cp -p "$previous_source" "$draft/next-previous.meta" || die "could not snapshot retained metadata"
    next_previous=1
  fi
  printf '%s %s %s %s %s %s\n' "$mode" "$CURRENT_ID" "$PREVIOUS_ID" "$incoming_id" "$next_current" "$next_previous" > "$draft/intent" ||
    die "could not write transaction intent"
  plan_moves "$mode" "$CURRENT_ID" "$PREVIOUS_ID"
  rescan_before_mutation
  live_rename "$draft" "$TRANSACTION"
  for ((step = 0; step < ${#MOVE_FROM[@]}; step++)); do
    from="${MOVE_FROM[step]}"
    to="${MOVE_TO[step]}"
    live_rename "${TXN_PATHS[from]}" "${TXN_PATHS[to]}"
  done
  local label=installed legacy_notices=0
  if [ "$mode" = rollback ]; then
    label=rolled-back
    legacy_notices=1
  fi
  if ! verify_bundle "$DEV_APP" "$label" "$legacy_notices"; then
    inspect_layout
    rescan_before_mutation
    recover_transaction
    if [ "$mode" = rollback ]; then
      fail rollback_failed_restored_current "rolled-back bundle verification failed; current deployment restored"
    fi
    fail deploy_failed_restored "installed bundle verification failed; original layout restored"
  fi
  mkdir "$TRANSACTION/verified" || die "could not record verified swap; transaction retained"
  HAS_CURRENT_META="$next_current"
  HAS_PREVIOUS_META="$next_previous"
  finish_publication
}

report_mutation_result() {
  local outcome="$1"
  if [ "$LAUNCH" = 1 ] && ! launch_dev_app; then
    if [ -n "$EXPECT_CURRENT" ] && [ "$outcome" = deployed ]; then
      inspect_layout
      if [ "$RECOVERY" = none ] && [ -d "$PREV_APP" ] &&
        verify_bundle "$PREV_APP" previous 1; then
        # A late process appearance defers the rollback without signaling it.
        rescan_before_mutation
        live_rename "$WORK_DIR/completed-$RECOVERED" "$WORK_DIR/completed-deploy"
        mkdir "$WORK_DIR/draft" || die "could not stage launch-failure rollback"
        swap_bundles rollback
        fail launch_failed_restored "new app did not launch; previous app restored"
      fi
      fail launch_failed_retained "new app did not launch; inspect status and retained bundles"
    fi
    echo "DEPLOY_STATUS=${outcome}_launch_failed"
    exit 1
  fi
  echo "DEPLOY_STATUS=$outcome"
}

check_remote_prerequisites() {
  if [ "$(uname -m)" != "x86_64" ]; then
    die "remote host is $(uname -m), expected x86_64"
  fi
  if [ ! -x /usr/libexec/PlistBuddy ]; then
    die "PlistBuddy is missing"
  fi
  for tool in bash shasum tar plutil lipo otool vtool file ps mktemp open perl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      die "required remote tool is missing: $tool"
    fi
  done
  macos_version="$(sw_vers -productVersion)"
  major="${macos_version%%.*}"
  case "$major" in
    ''|*[!0-9]*) die "could not parse macOS version '$macos_version'" ;;
  esac
  if [ "$major" -lt 11 ]; then
    die "remote macOS $macos_version is older than 11.0"
  fi
}

action_preflight() {
  ACTIVE_STATUS="error-preflight"
  check_remote_prerequisites
  inspect_layout
  echo "REMOTE_PREFLIGHT=ok"
  echo "REMOTE_ARCH=$(uname -m)"
  echo "REMOTE_MACOS=$macos_version"
  echo "REMOTE_USER=$(id -un)"
}

action_prepare() {
  ACTIVE_STATUS="error-prepare"
  mkdir -p "$CACHE_ROOT" || die "could not create $CACHE_ROOT"
  stage="$(mktemp -d "${CACHE_ROOT}/rusttube-deploy.XXXXXX")" || die "mktemp failed"
  validate_stage_path "$stage"
  case "$stage" in
    *[!A-Za-z0-9._/@+-]*) die "mktemp returned unsafe path: $stage" ;;
  esac
  echo "STAGE_DIR=$stage"
}

action_cleanup() {
  ACTIVE_STATUS="error-cleanup"
  [ -n "$STAGE" ] || die "cleanup requires --stage"
  validate_stage_path "$STAGE"
  cleanup_stage_dir "$STAGE" || die "cleanup failed for $STAGE"
  echo "STAGE_CLEANUP=ok"
}

action_status() {
  ACTIVE_STATUS="error-status"
  inspect_layout
  echo "DEV_APP=$DEV_APP"
  if [ -d "$DEV_APP" ]; then
    echo "CURRENT_EXISTS=yes"
    echo "CURRENT_DEPLOYED_AT=$(meta_get "$CURRENT_META" DEPLOYED_AT)"
    echo "CURRENT_COMMIT=$(meta_get "$CURRENT_META" COMMIT)"
    echo "CURRENT_SHA256=$(meta_get "$CURRENT_META" SHA256)"
  else
    echo "CURRENT_EXISTS=no"
  fi
  if [ -d "$PREV_APP" ]; then
    echo "PREVIOUS_EXISTS=yes"
    echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
    echo "PREVIOUS_DEPLOYED_AT=$(meta_get "$PREVIOUS_META" DEPLOYED_AT)"
    echo "PREVIOUS_SHA256=$(meta_get "$PREVIOUS_META" SHA256)"
  else
    echo "PREVIOUS_EXISTS=no"
  fi
  if ! status_records="$(scan_dev_processes)"; then
    fail error-status "could not inspect running development app processes"
  fi
  running="$(list_record_pids "$status_records")"
  echo "RUNNING_DEV_APP_PIDS=$running"
}

action_deploy() {
  ACTIVE_STATUS="deploy_failed"
  [ -n "$STAGE" ] || die "deploy requires --stage"
  [ -n "$ARCHIVE_NAME" ] || die "deploy requires --archive-name"
  verify_launch_option
  validate_stage_path "$STAGE"
  validate_archive_name "$ARCHIVE_NAME"
  validate_commit "$COMMIT"
  STAGE_TO_CLEAN="$STAGE"

  archive="$STAGE/$ARCHIVE_NAME"
  sha_file="$archive.sha256"
  if [ ! -f "$archive" ]; then
    die "staged archive missing: $archive"
  fi
  if [ ! -f "$sha_file" ]; then
    die "staged checksum file missing: $sha_file"
  fi
  if ! (cd "$STAGE" && shasum -a 256 -c "$ARCHIVE_NAME.sha256" >/dev/null 2>&1); then
    die "staged archive checksum verification failed"
  fi
  expected_sha="$(awk 'NR == 1 { print tolower($1) }' "$sha_file")"
  case "$expected_sha" in
    ''|*[!0-9a-f]*) die "malformed staged SHA-256 file" ;;
  esac
  if [ "${#expected_sha}" -ne 64 ]; then
    die "malformed staged SHA-256 file"
  fi
  actual_sha="$(shasum -a 256 "$archive" | awk '{ print tolower($1) }')"
  if [ "$expected_sha" != "$actual_sha" ]; then
    die "staged archive SHA-256 mismatch"
  fi
  if [ -f "$STAGE/SOURCE_SHA" ]; then
    source_sha="$(tr -d '\r\n' < "$STAGE/SOURCE_SHA")"
    if [ "$source_sha" != "$COMMIT" ]; then
      die "staged SOURCE_SHA $source_sha does not match --commit $COMMIT"
    fi
  fi

  validate_archive_members "$archive" "$STAGE/archive-list.txt" "$STAGE/archive-verbose.txt"

  extract="$STAGE/extract"
  if [ -e "$extract" ]; then
    die "stage already contains an extract directory"
  fi
  mkdir "$extract" || die "could not create extraction directory"
  if ! tar -xzf "$archive" -C "$extract"; then
    die "archive extraction failed"
  fi
  top_level="$(ls -A "$extract")"
  if [ "$top_level" != "RustTube.app" ]; then
    die "unexpected extracted top-level entries: $top_level"
  fi
  candidate="$extract/RustTube.app"
  if ! verify_bundle "$candidate" candidate; then
    die "candidate bundle verification failed"
  fi

  prepare_mutation
  if [ -n "$EXPECT_CURRENT" ]; then
    [ "$RECOVERY" = none ] || die "interrupted transaction; run the local updater with --recover"
    if [ "$EXPECT_CURRENT" = none ]; then
      [ "$CURRENT_ID" = - ] && [ ! -e "$CURRENT_META" ] ||
        die "an app appeared during update; rerun discovery"
    else
      [ "$CURRENT_ID" != - ] && [ "$(meta_get "$CURRENT_META" COMMIT)" = "$EXPECT_CURRENT" ] ||
        die "installed revision changed during update; rerun discovery"
      installed_marker="$DEV_APP/Contents/Resources/SOURCE_SHA"
      if exists "$installed_marker"; then
        [ -f "$installed_marker" ] && [ ! -L "$installed_marker" ] &&
          [ "$(cat "$installed_marker")" = "$EXPECT_CURRENT" ] ||
          die "installed revision marker and deployment metadata disagree"
      fi
    fi
    [ "$(cat "$candidate/Contents/Resources/SOURCE_SHA")" = "$COMMIT" ] ||
      die "embedded revision mismatch"
  fi
  verify_recoverable_current
  mkdir "$WORK_DIR/draft" || die "could not create transaction draft"
  cp -pR "$candidate" "$WORK_DIR/draft/incoming.app" || die "could not stage incoming bundle on the deployment volume"
  check_device "$WORK_DIR" "$WORK_DIR/draft" "$WORK_DIR/draft/incoming.app"
  verify_bundle "$WORK_DIR/draft/incoming.app" incoming || die "incoming bundle verification failed"

  shutdown_for_mutation
  if [ "$RECOVERY" != none ]; then
    rescan_before_mutation
    recover_transaction
    inspect_layout
  fi
  swap_bundles deploy
  echo "DEV_APP=$DEV_APP"
  echo "DEPLOYED_COMMIT=$COMMIT"
  echo "DEPLOYED_SHA256=$actual_sha"
  if [ -d "$PREV_APP" ]; then
    echo "RETAINED_PREVIOUS=yes"
    echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
  else
    echo "RETAINED_PREVIOUS=no"
  fi
  report_mutation_result deployed
}

action_rollback() {
  ACTIVE_STATUS="rollback_failed"
  verify_launch_option
  prepare_mutation
  verify_recoverable_current
  if [ "$RECOVERY" = none ]; then
    [ -d "$DEV_APP" ] || die "no current deployment to roll back at $DEV_APP"
    [ -d "$PREV_APP" ] || die "no previous deployment retained at $PREV_APP"
    verify_bundle "$PREV_APP" previous 1 || die "retained previous deployment failed verification; refusing rollback"
    mkdir "$WORK_DIR/draft" || die "could not create transaction draft"
  fi
  shutdown_for_mutation
  if [ "$RECOVERY" != none ]; then
    rescan_before_mutation
    recover_transaction
    fail recovery_completed "interrupted transaction repaired; inspect --status before requesting a new rollback"
  fi
  swap_bundles rollback
  echo "DEV_APP=$DEV_APP"
  echo "ROLLED_BACK_TO_COMMIT=$(meta_get "$CURRENT_META" COMMIT)"
  echo "ROLLED_BACK_SHA256=$(meta_get "$CURRENT_META" SHA256)"
  echo "RETAINED_PREVIOUS=yes"
  echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
  report_mutation_result rolled_back
}

ACTION=""
if [ "$#" -gt 0 ]; then
  ACTION="$1"
  shift
fi

COMMIT=""
STAGE=""
ARCHIVE_NAME=""
LAUNCH=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --commit)
      [ "$#" -ge 2 ] || fail error-remote "--commit requires a value"
      COMMIT="$2"
      shift 2
      ;;
    --stage)
      [ "$#" -ge 2 ] || fail error-remote "--stage requires a value"
      STAGE="$2"
      shift 2
      ;;
    --archive-name)
      [ "$#" -ge 2 ] || fail error-remote "--archive-name requires a value"
      ARCHIVE_NAME="$2"
      shift 2
      ;;
    --launch)
      [ "$#" -ge 2 ] || fail error-remote "--launch requires 0 or 1"
      LAUNCH="$2"
      shift 2
      ;;
    --expect-current)
      [ "$#" -ge 2 ] || fail error-remote "--expect-current requires a commit or none"
      if [ "$2" != none ]; then validate_commit "$2"; fi
      EXPECT_CURRENT="$2"
      shift 2
      ;;
    *)
      fail error-remote "unknown remote argument: $1"
      ;;
  esac
done

case "$ACTION" in
  preflight) action_preflight ;;
  prepare) action_prepare ;;
  cleanup) action_cleanup ;;
  deploy) action_deploy ;;
  rollback) action_rollback ;;
  recover)
    prepare_mutation
    [ "$RECOVERY" != none ] || die "no interrupted transaction"
    verify_recoverable_current
    shutdown_for_mutation
    rescan_before_mutation
    recover_transaction
    echo "DEPLOY_STATUS=recovery_completed"
    ;;
  status) action_status ;;
  *)
    fail error-remote "unknown remote action '$ACTION'"
    ;;
esac
