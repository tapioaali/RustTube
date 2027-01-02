#!/bin/sh
# Wait for Docker Desktop and the existing macOS build VM, retrying transient
# startup races, then verify SSH connectivity and build VM readiness.
#
# Run on the coordinator host in a POSIX shell such as Git Bash or WSL.
# This helper is non-destructive: it never recreates/removes the container or
# volume, never restarts WSL2, and never changes Docker/BIOS/Hyper-V settings.
#
# Readiness output ends with BUILD_VM_STATUS=ready (exit 0) or
# BUILD_VM_STATUS=not-ready (exit 1) plus bounded, read-only diagnostics.
#
# Environment overrides (flags override these):
#   RUSTTUBE_BUILD_VM_HOST               default rusttube-vm
#   RUSTTUBE_BUILD_CONTAINER             default macos
#   RUSTTUBE_DOCKER_ENGINE_TIMEOUT       seconds, default 180
#   RUSTTUBE_KVM_READY_TIMEOUT           seconds, default 30
#   RUSTTUBE_CONTAINER_START_ATTEMPTS    default 6
#   RUSTTUBE_CONTAINER_RETRY_DELAY       seconds, default 10
#   RUSTTUBE_SSH_READY_TIMEOUT           seconds, default 180
#   RUSTTUBE_POLL_INTERVAL               seconds, default 5
#   RUSTTUBE_NO_START_DOCKER_DESKTOP     1 to skip launching Docker Desktop
#   RUSTTUBE_DOCKER_DESKTOP_EXE          Windows Docker Desktop executable
#   RUST_TOOLCHAIN                       default 1.101.0

set -eu
# Keep POSIX paths (for example docker exec's /storage/stdio_proxy.py in the
# SSH ProxyCommand) intact when invoked from Git Bash/MSYS.
MSYS_NO_PATHCONV=1
export MSYS_NO_PATHCONV

SSH_HOST="${RUSTTUBE_BUILD_VM_HOST:-rusttube-vm}"
CONTAINER_NAME="${RUSTTUBE_BUILD_CONTAINER:-macos}"
ENGINE_TIMEOUT="${RUSTTUBE_DOCKER_ENGINE_TIMEOUT:-180}"
KVM_TIMEOUT="${RUSTTUBE_KVM_READY_TIMEOUT:-30}"
START_ATTEMPTS="${RUSTTUBE_CONTAINER_START_ATTEMPTS:-6}"
RETRY_DELAY="${RUSTTUBE_CONTAINER_RETRY_DELAY:-10}"
SSH_TIMEOUT="${RUSTTUBE_SSH_READY_TIMEOUT:-180}"
POLL_INTERVAL="${RUSTTUBE_POLL_INTERVAL:-5}"
START_DESKTOP="${RUSTTUBE_NO_START_DOCKER_DESKTOP:-0}"
case "$START_DESKTOP" in
  0|1) ;;
  *)
    echo "ERROR: RUSTTUBE_NO_START_DOCKER_DESKTOP must be 0 or 1" >&2
    exit 1
    ;;
esac
if [ "$START_DESKTOP" = "0" ]; then
  START_DESKTOP=1
else
  START_DESKTOP=0
fi
DOCKER_DESKTOP_EXE="${RUSTTUBE_DOCKER_DESKTOP_EXE:-C:\\Program Files\\Docker\\Docker\\Docker Desktop.exe}"
RUST_TOOLCHAIN="${RUST_TOOLCHAIN:-1.101.0}"

usage() {
  cat <<'EOF'
Usage: ensure-build-vm.sh [options]

Waits for Docker Desktop's engine, verifies /dev/kvm exists in the WSL2
docker-desktop distro before starting the existing macOS container, retries
container start only for transient errors after the device is present, then
verifies SSH connectivity and Intel macOS build readiness. Read-only diagnostics
are printed before any not-ready outcome.

Options:
  --host HOST              SSH host alias (default: rusttube-vm)
  --container NAME         Existing Docker container name (default: macos)
  --engine-timeout SEC     Docker engine wait budget (default: 180)
  --kvm-timeout SEC        Host /dev/kvm wait budget before container start (default: 30)
  --start-attempts N       Maximum container start attempts (default: 6)
  --retry-delay SEC        Delay between transient KVM start retries (default: 10)
  --ssh-timeout SEC        SSH/build-readiness wait budget (default: 180)
  --poll-interval SEC      Engine/SSH poll interval (default: 5)
  --toolchain VERSION      Rust toolchain to verify (default: 1.101.0)
  --no-start-desktop       Do not attempt to launch Docker Desktop
  -h, --help               Show this help

This script never recreates/removes containers or volumes, restarts WSL2, or
changes Docker/BIOS/Hyper-V/WSL configuration.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --host)
      [ "$#" -ge 2 ] || { echo "ERROR: --host requires a value" >&2; exit 1; }
      SSH_HOST="$2"; shift 2 ;;
    --container)
      [ "$#" -ge 2 ] || { echo "ERROR: --container requires a value" >&2; exit 1; }
      CONTAINER_NAME="$2"; shift 2 ;;
    --engine-timeout)
      [ "$#" -ge 2 ] || { echo "ERROR: --engine-timeout requires a value" >&2; exit 1; }
      ENGINE_TIMEOUT="$2"; shift 2 ;;
    --kvm-timeout)
      [ "$#" -ge 2 ] || { echo "ERROR: --kvm-timeout requires a value" >&2; exit 1; }
      KVM_TIMEOUT="$2"; shift 2 ;;
    --start-attempts)
      [ "$#" -ge 2 ] || { echo "ERROR: --start-attempts requires a value" >&2; exit 1; }
      START_ATTEMPTS="$2"; shift 2 ;;
    --retry-delay)
      [ "$#" -ge 2 ] || { echo "ERROR: --retry-delay requires a value" >&2; exit 1; }
      RETRY_DELAY="$2"; shift 2 ;;
    --ssh-timeout)
      [ "$#" -ge 2 ] || { echo "ERROR: --ssh-timeout requires a value" >&2; exit 1; }
      SSH_TIMEOUT="$2"; shift 2 ;;
    --poll-interval)
      [ "$#" -ge 2 ] || { echo "ERROR: --poll-interval requires a value" >&2; exit 1; }
      POLL_INTERVAL="$2"; shift 2 ;;
    --toolchain)
      [ "$#" -ge 2 ] || { echo "ERROR: --toolchain requires a value" >&2; exit 1; }
      RUST_TOOLCHAIN="$2"; shift 2 ;;
    --no-start-desktop)
      START_DESKTOP=0; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      echo "ERROR: unknown argument: $1" >&2
      usage >&2
      exit 1 ;;
  esac
done

require_uint() {
  name="$1"
  value="$2"
  minimum="$3"
  case "$value" in
    ''|*[!0-9]*)
      echo "ERROR: $name must be an unsigned integer (got '$value')" >&2
      exit 1 ;;
  esac
  if [ "$value" -lt "$minimum" ]; then
    echo "ERROR: $name must be >= $minimum (got '$value')" >&2
    exit 1
  fi
}

require_uint ENGINE_TIMEOUT "$ENGINE_TIMEOUT" 1
require_uint KVM_TIMEOUT "$KVM_TIMEOUT" 1
require_uint START_ATTEMPTS "$START_ATTEMPTS" 1
require_uint RETRY_DELAY "$RETRY_DELAY" 0
require_uint SSH_TIMEOUT "$SSH_TIMEOUT" 1
require_uint POLL_INTERVAL "$POLL_INTERVAL" 1
case "$RUST_TOOLCHAIN" in
  ''|*[!A-Za-z0-9._+-]*)
    echo "ERROR: --toolchain contains unsupported characters: '$RUST_TOOLCHAIN'" >&2
    exit 1 ;;
esac

ENGINE_ATTEMPTS=$(( (ENGINE_TIMEOUT + POLL_INTERVAL - 1) / POLL_INTERVAL ))
KVM_ATTEMPTS=$(( (KVM_TIMEOUT + POLL_INTERVAL - 1) / POLL_INTERVAL ))
SSH_ATTEMPTS=$(( (SSH_TIMEOUT + POLL_INTERVAL - 1) / POLL_INTERVAL ))

status_not_ready() {
  printf 'BUILD_VM_STATUS=not-ready\n'
  exit 1
}

find_wsl() {
  if command -v wsl.exe >/dev/null 2>&1; then
    printf 'wsl.exe\n'
  elif command -v wsl >/dev/null 2>&1; then
    printf 'wsl\n'
  fi
}

diagnostics() {
  phase="$1"
  printf 'DIAGNOSTICS_BEGIN phase=%s\n' "$phase"
  printf 'DIAGNOSTICS_TIME=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || echo unknown)"
  if command -v docker >/dev/null 2>&1; then
    if version=$(docker info --format '{{.ServerVersion}}' 2>/dev/null); then
      printf 'DIAG_DOCKER_ENGINE=ready version=%s\n' "$version"
      if docker inspect "$CONTAINER_NAME" >/dev/null 2>&1; then
        docker inspect --format 'DIAG_CONTAINER state={{.State.Status}} started={{.State.StartedAt}} restarts={{.RestartCount}}' "$CONTAINER_NAME" 2>/dev/null || true
        printf 'DIAG_CONTAINER_LOG_BEGIN\n'
        docker logs --tail 30 "$CONTAINER_NAME" 2>&1 | sed 's/^/DIAG_LOG: /' | tail -30 || true
        printf 'DIAG_CONTAINER_LOG_END\n'
        state=$(docker inspect --format '{{.State.Status}}' "$CONTAINER_NAME" 2>/dev/null || true)
        if [ "$state" = "running" ]; then
          printf 'DIAG_GUEST_PORT22='
          docker exec "$CONTAINER_NAME" python3 -c "import socket; s=socket.create_connection(('172.30.0.2',22),3); print(s.recv(64))" 2>&1 | head -1 || true
        fi
      else
        printf 'DIAG_CONTAINER=missing\n'
      fi
    else
      printf 'DIAG_DOCKER_ENGINE=unavailable\n'
    fi
  else
    printf 'DIAG_DOCKER_CLI=missing\n'
  fi

  wsl_bin=$(find_wsl)
  if [ -n "$wsl_bin" ]; then
    printf 'DIAG_WSL_EXECUTABLE=present path=%s\n' "$wsl_bin"
    printf 'DIAG_WSL_LIST_BEGIN\n'
    "$wsl_bin" -l -v 2>&1 | tr -d '\000' | sed 's/^/DIAG_WSL: /' || true
    printf 'DIAG_WSL_LIST_END\n'
    if docker info >/dev/null 2>&1; then
      "$wsl_bin" -d docker-desktop -e sh -c 'if [ -e /dev/kvm ]; then echo kvm=present; else echo kvm=missing; fi; printf "kvm_proc_misc="; grep -c " kvm$" /proc/misc 2>/dev/null || true; printf "kvm_modules="; grep -c "^kvm" /proc/modules 2>/dev/null || true; printf "host_svm_vmx_cpus="; grep -cE "(^| )(svm|vmx)( |$)" /proc/cpuinfo 2>/dev/null || true; dmesg 2>/dev/null | grep -iE "kvm|Nested features" | tail -8' 2>&1 | tr -d '\000' | sed 's/^/DIAG_DOCKER_DESKTOP: /' || true
    fi
  else
    printf 'DIAG_WSL_EXECUTABLE=missing\n'
  fi
  printf 'DIAGNOSTICS_END phase=%s\n' "$phase"
}

ensure_engine() {
  printf 'Waiting up to %ss for Docker engine...\n' "$ENGINE_TIMEOUT"
  attempt=1
  desktop_started=0
  while [ "$attempt" -le "$ENGINE_ATTEMPTS" ]; do
    if docker info >/dev/null 2>&1; then
      printf 'DOCKER_ENGINE=ready\n'
      return 0
    fi
    if [ "$desktop_started" -eq 0 ] && [ "$START_DESKTOP" -eq 1 ]; then
      desktop_started=1
      if command -v cmd.exe >/dev/null 2>&1; then
        if cmd.exe /c start "" "$DOCKER_DESKTOP_EXE" >/dev/null 2>&1; then
          printf 'DOCKER_DESKTOP_START=requested\n'
        else
          printf 'DOCKER_DESKTOP_START=failed\n' >&2
        fi
      else
        printf 'DOCKER_DESKTOP_START=skipped-no-cmd-exe\n' >&2
      fi
    fi
    if [ "$attempt" -lt "$ENGINE_ATTEMPTS" ]; then
      sleep "$POLL_INTERVAL"
    fi
    attempt=$((attempt + 1))
  done
  printf 'ERROR: Docker engine did not become ready within %ss; Docker Desktop or its WSL2 VM may still be initializing.\n' "$ENGINE_TIMEOUT" >&2
  diagnostics engine-unavailable
  status_not_ready
}

host_kvm_present() {
  "$1" -d docker-desktop -e sh -c 'test -e /dev/kvm' >/dev/null 2>&1
}

ensure_host_kvm() {
  wsl_bin=$(find_wsl)
  if [ -z "$wsl_bin" ]; then
    printf 'ERROR: WSL executable not found (wsl.exe or wsl not on PATH); cannot verify /dev/kvm in the docker-desktop WSL2 distro. This is not a KVM-module diagnosis; fix PATH or the WSL installation, and do not retry container start.\n' >&2
    diagnostics wsl-executable-missing
    status_not_ready
  fi
  printf 'Waiting up to %ss for /dev/kvm in docker-desktop...\n' "$KVM_TIMEOUT"
  attempt=1
  while [ "$attempt" -le "$KVM_ATTEMPTS" ]; do
    if host_kvm_present "$wsl_bin"; then
      printf 'HOST_KVM=present\n'
      return 0
    fi
    if [ "$attempt" -lt "$KVM_ATTEMPTS" ]; then
      sleep "$POLL_INTERVAL"
    fi
    attempt=$((attempt + 1))
  done
  printf 'ERROR: /dev/kvm is missing in the docker-desktop WSL2 distro after %ss. Do not retry container start while the host device is unavailable; diagnose the WSL KVM module as documented in DOCKER-BUILD.md (verify svm/vmx and nested features, then load the existing kvm_amd/kvm_intel module or configure loadKernelModules in .wslconfig).\n' "$KVM_TIMEOUT" >&2
  diagnostics host-kvm-unavailable
  status_not_ready
}

ensure_container() {
  if ! docker inspect "$CONTAINER_NAME" >/dev/null 2>&1; then
    printf 'ERROR: existing container %s not found; refusing to create or delete containers/volumes without owner approval.\n' "$CONTAINER_NAME" >&2
    diagnostics missing-container
    status_not_ready
  fi
  state=$(docker inspect --format '{{.State.Status}}' "$CONTAINER_NAME" 2>/dev/null || echo unknown)
  if [ "$state" = "running" ]; then
    printf 'CONTAINER_STATE=running\n'
  else
    printf 'CONTAINER_STATE=%s; starting existing container %s...\n' "$state" "$CONTAINER_NAME"
    attempt=1
    started=0
    while [ "$attempt" -le "$START_ATTEMPTS" ]; do
      if start_output=$(docker start "$CONTAINER_NAME" 2>&1); then
        printf 'CONTAINER_START_ATTEMPT=%s result=started\n' "$attempt"
        started=1
        break
      else
        rc=$?
      fi
      printf 'CONTAINER_START_ATTEMPT=%s result=failed rc=%s: %s\n' "$attempt" "$rc" "$start_output" >&2
      case "$start_output" in
        *"/dev/kvm"*|*KVM*|*kvm*)
          kind=potential-transient-kvm ;;
        *)
          kind=non-transient ;;
      esac
      if [ "$kind" != "potential-transient-kvm" ]; then
        printf 'ERROR: container start failed with a non-transient error; not retrying.\n' >&2
        diagnostics container-start-non-transient
        status_not_ready
      fi
      if [ "$attempt" -lt "$START_ATTEMPTS" ]; then
        printf 'CONTAINER_START_RETRY=%s delay=%ss reason=potential-transient-kvm\n' "$attempt" "$RETRY_DELAY"
        sleep "$RETRY_DELAY"
      fi
      attempt=$((attempt + 1))
    done
    if [ "$started" -ne 1 ]; then
      printf 'ERROR: container %s did not start after %s attempts; last error: %s\n' "$CONTAINER_NAME" "$START_ATTEMPTS" "$start_output" >&2
      diagnostics container-start-failed
      status_not_ready
    fi
  fi

  state=$(docker inspect --format '{{.State.Status}}' "$CONTAINER_NAME" 2>/dev/null || echo unknown)
  if [ "$state" != "running" ]; then
    printf 'ERROR: container %s is not running after start (state=%s).\n' "$CONTAINER_NAME" "$state" >&2
    diagnostics container-not-running
    status_not_ready
  fi
  if ! docker exec "$CONTAINER_NAME" sh -c 'test -e /dev/kvm' >/dev/null 2>&1; then
    printf 'ERROR: container %s is running but /dev/kvm is missing inside it; inspect HostConfig.Devices and request owner approval before replacing the container.\n' "$CONTAINER_NAME" >&2
    diagnostics container-kvm-missing
    status_not_ready
  fi
  printf 'CONTAINER=%s\nCONTAINER_KVM=present\n' "$CONTAINER_NAME"
}

ensure_ssh_ready() {
  printf 'Waiting up to %ss for SSH and Intel macOS build readiness at %s...\n' "$SSH_TIMEOUT" "$SSH_HOST"
  probe_command="RUST_TOOLCHAIN='$RUST_TOOLCHAIN' sh -s"
  attempt=1
  last_output=""
  last_rc=1
  while [ "$attempt" -le "$SSH_ATTEMPTS" ]; do
    if probe_output=$(ssh -o BatchMode=yes -o ConnectTimeout=5 "$SSH_HOST" "$probe_command" 2>&1 <<'PROBE_EOF'
set -e
arch=$(uname -m)
test "$arch" = x86_64
macos=$(sw_vers -productVersion)
test -n "$macos"
export PATH="$HOME/.cargo/bin:$PATH"
test -d "$HOME/rusttube"
command -v git >/dev/null 2>&1
command -v cargo >/dev/null 2>&1
sdk=$(xcrun --show-sdk-version)
rustc_out=$(rustc +"$RUST_TOOLCHAIN" -V)
cargo_out=$(cargo +"$RUST_TOOLCHAIN" -V)
printf 'REMOTE_ARCH=%s\n' "$arch"
printf 'REMOTE_MACOS=%s\n' "$macos"
printf 'REMOTE_SDK=%s\n' "$sdk"
printf 'REMOTE_RUSTC=%s\n' "$rustc_out"
printf 'REMOTE_CARGO=%s\n' "$cargo_out"
PROBE_EOF
    ); then
      printf 'SSH_HOST=%s\n' "$SSH_HOST"
      printf 'SSH=ready\n'
      printf '%s\n' "$probe_output"
      printf 'GUEST_CLONE=ready\n'
      printf 'BUILD_VM_STATUS=ready\n'
      return 0
    else
      last_rc=$?
    fi
    last_output="$probe_output"
    case "$probe_output" in
      *"Permission denied"*|*"Host key verification failed"*|*"Host key for"*|*"Could not resolve hostname"*)
        printf 'ERROR: SSH configuration, authentication or host-key failure; not retrying.\n' >&2
        printf 'LAST_SSH_OUTPUT=%s\n' "$last_output" >&2
        diagnostics ssh-config
        status_not_ready
        ;;
    esac
    if [ "$attempt" -lt "$SSH_ATTEMPTS" ]; then
      sleep "$POLL_INTERVAL"
    fi
    attempt=$((attempt + 1))
  done
  printf 'ERROR: SSH/build readiness failed within %ss (last exit %s).\n' "$SSH_TIMEOUT" "$last_rc" >&2
  printf 'LAST_SSH_OUTPUT=%s\n' "$last_output" >&2
  diagnostics ssh-readiness-failed
  status_not_ready
}

ensure_engine
ensure_host_kvm
ensure_container
ensure_ssh_ready
