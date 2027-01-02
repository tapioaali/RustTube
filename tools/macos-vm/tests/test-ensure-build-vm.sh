#!/bin/bash
# Controlled-fixture tests for tools/macos-vm/ensure-build-vm.sh.
# Runs locally without Docker Desktop, WSL2 or SSH; all commands are mocked.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
SCRIPT="$SCRIPT_DIR/../ensure-build-vm.sh"
TEST_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/rusttube-ensure-build-vm-test.XXXXXX") || exit 1

TESTS_RUN=0
TESTS_FAILED=0
SCEN=""
RC=0

cleanup() {
  if [ "${TESTS_FAILED:-0}" -eq 0 ]; then
    rm -rf "$TEST_ROOT" 2>/dev/null || true
  else
    echo "Retained test root for inspection: $TEST_ROOT" >&2
  fi
}
trap cleanup EXIT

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

fail_assert() {
  echo "ASSERTION FAILED: $*" >&2
  exit 1
}

assert_rc() {
  expected="$1"
  [ "$RC" -eq "$expected" ] || fail_assert "expected exit $expected, got $RC; stderr: $(cat "$SCEN/err" 2>/dev/null)"
}

assert_contains() {
  file="$1"
  text="$2"
  grep -F -- "$text" "$file" >/dev/null 2>&1 || fail_assert "expected '$text' in $file"
}

assert_not_contains() {
  file="$1"
  text="$2"
  if [ -f "$file" ] && grep -F -- "$text" "$file" >/dev/null 2>&1; then
    fail_assert "did not expect '$text' in $file"
  fi
}

assert_line_count() {
  file="$1"
  pattern="$2"
  expected="$3"
  actual=$(grep -c "$pattern" "$file" 2>/dev/null || true)
  [ "$actual" -eq "$expected" ] || fail_assert "expected $expected matching '$pattern' in $file, got $actual"
}

assert_file_equals() {
  file="$1"
  expected="$2"
  actual=$(cat "$file" 2>/dev/null || true)
  [ "$actual" = "$expected" ] || fail_assert "expected '$expected' in $file, got '$actual'"
}

write_mocks() {
  bin="$1"
  mkdir -p "$bin"

  cat > "$bin/docker" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?}"
printf '%s\n' "$*" >> "$state/docker.log"

if [ "${1:-}" = "info" ]; then
  count_file="$state/docker_info_count"
  count=0
  [ -f "$count_file" ] && count=$(cat "$count_file")
  count=$((count + 1))
  printf '%s\n' "$count" > "$count_file"
  if [ "${MOCK_ENGINE_NEVER:-0}" = "1" ]; then
    echo "Cannot connect to the Docker daemon" >&2
    exit 1
  fi
  if [ -n "${MOCK_ENGINE_READY_AFTER:-}" ] && [ "$count" -lt "$MOCK_ENGINE_READY_AFTER" ]; then
    echo "Cannot connect to the Docker daemon" >&2
    exit 1
  fi
  if [ "${2:-}" = "--format" ]; then
    echo "29.10.2"
  fi
  exit 0
fi

if [ "${1:-}" = "inspect" ]; then
  if [ "${2:-}" = "--format" ]; then
    fmt="${3:-}"
    case "$fmt" in
      '{{.State.Status}}') cat "$state/container_state" ;;
      *DIAG_CONTAINER*) printf 'DIAG_CONTAINER state=%s started=2027-01-01T08:41:38Z restarts=0\n' "$(cat "$state/container_state")" ;;
      *) echo "" ;;
    esac
    exit 0
  fi
  if [ "${MOCK_CONTAINER_MISSING:-0}" = "1" ]; then
    echo "Error response from daemon: No such container: ${2:-macos}" >&2
    exit 1
  fi
  exit 0
fi

if [ "${1:-}" = "start" ]; then
  if [ "${MOCK_START_OTHER_FAILURE:-0}" = "1" ]; then
    echo 'Error response from daemon: driver failed programming external connectivity: Bind for 127.0.0.1:8006 failed: port is already allocated' >&2
    exit 1
  fi
  if [ -n "${MOCK_START_FAILURES:-}" ]; then
    count_file="$state/start_failures"
    count=0
    [ -f "$count_file" ] && count=$(cat "$count_file")
    if [ "$count" -lt "$MOCK_START_FAILURES" ]; then
      count=$((count + 1))
      printf '%s\n' "$count" > "$count_file"
      echo 'Error response from daemon: error gathering device information while adding custom device "/dev/kvm": no such file or directory' >&2
      exit 1
    fi
  fi
  echo "running" > "$state/container_state"
  echo "macos"
  exit 0
fi

if [ "${1:-}" = "exec" ]; then
  case "$*" in
    *"/dev/kvm"*)
      if [ "${MOCK_KVM_IN_CONTAINER:-1}" = "1" ]; then
        exit 0
      fi
      echo "missing" >&2
      exit 1 ;;
    *"python3"*)
      echo "SSH-2.0-OpenSSH_8.1"
      exit 0 ;;
  esac
  exit 0
fi

if [ "${1:-}" = "logs" ]; then
  echo "mock container log: /dev/kvm startup diagnostic"
  exit 0
fi

exit 0
EOF

  cat > "$bin/ssh" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?}"
printf '%s\n' "$*" >> "$state/ssh.log"
count_file="$state/ssh_count"
count=0
[ -f "$count_file" ] && count=$(cat "$count_file")
count=$((count + 1))
printf '%s\n' "$count" > "$count_file"
if [ "${MOCK_SSH_AUTH_FAILURE:-0}" = "1" ]; then
  echo "Permission denied (publickey)." >&2
  exit 255
fi
if [ "${MOCK_SSH_NEVER_READY:-0}" = "1" ]; then
  echo "Connection closed by UNKNOWN port 65535" >&2
  exit 255
fi
if [ -n "${MOCK_SSH_NOT_READY_FOR:-}" ] && [ "$count" -le "$MOCK_SSH_NOT_READY_FOR" ]; then
  echo "Connection closed by UNKNOWN port 65535" >&2
  exit 255
fi
if [ "${MOCK_SSH_TOOLCHAIN_MISSING:-0}" = "1" ]; then
  echo "cargo: command not found" >&2
  exit 127
fi
cat <<'OUT'
REMOTE_ARCH=x86_64
REMOTE_MACOS=15.8.5
REMOTE_SDK=15.2
REMOTE_RUSTC=rustc 1.101.0
REMOTE_CARGO=cargo 1.101.0
OUT
exit 0
EOF

  cat > "$bin/sleep" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?}"
printf '%s\n' "$*" >> "$state/sleep.log"
exit 0
EOF

  cat > "$bin/cmd.exe" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?}"
printf '%s\n' "$*" >> "$state/cmd.log"
exit 0
EOF

  cat > "$bin/wsl.exe" <<'EOF'
#!/bin/bash
state="${MOCK_STATE_DIR:?}"
printf '%s\n' "$*" >> "$state/wsl.log"
if [ "${1:-}" = "-l" ]; then
  printf '  NAME  STATE  VERSION\n* docker-desktop Running 2\n'
  exit 0
fi
if [ "${1:-}" = "-d" ]; then
  case "${6:-}" in
    *kvm_proc_misc*)
      if [ "${MOCK_HOST_KVM_PRESENT:-1}" = "0" ]; then
        printf 'kvm=missing\nkvm_proc_misc=0\nkvm_modules=0\nhost_svm_vmx_cpus=16\n'
      else
        printf 'kvm=mock-present\nkvm_proc_misc=1\nkvm_modules=2\nhost_svm_vmx_cpus=16\n'
      fi
      exit 0 ;;
  esac
  count_file="$state/host_kvm_count"
  count=0
  [ -f "$count_file" ] && count=$(cat "$count_file")
  count=$((count + 1))
  printf '%s\n' "$count" > "$count_file"
  if [ "${MOCK_HOST_KVM_PRESENT:-1}" = "0" ]; then
    echo "kvm=missing"
    exit 1
  fi
  if [ -n "${MOCK_HOST_KVM_PRESENT_AFTER:-}" ] && [ "$count" -lt "$MOCK_HOST_KVM_PRESENT_AFTER" ]; then
    echo "kvm=missing"
    exit 1
  fi
  echo "kvm=mock-present"
  exit 0
fi
exit 0
EOF

  chmod +x "$bin/docker" "$bin/ssh" "$bin/sleep" "$bin/cmd.exe" "$bin/wsl.exe"
}

new_scenario() {
  name="$1"
  SCEN="$TEST_ROOT/$name"
  mkdir -p "$SCEN/bin" "$SCEN/state"
  echo "exited" > "$SCEN/state/container_state"
  write_mocks "$SCEN/bin"
}

set_container_state() {
  printf '%s\n' "$1" > "$SCEN/state/container_state"
}

run_script() {
  set +e
  PATH="$SCEN/bin:$PATH" MOCK_STATE_DIR="$SCEN/state" \
    sh "$SCRIPT" --poll-interval 1 --engine-timeout 2 --ssh-timeout 2 \
      --start-attempts 3 --retry-delay 2 "$@" > "$SCEN/out" 2> "$SCEN/err"
  RC=$?
  set -e
}

assert_no_wsl_restart() {
  if [ -f "$SCEN/state/wsl.log" ]; then
    if grep -E -- '(--shutdown|--terminate|wslconfig)' "$SCEN/state/wsl.log" >/dev/null 2>&1; then
      fail_assert "WSL restart/terminate command was invoked"
    fi
  fi
}

test_already_ready() {
  new_scenario already-ready
  set_container_state running
  run_script
  assert_rc 0
  assert_contains "$SCEN/out" "DOCKER_ENGINE=ready"
  assert_contains "$SCEN/out" "HOST_KVM=present"
  assert_contains "$SCEN/out" "CONTAINER_STATE=running"
  assert_contains "$SCEN/out" "CONTAINER_KVM=present"
  assert_contains "$SCEN/out" "SSH=ready"
  assert_contains "$SCEN/out" "REMOTE_ARCH=x86_64"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=ready"
  assert_not_contains "$SCEN/state/docker.log" "start macos"
  assert_line_count "$SCEN/state/ssh.log" . 1
  assert_no_wsl_restart
}

test_engine_delayed_starts_desktop_once() {
  new_scenario engine-delayed
  set_container_state running
  export MOCK_ENGINE_READY_AFTER=3
  run_script --engine-timeout 5
  unset MOCK_ENGINE_READY_AFTER
  assert_rc 0
  assert_contains "$SCEN/out" "DOCKER_DESKTOP_START=requested"
  assert_contains "$SCEN/out" "DOCKER_ENGINE=ready"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=ready"
  assert_line_count "$SCEN/state/cmd.log" . 1
  [ "$(cat "$SCEN/state/docker_info_count")" -ge 3 ] || fail_assert "expected Docker engine retry polling"
  assert_no_wsl_restart
}

test_transient_kvm_start_errors_retry_then_succeed() {
  new_scenario transient-kvm
  export MOCK_START_FAILURES=2
  run_script
  unset MOCK_START_FAILURES
  assert_rc 0
  assert_contains "$SCEN/err" "CONTAINER_START_ATTEMPT=1 result=failed"
  assert_contains "$SCEN/out" "CONTAINER_START_RETRY=1 delay=2s reason=potential-transient-kvm"
  assert_contains "$SCEN/out" "CONTAINER_START_ATTEMPT=3 result=started"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=ready"
  assert_line_count "$SCEN/state/docker.log" '^start macos$' 3
  assert_line_count "$SCEN/state/sleep.log" '^2$' 2
  assert_no_wsl_restart
}

test_persistent_kvm_error_bounded_and_diagnosed() {
  new_scenario persistent-kvm
  export MOCK_START_FAILURES=99
  run_script
  unset MOCK_START_FAILURES
  assert_rc 1
  assert_contains "$SCEN/err" "did not start after 3 attempts"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=container-start-failed"
  assert_contains "$SCEN/out" "DIAG_CONTAINER_LOG_BEGIN"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: kvm=mock-present"
  assert_line_count "$SCEN/state/docker.log" '^start macos$' 3
  assert_no_wsl_restart
}

test_missing_host_kvm_fails_fast_without_container_start() {
  new_scenario missing-host-kvm
  export MOCK_HOST_KVM_PRESENT=0
  run_script --kvm-timeout 2
  unset MOCK_HOST_KVM_PRESENT
  assert_rc 1
  assert_contains "$SCEN/err" "Do not retry container start while the host device is unavailable"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=host-kvm-unavailable"
  assert_contains "$SCEN/out" "DIAG_WSL_EXECUTABLE=present"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: kvm=missing"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: kvm_proc_misc=0"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: kvm_modules=0"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: host_svm_vmx_cpus=16"
  assert_file_equals "$SCEN/state/host_kvm_count" 2
  assert_line_count "$SCEN/state/sleep.log" '^1$' 1
  assert_not_contains "$SCEN/state/docker.log" "start macos"
  assert_no_wsl_restart
}

test_host_kvm_appearing_on_later_poll_is_ready() {
  new_scenario delayed-host-kvm
  export MOCK_HOST_KVM_PRESENT_AFTER=2
  run_script --kvm-timeout 5
  unset MOCK_HOST_KVM_PRESENT_AFTER
  assert_rc 0
  assert_contains "$SCEN/out" "HOST_KVM=present"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=ready"
  assert_file_equals "$SCEN/state/host_kvm_count" 2
  assert_line_count "$SCEN/state/sleep.log" '^1$' 1
  assert_line_count "$SCEN/state/docker.log" '^start macos$' 1
  assert_no_wsl_restart
}

test_missing_wsl_executable_fails_fast_without_container_start() {
  new_scenario missing-wsl
  rm -f "$SCEN/bin/wsl.exe"
  set +e
  PATH="$SCEN/bin:/usr/bin:/bin" MOCK_STATE_DIR="$SCEN/state" \
    sh "$SCRIPT" --poll-interval 1 --engine-timeout 2 --kvm-timeout 10 \
      --ssh-timeout 2 --start-attempts 3 --retry-delay 2 \
      > "$SCEN/out" 2> "$SCEN/err"
  RC=$?
  set -e
  assert_rc 1
  assert_contains "$SCEN/err" "WSL executable not found"
  assert_not_contains "$SCEN/err" "/dev/kvm is missing in the docker-desktop"
  assert_not_contains "$SCEN/err" "modprobe"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=wsl-executable-missing"
  assert_contains "$SCEN/out" "DIAG_WSL_EXECUTABLE=missing"
  assert_not_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP:"
  if [ -s "$SCEN/state/sleep.log" ]; then
    fail_assert "missing wsl executable should fail fast without polling/sleep"
  fi
  assert_not_contains "$SCEN/state/docker.log" "start macos"
}

test_non_transient_start_error_not_retried() {
  new_scenario non-transient-start
  export MOCK_START_OTHER_FAILURE=1
  run_script
  unset MOCK_START_OTHER_FAILURE
  assert_rc 1
  assert_contains "$SCEN/err" "non-transient error; not retrying"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=container-start-non-transient"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_line_count "$SCEN/state/docker.log" '^start macos$' 1
  assert_no_wsl_restart
}

test_missing_container_not_recreated() {
  new_scenario missing-container
  export MOCK_CONTAINER_MISSING=1
  run_script
  unset MOCK_CONTAINER_MISSING
  assert_rc 1
  assert_contains "$SCEN/err" "refusing to create or delete"
  assert_contains "$SCEN/out" "DIAG_CONTAINER=missing"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=missing-container"
  assert_not_contains "$SCEN/state/docker.log" "start macos"
  assert_not_contains "$SCEN/state/docker.log" "rm "
  assert_not_contains "$SCEN/state/docker.log" "create"
  assert_no_wsl_restart
}

test_ssh_delayed_then_ready() {
  new_scenario ssh-delayed
  set_container_state running
  export MOCK_SSH_NOT_READY_FOR=2
  run_script --ssh-timeout 3
  unset MOCK_SSH_NOT_READY_FOR
  assert_rc 0
  assert_contains "$SCEN/out" "SSH_HOST=rusttube-vm"
  assert_contains "$SCEN/out" "SSH=ready"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=ready"
  assert_line_count "$SCEN/state/ssh.log" . 3
}

test_ssh_readiness_failure_not_ready() {
  new_scenario ssh-not-ready
  set_container_state running
  export MOCK_SSH_TOOLCHAIN_MISSING=1
  run_script
  unset MOCK_SSH_TOOLCHAIN_MISSING
  assert_rc 1
  assert_contains "$SCEN/err" "LAST_SSH_OUTPUT=cargo: command not found"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=ssh-readiness-failed"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_line_count "$SCEN/state/ssh.log" . 2
}

test_ssh_auth_failure_fails_fast() {
  new_scenario ssh-auth
  set_container_state running
  export MOCK_SSH_AUTH_FAILURE=1
  run_script
  unset MOCK_SSH_AUTH_FAILURE
  assert_rc 1
  assert_contains "$SCEN/err" "SSH configuration, authentication or host-key failure; not retrying"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=ssh-config"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_line_count "$SCEN/state/ssh.log" . 1
}

test_running_container_missing_kvm_fails_with_guidance() {
  new_scenario running-no-kvm
  set_container_state running
  export MOCK_KVM_IN_CONTAINER=0
  run_script
  unset MOCK_KVM_IN_CONTAINER
  assert_rc 1
  assert_contains "$SCEN/err" "request owner approval before replacing the container"
  assert_contains "$SCEN/out" "DIAG_DOCKER_DESKTOP: kvm=mock-present"
  assert_contains "$SCEN/out" "DIAGNOSTICS_BEGIN phase=container-kvm-missing"
  assert_contains "$SCEN/out" "BUILD_VM_STATUS=not-ready"
  assert_not_contains "$SCEN/state/docker.log" "start macos"
  assert_no_wsl_restart
}

test_invalid_timeout_rejected() {
  new_scenario invalid-timeout
  run_script --retry-delay nope
  assert_rc 1
  assert_contains "$SCEN/err" "RETRY_DELAY must be an unsigned integer"
}

test_invalid_kvm_timeout_rejected() {
  new_scenario invalid-kvm-timeout
  run_script --kvm-timeout nope
  assert_rc 1
  assert_contains "$SCEN/err" "KVM_TIMEOUT must be an unsigned integer"
  run_script --kvm-timeout 0
  assert_rc 1
  assert_contains "$SCEN/err" "KVM_TIMEOUT must be >= 1"
  export RUSTTUBE_KVM_READY_TIMEOUT=nope
  run_script
  unset RUSTTUBE_KVM_READY_TIMEOUT
  assert_rc 1
  assert_contains "$SCEN/err" "KVM_TIMEOUT must be an unsigned integer"
  export RUSTTUBE_KVM_READY_TIMEOUT=0
  run_script
  unset RUSTTUBE_KVM_READY_TIMEOUT
  assert_rc 1
  assert_contains "$SCEN/err" "KVM_TIMEOUT must be >= 1"
  if [ -s "$SCEN/state/sleep.log" ]; then
    fail_assert "invalid KVM timeout should fail before polling/sleep"
  fi
  assert_not_contains "$SCEN/state/docker.log" "start macos"
}

run_test "already ready reports readiness without starting anything" test_already_ready
run_test "delayed Docker engine starts desktop once and polls" test_engine_delayed_starts_desktop_once
run_test "transient KVM start errors retry then succeed" test_transient_kvm_start_errors_retry_then_succeed
run_test "persistent KVM start error is bounded and diagnosed" test_persistent_kvm_error_bounded_and_diagnosed
run_test "missing host /dev/kvm fails before container start" test_missing_host_kvm_fails_fast_without_container_start
run_test "host /dev/kvm appearing on a later poll is accepted" test_host_kvm_appearing_on_later_poll_is_ready
run_test "missing WSL executable fails fast without container start" test_missing_wsl_executable_fails_fast_without_container_start
run_test "non-transient container start error is not retried" test_non_transient_start_error_not_retried
run_test "missing container is not recreated" test_missing_container_not_recreated
run_test "SSH readiness polls until ready" test_ssh_delayed_then_ready
run_test "SSH/build readiness failure reports not-ready with diagnostics" test_ssh_readiness_failure_not_ready
run_test "SSH auth/host-key failure fails fast" test_ssh_auth_failure_fails_fast
run_test "running container without /dev/kvm fails with guidance" test_running_container_missing_kvm_fails_with_guidance
run_test "invalid numeric option is rejected" test_invalid_timeout_rejected
run_test "invalid KVM timeout option and environment are rejected" test_invalid_kvm_timeout_rejected

echo "Tests run: $TESTS_RUN, failed: $TESTS_FAILED"
if [ "$TESTS_FAILED" -ne 0 ]; then
  exit 1
fi
