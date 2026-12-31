#!/bin/sh
# Deploy or roll back a verified Intel RustTube build on the physical Big Sur Mac.
# Runs on the coordinator host in a POSIX shell such as Git Bash or WSL.
#
# Required for SSH (flags override environment variables):
#   --host USER@HOST / MAC_HOST
#   --key PRIVATE_KEY / MAC_KEY
#   --known-hosts PINNED_KNOWN_HOSTS / MAC_KNOWN_HOSTS
# Optional:
#   --launch test the GUI launch after deploying/rolling back (never routine)
#
# Deploy an existing artifact directory (archive + .sha256 + SOURCE_SHA):
#   deploy-bigsur.sh --host ... --key ... --known-hosts ... \
#     --commit <40-hex> /path/to/artifact-dir
# Deploy an archive form (archive + archive.sha256; optional sibling SOURCE_SHA):
#   deploy-bigsur.sh --host ... --key ... --known-hosts ... \
#     --commit <40-hex> /path/to/RustTube-macos-x86_64.tar.gz
# Manual rollback to the retained previous deployment:
#   deploy-bigsur.sh --rollback --host ... --key ... --known-hosts ...
# Read-only status:
#   deploy-bigsur.sh --status --host ... --key ... --known-hosts ...
#
# Exit codes and final status lines:
#   0  DEPLOY_STATUS=deployed | rolled_back
#   2  DEPLOY_STATUS=deferred-running (Dev app remained/relaunched after graceful+forced shutdown; no bundle/metadata changes)
#   3  DEPLOY_STATUS=skipped-unreachable (Mac asleep/offline/unreachable)
#   1  hard error (input/artifact/config/SSH auth/host-key/remote/launch failure)

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REMOTE_HELPER="$SCRIPT_DIR/deploy-bigsur-remote.sh"

MAC_HOST="${MAC_HOST:-}"
MAC_KEY="${MAC_KEY:-}"
MAC_KNOWN_HOSTS="${MAC_KNOWN_HOSTS:-}"
MAC_CONNECT_TIMEOUT="${MAC_CONNECT_TIMEOUT:-8}"

ACTION="deploy"
COMMIT=""
ARTIFACT=""
LAUNCH=0

ARCHIVE=""
SHA_FILE=""
LOCAL_SOURCE_SHA=""
ARCHIVE_NAME=""
ARCHIVE_SHA=""
TMP_DIR=""
STAGE_DIR=""
TMP_OUT=""
TMP_ERR=""

usage() {
  cat <<'EOF'
Usage:
  deploy-bigsur.sh --commit <40-hex-commit> [--launch] <artifact-dir | archive>
  deploy-bigsur.sh --rollback [--launch]
  deploy-bigsur.sh --status

Required SSH options (or MAC_HOST / MAC_KEY / MAC_KNOWN_HOSTS env):
  --host USER@HOST
  --key PATH_TO_PRIVATE_KEY
  --known-hosts PATH_TO_PINNED_KNOWN_HOSTS

Artifact directory must contain RustTube-macos-x86_64.tar.gz, its .sha256 and
SOURCE_SHA. Archive form accepts the .tar.gz plus sibling .sha256 (and optional
sibling SOURCE_SHA); --commit is always required for deployment.
EOF
}

emit_status() {
  printf 'DEPLOY_STATUS=%s\n' "$1"
}

fail_input() {
  printf 'ERROR: %s\n' "$*" >&2
  emit_status error-input
  exit 1
}

fail_config() {
  printf 'ERROR: %s\n' "$*" >&2
  emit_status error-config
  exit 1
}

cleanup_local() {
  if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
    rm -rf "$TMP_DIR" 2>/dev/null || true
  fi
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --commit)
        [ "$#" -ge 2 ] || fail_input "--commit requires a value"
        COMMIT="$2"
        shift 2
        ;;
      --commit=*)
        COMMIT="${1#--commit=}"
        shift
        ;;
      --artifact)
        [ "$#" -ge 2 ] || fail_input "--artifact requires a value"
        [ -z "$ARTIFACT" ] || fail_input "multiple artifact paths supplied"
        ARTIFACT="$2"
        shift 2
        ;;
      --artifact=*)
        [ -z "$ARTIFACT" ] || fail_input "multiple artifact paths supplied"
        ARTIFACT="${1#--artifact=}"
        shift
        ;;
      --host)
        [ "$#" -ge 2 ] || fail_input "--host requires a value"
        MAC_HOST="$2"
        shift 2
        ;;
      --host=*)
        MAC_HOST="${1#--host=}"
        shift
        ;;
      --key)
        [ "$#" -ge 2 ] || fail_input "--key requires a value"
        MAC_KEY="$2"
        shift 2
        ;;
      --key=*)
        MAC_KEY="${1#--key=}"
        shift
        ;;
      --known-hosts)
        [ "$#" -ge 2 ] || fail_input "--known-hosts requires a value"
        MAC_KNOWN_HOSTS="$2"
        shift 2
        ;;
      --known-hosts=*)
        MAC_KNOWN_HOSTS="${1#--known-hosts=}"
        shift
        ;;
      --launch)
        LAUNCH=1
        shift
        ;;
      --rollback)
        ACTION="rollback"
        shift
        ;;
      --status)
        ACTION="status"
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      --)
        shift
        while [ "$#" -gt 0 ]; do
          [ -z "$ARTIFACT" ] || fail_input "multiple artifact paths supplied"
          ARTIFACT="$1"
          shift
        done
        ;;
      -*)
        fail_input "unknown option: $1"
        ;;
      *)
        [ -z "$ARTIFACT" ] || fail_input "multiple artifact paths supplied"
        ARTIFACT="$1"
        shift
        ;;
    esac
  done
}

validate_commit() {
  if [ -z "$COMMIT" ]; then
    fail_input "--commit with the exact 40-hex source commit is required"
  fi
  COMMIT=$(printf '%s' "$COMMIT" | tr 'A-F' 'a-f')
  case "$COMMIT" in
    ''|*[!0-9a-f]*) fail_input "invalid commit '$COMMIT': expected 40 hex characters" ;;
  esac
  if [ "${#COMMIT}" -ne 40 ]; then
    fail_input "invalid commit '$COMMIT': expected 40 hex characters"
  fi
}

lookup_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{ print tolower($1) }'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{ print tolower($1) }'
  else
    openssl dgst -sha256 "$1" | awk '{ print tolower($NF) }'
  fi
}

validate_archive_members_local() {
  listing="$TMP_DIR/archive-list.txt"
  verbose="$TMP_DIR/archive-verbose.txt"
  if ! command -v tar >/dev/null 2>&1; then
    fail_input "tar is required to validate the archive"
  fi
  if ! tar -tzf "$ARCHIVE" > "$listing" 2>"$TMP_ERR"; then
    printf 'ERROR: could not list archive members: %s\n' "$(cat "$TMP_ERR" 2>/dev/null || true)" >&2
    emit_status error-input
    exit 1
  fi
  if [ ! -s "$listing" ]; then
    fail_input "archive is empty"
  fi
  while IFS= read -r entry || [ -n "$entry" ]; do
    case "$entry" in
      RustTube.app|RustTube.app/) ;;
      RustTube.app/*)
        case "/$entry/" in
          */../*|*/./*) fail_input "unsafe archive member path: $entry" ;;
        esac
        case "$entry" in
          *//*|*\\*) fail_input "unsafe archive member path: $entry" ;;
        esac
        ;;
      *)
        fail_input "archive member outside RustTube.app/: $entry"
        ;;
    esac
  done < "$listing"
  if ! tar -tvzf "$ARCHIVE" > "$verbose" 2>"$TMP_ERR"; then
    printf 'ERROR: could not inspect archive member types: %s\n' "$(cat "$TMP_ERR" 2>/dev/null || true)" >&2
    emit_status error-input
    exit 1
  fi
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      [-d]*) ;;
      *) fail_input "archive contains a non-regular/non-directory member: $line" ;;
    esac
  done < "$verbose"
}

validate_local_artifact() {
  if [ -z "$ARTIFACT" ]; then
    fail_input "artifact directory or archive path is required"
  fi
  REQUESTED_SOURCE_SHA=""
  if [ -d "$ARTIFACT" ]; then
    ARCHIVE="$ARTIFACT/RustTube-macos-x86_64.tar.gz"
    SHA_FILE="$ARCHIVE.sha256"
    LOCAL_SOURCE_SHA="$ARTIFACT/SOURCE_SHA"
    [ -f "$ARCHIVE" ] || fail_input "artifact directory is missing RustTube-macos-x86_64.tar.gz: $ARTIFACT"
    [ -f "$SHA_FILE" ] || fail_input "artifact directory is missing RustTube-macos-x86_64.tar.gz.sha256: $ARTIFACT"
    [ -f "$LOCAL_SOURCE_SHA" ] || fail_input "artifact directory is missing SOURCE_SHA: $ARTIFACT"
    REQUESTED_SOURCE_SHA="$LOCAL_SOURCE_SHA"
  elif [ -f "$ARTIFACT" ]; then
    ARCHIVE="$ARTIFACT"
    SHA_FILE="$ARCHIVE.sha256"
    [ -f "$SHA_FILE" ] || fail_input "archive checksum file is missing: $SHA_FILE"
    SIBLING_DIR=$(dirname "$ARTIFACT")
    if [ -f "$SIBLING_DIR/SOURCE_SHA" ]; then
      LOCAL_SOURCE_SHA="$SIBLING_DIR/SOURCE_SHA"
      REQUESTED_SOURCE_SHA="$LOCAL_SOURCE_SHA"
    fi
  else
    fail_input "artifact path does not exist: $ARTIFACT"
  fi

  ARCHIVE_NAME=$(basename "$ARCHIVE")
  case "$ARCHIVE_NAME" in
    ''|*[!A-Za-z0-9._+-]*) fail_input "unsafe archive basename (use letters, digits, . _ + -): $ARCHIVE_NAME" ;;
  esac
  case "$ARCHIVE_NAME" in
    *.tar.gz) ;;
    *) fail_input "archive must end in .tar.gz: $ARCHIVE_NAME" ;;
  esac

  if [ -n "$REQUESTED_SOURCE_SHA" ]; then
    SOURCE_VALUE=$(tr -d '\r\n' < "$REQUESTED_SOURCE_SHA" | tr 'A-F' 'a-f')
    case "$SOURCE_VALUE" in
      ''|*[!0-9a-f]*) fail_input "malformed SOURCE_SHA in $REQUESTED_SOURCE_SHA" ;;
    esac
    if [ "${#SOURCE_VALUE}" -ne 40 ]; then
      fail_input "malformed SOURCE_SHA in $REQUESTED_SOURCE_SHA"
    fi
    if [ "$SOURCE_VALUE" != "$COMMIT" ]; then
      fail_input "SOURCE_SHA $SOURCE_VALUE does not match --commit $COMMIT"
    fi
    printf 'SOURCE_SHA_CHECK=ok\n'
  else
    printf 'SOURCE_SHA_CHECK=commit-argument-only\n'
  fi

  NONEMPTY_LINES=$(awk 'NF { n++ } END { print n + 0 }' "$SHA_FILE")
  if [ "$NONEMPTY_LINES" -ne 1 ]; then
    fail_input "checksum file must contain exactly one entry: $SHA_FILE"
  fi
  CHECKSUM_LINE=$(awk 'NR == 1 { print; exit }' "$SHA_FILE")
  EXPECTED_SHA=$(printf '%s\n' "$CHECKSUM_LINE" | awk '{ print tolower($1) }')
  case "$EXPECTED_SHA" in
    ''|*[!0-9a-f]*) fail_input "malformed checksum file: $SHA_FILE" ;;
  esac
  if [ "${#EXPECTED_SHA}" -ne 64 ]; then
    fail_input "malformed checksum file: $SHA_FILE"
  fi
  CHECKSUM_NAME=$(printf '%s\n' "$CHECKSUM_LINE" | awk '{ print $2 }')
  if [ -n "$CHECKSUM_NAME" ]; then
    CHECKSUM_NAME=${CHECKSUM_NAME#\*}
    if [ "$CHECKSUM_NAME" != "$ARCHIVE_NAME" ]; then
      fail_input "checksum file names '$CHECKSUM_NAME' but archive is '$ARCHIVE_NAME'"
    fi
  fi
  ACTUAL_SHA=$(lookup_sha256 "$ARCHIVE")
  case "$ACTUAL_SHA" in
    ''|*[!0-9a-f]*) fail_input "could not compute archive SHA-256" ;;
  esac
  if [ "${#ACTUAL_SHA}" -ne 64 ] || [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
    fail_input "artifact SHA-256 $ACTUAL_SHA does not match expected $EXPECTED_SHA"
  fi
  ARCHIVE_SHA="$ACTUAL_SHA"
  printf 'ARTIFACT_SHA256_CHECK=ok %s\n' "$ARCHIVE_SHA"

  validate_archive_members_local
  printf 'ARCHIVE_LAYOUT_CHECK=ok %s\n' "$ARCHIVE_NAME"
}

validate_ssh_config() {
  if [ ! -f "$REMOTE_HELPER" ]; then
    fail_config "remote helper missing: $REMOTE_HELPER"
  fi
  if [ -z "$MAC_HOST" ]; then
    fail_config "set --host USER@HOST or MAC_HOST"
  fi
  case "$MAC_HOST" in
    -*) fail_config "invalid host: $MAC_HOST" ;;
    *[!A-Za-z0-9@._:-]*) fail_config "invalid host (use USER@HOST without whitespace/shell characters): $MAC_HOST" ;;
  esac
  if [ -z "$MAC_KEY" ]; then
    fail_config "set --key PATH or MAC_KEY"
  fi
  if [ ! -f "$MAC_KEY" ] || [ ! -r "$MAC_KEY" ]; then
    fail_config "SSH private key is missing or unreadable: $MAC_KEY"
  fi
  if [ -z "$MAC_KNOWN_HOSTS" ]; then
    fail_config "set --known-hosts PATH or MAC_KNOWN_HOSTS"
  fi
  if [ ! -f "$MAC_KNOWN_HOSTS" ] || [ ! -r "$MAC_KNOWN_HOSTS" ] || [ ! -s "$MAC_KNOWN_HOSTS" ]; then
    fail_config "pinned known-hosts file is missing, empty or unreadable: $MAC_KNOWN_HOSTS"
  fi
  case "$MAC_CONNECT_TIMEOUT" in
    ''|*[!0-9]*) fail_config "invalid MAC_CONNECT_TIMEOUT: $MAC_CONNECT_TIMEOUT" ;;
  esac
  if [ "$MAC_CONNECT_TIMEOUT" -lt 1 ]; then
    fail_config "MAC_CONNECT_TIMEOUT must be at least 1 second"
  fi
}

ssh_run() {
  REMOTE_ARGS=""
  for ssh_arg in "$@"; do
    case "$ssh_arg" in
      ''|*[!A-Za-z0-9._/@+:-]*)
        printf 'ERROR: internal unsafe remote argument: %s\n' "$ssh_arg" >&2
        return 1
        ;;
    esac
    REMOTE_ARGS="$REMOTE_ARGS $ssh_arg"
  done
  ssh -i "$MAC_KEY" \
    -o BatchMode=yes \
    -o IdentitiesOnly=yes \
    -o PreferredAuthentications=publickey \
    -o PasswordAuthentication=no \
    -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile="$MAC_KNOWN_HOSTS" \
    -o GlobalKnownHostsFile=none \
    -o ConnectTimeout="$MAC_CONNECT_TIMEOUT" \
    -o ConnectionAttempts=1 \
    -o ServerAliveInterval=15 \
    -o ServerAliveCountMax=2 \
    "$MAC_HOST" "bash -s --$REMOTE_ARGS" < "$REMOTE_HELPER"
}

scp_run() {
  scp -i "$MAC_KEY" \
    -o BatchMode=yes \
    -o IdentitiesOnly=yes \
    -o PreferredAuthentications=publickey \
    -o PasswordAuthentication=no \
    -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile="$MAC_KNOWN_HOSTS" \
    -o GlobalKnownHostsFile=none \
    -o ConnectTimeout="$MAC_CONNECT_TIMEOUT" \
    -o ConnectionAttempts=1 \
    -o ServerAliveInterval=15 \
    -o ServerAliveCountMax=2 \
    "$@"
}

classify_ssh_failure() {
  SSH_ERR_FILE="$1"
  if grep -Eqi 'Host key verification failed|REMOTE HOST IDENTIFICATION HAS CHANGED|No .* host key is known|host key.*not known' "$SSH_ERR_FILE"; then
    printf 'error-hostkey\n'
    return 1
  fi
  if grep -Eqi 'Permission denied|Load key|bad permissions|UNPROTECTED PRIVATE KEY|Too many authentication failures|No such identity|Bad configuration option|no matching host key type|sign_and_send_pubkey' "$SSH_ERR_FILE"; then
    printf 'error-auth\n'
    return 1
  fi
  if grep -Eqi 'Connection timed out|Operation timed out|Connection refused|No route to host|Network is unreachable|Could not resolve hostname|Name or service not known|Temporary failure in name resolution|Connection closed|Timeout, server|Connection reset|kex_exchange_identification|Socket is not connected|Connection reset by peer' "$SSH_ERR_FILE"; then
    printf 'skipped-unreachable\n'
    return 3
  fi
  printf 'error-ssh\n'
  return 1
}

emit_skipped_unreachable() {
  emit_status skipped-unreachable
  if [ -n "$ARCHIVE" ]; then
    printf 'ARTIFACT_PRESERVED=yes\n'
    printf 'ARTIFACT=%s\n' "$ARCHIVE"
  fi
  exit 3
}

handle_ssh_transport_failure() {
  if ! SSH_STATUS=$(classify_ssh_failure "$TMP_ERR"); then
    if [ "$SSH_STATUS" = "skipped-unreachable" ]; then
      printf 'ERROR: physical Mac is unreachable; deployment skipped\n' >&2
      if [ -f "$TMP_ERR" ]; then
        sed 's/^/SSH: /' "$TMP_ERR" >&2 || true
      fi
      emit_skipped_unreachable
    fi
    printf 'ERROR: SSH authentication, host-key or configuration failure\n' >&2
    if [ -f "$TMP_ERR" ]; then
      sed 's/^/SSH: /' "$TMP_ERR" >&2 || true
    fi
    emit_status "$SSH_STATUS"
    exit 1
  fi
  printf 'ERROR: SSH transport failure\n' >&2
  if [ -f "$TMP_ERR" ]; then
    sed 's/^/SSH: /' "$TMP_ERR" >&2 || true
  fi
  emit_status error-ssh
  exit 1
}

remote_preflight() {
  set +e
  ssh_run preflight > "$TMP_OUT" 2> "$TMP_ERR"
  PREFLIGHT_RC=$?
  set -e
  if [ "$PREFLIGHT_RC" -ne 0 ]; then
    if [ "$PREFLIGHT_RC" -eq 255 ]; then
      handle_ssh_transport_failure
    fi
    if [ -f "$TMP_ERR" ]; then
      cat "$TMP_ERR" >&2 || true
    fi
    if [ -f "$TMP_OUT" ]; then
      cat "$TMP_OUT" || true
    fi
    if [ -f "$TMP_OUT" ] && ! grep -q '^DEPLOY_STATUS=' "$TMP_OUT"; then
      emit_status error-remote
    fi
    exit 1
  fi
  if ! grep -q '^REMOTE_PREFLIGHT=ok$' "$TMP_OUT"; then
    printf 'ERROR: remote preflight returned unexpected output\n' >&2
    emit_status error-remote
    exit 1
  fi
}

prepare_remote_stage() {
  set +e
  ssh_run prepare > "$TMP_OUT" 2> "$TMP_ERR"
  PREPARE_RC=$?
  set -e
  if [ "$PREPARE_RC" -ne 0 ]; then
    if [ "$PREPARE_RC" -eq 255 ]; then
      handle_ssh_transport_failure
    fi
    if [ -f "$TMP_ERR" ]; then
      cat "$TMP_ERR" >&2 || true
    fi
    if [ -f "$TMP_OUT" ]; then
      cat "$TMP_OUT" || true
    fi
    if [ -f "$TMP_OUT" ] && ! grep -q '^DEPLOY_STATUS=' "$TMP_OUT"; then
      emit_status error-remote
    fi
    exit 1
  fi
  STAGE_DIR=$(awk -F= '$1 == "STAGE_DIR" { print $2; exit }' "$TMP_OUT")
  if [ -z "$STAGE_DIR" ]; then
    printf 'ERROR: remote prepare did not return STAGE_DIR\n' >&2
    emit_status error-remote
    exit 1
  fi
  case "$STAGE_DIR" in
    /*) ;;
    *) printf 'ERROR: remote stage path is not absolute: %s\n' "$STAGE_DIR" >&2; emit_status error-remote; exit 1 ;;
  esac
  case "$STAGE_DIR" in
    *[!A-Za-z0-9._/@+-]*)
      printf 'ERROR: remote stage path contains unsafe characters: %s\n' "$STAGE_DIR" >&2
      emit_status error-remote
      exit 1
      ;;
  esac
}

cleanup_remote_stage() {
  if [ -z "$STAGE_DIR" ]; then
    return 0
  fi
  set +e
  ssh_run cleanup --stage "$STAGE_DIR" > /dev/null 2>&1
  CLEANUP_RC=$?
  set -e
  STAGE_DIR=""
  return 0
}

deploy_action() {
  prepare_remote_stage
  set +e
  if [ -n "$LOCAL_SOURCE_SHA" ]; then
    scp_run "$ARCHIVE" "$SHA_FILE" "$LOCAL_SOURCE_SHA" "$MAC_HOST:$STAGE_DIR/" > /dev/null 2> "$TMP_ERR"
  else
    scp_run "$ARCHIVE" "$SHA_FILE" "$MAC_HOST:$STAGE_DIR/" > /dev/null 2> "$TMP_ERR"
  fi
  SCP_RC=$?
  set -e
  if [ "$SCP_RC" -ne 0 ]; then
    set +e
    SCP_STATUS=$(classify_ssh_failure "$TMP_ERR")
    SCP_CLASS_RC=$?
    set -e
    if [ "$SCP_CLASS_RC" -eq 3 ] && [ "$SCP_STATUS" = "skipped-unreachable" ]; then
      printf 'ERROR: physical Mac became unreachable during artifact transfer; deployment skipped\n' >&2
      if [ -f "$TMP_ERR" ]; then
        sed 's/^/SCP: /' "$TMP_ERR" >&2 || true
      fi
      # The peer is unreachable, so skip remote cleanup rather than starting
      # another SSH attempt that could only delay the skip.
      STAGE_DIR=""
      emit_skipped_unreachable
    fi
    printf 'ERROR: artifact transfer failed with exit code %s\n' "$SCP_RC" >&2
    if [ -f "$TMP_ERR" ]; then
      sed 's/^/SCP: /' "$TMP_ERR" >&2 || true
    fi
    cleanup_remote_stage || true
    emit_status error-transfer
    exit 1
  fi

  set +e
  ssh_run deploy --stage "$STAGE_DIR" --commit "$COMMIT" --archive-name "$ARCHIVE_NAME" --launch "$LAUNCH"
  DEPLOY_RC=$?
  set -e
  if [ "$DEPLOY_RC" -eq 0 ]; then
    STAGE_DIR=""
    exit 0
  fi
  if [ "$DEPLOY_RC" -eq 2 ]; then
    STAGE_DIR=""
    exit 2
  fi
  if [ "$DEPLOY_RC" -eq 255 ]; then
    printf 'ERROR: SSH connection failed during deployment\n' >&2
    emit_status error-remote-ssh
    exit 1
  fi
  # The remote helper prints its specific DEPLOY_STATUS line on failure.
  STAGE_DIR=""
  exit 1
}

rollback_action() {
  set +e
  ssh_run rollback --launch "$LAUNCH"
  ROLLBACK_RC=$?
  set -e
  if [ "$ROLLBACK_RC" -eq 0 ]; then
    exit 0
  fi
  if [ "$ROLLBACK_RC" -eq 2 ]; then
    exit 2
  fi
  if [ "$ROLLBACK_RC" -eq 255 ]; then
    printf 'ERROR: SSH connection failed during rollback\n' >&2
    emit_status error-remote-ssh
    exit 1
  fi
  exit 1
}

status_action() {
  set +e
  ssh_run status
  STATUS_RC=$?
  set -e
  if [ "$STATUS_RC" -eq 0 ]; then
    exit 0
  fi
  if [ "$STATUS_RC" -eq 255 ]; then
    printf 'ERROR: SSH connection failed during status\n' >&2
    emit_status error-remote-ssh
    exit 1
  fi
  exit 1
}

main() {
  trap cleanup_local 0
  parse_args "$@"
  TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/rusttube-deploy-local.XXXXXX") || fail_input "mktemp failed"
  TMP_OUT="$TMP_DIR/stdout.txt"
  TMP_ERR="$TMP_DIR/stderr.txt"
  : > "$TMP_OUT"
  : > "$TMP_ERR"

  case "$ACTION" in
    deploy)
      validate_commit
      validate_local_artifact
      validate_ssh_config
      remote_preflight
      deploy_action
      ;;
    rollback)
      validate_ssh_config
      remote_preflight
      rollback_action
      ;;
    status)
      validate_ssh_config
      remote_preflight
      status_action
      ;;
    *)
      fail_input "unknown action: $ACTION"
      ;;
  esac
}

main "$@"
