#!/bin/bash
# Controlled-fixture tests for shutdown, transaction recovery and launch in
# tools/macos-vm/deploy-bigsur-remote.sh.
#
# Runs locally under Linux or Git Bash without the physical Mac and without
# signaling real processes: every scenario uses a disposable HOME, a mock ps
# process table and a mock kill command.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REMOTE_HELPER="$SCRIPT_DIR/../deploy-bigsur-remote.sh"
TEST_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/rusttube-deploy-remote-test.XXXXXX") || exit 1
LIB="$TEST_ROOT/remote-helper-lib.sh"
awk '/^ACTION=""$/ { exit } { print }' "$REMOTE_HELPER" > "$LIB"

REPO_COMMIT=1111111111111111111111111111111111111111
CURRENT_COMMIT=2222222222222222222222222222222222222222
CURRENT_SHA=3333333333333333333333333333333333333333333333333333333333333333
PREVIOUS_COMMIT=4444444444444444444444444444444444444444
PREVIOUS_SHA=5555555555555555555555555555555555555555555555555555555555555555
TEST_UID=$(id -u)

TESTS_RUN=0
TESTS_FAILED=0
RUN_RC=0
SCENARIO_HOME=""

cleanup() {
  if [ "${TESTS_FAILED:-0}" -eq 0 ]; then
    rm -rf "$TEST_ROOT" 2>/dev/null || true
  else
    echo "Retained test root for inspection: $TEST_ROOT" >&2
  fi
}
trap cleanup EXIT

fail_assert() {
  echo "ASSERTION FAILED: $*" >&2
  exit 1
}

run_test() {
  test_name="$1"
  shift
  TESTS_RUN=$((TESTS_RUN + 1))
  echo "TEST: $test_name"
  set +e
  ( "$@" )
  test_rc=$?
  set -e
  if [ "$test_rc" -eq 0 ]; then
    echo "PASS: $test_name"
  else
    echo "FAIL: $test_name" >&2
    TESTS_FAILED=$((TESTS_FAILED + 1))
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{ print tolower($1) }'
  else
    openssl dgst -sha256 "$1" | awk '{ print tolower($NF) }'
  fi
}

make_bundle() {
  app="$1"
  marker="$2"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  printf 'plist\n' > "$app/Contents/Info.plist"
  printf '#!/bin/sh\nexit 0\n' > "$app/Contents/MacOS/rusttube"
  chmod 755 "$app/Contents/MacOS/rusttube"
  printf 'icon\n' > "$app/Contents/Resources/rusttube.icns"
  printf 'license\n' > "$app/Contents/Resources/LICENSE"
  printf '%s\n' "$marker" > "$app/Contents/Resources/marker.txt"
  notice_dir="$app/Contents/Resources/THIRD-PARTY-NOTICES"
  mkdir -p "$notice_dir"
  printf 'Third-party notices fixture\n' > "$notice_dir/THIRD-PARTY-NOTICES.txt"
  printf 'component_type\tname\n' > "$notice_dir/COMPONENTS.tsv"
  {
    printf 'path\tbytes\tsha256\n'
    for rel in THIRD-PARTY-NOTICES.txt COMPONENTS.tsv; do
      bytes=$(wc -c < "$notice_dir/$rel" | tr -d ' ')
      printf '%s\t%s\t%s\n' "$rel" "$bytes" "$(sha256_of "$notice_dir/$rel")"
    done
  } > "$notice_dir/MANIFEST.tsv"
}

remove_notice_bundle() {
  rm -rf "$1/Contents/Resources/THIRD-PARTY-NOTICES"
}

write_mock_commands() {
  scen="$1"
  mkdir -p "$scen/bin"
  cat > "$scen/bin/ps" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?MOCK_STATE_DIR is required}"
count_file="$state/scan_count"
count=0
if [ -f "$count_file" ]; then
  count=$(cat "$count_file")
fi
count=$((count + 1))
printf '%s\n' "$count" > "$count_file"
if [ "${MOCK_PS_ALWAYS_FAIL:-0}" = "1" ]; then
  echo "mock ps: simulated inspection failure" >&2
  exit 1
fi
if [ -n "${MOCK_PS_FAIL_AT:-}" ] && [ "$count" -eq "$MOCK_PS_FAIL_AT" ]; then
  echo "mock ps: simulated inspection failure at scan $count" >&2
  exit 1
fi
if [ "${MOCK_PS_EMPTY:-0}" = "1" ]; then
  exit 0
fi
if [ "${MOCK_PS_MALFORMED:-0}" = "1" ]; then
  echo "malformed process line"
  exit 0
fi
if [ -f "$state/on_scan.sh" ]; then
  bash "$state/on_scan.sh" "$count"
fi
if [ "${MOCK_PS_PADDED:-0}" = "1" ]; then
  awk -F '\t' '
    NF >= 4 {
      if ($3 == "") {
        printf "  %8s   %6s   %s\n", $1, $2, $4
        next
      }
      n = split($3, lf, /[ \t]+/)
      if (n < 5) {
        print $1 " " $2 " " $3 " " $4
        next
      }
      printf "  %8s   %6s   %s   %s   %s   %s   %s       %s\n", $1, $2, lf[1], lf[2], lf[3], lf[4], lf[5], $4
    }
  ' "$state/processes.tsv"
else
  awk -F '\t' 'NF >= 4 { print $1 " " $2 " " $3 " " $4 }' "$state/processes.tsv"
fi
EOF
  cat > "$scen/bin/shasum" <<'EOF'
#!/bin/bash
set -eu
if [ "${1:-}" = "-a" ] && [ "${2:-}" = "256" ]; then
  shift 2
fi
if [ "${1:-}" = "-c" ]; then
  file="${2:?checksum file required}"
  line=$(awk 'NF { print; exit }' "$file")
  expected=$(printf '%s\n' "$line" | awk '{ print tolower($1) }')
  name=$(printf '%s\n' "$line" | awk '{ print $2 }')
  name="${name#\*}"
  actual=$(sha256sum "$name" | awk '{ print tolower($1) }')
  if [ "$actual" = "$expected" ]; then
    printf '%s: OK\n' "$name"
    exit 0
  fi
  printf '%s: FAILED\n' "$name" >&2
  exit 1
fi
file="${1:?file required}"
actual=$(sha256sum "$file" | awk '{ print tolower($1) }')
printf '%s  %s\n' "$actual" "$file"
EOF
  cat > "$scen/bin/open" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?MOCK_STATE_DIR is required}"
printf '%s\n' "$*" >> "$state/open.log"
case "${TEST_OPEN:-accepted}" in
  permanent) echo 'LaunchServices: permission denied' >&2; exit 1 ;;
  transient)
    if [ "$(wc -l < "$state/open.log")" -eq 1 ]; then
      echo 'LaunchServices: -10827 (kLSNoExecutableErr)' >&2
      exit 1
    fi
    printf '5101\t%s\tThu Dec 31 10:45:00 2026\t%s/Contents/MacOS/rusttube\n' \
      "$(id -u)" "$1" >> "$state/processes.tsv"
    ;;
esac
exit 0
EOF
  cat > "$scen/kill.sh" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?MOCK_STATE_DIR is required}"
printf '%s\n' "$*" >> "$state/signals.log"
signal="$1"
pid="$2"
case "$signal" in
  -TERM|-15|TERM) signal=TERM ;;
  -KILL|-9|KILL) signal=KILL ;;
  *)
    echo "mock kill: unexpected signal '$signal'" >&2
    exit 2
    ;;
esac
case "$pid" in
  ''|*[!0-9]*)
    echo "mock kill: unexpected pid '$pid'" >&2
    exit 2
    ;;
esac
if [ "${MOCK_KILL_FAIL_SIGNAL:-}" = "$signal" ]; then
  exit 1
fi
if [ "$signal" = "TERM" ] && [ -f "$state/ignore_term.$pid" ]; then
  exit 0
fi
if [ -f "$state/vanish_on_$signal.$pid" ]; then
  awk -F '\t' -v p="$pid" '$1 != p' "$state/processes.tsv" > "$state/processes.tsv.tmp"
  mv "$state/processes.tsv.tmp" "$state/processes.tsv"
  exit 1
fi
if ! awk -F '\t' -v p="$pid" '$1 == p { found=1 } END { exit !found }' "$state/processes.tsv"; then
  exit 1
fi
if [ "$signal" = "KILL" ] && [ -f "$state/kill_fails.$pid" ]; then
  exit 1
fi
if [ "$signal" = "KILL" ] && [ -f "$state/kill_survives.$pid" ]; then
  exit 0
fi
awk -F '\t' -v p="$pid" '$1 != p' "$state/processes.tsv" > "$state/processes.tsv.tmp"
mv "$state/processes.tsv.tmp" "$state/processes.tsv"
exit 0
EOF
  chmod 755 "$scen/bin/ps" "$scen/bin/shasum" "$scen/bin/open" "$scen/kill.sh"
}

add_process() {
  scen="$1"
  pid="$2"
  uid="$3"
  lstart="$4"
  comm="$5"
  printf '%s\t%s\t%s\t%s\n' "$pid" "$uid" "$lstart" "$comm" >> "$scen/state/processes.tsv"
}

add_baseline_process() {
  scen="$1"
  add_process "$scen" 99999 "$TEST_UID" "Thu Jan 01 00:00:00 2026" "/bin/launchd"
}

setup_scenario() {
  scen="$1"
  SCENARIO_HOME="$scen/home"
  mkdir -p \
    "$scen/home/Applications" \
    "$scen/home/Library/Caches" \
    "$scen/home/Library/Application Support/RustTube Deploy/previous" \
    "$scen/state"
  add_baseline_process "$scen"
  write_mock_commands "$scen"
  make_bundle "$scen/home/Applications/RustTube Dev.app" "current-old"
  make_bundle "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" "previous-old"
  printf 'COMMIT=%s\nSHA256=%s\nDEPLOYED_AT=2026-01-01T00:00:00Z\n' \
    "$CURRENT_COMMIT" "$CURRENT_SHA" > "$scen/home/Library/Application Support/RustTube Deploy/current.meta"
  printf 'COMMIT=%s\nSHA256=%s\nDEPLOYED_AT=2025-12-31T00:00:00Z\n' \
    "$PREVIOUS_COMMIT" "$PREVIOUS_SHA" > "$scen/home/Library/Application Support/RustTube Deploy/previous.meta"
  stage="$scen/home/Library/Caches/rusttube-deploy.ABC123"
  mkdir -p "$stage"
  build_dir="$scen/candidate-build"
  make_bundle "$build_dir/RustTube.app" "candidate-new"
  mkdir -p "$build_dir/RustTube.app/Contents/Resources"
  printf '%s\n' "$REPO_COMMIT" > "$build_dir/RustTube.app/Contents/Resources/SOURCE_SHA"
  tar -czf "$stage/RustTube-macos-x86_64.tar.gz" -C "$build_dir" RustTube.app
  archive_sha=$(sha256_of "$stage/RustTube-macos-x86_64.tar.gz")
  printf '%s  %s\n' "$archive_sha" "RustTube-macos-x86_64.tar.gz" > "$stage/RustTube-macos-x86_64.tar.gz.sha256"
  printf '%s\n' "$REPO_COMMIT" > "$stage/SOURCE_SHA"
}

rebuild_candidate_archive() {
  scen="$1"
  stage="$scen/home/Library/Caches/rusttube-deploy.ABC123"
  tar -czf "$stage/RustTube-macos-x86_64.tar.gz" -C "$scen/candidate-build" RustTube.app
  archive_sha=$(sha256_of "$stage/RustTube-macos-x86_64.tar.gz")
  printf '%s  %s\n' "$archive_sha" "RustTube-macos-x86_64.tar.gz" > "$stage/RustTube-macos-x86_64.tar.gz.sha256"
}

write_runner() {
  scen="$1"
  action="$2"
  stage="$scen/home/Library/Caches/rusttube-deploy.ABC123"
  runner="$scen/runner.sh"
  cat > "$runner" <<EOF
#!/bin/bash
source "$LIB"
plist_get() {
  case "\$2" in
    CFBundleExecutable) printf '%s\n' rusttube ;;
    CFBundlePackageType) printf '%s\n' APPL ;;
    CFBundleIconFile) printf '%s\n' rusttube.icns ;;
    CFBundleIdentifier) printf '%s\n' io.github.rusttube.RustTube ;;
    CFBundleName) printf '%s\n' RustTube ;;
    CFBundleDisplayName) printf '%s\n' RustTube ;;
    LSMinimumSystemVersion) printf '%s\n' 11.0 ;;
    *) return 1 ;;
  esac
}
plutil() { return 0; }
lipo() { printf '%s\n' x86_64; }
vtool() { printf 'platform MACOS\nminos 11.0\n'; }
otool() { printf '%s:\n\t/usr/lib/libSystem.B.dylib\n' "\$2"; }
kill() { bash "$scen/kill.sh" "\$@"; }
check_remote_prerequisites() { macos_version=11.7.11; }
if [ -n "\${TEST_OVERRIDES:-}" ]; then source "\$TEST_OVERRIDES"; fi
export RUSTTUBE_DEPLOY_CLOSE_TIMEOUT="\${TEST_CLOSE_TIMEOUT:-1}"
export RUSTTUBE_DEPLOY_FORCE_TIMEOUT="\${TEST_FORCE_TIMEOUT:-1}"
COMMIT="$REPO_COMMIT"
STAGE="$stage"
ARCHIVE_NAME="RustTube-macos-x86_64.tar.gz"
LAUNCH="\${TEST_LAUNCH:-0}"
EXPECT_CURRENT="\${TEST_EXPECT_CURRENT:-}"
action_$action
EOF
}

run_remote() {
  scen="$1"
  action="$2"
  close_timeout="$3"
  force_timeout="$4"
  shift 4
  write_runner "$scen" "$action"
  set +e
  env HOME="$scen/home" \
    PATH="$scen/bin:$PATH" \
    MOCK_STATE_DIR="$scen/state" \
    TEST_CLOSE_TIMEOUT="$close_timeout" \
    TEST_FORCE_TIMEOUT="$force_timeout" \
    "$@" \
    bash "$scen/runner.sh" > "$scen/out.txt" 2> "$scen/err.txt"
  RUN_RC=$?
  set -e
  return 0
}

assert_rc() {
  scen="$1"
  expected="$2"
  if [ "$RUN_RC" -ne "$expected" ]; then
    echo "ASSERTION FAILED: expected exit $expected, got $RUN_RC" >&2
    echo "--- stdout ---" >&2
    cat "$scen/out.txt" >&2 || true
    echo "--- stderr ---" >&2
    cat "$scen/err.txt" >&2 || true
    exit 1
  fi
}

assert_out_contains() {
  scen="$1"
  needle="$2"
  if ! grep -Fq -- "$needle" "$scen/out.txt"; then
    echo "ASSERTION FAILED: stdout does not contain '$needle'" >&2
    cat "$scen/out.txt" >&2 || true
    exit 1
  fi
}

assert_err_contains() {
  scen="$1"
  needle="$2"
  if ! grep -Fq -- "$needle" "$scen/err.txt"; then
    echo "ASSERTION FAILED: stderr does not contain '$needle'" >&2
    cat "$scen/err.txt" >&2 || true
    exit 1
  fi
}

assert_signals() {
  scen="$1"
  expected="$2"
  actual=""
  if [ -f "$scen/state/signals.log" ]; then
    actual=$(cat "$scen/state/signals.log")
  fi
  if [ "$actual" != "$expected" ]; then
    echo "ASSERTION FAILED: unexpected signals" >&2
    echo "expected: [$expected]" >&2
    echo "actual:   [$actual]" >&2
    exit 1
  fi
}

assert_no_signals() {
  scen="$1"
  if [ -f "$scen/state/signals.log" ] && [ -s "$scen/state/signals.log" ]; then
    echo "ASSERTION FAILED: unexpected signals sent" >&2
    cat "$scen/state/signals.log" >&2
    exit 1
  fi
}

assert_no_open() {
  scen="$1"
  if [ -f "$scen/state/open.log" ] && [ -s "$scen/state/open.log" ]; then
    echo "ASSERTION FAILED: app was launched/opened unexpectedly" >&2
    cat "$scen/state/open.log" >&2
    exit 1
  fi
}

assert_marker() {
  app="$1"
  expected="$2"
  actual=""
  if [ -f "$app/Contents/Resources/marker.txt" ]; then
    actual=$(cat "$app/Contents/Resources/marker.txt")
  fi
  if [ "$actual" != "$expected" ]; then
    echo "ASSERTION FAILED: bundle $app marker '$actual', expected '$expected'" >&2
    exit 1
  fi
}

assert_meta() {
  file="$1"
  key="$2"
  expected="$3"
  actual=""
  if [ -f "$file" ]; then
    actual=$(awk -F= -v k="$key" '$1 == k { sub(/^[^=]*=/, ""); print; exit }' "$file")
  fi
  if [ "$actual" != "$expected" ]; then
    echo "ASSERTION FAILED: $file $key='$actual', expected '$expected'" >&2
    exit 1
  fi
}

snapshot_state() {
  scen="$1"
  dest="$2"
  rm -rf "$dest"
  mkdir -p "$dest"
  cp -R "$scen/home/Applications" "$dest/Applications"
  cp -R "$scen/home/Library/Application Support/RustTube Deploy" "$dest/DeployState"
}

assert_state_unchanged() {
  scen="$1"
  snap="$2"
  after="$scen/after-state"
  snapshot_state "$scen" "$after"
  if ! diff -r "$snap" "$after" >/dev/null 2>&1; then
    echo "ASSERTION FAILED: current/previous bundles or metadata changed" >&2
    diff -r "$snap" "$after" >&2 || true
    exit 1
  fi
}

dev_executable() {
  printf '%s/Applications/RustTube Dev.app/Contents/MacOS/rusttube\n' "$1/home"
}

make_on_scan_script() {
  scen="$1"
  body="$2"
  printf '#!/bin/bash\nset -eu\ncount="$1"\nstate="${MOCK_STATE_DIR:?}"\n%s\n' "$body" > "$scen/state/on_scan.sh"
  chmod 755 "$scen/state/on_scan.sh"
}

assert_successful_deploy() {
  scen="$1"
  assert_rc "$scen" 0
  assert_out_contains "$scen" "DEPLOY_STATUS=deployed"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "candidate-new"
  assert_marker "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" "current-old"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$REPO_COMMIT"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/previous.meta" COMMIT "$CURRENT_COMMIT"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/previous.meta" SHA256 "$CURRENT_SHA"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/previous.meta" DEPLOYED_AT "2026-01-01T00:00:00Z"
  assert_no_open "$scen"
}

test_no_dev_app() {
  scen="$TEST_ROOT/no-dev-app"
  setup_scenario "$scen"
  add_process "$scen" 4101 "$TEST_UID" "Thu Dec 31 09:00:00 2026" "/Applications/RustTube.app/Contents/MacOS/rusttube"
  add_process "$scen" 4102 "$TEST_UID" "Thu Dec 31 09:00:01 2026" "/Applications/IINA.app/Contents/MacOS/IINA"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "RUNNING_DEV_APP=none"
  assert_out_contains "$scen" "DEV_SHUTDOWN=not-running"
  assert_no_signals "$scen"
}

test_graceful_exit_no_sigkill() {
  scen="$TEST_ROOT/graceful"
  setup_scenario "$scen"
  add_process "$scen" 4201 "$TEST_UID" "Thu Dec 31 09:10:00 2026" "$(dev_executable "$scen")"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "RUNNING_DEV_APP_PIDS=4201 "
  assert_out_contains "$scen" "CLOSED_DEV_APP=yes"
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_signals "$scen" "-TERM 4201"
}

test_forced_termination_after_graceful_timeout() {
  scen="$TEST_ROOT/forced"
  setup_scenario "$scen"
  add_process "$scen" 4301 "$TEST_UID" "Thu Dec 31 09:20:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/ignore_term.4301"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "CLOSED_DEV_APP=yes"
  assert_out_contains "$scen" "DEV_SHUTDOWN=forced"
  assert_signals "$scen" "-TERM 4301
-KILL 4301"
}

test_lookalike_and_unrelated_processes_untouched() {
  scen="$TEST_ROOT/lookalikes"
  setup_scenario "$scen"
  add_process "$scen" 4401 "$TEST_UID" "Thu Dec 31 09:30:00 2026" "$(dev_executable "$scen")"
  add_process "$scen" 4402 "$TEST_UID" "Thu Dec 31 09:30:01 2026" "/Applications/RustTube.app/Contents/MacOS/rusttube"
  add_process "$scen" 4403 "$TEST_UID" "Thu Dec 31 09:30:02 2026" "/Applications/IINA.app/Contents/MacOS/IINA"
  add_process "$scen" 4404 "$TEST_UID" "Thu Dec 31 09:30:03 2026" "/tmp/RustTube Dev.app/Contents/MacOS/rusttube"
  add_process "$scen" 4405 "9999" "Thu Dec 31 09:30:04 2026" "$(dev_executable "$scen")"
  add_process "$scen" 4406 "$TEST_UID" "Thu Dec 31 09:30:05 2026" "rusttube"
  add_process "$scen" 4407 "$TEST_UID" "Thu Dec 31 09:30:06 2026" "/bin/sleep"
  add_process "$scen" 4408 "$TEST_UID" "Thu Dec 31 09:30:07 2026" "$(dev_executable "$scen")-helper"
  add_process "$scen" 4409 "$TEST_UID" "" "/usr/libexec/kernel-like-task"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_signals "$scen" "-TERM 4401"
}

test_padded_ps_output_finds_and_signals_target() {
  scen="$TEST_ROOT/padded"
  setup_scenario "$scen"
  add_process "$scen" 4451 "$TEST_UID" "Thu Dec 31 09:35:00 2026" "$(dev_executable "$scen")"
  add_process "$scen" 4452 "$TEST_UID" "Thu Dec 31 09:35:01 2026" "/Applications/RustTube.app/Contents/MacOS/rusttube"
  run_remote "$scen" deploy 1 1 MOCK_PS_PADDED=1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "RUNNING_DEV_APP_PIDS=4451 "
  assert_out_contains "$scen" "CLOSED_DEV_APP=yes"
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_signals "$scen" "-TERM 4451"
}

test_whitespace_variant_comm_is_inspection_error() {
  scen="$TEST_ROOT/whitespace-variant"
  setup_scenario "$scen"
  add_process "$scen" 4471 "$TEST_UID" "Thu Dec 31 09:37:00 2026" "$(dev_executable "$scen")"
  make_on_scan_script "$scen" '
if [ "$count" -eq 1 ]; then
  awk -F "\t" -v OFS="\t" '\''$1 == "4471" { gsub(/RustTube Dev.app/, "RustTube  Dev.app", $4) } { print }'\'' "$state/processes.tsv" > "$state/processes.tsv.tmp"
  mv "$state/processes.tsv.tmp" "$state/processes.tsv"
fi'
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"
  assert_err_contains "$scen" "malformed process inspection output"
  assert_no_signals "$scen"
  assert_no_open "$scen"
  assert_state_unchanged "$scen" "$scen/snapshot"
}

test_scan_failures_fail_safe() {
  for mode in always-fail empty malformed mid-shutdown; do
    scen="$TEST_ROOT/scan-failure-$mode"
    setup_scenario "$scen"
    add_process "$scen" 4501 "$TEST_UID" "Thu Dec 31 09:40:00 2026" "$(dev_executable "$scen")"
    snapshot_state "$scen" "$scen/snapshot"
    case "$mode" in
      always-fail)
        run_remote "$scen" deploy 1 1 MOCK_PS_ALWAYS_FAIL=1
        assert_rc "$scen" 1
        assert_err_contains "$scen" "process inspection with ps failed"
        assert_no_signals "$scen"
        ;;
      empty)
        run_remote "$scen" deploy 1 1 MOCK_PS_EMPTY=1
        assert_rc "$scen" 1
        assert_err_contains "$scen" "process inspection returned no process records"
        assert_no_signals "$scen"
        ;;
      malformed)
        run_remote "$scen" deploy 1 1 MOCK_PS_MALFORMED=1
        assert_rc "$scen" 1
        assert_err_contains "$scen" "malformed process inspection output"
        assert_no_signals "$scen"
        ;;
      mid-shutdown)
        # Scan #1 is the initial scan, #2 revalidates before SIGTERM, #3 is the
        # graceful-wait scan. A failure here must not be mistaken for "none running".
        run_remote "$scen" deploy 1 1 MOCK_PS_FAIL_AT=3
        assert_rc "$scen" 1
        assert_signals "$scen" "-TERM 4501"
        ;;
    esac
    assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
    assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"
    assert_no_open "$scen"
    assert_state_unchanged "$scen" "$scen/snapshot"
  done
}

test_pid_reuse_identity_change_not_signaled() {
  scen="$TEST_ROOT/pid-reuse"
  setup_scenario "$scen"
  add_process "$scen" 4601 "$TEST_UID" "Thu Dec 31 09:50:00 2026" "$(dev_executable "$scen")"
  make_on_scan_script "$scen" '
if [ "$count" -eq 2 ]; then
  awk -F "\t" -v OFS="\t" -v p="4601" -v uid="'"$TEST_UID"'" '\''$1 == p { $2 = uid; $3 = "Thu Dec 31 09:51:00 2026"; $4 = "/usr/bin/other"; } { print }'\'' "$state/processes.tsv" > "$state/processes.tsv.tmp"
  mv "$state/processes.tsv.tmp" "$state/processes.tsv"
fi'
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_no_signals "$scen"
}

test_vanished_process_handled_cleanly() {
  scen="$TEST_ROOT/vanished"
  setup_scenario "$scen"
  add_process "$scen" 4651 "$TEST_UID" "Thu Dec 31 09:55:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/vanish_on_TERM.4651"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_signals "$scen" "-TERM 4651"
}

test_relaunch_before_replacement_defers() {
  scen="$TEST_ROOT/relaunch-boundary"
  setup_scenario "$scen"
  add_process "$scen" 4701 "$TEST_UID" "Thu Dec 31 10:00:00 2026" "$(dev_executable "$scen")"
  make_on_scan_script "$scen" '
if [ "$count" -ge 4 ] && ! awk -F "\t" -v p="4702" '\''$1 == p { found=1 } END { exit !found }'\'' "$state/processes.tsv"; then
  printf "%s\t%s\t%s\t%s\n" 4702 "'"$TEST_UID"'" "Thu Dec 31 10:00:05 2026" "'"$(dev_executable "$scen")"'" >> "$state/processes.tsv"
fi'
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 2
  assert_out_contains "$scen" "DEV_SHUTDOWN=graceful"
  assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen" "RUNNING_DEV_APP_PIDS=4702 "
  assert_out_contains "$scen" "DEPLOY_STATUS=deferred-running"
  assert_signals "$scen" "-TERM 4701"
  assert_no_open "$scen"
  assert_state_unchanged "$scen" "$scen/snapshot"
}

test_relaunch_during_shutdown_survivor_defers() {
  scen="$TEST_ROOT/relaunch-shutdown"
  setup_scenario "$scen"
  add_process "$scen" 4721 "$TEST_UID" "Thu Dec 31 10:05:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/kill_survives.4722"
  make_on_scan_script "$scen" '
if [ "$count" -ge 3 ] && ! awk -F "\t" -v p="4722" '\''$1 == p { found=1 } END { exit !found }'\'' "$state/processes.tsv"; then
  printf "%s\t%s\t%s\t%s\n" 4722 "'"$TEST_UID"'" "Thu Dec 31 10:05:05 2026" "'"$(dev_executable "$scen")"'" >> "$state/processes.tsv"
fi'
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 2
  assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen" "SURVIVING_DEV_APP_PIDS=4722 "
  assert_out_contains "$scen" "DEPLOY_STATUS=deferred-running"
  assert_signals "$scen" "-TERM 4721
-KILL 4722"
  assert_no_open "$scen"
  assert_state_unchanged "$scen" "$scen/snapshot"
}

test_force_kill_failure_and_survivor_do_not_replace() {
  scen="$TEST_ROOT/kill-failure"
  setup_scenario "$scen"
  add_process "$scen" 4801 "$TEST_UID" "Thu Dec 31 10:10:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/ignore_term.4801"
  : > "$scen/state/kill_fails.4801"
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 2
  assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen" "SURVIVING_DEV_APP_PIDS=4801 "
  assert_out_contains "$scen" "DEPLOY_STATUS=deferred-running"
  assert_signals "$scen" "-TERM 4801
-KILL 4801"
  assert_no_open "$scen"
  assert_state_unchanged "$scen" "$scen/snapshot"

  scen2="$TEST_ROOT/kill-survivor"
  setup_scenario "$scen2"
  add_process "$scen2" 4802 "$TEST_UID" "Thu Dec 31 10:11:00 2026" "$(dev_executable "$scen2")"
  : > "$scen2/state/ignore_term.4802"
  : > "$scen2/state/kill_survives.4802"
  snapshot_state "$scen2" "$scen2/snapshot"
  run_remote "$scen2" deploy 1 1
  assert_rc "$scen2" 2
  assert_out_contains "$scen2" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen2" "SURVIVING_DEV_APP_PIDS=4802 "
  assert_out_contains "$scen2" "DEPLOY_STATUS=deferred-running"
  assert_signals "$scen2" "-TERM 4802
-KILL 4802"
  assert_no_open "$scen2"
  assert_state_unchanged "$scen2" "$scen2/snapshot"
}

test_invalid_timeouts_validated_before_signaling() {
  index=0
  for pair in \
    "0 1" "61 1" "abc 1" "010 1" "1 0" "1 31" "1 abc" "1 05"; do
    index=$((index + 1))
    scen="$TEST_ROOT/invalid-timeouts-$index"
    setup_scenario "$scen"
    add_process "$scen" 4901 "$TEST_UID" "Thu Dec 31 10:20:00 2026" "$(dev_executable "$scen")"
    snapshot_state "$scen" "$scen/snapshot"
    close_t="${pair%% *}"
    force_t="${pair#* }"
    run_remote "$scen" deploy "$close_t" "$force_t"
    assert_rc "$scen" 1
    assert_out_contains "$scen" "DEV_SHUTDOWN=unconfirmed"
    assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"
    assert_err_contains "$scen" "ERROR:"
    assert_no_signals "$scen"
    assert_no_open "$scen"
    assert_state_unchanged "$scen" "$scen/snapshot"
  done
}

test_rollback_forced_shutdown_and_failure_unchanged() {
  scen="$TEST_ROOT/rollback-forced"
  setup_scenario "$scen"
  add_process "$scen" 5001 "$TEST_UID" "Thu Dec 31 10:30:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/ignore_term.5001"
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 0
  assert_out_contains "$scen" "CLOSED_DEV_APP=yes"
  assert_out_contains "$scen" "DEV_SHUTDOWN=forced"
  assert_out_contains "$scen" "DEPLOY_STATUS=rolled_back"
  assert_signals "$scen" "-TERM 5001
-KILL 5001"
  assert_no_open "$scen"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "previous-old"
  assert_marker "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" "current-old"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$PREVIOUS_COMMIT"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/current.meta" SHA256 "$PREVIOUS_SHA"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/previous.meta" COMMIT "$CURRENT_COMMIT"

  scen2="$TEST_ROOT/rollback-failure"
  setup_scenario "$scen2"
  add_process "$scen2" 5002 "$TEST_UID" "Thu Dec 31 10:31:00 2026" "$(dev_executable "$scen2")"
  make_on_scan_script "$scen2" '
if [ "$count" -ge 4 ] && ! awk -F "\t" -v p="5003" '\''$1 == p { found=1 } END { exit !found }'\'' "$state/processes.tsv"; then
  printf "%s\t%s\t%s\t%s\n" 5003 "'"$TEST_UID"'" "Thu Dec 31 10:31:05 2026" "'"$(dev_executable "$scen2")"'" >> "$state/processes.tsv"
fi'
  snapshot_state "$scen2" "$scen2/snapshot"
  run_remote "$scen2" rollback 1 1
  assert_rc "$scen2" 2
  assert_out_contains "$scen2" "DEV_SHUTDOWN=unconfirmed"
  assert_out_contains "$scen2" "DEPLOY_STATUS=deferred-running"
  assert_signals "$scen2" "-TERM 5002"
  assert_no_open "$scen2"
  assert_state_unchanged "$scen2" "$scen2/snapshot"
}

write_transaction_overrides() {
  cat > "$1/overrides.sh" <<'EOF'
eval "$(declare -f live_rename | sed '1s/live_rename/original_rename/')"
live_rename() {
  if [ "${INTERRUPT:-}" = cleanup ] && [ "$1" = "$TRANSACTION" ]; then exit 97; fi
  original_rename "$@"
  case "${INTERRUPT:-}:$1:$2" in
    previous:*:"$TRANSACTION/parked-previous.app"|\
    current:*:"$TRANSACTION/parked-current.app"|\
    installed:*:"$DEV_APP"|\
    restored:"$TRANSACTION/parked-current.app":"$DEV_APP") exit 97 ;;
  esac
}
eval "$(declare -f publish_meta | sed '1s/publish_meta/original_publish/')"
publish_meta() {
  case "${INTERRUPT:-}:$1" in
    metadata:previous) exit 97 ;;
    publication-error:previous) die "could not publish previous metadata; transaction retained" ;;
  esac
  original_publish "$@"
}
eval "$(declare -f verify_bundle | sed '1s/verify_bundle/original_verify/')"
verify_bundle() {
  [ "${FAIL_VERIFY:-}" != "$2" ] || return 1
  original_verify "$@"
}
EOF
}

test_interrupted_deploy() {
  for interruption in previous current installed metadata cleanup publication-error; do
    scen="$TEST_ROOT/interrupted-deploy-$interruption"
    setup_scenario "$scen"
    state_root="$SCENARIO_HOME/Library/Application Support/RustTube Deploy"
    printf 'COMMIT=%s\nCUSTOM=keep\n' "$CURRENT_COMMIT" > "$state_root/current.meta"
    cp "$state_root/current.meta" "$scen/legacy.meta"
    write_transaction_overrides "$scen"
    run_remote "$scen" deploy 1 1 TEST_OVERRIDES="$scen/overrides.sh" INTERRUPT="$interruption"
    if [ "$interruption" = publication-error ]; then
      assert_rc "$scen" 1
    else
      assert_rc "$scen" 97
    fi
    snapshot_state "$scen" "$scen/interrupted"
    for action in status preflight; do
      run_remote "$scen" "$action" 1 1
      assert_rc "$scen" 0
      assert_out_contains "$scen" "RECOVERY_REQUIRED=yes"
      assert_out_contains "$scen" "RECOVERY_LAYOUT=current:"
      assert_state_unchanged "$scen" "$scen/interrupted"
      assert_no_signals "$scen"
    done
    run_remote "$scen" rollback 1 1
    assert_rc "$scen" 1
    assert_out_contains "$scen" "DEPLOY_STATUS=recovery_completed"
    run_remote "$scen" status 1 1
    assert_rc "$scen" 0
    assert_out_contains "$scen" "RECOVERY_REQUIRED=no"
    case "$interruption" in
      metadata|cleanup|publication-error)
        assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" candidate-new
        assert_out_contains "$scen" "CURRENT_COMMIT=$REPO_COMMIT"
        cmp "$scen/legacy.meta" "$state_root/previous.meta" || exit 1
        cp "$state_root/current.meta" "$scen/deployed.meta"
        run_remote "$scen" rollback 1 1
        assert_rc "$scen" 0
        cmp "$scen/legacy.meta" "$state_root/current.meta" || exit 1
        cmp "$scen/deployed.meta" "$state_root/previous.meta" || exit 1 ;;
      *)
        assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" current-old
        assert_out_contains "$scen" "CURRENT_COMMIT=$CURRENT_COMMIT"
        assert_out_contains "$scen" "PREVIOUS_DEPLOYED_AT=2025-12-31T00:00:00Z" ;;
    esac
  done
}

test_interrupted_rollback() {
  scen="$TEST_ROOT/interrupted-rollback"
  setup_scenario "$scen"
  snapshot_state "$scen" "$scen/original"
  write_transaction_overrides "$scen"
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh" INTERRUPT=installed
  assert_rc "$scen" 97
  snapshot_state "$scen" "$scen/interrupted"
  add_process "$scen" 5201 "$TEST_UID" "Thu Dec 31 11:00:00 2026" "$(dev_executable "$scen")"
  : > "$scen/state/ignore_term.5201"
  : > "$scen/state/kill_survives.5201"
  run_remote "$scen" rollback 1 1 TEST_LAUNCH=1 RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT=61
  assert_rc "$scen" 1
  assert_no_signals "$scen"
  assert_state_unchanged "$scen" "$scen/interrupted"
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 2
  assert_out_contains "$scen" "DEPLOY_STATUS=deferred-running"
  assert_state_unchanged "$scen" "$scen/interrupted"
  sed '/^5201[[:space:]]/d' "$scen/state/processes.tsv" > "$scen/state/processes.tmp"
  mv "$scen/state/processes.tmp" "$scen/state/processes.tsv"
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh" INTERRUPT=restored
  assert_rc "$scen" 97
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEPLOY_STATUS=recovery_completed"
  assert_state_unchanged "$scen" "$scen/original"
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh" FAIL_VERIFY=rolled-back
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEPLOY_STATUS=rollback_failed_restored_current"
  assert_state_unchanged "$scen" "$scen/original"
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh" INTERRUPT=current
  assert_rc "$scen" 97
  run_remote "$scen" deploy 1 1
  assert_out_contains "$scen" "RECOVERY_COMPLETED=yes"
  assert_successful_deploy "$scen"
}

test_legacy_missing_current() {
  scen="$TEST_ROOT/legacy-missing-current"
  setup_scenario "$scen"
  rm -r "$SCENARIO_HOME/Applications/RustTube Dev.app"
  snapshot_state "$scen" "$scen/original"
  for action in status preflight rollback deploy; do
    run_remote "$scen" "$action" 1 1
    assert_rc "$scen" 1
    assert_out_contains "$scen" "RECOVERY_ACTION=ambiguous"
    assert_state_unchanged "$scen" "$scen/original"
    assert_no_signals "$scen"
  done
  rm "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/"*.meta
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEPLOY_STATUS=recovery_completed"
  assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" previous-old
  [ ! -e "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/current.meta" ] || exit 1
}

test_cross_device_and_lock() {
  scen="$TEST_ROOT/cross-device"
  setup_scenario "$scen"
  snapshot_state "$scen" "$scen/original"
  cat > "$scen/overrides.sh" <<'EOF'
eval "$(declare -f path_identity | sed '1s/path_identity/original_identity/')"
path_identity() {
  if [ "$1" = "$PREV_DIR" ]; then
    echo 99999999:1
  else
    original_identity "$@"
  fi
}
EOF
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh"
  assert_rc "$scen" 1
  assert_err_contains "$scen" "different filesystems"
  assert_state_unchanged "$scen" "$scen/original"
  assert_no_signals "$scen"
  rm "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/current.meta"
  mkdir "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/current.meta"
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 1
  assert_err_contains "$scen" "unexpected file path"

  scen="$TEST_ROOT/concurrent"
  setup_scenario "$scen"
  cat > "$scen/overrides.sh" <<'EOF'
eval "$(declare -f close_dev_app | sed '1s/close_dev_app/original_close/')"
close_dev_app() {
  TEST_OVERRIDES= bash "$0" 9>&- > "$MOCK_STATE_DIR/nested.out" 2> "$MOCK_STATE_DIR/nested.err"
  echo "$?" > "$MOCK_STATE_DIR/nested.rc"
  original_close
}
EOF
  run_remote "$scen" rollback 1 1 TEST_OVERRIDES="$scen/overrides.sh"
  assert_rc "$scen" 0
  [ "$(cat "$scen/state/nested.rc")" = 1 ] || exit 1
  grep -Fq 'another deployment transaction is active' "$scen/state/nested.err" || exit 1
  assert_no_signals "$scen"
}

test_launch_outcomes() {
  for mode in transient permanent accepted inspection; do
    scen="$TEST_ROOT/launch-$mode"
    setup_scenario "$scen"
    case "$mode" in
      transient)
        run_remote "$scen" deploy 1 1 TEST_LAUNCH=1 TEST_OPEN=transient RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT=5
        assert_rc "$scen" 0
        assert_out_contains "$scen" "LAUNCHED_PID=5101"
        [ "$(wc -l < "$scen/state/open.log")" -eq 2 ] || exit 1 ;;
      permanent|accepted)
        run_remote "$scen" deploy 1 1 TEST_LAUNCH=1 TEST_OPEN="$mode" RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT=3
        assert_rc "$scen" 1
        assert_out_contains "$scen" "DEPLOY_STATUS=deployed_launch_failed"
        if [ "$mode" = permanent ]; then
          assert_err_contains "$scen" "permission denied"
        else
          assert_err_contains "$scen" "process did not appear"
        fi
        [ "$(wc -l < "$scen/state/open.log")" -eq 1 ] || exit 1 ;;
      inspection)
        run_remote "$scen" deploy 1 1 TEST_LAUNCH=1 MOCK_PS_FAIL_AT=3
        assert_rc "$scen" 1
        assert_out_contains "$scen" "DEPLOY_STATUS=deployed_launch_failed"
        assert_err_contains "$scen" "could not inspect processes"
        assert_no_open "$scen" ;;
    esac
    assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" candidate-new
    assert_meta "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$REPO_COMMIT"
    run_remote "$scen" status 1 1
    assert_out_contains "$scen" "RECOVERY_REQUIRED=no"
  done
}

test_owner_update() {
  scen="$TEST_ROOT/owner-race"
  setup_scenario "$scen"
  run_remote "$scen" deploy 1 1 TEST_EXPECT_CURRENT="$PREVIOUS_COMMIT"
  assert_rc "$scen" 1
  assert_err_contains "$scen" "installed revision changed"
  assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" current-old
  assert_no_open "$scen"

  scen="$TEST_ROOT/owner-launch-failure"
  setup_scenario "$scen"
  run_remote "$scen" deploy 1 1 TEST_EXPECT_CURRENT="$CURRENT_COMMIT" TEST_LAUNCH=1 TEST_OPEN=permanent
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEPLOY_STATUS=launch_failed_restored"
  assert_marker "$SCENARIO_HOME/Applications/RustTube Dev.app" current-old
  assert_meta "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$CURRENT_COMMIT"
  assert_marker "$SCENARIO_HOME/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" candidate-new
}

test_notice_bundle_tamper_and_missing_rejected() {
  scen="$TEST_ROOT/notice-tamper"
  setup_scenario "$scen"
  notice_dir="$scen/candidate-build/RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES"
  printf 'tampered\n' > "$notice_dir/COMPONENTS.tsv"
  rebuild_candidate_archive "$scen"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 1
  assert_err_contains "$scen" "third-party notice does not match manifest"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "current-old"
  assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"

  scen2="$TEST_ROOT/notice-missing"
  setup_scenario "$scen2"
  notice_dir2="$scen2/candidate-build/RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES"
  rm "$notice_dir2/THIRD-PARTY-NOTICES.txt"
  rebuild_candidate_archive "$scen2"
  run_remote "$scen2" deploy 1 1
  assert_rc "$scen2" 1
  assert_err_contains "$scen2" "missing or linked third-party notice file"
  assert_marker "$scen2/home/Applications/RustTube Dev.app" "current-old"
  assert_out_contains "$scen2" "DEPLOY_STATUS=deploy_failed"
}

test_legacy_existing_without_notice_bundle_accepted_on_deploy() {
  scen="$TEST_ROOT/legacy-existing-deploy"
  setup_scenario "$scen"
  remove_notice_bundle "$scen/home/Applications/RustTube Dev.app"
  run_remote "$scen" deploy 1 1
  assert_successful_deploy "$scen"
  [ ! -e "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES" ] || exit 1
}

test_candidate_without_notice_bundle_rejected() {
  scen="$TEST_ROOT/candidate-notice-missing-dir"
  setup_scenario "$scen"
  remove_notice_bundle "$scen/candidate-build/RustTube.app"
  rebuild_candidate_archive "$scen"
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 1
  assert_err_contains "$scen" "VERIFY_ERROR[candidate]: missing or linked third-party notice directory"
  assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "current-old"
  assert_no_signals "$scen"
  assert_state_unchanged "$scen" "$scen/snapshot"
}

test_rollback_to_legacy_previous_without_notice_bundle() {
  scen="$TEST_ROOT/rollback-legacy-previous"
  setup_scenario "$scen"
  remove_notice_bundle "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app"
  run_remote "$scen" rollback 1 1
  assert_rc "$scen" 0
  assert_out_contains "$scen" "DEPLOY_STATUS=rolled_back"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "previous-old"
  assert_marker "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" "current-old"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$PREVIOUS_COMMIT"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/previous.meta" COMMIT "$CURRENT_COMMIT"
  [ ! -e "$scen/home/Applications/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES" ] || exit 1
}

test_legacy_existing_launch_failure_rolls_back_to_legacy_previous() {
  scen="$TEST_ROOT/legacy-launch-failure"
  setup_scenario "$scen"
  remove_notice_bundle "$scen/home/Applications/RustTube Dev.app"
  run_remote "$scen" deploy 1 1 TEST_EXPECT_CURRENT="$CURRENT_COMMIT" TEST_LAUNCH=1 TEST_OPEN=permanent
  assert_rc "$scen" 1
  assert_out_contains "$scen" "DEPLOY_STATUS=launch_failed_restored"
  assert_marker "$scen/home/Applications/RustTube Dev.app" "current-old"
  assert_meta "$scen/home/Library/Application Support/RustTube Deploy/current.meta" COMMIT "$CURRENT_COMMIT"
  assert_marker "$scen/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app" "candidate-new"
  [ ! -e "$scen/home/Applications/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES" ] || exit 1
}

test_legacy_tolerance_still_rejects_invalid_notice_bundles() {
  scen="$TEST_ROOT/existing-notice-tamper"
  setup_scenario "$scen"
  notice_dir="$scen/home/Applications/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES"
  printf 'tampered\n' > "$notice_dir/COMPONENTS.tsv"
  snapshot_state "$scen" "$scen/snapshot"
  run_remote "$scen" deploy 1 1
  assert_rc "$scen" 1
  assert_err_contains "$scen" "existing development app failed verification"
  assert_err_contains "$scen" "third-party notice does not match manifest"
  assert_out_contains "$scen" "DEPLOY_STATUS=deploy_failed"
  assert_state_unchanged "$scen" "$scen/snapshot"

  scen2="$TEST_ROOT/existing-notice-file-not-dir"
  setup_scenario "$scen2"
  notice_dir2="$scen2/home/Applications/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES"
  rm -rf "$notice_dir2"
  printf 'not a directory\n' > "$notice_dir2"
  snapshot_state "$scen2" "$scen2/snapshot"
  run_remote "$scen2" deploy 1 1
  assert_rc "$scen2" 1
  assert_err_contains "$scen2" "VERIFY_ERROR[existing]: missing or linked third-party notice directory"
  assert_out_contains "$scen2" "DEPLOY_STATUS=deploy_failed"
  assert_state_unchanged "$scen2" "$scen2/snapshot"

  scen3="$TEST_ROOT/previous-notice-tamper"
  setup_scenario "$scen3"
  previous_notice="$scen3/home/Library/Application Support/RustTube Deploy/previous/RustTube Dev.app/Contents/Resources/THIRD-PARTY-NOTICES"
  printf 'tampered\n' > "$previous_notice/COMPONENTS.tsv"
  snapshot_state "$scen3" "$scen3/snapshot"
  run_remote "$scen3" rollback 1 1
  assert_rc "$scen3" 1
  assert_err_contains "$scen3" "retained previous deployment failed verification"
  assert_err_contains "$scen3" "third-party notice does not match manifest"
  assert_out_contains "$scen3" "DEPLOY_STATUS=rollback_failed"
  assert_state_unchanged "$scen3" "$scen3/snapshot"
}

run_test "no Dev app running" test_no_dev_app
run_test "graceful exit sends only SIGTERM" test_graceful_exit_no_sigkill
run_test "TERM-resistant Dev exits via SIGKILL after bounded wait" test_forced_termination_after_graceful_timeout
run_test "lookalike/normal/IINA/unrelated processes receive no signals" test_lookalike_and_unrelated_processes_untouched
run_test "padded ps output finds and signals target" test_padded_ps_output_finds_and_signals_target
run_test "whitespace-variant comm is an inspection error" test_whitespace_variant_comm_is_inspection_error
run_test "scan failures fail safely" test_scan_failures_fail_safe
run_test "PID reuse/identity change is not signaled" test_pid_reuse_identity_change_not_signaled
run_test "vanished process is handled cleanly" test_vanished_process_handled_cleanly
run_test "relaunch before replacement defers without changes" test_relaunch_before_replacement_defers
run_test "relaunch during shutdown survivor defers without changes" test_relaunch_during_shutdown_survivor_defers
run_test "force kill failure and survivor do not replace bundle" test_force_kill_failure_and_survivor_do_not_replace
run_test "invalid timeouts fail before any signal or change" test_invalid_timeouts_validated_before_signaling
run_test "rollback uses shutdown path and preserves bundles on failure" test_rollback_forced_shutdown_and_failure_unchanged
run_test "deploy interruptions and metadata failure are recoverable" test_interrupted_deploy
run_test "rollback recovery is repeatable and deferral preserves state" test_interrupted_rollback
run_test "legacy missing current preserves ambiguous evidence" test_legacy_missing_current
run_test "cross-device, unsafe layout and concurrent requests are refused" test_cross_device_and_lock
run_test "launch retries transient errors and preserves committed bundles on failure" test_launch_outcomes
run_test "owner update rechecks revision and restores previous app on launch failure" test_owner_update
run_test "tampered or missing notice bundle rejects candidate deployment" test_notice_bundle_tamper_and_missing_rejected
run_test "legacy existing bundle without notices accepted for deploy" test_legacy_existing_without_notice_bundle_accepted_on_deploy
run_test "candidate bundle without notice directory is rejected" test_candidate_without_notice_bundle_rejected
run_test "rollback to legacy previous bundle without notices succeeds" test_rollback_to_legacy_previous_without_notice_bundle
run_test "legacy launch failure restores legacy previous bundle" test_legacy_existing_launch_failure_rolls_back_to_legacy_previous
run_test "legacy tolerance still fully validates present notice bundles" test_legacy_tolerance_still_rejects_invalid_notice_bundles

echo "Tests run: $TESTS_RUN, failed: $TESTS_FAILED"
if [ "$TESTS_FAILED" -ne 0 ]; then
  exit 1
fi
exit 0
