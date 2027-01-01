# Agent notes

## Windows checkouts and worktrees

`D:\projektit\RustTube` is the single canonical Windows source checkout. It
stays on `main`. Never switch the canonical checkout onto an issue branch;
create issue branches in isolated Git worktrees outside `D:\projektit` (prefer
T3-managed `C:\Users\steph\.t3\worktrees\RustTube\...`). Do not create
issue-numbered project directories such as `D:\projektit\RustTube-152`.
After a verified merge, synchronize the canonical checkout
fast-forward-only when it is clean on `main` and local `main` is an ancestor of
`origin/main`. Report unexpected dirty, diverged, detached or branch state as a
cleanup blocker without resetting or forcing it. Retire completed issue
worktrees with Git-aware non-forced cleanup that preserves unmerged work,
untracked/ignored research evidence and owner files; report cleanup blockers
independently of integration. This Windows source checkout is distinct from the
persistent guest clone at `~/rusttube` inside the Intel macOS VM; keep using the
guest clone and its cache for builds as described in `DOCKER-BUILD.md`.

## Intel macOS builds

Before building, packaging, deploying, testing or troubleshooting the Intel
macOS app, read [DOCKER-BUILD.md](DOCKER-BUILD.md).

Use the existing local Docker-based macOS build environment (`ssh rusttube-vm`)
for routine Intel macOS development and testing instead of waiting for
GitHub-hosted runners. Preserve the VM storage and Cargo build cache, and follow
the routine authorization boundaries documented in `DOCKER-BUILD.md`. Keep
GitHub Actions available as a fallback and for upstream compatibility checks.

Before building, run `sh tools/macos-vm/ensure-build-vm.sh` (or follow
`DOCKER-BUILD.md`) to let Docker Desktop and its WSL2 virtualization environment
initialize, retry a transient `/dev/kvm` container-start error with a bounded
delay, and verify SSH plus Intel macOS/SDK/toolchain/guest-clone readiness. Do
not declare the build VM blocked after a single startup error or assume a root
cause without non-destructive diagnostics (`docker info`/`inspect`/`logs`,
`wsl -l -v`, `/dev/kvm` presence, Docker Desktop VM log). Never restart the
entire WSL2 environment or change WSL/BIOS/Hyper-V/Docker/container/volume
settings without a demonstrated need and owner approval.

Routine deployment to the physical Big Sur Mac is authorized only for the
stable development app at `~/Applications/RustTube Dev.app` when the Mac is
reachable, using `sh tools/macos-vm/deploy-bigsur.sh --commit <exact-40-hex>
<artifact-dir|archive>` with the existing local SSH host/key/known-hosts values
supplied via flags or `MAC_HOST`/`MAC_KEY`/`MAC_KNOWN_HOSTS` (never commit
credentials or disable host-key checking). Agents and the deployment script are
permanently authorized to gracefully terminate (`SIGTERM`) and, after a bounded
wait, force-terminate (`SIGKILL`) only verified instances of
`~/Applications/RustTube Dev.app/Contents/MacOS/rusttube` during deployment or
rollback without additional owner approval. Targets are matched strictly by
current-user UID, exact executable path and recorded process start identity
revalidated immediately before each signal; never target by name, bundle ID,
path substring or process group, and never touch `/Applications/RustTube.app`,
IINA, other processes, shared services or user data/settings. Graceful wait
defaults to 10s (1..60, `RUSTTUBE_DEPLOY_CLOSE_TIMEOUT`); forced verification
wait defaults to 5s (1..30, `RUSTTUBE_DEPLOY_FORCE_TIMEOUT`), validated before
signaling. The helper reports `RUNNING_DEV_APP_PIDS`,
`DEV_SHUTDOWN=not-running|graceful|forced|unconfirmed` and `CLOSED_DEV_APP=yes`
on success. Scan/identity/timeout errors fail hard without changes; a live,
relaunching or surviving Dev instance at shutdown or the pre-transaction rescan
defers with exit 2, `DEPLOY_STATUS=deferred-running` and unchanged
current/previous bundles and metadata. The script does not use `sudo` and does
not launch or relaunch the app unless `--launch` is explicitly requested.
`--rollback` restores the one retained previous development build using the same
shutdown semantics; `--status` reports commits and original deployment
timestamps read-only. After interruption or SSH loss, check `--status` for
`RECOVERY_REQUIRED=yes` and the observed layout. A validated deploy repairs
under lock before proceeding; `--rollback` repairs pending work and reports
`DEPLOY_STATUS=recovery_completed` (exit 1) without applying a new swap.
Check status again before requesting another rollback. Preserve ambiguous
layouts for inspection. Recovery covers process/SSH loss; power-loss
durability is not guaranteed. Opt-in launch failure leaves the verified swap
committed and reports `deployed_launch_failed` or `rolled_back_launch_failed`.
An unreachable/asleep Mac exits 3 with `DEPLOY_STATUS=skipped-unreachable` and
preserves the artifact (build success is separate); auth/host-key/config errors
are hard failures. Normal Finder-launch libmpv discovery, including the IINA
fallback added for #143, is documented in
[docs/macos-libmpv-discovery.md](docs/macos-libmpv-discovery.md); never bypass
Gatekeeper or system security settings. See `DOCKER-BUILD.md` for artifact
forms, exact status/exit semantics, manual rollback and the existing test-only
scratch/`DYLD_LIBRARY_PATH` workaround.
