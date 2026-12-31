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
CACHE_ROOT="$HOME/Library/Caches"
STAGE_PREFIX="$CACHE_ROOT/rusttube-deploy."
EXPECTED_BUNDLE_ID="io.github.rusttube.RustTube"

ACTIVE_STATUS="error-remote"
STAGE_TO_CLEAN=""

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
  if [ -n "${STAGE_TO_CLEAN:-}" ]; then
    cleanup_stage_dir "$STAGE_TO_CLEAN" >/dev/null 2>&1 || true
  fi
}
trap cleanup_on_exit EXIT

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

write_meta() {
  file="$1"
  commit="$2"
  sha="$3"
  mkdir -p "$(dirname "$file")" || return 1
  tmp="$file.tmp.$$"
  {
    printf 'COMMIT=%s\n' "$commit"
    printf 'SHA256=%s\n' "$sha"
    printf 'DEPLOYED_AT=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  } > "$tmp" || return 1
  mv "$tmp" "$file" || {
    rm -f "$tmp" 2>/dev/null || true
    return 1
  }
}

plist_get() {
  /usr/libexec/PlistBuddy -c "Print :$2" "$1" 2>/dev/null
}

verify_bundle() {
  app="$1"
  label="$2"
  if [ ! -d "$app" ]; then
    echo "VERIFY_ERROR[$label]: bundle directory missing: $app" >&2
    return 1
  fi
  plist="$app/Contents/Info.plist"
  exe="$app/Contents/MacOS/rusttube"
  for rel in Contents/Info.plist Contents/MacOS/rusttube Contents/Resources/rusttube.icns Contents/Resources/LICENSE; do
    if [ ! -f "$app/$rel" ]; then
      echo "VERIFY_ERROR[$label]: missing bundle file $rel" >&2
      return 1
    fi
  done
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
  if [ ! -d "$DEV_APP" ]; then
    echo "ERROR: cannot launch missing app $DEV_APP" >&2
    return 1
  fi
  if ! open "$DEV_APP"; then
    echo "ERROR: open failed for $DEV_APP" >&2
    return 1
  fi
  launch_timeout="${RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT:-15}"
  case "$launch_timeout" in
    ''|*[!0-9]*) launch_timeout=15 ;;
  esac
  waited=0
  while [ "$waited" -le "$launch_timeout" ]; do
    if ! launched_records="$(scan_dev_processes)"; then
      echo "ERROR: could not inspect processes while waiting for launched app" >&2
      return 1
    fi
    if [ -n "$launched_records" ]; then
      first_pid="$(printf '%s\n' "$launched_records" | awk 'NR == 1 { print $1 }')"
      echo "LAUNCH_STATUS=started"
      echo "LAUNCHED_PID=$first_pid"
      return 0
    fi
    sleep 1
    waited=$((waited + 1))
  done
  echo "ERROR: launched app process did not appear within ${launch_timeout}s" >&2
  return 1
}

action_preflight() {
  ACTIVE_STATUS="error-preflight"
  if [ "$(uname -m)" != "x86_64" ]; then
    die "remote host is $(uname -m), expected x86_64"
  fi
  if [ ! -x /usr/libexec/PlistBuddy ]; then
    die "PlistBuddy is missing"
  fi
  for tool in bash shasum tar plutil lipo otool vtool file ps mktemp open; do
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
  echo "DEV_APP=$DEV_APP"
  if [ -d "$DEV_APP" ]; then
    echo "CURRENT_EXISTS=yes"
    echo "CURRENT_COMMIT=$(meta_get "$CURRENT_META" COMMIT)"
    echo "CURRENT_SHA256=$(meta_get "$CURRENT_META" SHA256)"
  else
    echo "CURRENT_EXISTS=no"
  fi
  if [ -d "$PREV_APP" ]; then
    echo "PREVIOUS_EXISTS=yes"
    echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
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
  case "$LAUNCH" in
    0|1) ;;
    *) die "invalid --launch value '$LAUNCH'" ;;
  esac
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

  mkdir -p "$HOME/Applications" || die "could not create $HOME/Applications"
  mkdir -p "$PREV_DIR" || die "could not create deployment state directory"
  chmod 700 "$STATE_ROOT" "$PREV_DIR" 2>/dev/null || true

  current_exists=0
  if [ -e "$DEV_APP" ]; then
    if [ ! -d "$DEV_APP" ]; then
      die "existing development app path is not a bundle directory: $DEV_APP"
    fi
    if ! verify_bundle "$DEV_APP" existing; then
      die "existing development app failed verification; refusing to replace it"
    fi
    current_exists=1
  fi
  old_current_commit="$(meta_get "$CURRENT_META" COMMIT)"
  old_current_sha="$(meta_get "$CURRENT_META" SHA256)"

  set +e
  close_dev_app
  close_rc=$?
  set -e
  if [ "$close_rc" -eq 20 ]; then
    echo "DEPLOY_STATUS=deferred-running"
    echo "DEFERRED_REASON=development app is still running after bounded graceful and forced shutdown"
    exit 2
  elif [ "$close_rc" -ne 0 ]; then
    die "could not close running development app safely (rc=$close_rc)"
  fi

  set +e
  ensure_dev_app_stopped_before_replace
  guard_rc=$?
  set -e
  if [ "$guard_rc" -eq 20 ]; then
    echo "DEPLOY_STATUS=deferred-running"
    echo "DEFERRED_REASON=development app started or remained running before bundle replacement"
    exit 2
  elif [ "$guard_rc" -ne 0 ]; then
    die "could not verify development app is stopped before bundle replacement (rc=$guard_rc)"
  fi

  txn="$STATE_ROOT/txn.$$"
  if [ -e "$txn" ]; then
    die "transaction directory already exists: $txn"
  fi
  mkdir -p "$txn" || die "could not create transaction directory"
  chmod 700 "$txn" 2>/dev/null || true
  incoming="$HOME/Applications/.RustTube Dev.app.incoming.$$"
  if [ -e "$incoming" ]; then
    rm -rf "$incoming" || die "could not remove stale incoming path $incoming"
  fi
  if ! mv "$candidate" "$incoming"; then
    rm -rf "$txn" 2>/dev/null || true
    die "could not move candidate to Applications volume"
  fi

  new_previous=0
  installed=0
  failure_detail=""
  if [ "$current_exists" -eq 1 ]; then
    if [ -e "$PREV_APP" ]; then
      if ! mv "$PREV_APP" "$txn/old-previous.app"; then
        failure_detail="could not archive existing previous deployment"
      fi
    fi
    if [ -z "$failure_detail" ]; then
      if mv "$DEV_APP" "$PREV_APP"; then
        new_previous=1
      else
        failure_detail="could not move existing deployment to previous slot"
      fi
    fi
  fi
  if [ -z "$failure_detail" ]; then
    if mv "$incoming" "$DEV_APP"; then
      installed=1
      if ! verify_bundle "$DEV_APP" installed; then
        failure_detail="installed bundle verification failed"
      fi
    else
      failure_detail="could not install candidate bundle"
    fi
  fi

  if [ -n "$failure_detail" ]; then
    restore_ok=1
    if [ "$installed" -eq 1 ] && [ -e "$DEV_APP" ]; then
      if ! mv "$DEV_APP" "$txn/failed.app"; then
        restore_ok=0
      fi
    fi
    if [ "$restore_ok" -eq 1 ] && [ "$new_previous" -eq 1 ]; then
      if ! mv "$PREV_APP" "$DEV_APP"; then
        restore_ok=0
      fi
    fi
    if [ "$restore_ok" -eq 1 ] && [ -e "$txn/old-previous.app" ]; then
      if ! mv "$txn/old-previous.app" "$PREV_APP"; then
        restore_ok=0
      fi
    fi
    if [ "$restore_ok" -eq 1 ]; then
      rm -rf "$txn" "$incoming" 2>/dev/null || true
      echo "ERROR: replacement failed: $failure_detail; previous deployment restored" >&2
      if [ "$current_exists" -eq 1 ]; then
        echo "DEPLOY_STATUS=deploy_failed_restored"
      else
        echo "DEPLOY_STATUS=deploy_failed"
      fi
      exit 1
    fi
    echo "ERROR: replacement failed ($failure_detail) and restore failed; recovery files retained in $txn" >&2
    echo "DEPLOY_STATUS=deploy_failed_restore_failed"
    exit 1
  fi

  if [ "$current_exists" -eq 1 ]; then
    write_meta "$PREVIOUS_META" "${old_current_commit:-unknown}" "$old_current_sha" || \
      echo "WARNING: could not write previous deployment metadata" >&2
  fi
  write_meta "$CURRENT_META" "$COMMIT" "$actual_sha" || \
    echo "WARNING: could not write current deployment metadata" >&2
  rm -rf "$txn" 2>/dev/null || echo "WARNING: could not remove old previous deployment backup $txn" >&2
  cleanup_stage_dir "$STAGE" || true
  STAGE_TO_CLEAN=""

  echo "DEV_APP=$DEV_APP"
  echo "DEPLOYED_COMMIT=$COMMIT"
  echo "DEPLOYED_SHA256=$actual_sha"
  if [ "$current_exists" -eq 1 ]; then
    echo "RETAINED_PREVIOUS=yes"
    echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
  elif [ -d "$PREV_APP" ]; then
    echo "RETAINED_PREVIOUS=yes"
    echo "PREVIOUS_COMMIT=$(meta_get "$PREVIOUS_META" COMMIT)"
  else
    echo "RETAINED_PREVIOUS=no"
  fi

  if [ "$LAUNCH" = "1" ]; then
    if launch_dev_app; then
      echo "DEPLOY_STATUS=deployed"
    else
      echo "DEPLOY_STATUS=deployed_launch_failed"
      exit 1
    fi
  else
    echo "DEPLOY_STATUS=deployed"
  fi
}

action_rollback() {
  ACTIVE_STATUS="rollback_failed"
  case "$LAUNCH" in
    0|1) ;;
    *) die "invalid --launch value '$LAUNCH'" ;;
  esac
  if [ ! -d "$DEV_APP" ]; then
    die "no current deployment to roll back at $DEV_APP"
  fi
  if [ ! -d "$PREV_APP" ]; then
    die "no previous deployment retained at $PREV_APP"
  fi
  if ! verify_bundle "$PREV_APP" previous; then
    die "retained previous deployment failed verification; refusing rollback"
  fi
  cur_commit="$(meta_get "$CURRENT_META" COMMIT)"
  cur_sha="$(meta_get "$CURRENT_META" SHA256)"
  prev_commit="$(meta_get "$PREVIOUS_META" COMMIT)"
  prev_sha="$(meta_get "$PREVIOUS_META" SHA256)"

  set +e
  close_dev_app
  close_rc=$?
  set -e
  if [ "$close_rc" -eq 20 ]; then
    echo "DEPLOY_STATUS=deferred-running"
    echo "DEFERRED_REASON=development app is still running after bounded graceful and forced shutdown"
    exit 2
  elif [ "$close_rc" -ne 0 ]; then
    die "could not close running development app safely (rc=$close_rc)"
  fi

  set +e
  ensure_dev_app_stopped_before_replace
  guard_rc=$?
  set -e
  if [ "$guard_rc" -eq 20 ]; then
    echo "DEPLOY_STATUS=deferred-running"
    echo "DEFERRED_REASON=development app started or remained running before bundle replacement"
    exit 2
  elif [ "$guard_rc" -ne 0 ]; then
    die "could not verify development app is stopped before bundle replacement (rc=$guard_rc)"
  fi

  txn="$STATE_ROOT/rollback.$$"
  if [ -e "$txn" ]; then
    die "rollback transaction directory already exists: $txn"
  fi
  mkdir -p "$txn" || die "could not create rollback transaction directory"
  chmod 700 "$txn" 2>/dev/null || true
  if ! mv "$DEV_APP" "$txn/current.app"; then
    rm -rf "$txn" 2>/dev/null || true
    die "could not move current deployment aside"
  fi
  if ! mv "$PREV_APP" "$DEV_APP"; then
    if ! mv "$txn/current.app" "$DEV_APP"; then
      echo "ERROR: rollback failed to install previous and could not restore current; recovery files in $txn" >&2
      echo "DEPLOY_STATUS=rollback_failed_restore_failed"
      exit 1
    fi
    rm -rf "$txn" 2>/dev/null || true
    die "could not move previous deployment into place"
  fi
  if ! verify_bundle "$DEV_APP" rolled-back; then
    restore_ok=1
    if ! mv "$DEV_APP" "$PREV_APP"; then
      restore_ok=0
    fi
    if [ "$restore_ok" -eq 1 ] && ! mv "$txn/current.app" "$DEV_APP"; then
      restore_ok=0
    fi
    if [ "$restore_ok" -eq 1 ]; then
      rm -rf "$txn" 2>/dev/null || true
      echo "ERROR: rolled-back bundle verification failed; current deployment restored" >&2
      echo "DEPLOY_STATUS=rollback_failed_restored_current"
      exit 1
    fi
    echo "ERROR: rolled-back bundle verification failed and restore failed; recovery files retained in $txn" >&2
    echo "DEPLOY_STATUS=rollback_failed_restore_failed"
    exit 1
  fi
  if ! mv "$txn/current.app" "$PREV_APP"; then
    restore_ok=1
    if ! mv "$DEV_APP" "$PREV_APP"; then
      restore_ok=0
    fi
    if [ "$restore_ok" -eq 1 ] && ! mv "$txn/current.app" "$DEV_APP"; then
      restore_ok=0
    fi
    if [ "$restore_ok" -eq 1 ]; then
      rm -rf "$txn" 2>/dev/null || true
      echo "ERROR: could not retain former current deployment; rollback aborted and current restored" >&2
      echo "DEPLOY_STATUS=rollback_failed_restored_current"
      exit 1
    fi
    echo "ERROR: could not retain former current deployment and restore failed; recovery files retained in $txn" >&2
    echo "DEPLOY_STATUS=rollback_failed_restore_failed"
    exit 1
  fi
  write_meta "$CURRENT_META" "${prev_commit:-unknown}" "$prev_sha" || \
    echo "WARNING: could not write current deployment metadata" >&2
  write_meta "$PREVIOUS_META" "${cur_commit:-unknown}" "$cur_sha" || \
    echo "WARNING: could not write previous deployment metadata" >&2
  rm -rf "$txn" 2>/dev/null || true

  echo "DEV_APP=$DEV_APP"
  echo "ROLLED_BACK_TO_COMMIT=${prev_commit:-unknown}"
  echo "ROLLED_BACK_SHA256=$prev_sha"
  echo "RETAINED_PREVIOUS=yes"
  echo "PREVIOUS_COMMIT=${cur_commit:-unknown}"
  if [ "$LAUNCH" = "1" ]; then
    if launch_dev_app; then
      echo "DEPLOY_STATUS=rolled_back"
    else
      echo "DEPLOY_STATUS=rolled_back_launch_failed"
      exit 1
    fi
  else
    echo "DEPLOY_STATUS=rolled_back"
  fi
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
  status) action_status ;;
  *)
    fail error-remote "unknown remote action '$ACTION'"
    ;;
esac
