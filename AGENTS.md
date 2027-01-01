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

## Windows and Intel macOS Dev builds

Use Windows Dev for routine development and platform-independent testing. See
[WINDOWS-BUILD.md](WINDOWS-BUILD.md) for staging the exact integrated revision
and recording verification. Intel Big Sur compatibility and performance still
require owner-authorized physical Mac testing.

After integration, attempt the exact-revision Intel VM build and Dev prerelease
publication in [DOCKER-BUILD.md](DOCKER-BUILD.md). Report Mac build or publication
blockers separately from integration and Windows verification. Preserve VM
storage and Cargo caches. Keep GitHub Actions as a fallback and for upstream
compatibility checks.

Before building, run `sh tools/macos-vm/ensure-build-vm.sh` (or follow
`DOCKER-BUILD.md`) to let Docker Desktop and its WSL2 virtualization environment
initialize, retry a transient `/dev/kvm` container-start error with a bounded
delay, and verify SSH plus Intel macOS/SDK/toolchain/guest-clone readiness. Do
not declare the build VM blocked after a single startup error or assume a root
cause without non-destructive diagnostics (`docker info`/`inspect`/`logs`,
`wsl -l -v`, `/dev/kvm` presence, Docker Desktop VM log). Never restart the
entire WSL2 environment or change WSL/BIOS/Hyper-V/Docker/container/volume
settings without a demonstrated need and owner approval.

Routine integration must never access the physical Mac. Obtain explicit owner
authorization before installing the updater, deploying, testing or terminating
any app there. The owner can run the local updater independently. Keep the
low-level SSH deploy/rollback tools for explicitly authorized work; see
`DOCKER-BUILD.md` for process identity, status, rollback and recovery semantics.
