# Local Docker macOS build environment

This document records the working local Intel macOS build environment used for
routine RustTube Intel (`x86_64-apple-darwin`, macOS 11.0 deployment target)
development and testing. Prefer it over waiting for GitHub-hosted runners. Keep
`.github/workflows/macos-intel.yml` available as a fallback and for upstream
compatibility checks; do not change that workflow or GPU renderer code as part
of using or recovering this environment.

Verified in the [tapioaali/random#142](https://github.com/tapioaali/random/issues/142)
proof of concept, building the head of
[RustTube PR #2](https://github.com/tapioaali/RustTube/pull/2)
(`135c900d180df318ca9625108b1a9efe6c89914c`).

## Windows source checkout and guest clone

`D:\projektit\RustTube` is the single canonical Windows source checkout and
stays on `main`; never switch it onto an issue branch. Issue branches live in
isolated Git worktrees outside `D:\projektit` (prefer T3-managed
`C:\Users\steph\.t3\worktrees\RustTube\...`), not in issue-numbered project
directories such as `D:\projektit\RustTube-152`. After a verified merge,
synchronize the canonical checkout fast-forward-only when it is clean on `main`;
unexpected dirty, diverged or branch state is reported and never reset or
forced. Retire completed issue worktrees with Git-aware non-forced cleanup that
preserves unmerged work, untracked/ignored research evidence and owner files;
report cleanup blockers independently of integration.

The Windows source checkout is not the build checkout inside the VM. Routine
builds keep using the persistent guest clone at `~/rusttube` and its
`target`/Cargo cache described below; the workflow, credentials, host-key checks
and deployment scripts in this document are unchanged by the Windows checkout
convention.

## Verified environment and results

| Item | Verified configuration |
| --- | --- |
| Host / engine | Windows 11 ASUS workstation, AMD Ryzen 7 5800X, Docker Desktop 4.103.0 Linux engine (`desktop-linux`) |
| Container | `macos` from `dockurr/macos:latest` (image digest `sha256:08d1bcaac74ad44d548b7ce683b3dded083512d2a0d26416f9a620b763f8ea3d`), web console `http://127.0.0.1:8006/` |
| Resources | `VERSION=15`, `CPU_CORES=4`, `RAM_SIZE=4G`, `DISK_SIZE=128G`; KVM enabled via `--device=/dev/kvm` |
| Storage | Docker named volume `macos-data` mounted at `/storage`; restart policy `unless-stopped` |
| Guest | macOS **15.8.5** (24H350), **x86_64**, 4 vCPUs, 4 GiB RAM, 128 GiB disk |
| Toolchain | Command Line Tools for Xcode **16.x**: **16.4** (SDK **15.5**, Apple clang 17.0.0) was installed for the POC; **16.2** (SDK **15.2**, Apple clang 16.0.0) was also installed later and remained active for final checks. Both are compatible. rustc/cargo **1.101.0**, target `x86_64-apple-darwin`. |
| Build result | Cold `cargo +1.101.0 build --release --locked --target x86_64-apple-darwin`: **7m13s** (`real 433.61`, `user 1079.63`, `sys 137.60`); warm no-op repeat: **3.12s** |
| Artifact | `RustTube-macos-x86_64.tar.gz`, 18,055,068 bytes, SHA-256 `14b0365e778816261d09118a3e9213072b8bc56f05a624214e11f6eb29ddc451`; x86_64, `minos 11.0`, SDK 15.2; all Intel CI bundle checks passed |
| Physical launch | Deployed to the 2013 MacBook Pro (Big Sur **11.7.11**): window opened at **765 ms**, first frame 713 ms, playback at **30 fps**, no dyld/signing/API errors; IINA stack libraries loaded (`libmpv.2.dylib`, `libavcodec.60.dylib`, `libavformat.60.dylib`) |

Full Xcode is not installed on this VM. `xcodebuild -version` is therefore
unavailable and is expected to fail; the build and artifact checks use the
Command Line Tools (`clang`, `lipo`, `vtool`, `otool`, `plutil`, SDK). See
[tapioaali/random#131](https://github.com/tapioaali/random/issues/131) for the
physical Mac setup and IINA playback stack.

The VM runs macOS on the owner's non-Apple ASUS hardware, outside Apple's macOS
license terms. This is the owner-approved local workflow for this project.

## Authorized routine operations

Agents are explicitly authorized to start Docker Desktop and the existing
`macos` container when needed, and to wait until SSH becomes available. No
additional owner approval is required for these routine operations:

- Starting Docker Desktop and the existing `macos` container; allowing the
  Docker engine and its WSL2 virtualization environment sufficient time to
  initialize; verifying `/dev/kvm` exists in the `docker-desktop` WSL2 distro
  before starting the container; waiting for `ssh rusttube-vm` and build VM
  readiness before declaring the environment operational. Prefer
  `tools/macos-vm/ensure-build-vm.sh` for this routine startup/readiness check.
  On this AMD host the verified persistent WSL setting
  `[wsl2] loadKernelModules=kvm_amd` in `%USERPROFILE%\.wslconfig` loads the
  existing kernel module at WSL2 VM startup (see
  [WSL2 KVM module loading and recovery](#wsl2-kvm-module-loading-and-recovery));
  keep that setting. If host `/dev/kvm` is missing, diagnose the WSL KVM module
  instead of repeatedly retrying container start; a bounded temporary
  `wsl -d docker-desktop -- modprobe kvm_amd` (or `kvm_intel` on Intel) is
  authorized only when `svm`/`vmx` and nested virtualization are present, and
  a bounded `docker start macos` retry is only appropriate after host
  `/dev/kvm` exists. These routine operations do not authorize stopping or
  restarting Docker Desktop, terminating WSL distros, or running `wsl --shutdown`;
  cold-start verification of the `.wslconfig` setting is owner-approval-gated
  and owner-performed.
- Fetching/checking out an owner-requested RustTube branch or commit in the
  guest clone, building, packaging, validating and transferring the artifact.
- Attempting a verified Intel Dev prerelease after integration. Routine
  integration does not access the physical Mac. Installing the updater,
  deploying, terminating apps, and testing there require explicit owner
  authorization. The owner can run the local updater directly.
- Preserving and reusing the existing Cargo cache (`~/rusttube/target`,
  `~/.cargo`); do not perform unnecessary clean builds or reinstall the toolchain.
- Use the existing MacPorts installation for ordinary build-time dependencies
  in the dedicated VM. Avoid unrelated upgrades; do not change the CLT/SDK or
  runtime dependency profile as a side effect.

## Destructive or recovery operations requiring owner approval

Stop and ask the owner before any of the following:

- Removing or recreating the `macos` container, deleting/replacing/reformatting
  the `macos-data` volume, reinstalling/upgrading macOS, or restoring a volume
  backup over existing storage.
- Changing Docker Desktop resource limits/settings, host BIOS/Hyper-V settings,
  WSL settings other than the documented narrow KVM module autoload entry
  (`[wsl2] loadKernelModules=kvm_amd` on the AMD host, or `kvm_intel` on an
  Intel host), the container image/version, guest RAM/CPU/disk allocation, or
  the toolchain.
- Restarting or shutting down the entire WSL2 environment or interrupting
  Docker Desktop/WSL for cold-start verification, including `wsl --shutdown`,
  terminating a WSL distro, or `docker desktop stop`/`start`. This cold-start
  check is optional, requires explicit owner approval and is owner-performed.
- Reinstalling the Rust toolchain or Command Line Tools, running `cargo clean`,
  deleting the build cache, or registering any GitHub self-hosted runner.
- Modifying RustTube production code, CI workflows, the IINA stack, or existing
  Mac installations to make a build pass. This includes overwriting the normal
  `/Applications/RustTube.app`, changing IINA, or deleting/modifying user data,
  settings or Gatekeeper/security settings.

## Reproducing the environment from scratch

This is recovery documentation for a lost VM. Create resources only with owner
approval. The host must have Docker Desktop running in Linux-container mode and
nested virtualization/KVM available; no BIOS, Hyper-V, WSL, or Docker Desktop
settings were changed for the original verified setup. A later KVM recovery
(2027-01-02) added only `[wsl2] loadKernelModules=kvm_amd` to
`%USERPROFILE%\.wslconfig`; see
[WSL2 KVM module loading and recovery](#wsl2-kvm-module-loading-and-recovery).

### 1. Start the container

```sh
docker pull dockurr/macos:latest
docker run -d --name macos --restart unless-stopped --stop-timeout 120 \
  -e "VERSION=15" -e "CPU_CORES=4" -e "RAM_SIZE=4G" -e "DISK_SIZE=128G" \
  -p 127.0.0.1:8006:8006 \
  --device=/dev/kvm --device=/dev/net/tun --cap-add NET_ADMIN \
  -v macos-data:/storage \
  dockurr/macos:latest
docker logs -f macos
```

The verified image digest is
`dockurr/macos@sha256:08d1bcaac74ad44d548b7ce683b3dded083512d2a0d26416f9a620b763f8ea3d`;
pin that digest in the `docker run` command if the `latest` tag has moved.
On Docker Desktop for Windows `/dev/kvm` must be passed explicitly with
`--device=/dev/kvm`; without it the image exits with a KVM message. The console
is published on loopback only. First startup downloads the macOS recovery image
(~848 MB); the installer stage downloads further assets at high network
throughput. Time estimates can be misleading — do not interrupt or restart a
running installation.

### 2. Install macOS and enable Remote Login

1. Open `http://127.0.0.1:8006/` and wait for the macOS recovery screen.
2. Open **Disk Utility**. Select the `Apple Inc. VirtIO Block Media` entry whose
   capacity is **137.44 GB** (`disk0`) — not the smaller recovery/install media
   or its `disk2s1` volume. Click **Erase**, choose **APFS** and **GUID Partition
   Map**, name it (for example `Levy`), and erase.
3. Close Disk Utility, choose **Reinstall macOS**, and select the erased disk.
4. Complete setup; create the login user `build`. In **System Settings → General
   → Sharing**, enable **Remote Login**.

### 3. Install the verified toolchain

In the guest (web console Terminal or SSH):

```sh
softwareupdate --list
sudo softwareupdate -i 'Command Line Tools for Xcode-16.4'
xcode-select -p                 # /Library/Developer/CommandLineTools
xcrun --show-sdk-version        # 15.5 for 16.4 (15.2 for 16.2)
xcrun clang --version           # Apple clang 17.0.0 for 16.4 (16.0.0 for 16.2)

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh
sh /tmp/rustup-init.sh -y --profile minimal \
  --default-toolchain 1.101.0 --target x86_64-apple-darwin
source "$HOME/.cargo/env"
rustc +1.101.0 -vV
cargo +1.101.0 -V
```

Install full Xcode 16.4 only if a CLT-only build fails and the owner approves the
large download. Note that Software Update may offer/install an additional
Command Line Tools update (16.2 was also installed during the POC after 16.4);
the verified build and artifact checks succeeded with SDK 15.2 as well.

### MacPorts and NASM for the experimental libmpv/FFmpeg build

The Intel macOS 15 build VM uses **MacPorts 2.12.7** and **NASM 3.02**, port
revision **3.02_1**, as its permanent build toolchain for FFmpeg's external x86
assembly (`tapioaali/random#152`). Homebrew's current official installer
(commit `d76ed6a2cee071ed104b97d56dd728fb42db1aef`, SHA-256
`1a3e980f037257256f665a6dd3a67091d6f760e62459ea73c1bbd2e454c6530b`)
rejects this VM with `Homebrew on macOS is only supported on Apple Silicon
processors!` before installing; use MacPorts for this VM. If rebuilding the VM,
install Command Line Tools first, then restore MacPorts and NASM in the VM.
These install commands require VM administrator authorization; they are VM
recovery/setup steps, not routine per-build operations:

```sh
curl -fL \
  https://github.com/macports/macports-base/releases/download/v2.12.7/MacPorts-2.12.7-15-Sequoia.pkg \
  -o MacPorts-2.12.7-15-Sequoia.pkg
printf '%s  %s\n' \
  87b2e87ed7adc4aca947b42eb7ff991614cc0edfccb486237f2bbc75f28aae63 \
  MacPorts-2.12.7-15-Sequoia.pkg | shasum -a 256 -c -
pkgutil --check-signature MacPorts-2.12.7-15-Sequoia.pkg
# Expect a trusted, notarized package: Developer ID Installer: Joshua Root (QTA3A3B7F3).
sudo /usr/sbin/installer -pkg MacPorts-2.12.7-15-Sequoia.pkg -target /
sudo /opt/local/bin/port install nasm
export PATH="/opt/local/bin:/opt/local/sbin:$PATH"
port version
port -q installed nasm
nasm -v
```

The official MacPorts 2.12.7 Sequoia package SHA-256 is
`87b2e87ed7adc4aca947b42eb7ff991614cc0edfccb486237f2bbc75f28aae63`;
`pkgutil --check-signature` reported an Apple-notarized `Developer ID
Installer: Joshua Root (QTA3A3B7F3)`. Non-interactive SSH need not include
`/opt/local/bin` in `PATH`. Use an explicit `export PATH="/opt/local/bin:/opt/local/sbin:$PATH"`
in commands that need it, or use absolute paths (`/opt/local/bin/port`,
`/opt/local/bin/nasm`). The experimental FFmpeg build passes
`/opt/local/bin/nasm` explicitly as `--x86asmexe` (or accepts it as the
optional `NASM` argument to `tools/macos-libmpv-poc/replay.sh`); it is never
added to the runtime dependency/link search paths.

The verified output was `Version: 2.12.7`, `nasm @3.02_1 (active)`, and
`NASM version 3.02 compiled on Aug 26 2026`. The binary came from the signed
MacPorts archive `nasm-3.02_1.darwin_24.x86_64.tbz2` (SHA-256
`fe961176672345995e9cfa9c41caaca57302dd1cca29b52e2e6e475784577991`).
For an exact replay, verify the installed executable SHA-256 is
`327fbc78e8736a915c81d5e4d53b6947f3b120845d90f493eb91fdd8a168e42c`
(for example `shasum -a 256 /opt/local/bin/nasm`). If the live ports tree has
moved, use the retained MacPorts [nasm.Portfile](tools/macos-libmpv-poc/macports/nasm.Portfile)
as `Portfile` in a dedicated local directory and inspect it with
`/opt/local/bin/port -D <directory> info --version --revision` before using
`sudo /opt/local/bin/port -D <directory> install`. Verify versions and hashes
again; a locally rebuilt binary may differ from the signed cached binary.

NASM is a VM-native **build-time executable**. The tested MacPorts NASM binary
is x86_64 with `minos 15.0` and is never bundled or deployed with RustTube.
Build application runtime libraries for `MACOSX_DEPLOYMENT_TARGET=11.0` or
independently verify every runtime binary and dependency for Big Sur 11.0.
MacPorts libraries and executables built for the VM are not evidence of Big
Sur compatibility; do not assume any MacPorts runtime binary can be shipped in
the macOS 11.0 runtime closure. See the experimental
[#152 libmpv optimization guide](docs/experimental/macos-libmpv-optimization-152.md)
and [tools/macos-libmpv-poc](tools/macos-libmpv-poc) for the pinned replay,
assembly verification and validation scripts.

### 4. Configure passwordless SSH and the stdio proxy

The guest has an internal NAT address (`172.30.0.2`); the Windows host reaches
it through the `macos` container. The helper [tools/macos-vm/stdio_proxy.py](tools/macos-vm/stdio_proxy.py)
is copied into the persistent volume once:

```sh
docker cp tools/macos-vm/stdio_proxy.py macos:/storage/stdio_proxy.py
```

On the Windows coordinator host, create a dedicated key (never commit it) and
authorize its public key in the guest:

```powershell
ssh-keygen -t ed25519 -f "$env:USERPROFILE\.ssh\id_ed25519_rusttube_vm" -N "" -C "rusttube-macos-vm"
Get-Content "$env:USERPROFILE\.ssh\id_ed25519_rusttube_vm.pub"
```

Append the printed public key to `~/.ssh/authorized_keys` in the guest as user
`build` (`chmod 700 ~/.ssh`, `chmod 600 ~/.ssh/authorized_keys`). Add the block
from [tools/macos-vm/ssh_config.example](tools/macos-vm/ssh_config.example) to
the Windows `~\.ssh\config`.

Because the config uses `StrictHostKeyChecking yes` with a dedicated
`UserKnownHostsFile`, an empty known-hosts file rejects the guest instead of
prompting. First read the guest host-key fingerprint in the guest (web console
Terminal):

```sh
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Then make one interactive connection that prompts and writes the dedicated
file, and compare the prompted fingerprint with the guest output before
accepting:

```powershell
ssh -o StrictHostKeyChecking=ask -o UserKnownHostsFile="$env:USERPROFILE\.ssh\known_hosts_rusttube_vm" rusttube-vm 'echo ready'
```

After the verified fingerprint is saved, the proxy requires Docker Desktop and
the running `macos` container; test it with:

```sh
ssh -o BatchMode=yes rusttube-vm 'uname -m; sw_vers -productVersion'
```

Expected: `x86_64` and `15.8.5` (or the restored guest version).

On a fresh VM, create the persistent RustTube clone once (routine builds reuse
this checkout and its `target` cache):

```sh
ssh rusttube-vm 'git clone https://github.com/tapioaali/RustTube.git ~/rusttube'
```

### 5. Persistent storage, cache and recovery

Everything needed to survive container restarts lives in the `macos-data` volume
(`/storage` in the container) and on the guest APFS disk inside it:

- `/storage/15/`: `base.dmg` recovery image, `boot.img` OpenCore boot disk,
  `data.img` (128 GiB APFS guest disk), and OpenCore/identity state.
- Guest `/Users/build/rusttube`: persistent RustTube clone, `target` build cache.
- Guest `/Users/build/.cargo` and `~/.rustup`: Cargo registry/git cache and Rust
  toolchain.
- Guest `~/.ssh/authorized_keys`: the coordinator's public key.

Routine start/stop preserves all of this:

```sh
docker stop macos
docker start macos
```

To preserve a recoverable copy, stop the VM and archive the volume contents to a
file on the host outside the repository (the existing image supplies `tar` and
`gzip`):

```sh
docker stop macos
mkdir -p "$HOME/backup/macos-data"
docker run --rm --entrypoint tar -v macos-data:/data:ro \
  -v "$HOME/backup/macos-data:/backup" dockurr/macos:latest \
  -czf /backup/macos-data.tgz -C /data .
docker start macos
```

Restore is destructive and requires owner approval: create an empty replacement
volume, extract the archive into it, then recreate the container against that
volume with the same configuration. Do not overwrite a live volume, and never
store private keys, passwords, or other credentials in the repository.

## Post-integration Dev channel

Use [Windows Dev](WINDOWS-BUILD.md) for primary functional verification. Before
the Testing handoff, run the exact-SHA Intel publication entry point from a
clean checkout at the merged fork `main` SHA, using Python 3, Git, Git Bash,
Windows OpenSSH with the `rusttube-vm` alias, and authenticated `gh`:

```powershell
$sha = git rev-parse HEAD
$staging = "$env:LOCALAPPDATA\RustTube Intel Dev"
python tools/macos-vm/publish-dev.py $sha --staging $staging --bash 'C:\Program Files\Git\bin\bash.exe'
```

The readiness helper checks the Intel build VM; the guest lock covers checkout,
build and artifact transfer. Output is staged separately per SHA. A busy guest
lock times out; inspect for an active job before clearing a stale lock.
The host SHA lock prevents simultaneous writes in the same staging root.
Use one persistent staging root and keep its verified output for retries.

The build is application-only. It copies the checked-in third-party notice
bundle from `third_party/notices/` into
`RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/`, verifies its
manifest/files, allowlists the archive members — including the complete dynamic
notice-bundle manifest — verifies included license and notice files against the
exact source revision, and excludes the IINA libraries, credentials and local
settings. The existing macOS dependency checks allow system dylibs only;
playback still requires the separate
[supported libmpv setup](docs/macos-libmpv-discovery.md). Before public
distribution an owner must review rights and notices for the exact locked
dependency inventory (including statically linked and vendored components) and
embedded assets. If any required notice is missing or rights are unclear, stop
and preserve the local artifact. The included license files alone do not
establish redistribution rights.

The notice remediation bundle, generation/check command, 444-package coverage
and verifier contract are documented in
[docs/experimental/macos-intel-dev-redistribution-166-remediation.md](docs/experimental/macos-intel-dev-redistribution-166-remediation.md).
Regenerate/check it in the macOS VM with
`/usr/bin/python3 tools/macos-vm/generate-third-party-notices.py --registry-src "$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f" --check`
when the locked dependency inventory changes. The publisher verifies every
bundle file against the exact Git source revision; `update-dev.rb` verifies the
archive manifest fetched from the exact selected source revision, dynamic
member allowlist and per-file hashes, and `deploy-bigsur-remote.sh` verifies the
bundle manifest, hashes and exact file inventory. These changes add
`update-dev.rb` / `deploy-bigsur-remote.sh` requirements to the Desktop
updater; after merge and release approval, synchronize the three Desktop files
from the new trusted revision under the existing one-time authorization before
testing the new archive.

Once that review establishes compliance, keep a local JSON record with `sha`,
`archive_sha256`, and a nonempty `inventory_review` identifying the review
evidence. Retry with the same exact SHA and staging root, adding
`--redistribution-approval <review.json>` to the command above. A blocked review,
build or upload is reported separately from integration; record the exact SHA,
checksum, release URL if verified, and outstanding Mac testing in the handoff.
Any draft approval record is not approval: it must not be passed to the
publisher until the owner reviews and approves it. For the exact
`f6de0f7` archive, the factual locked-dependency, vendored-code, embedded-asset
and notice inventory is recorded in
[docs/experimental/macos-intel-dev-redistribution-166.md](docs/experimental/macos-intel-dev-redistribution-166.md)
with its companion
[CRATE TSV](docs/experimental/macos-intel-dev-redistribution-166-crates.tsv).
That evidence records notice gaps and does not itself establish compliance or
owner approval. The subsequent owner-directed remediation bundle and verifier
contract are described in
[docs/experimental/macos-intel-dev-redistribution-166-remediation.md](docs/experimental/macos-intel-dev-redistribution-166-remediation.md);
a rebuilt archive still requires owner review and approval of its exact new
`sha` and `archive_sha256` before publication.

Publication uses `tapioaali/RustTube` only, with tags
`dev-macos-intel-<full-sha>`. It reconciles the draft, validates names, sizes and
GitHub digests before promotion, and checks anonymous read-back. If an
inconsistent upload cannot be reconciled, inspect that draft before retrying;
never overwrite a conflicting asset or delete a release automatically.
Keep at least ten successful builds available; any deletion needs owner
approval. Schema 1 uses the first-parent sequence of fork `main` (sequence 1
at `48082f11181aca65732020c22e7ab56b6fdd7056`), independent of upload order.

### Owner updater on Intel Big Sur

Routine integration is **publication-only**: it may build, verify and publish
an approved Intel Dev release, but it must not install or update the physical
Mac, open or test the updater there, or terminate apps. Installing the Desktop
updater and any physical-Mac no-op/update/rollback/Gatekeeper test require
explicit one-time owner authorization. This does not create standing agent
access to the physical Mac. The updater itself requires no Windows, Docker or
SSH during normal use; it uses Big Sur system Ruby (2.6), Perl, curl and
standard shell tools, Apple's Command Line Tools must already supply working
`lipo`, `vtool` and `otool`, and it requires public HTTPS access to GitHub.

#### Desktop bootstrap (one-time, owner-authorized)

With explicit owner authorization, place the three trusted files from the same
exact source revision together directly in `~/Desktop` on the physical Intel
Big Sur Mac:

- `Update RustTube.command`
- `update-dev.rb`
- `deploy-bigsur-remote.sh`

Keep them together because `update-dev.rb` resolves `deploy-bigsur-remote.sh`
next to itself. Copy the LF bytes from the trusted source revision (do not
copy Windows CRLF working-tree files), do not replace existing unrelated
Desktop files, and make only the `.command` executable:

```sh
install -m 755 "<trusted-source>/tools/macos-vm/Update RustTube.command" \
  "$HOME/Desktop/Update RustTube.command"
install -m 644 "<trusted-source>/tools/macos-vm/update-dev.rb" \
  "$HOME/Desktop/update-dev.rb"
install -m 644 "<trusted-source>/tools/macos-vm/deploy-bigsur-remote.sh" \
  "$HOME/Desktop/deploy-bigsur-remote.sh"
```

Verify the installed location, permissions, line endings/type and source
hashes against the trusted repository revision before use:

```sh
cd "$HOME/Desktop"
ls -l "Update RustTube.command" update-dev.rb deploy-bigsur-remote.sh
file "Update RustTube.command"
mdls -name kMDItemContentType -name kMDItemKind "Update RustTube.command"
xattr -l "Update RustTube.command" update-dev.rb deploy-bigsur-remote.sh
shasum -a 256 "Update RustTube.command" update-dev.rb deploy-bigsur-remote.sh
# In the trusted checkout, compare `git show <exact-sha>:tools/macos-vm/<name> | shasum -a 256`
# for each file; hashes must match exactly.
```

Expected for the `.command`: mode `-rwxr-xr-x`, `Bourne-Again shell script text
executable`, content type `com.apple.terminal.shell-script` / kind
`Terminal shell script`, shebang `#!/bin/bash` with LF line endings, and no
`com.apple.quarantine` xattr when copied locally. Verify the updater reads
status and preserves the existing Mac state:

```sh
"$HOME/Desktop/Update RustTube.command" --status
/usr/bin/ruby -c "$HOME/Desktop/update-dev.rb"
```

`--status` is read-only and reports `RECOVERY_REQUIRED`, `DEV_APP`, current
and retained previous commits/timestamps/hashes, and running Dev app PIDs. On
the #166 physical Big Sur installation the three files were verified in
`~/Desktop` from exact Git blobs (hashes `44c983c9...` for the `.command`,
`0b9df551...` for `update-dev.rb`, `c5dac52d...` for `deploy-bigsur-remote.sh`),
mode 755/644/644, no quarantine xattr, with `--status` exit 0 and direct
executable and `/bin/bash` launches both working.

#### Launch, blocked release and Gatekeeper behavior

Finder double-clicking a `.command` opens Terminal and runs it. Non-visible
checks can confirm the executable/shebang/UTI/no-quarantine state; a visible
double-click on the Mac or any Gatekeeper prompt is an owner interaction and
must not be forced or bypassed by an agent. If a visible check is needed,
report the exact owner step (Finder or Terminal double-click/launch on the Mac)
rather than guessing or weakening security. These are Dev artifacts without
Developer ID signing or notarization. A downloaded app bundle may be
quarantined and Gatekeeper may reject launch; preserve quarantine and security
settings, never disable Gatekeeper or remove quarantine to make an update pass,
and stop and report any Gatekeeper block.

Run `Update RustTube.command` with no arguments (including by double-click). It
discovers the highest-sequence complete public Intel Dev prerelease and:

- **No complete public release exists (publication blocked):** it exits 1 with
  `RustTube Dev update stopped: no complete public Intel Dev release` and makes
  no deployment; current/previous metadata, bundles and user data are untouched.
  In #166 the fork had 0 releases/no `dev-macos-intel-*` tag; the installed
  updater produced exactly this message and the existing deployment metadata
  stayed byte-identical.
- **Installed SHA is current:** it prints `RustTube Dev is current (<sha>)` and
  exits without touching a running copy.
- **Update is needed:** it validates the matching tag, anonymous asset
  downloads, sizes/digests, manifest, `SHA256SUMS`, archive members and
  embedded `SOURCE_SHA`, then runs the local transaction. Existing instances
  installed with the SSH tool migrate using their recorded `CURRENT_COMMIT`; a
  bundle without recognized deployment metadata requires manual identification
  and preservation before installation. An update retains the previous bundle
  and user data. Existing/retained bundles from before
  `THIRD-PARTY-NOTICES` was introduced may lack that directory; legacy
  existing/previous/rollback verification tolerates only its absence, while
  any present notice directory is validated fully and candidate, incoming and
  newly installed bundles must be notice-complete. If launch fails it attempts
  to restore the previous bundle when no process is running at the stable path;
  otherwise inspect the retained state. If the local deploy fails after
  removing its stage directory, the updater reports the original failure
  without an `ENOENT` cleanup error.

From Terminal, use the same command with `--status` to inspect installed and
retained commits, `--recover` if a journal requires recovery, or `--rollback`
to swap in the retained version (then launch manually). Do not remove a
journal or overwrite either bundle during recovery. See the transaction details
below for deferred shutdown, lock and recovery behavior. Destructive/failure
scenarios belong in isolated fixtures, not the owner's live profile.

#### Published-release verification commands

Publication is coordinator-owned and only runs after the owner supplies a
genuine approval record for the exact archive. After publication, verify the
tag, complete public prerelease assets, anonymous download, checksum and
manifest before testing the updater on the Mac:

```sh
TAG="dev-macos-intel-<full-40-hex-sha>"
SHA="<full-40-hex-sha>"
gh release view "$TAG" --repo tapioaali/RustTube \
  --json tagName,name,isDraft,isPrerelease,url,assets
git ls-remote https://github.com/tapioaali/RustTube.git "refs/tags/$TAG"
```

Anonymous verification (no GitHub credentials; works in macOS or Git Bash):

```sh
TAG="dev-macos-intel-<full-40-hex-sha>"
BASE="https://github.com/tapioaali/RustTube/releases/download/$TAG"
WORK="$(mktemp -d)"
cd "$WORK"
for name in dev-manifest.json SHA256SUMS RustTube-macos-x86_64.tar.gz; do
  curl -q --fail --location --proto '=https' --proto-redir '=https' \
    --output "$name" "$BASE/$name"
done
shasum -a 256 -c SHA256SUMS
cat dev-manifest.json
shasum -a 256 RustTube-macos-x86_64.tar.gz
```

Expect the tag to resolve to the exact SHA, a public (not draft) prerelease
with exactly `RustTube-macos-x86_64.tar.gz`, `SHA256SUMS` and
`dev-manifest.json`; manifest `sha`, `channel=dev-macos-intel`,
`target=x86_64-apple-darwin`, `minimum_os=11.0`, positive `sequence`, and
`asset.size`/`asset.sha256` must match the downloaded archive and
`SHA256SUMS`. On the Mac after publication, run
`"$HOME/Desktop/Update RustTube.command" --status` to inspect current/retained
state, then run the `.command` with no arguments: for the already-installed
exact build it must print `RustTube Dev is current (<sha>)`; for an older
recognized build it must verify the release, preserve the previous bundle,
update and report launch. Verify `--status` after the update and preserve the
previous bundle/user data. Do not use `--redistribution-approval` with the
stored draft record.

## Manual Intel VM build and artifact retrieval

### 1. Start Docker Desktop and the existing container

From a shell where the existing `rusttube-vm` SSH alias works (Git Bash on
Windows uses the Windows `~/.ssh/config`; configure the alias in WSL if needed),
run the readiness helper:

```sh
sh tools/macos-vm/ensure-build-vm.sh
```

The helper is non-destructive and prints `BUILD_VM_STATUS=ready` only after all
checks pass:

- It waits (default up to 180s, polling every 5s) for `docker info` to succeed.
  If the engine is unavailable and `cmd.exe` is present, it requests one start
  of Docker Desktop (`--no-start-desktop` skips this; override the executable
  with `RUSTTUBE_DOCKER_DESKTOP_EXE`).
- It waits (default up to 30s, polling every 5s) for `/dev/kvm` to exist in the
  `docker-desktop` WSL2 distro and prints `HOST_KVM=present`. If the host device
  is still missing it fails with
  `DIAGNOSTICS_BEGIN phase=host-kvm-unavailable` and **does not call
  `docker start`**, because container retries cannot create a missing or
  unloaded host KVM device. Diagnose the WSL KVM module as described in
  [WSL2 KVM module loading and recovery](#wsl2-kvm-module-loading-and-recovery)
  before retrying. If neither `wsl.exe` nor `wsl` is found on `PATH`, it fails
  fast with an explicit missing-WSL-executable error and does not blame the KVM
  module or start the container.
- Only after host `/dev/kvm` exists, it inspects the existing `macos` container
  without creating or deleting containers/volumes. If stopped, it retries
  `docker start macos` up to 6 times with a 10s delay for potentially transient
  KVM device errors (for example `no such file or directory` for `/dev/kvm`
  during early VM initialization), then verifies the container is running and
  `/dev/kvm` exists inside it.
- It waits (default up to 180s) for SSH and build readiness over
  `rusttube-vm`: guest `x86_64`, macOS version, SDK, pinned Rust toolchain
  (`1.101.0` by default), `cargo`, `git`, and the persistent guest clone
  `~/rusttube`.

Key options/environment overrides: `--host`, `--engine-timeout`,
`--kvm-timeout`, `--start-attempts`, `--retry-delay`, `--ssh-timeout`,
`--poll-interval`, `--toolchain`, `--no-start-desktop`; and
`RUSTTUBE_BUILD_VM_HOST`, `RUSTTUBE_DOCKER_ENGINE_TIMEOUT`,
`RUSTTUBE_KVM_READY_TIMEOUT`, `RUSTTUBE_CONTAINER_START_ATTEMPTS`,
`RUSTTUBE_CONTAINER_RETRY_DELAY`, `RUSTTUBE_SSH_READY_TIMEOUT`,
`RUSTTUBE_POLL_INTERVAL`, `RUSTTUBE_NO_START_DOCKER_DESKTOP`,
`RUSTTUBE_DOCKER_DESKTOP_EXE`, `RUST_TOOLCHAIN`. On failure it prints
`BUILD_VM_STATUS=not-ready` followed by bounded, read-only diagnostics
(`DIAGNOSTICS_BEGIN`/`DIAGNOSTICS_END`). It never restarts WSL2, changes
Docker/BIOS/Hyper-V/WSL configuration, or recreates/removes containers or
volumes.

Allow Docker Desktop and its WSL2 virtualization environment sufficient time to
initialize: `docker info` can succeed before the VM finishes starting and before
`/dev/kvm` is available. A single container-start failure during that window is
not evidence of a configuration defect, but it is only a startup readiness
race if host `/dev/kvm` appears after a bounded wait and `kvm_amd` initialized in
the VM log. If host `/dev/kvm` is still absent and `/proc/misc`/`/proc/modules`
show no KVM module, this is the persistent WSL module-loading state documented
below, not a race; do not loop `docker start`. The manual fallback remains
available when the helper is unavailable (check host `/dev/kvm` first):

```sh
wsl -d docker-desktop -e sh -c 'test -e /dev/kvm && ls -l /dev/kvm'
docker ps --filter name=^/macos$
docker start macos       # if stopped and host /dev/kvm is present; no approval needed for the existing container
ssh -o BatchMode=yes -o ConnectTimeout=5 rusttube-vm 'echo ready'
```

Only proceed to build after the helper reports `BUILD_VM_STATUS=ready` (or the
same SSH/build readiness checks succeed manually).

### 2. Synchronize the requested branch or commit in the guest

Use the persistent guest clone at `/Users/build/rusttube`; do not create a new
clone or remove `target`. First acquire the shared guest lock so it covers
checkout, build and artifact retrieval:

```sh
ssh rusttube-vm 'mkdir ~/.rusttube-build.lock'
```

If this fails because the lock directory already exists, stop: another session
owns the guest for a checkout, build or artifact retrieval. Do not blindly
delete a stale lock; first confirm no build or session is running and holding
it, then remove it only if it is safe.

With the lock held, resolve and verify the exact requested commit before
checking it out:

```sh
ssh rusttube-vm
set -e
cd ~/rusttube
RESOLVED_REF=origin/main            # e.g. origin/main or origin/pr-N
EXPECTED_SHA=0123456789abcdef0123456789abcdef01234567
git fetch origin --prune
# Optional for a pull request:
# git fetch origin refs/pull/N/head:refs/remotes/origin/pr-N
test "$(git rev-parse --verify "$RESOLVED_REF")" = "$EXPECTED_SHA" || exit 1
git checkout --detach "$EXPECTED_SHA" || exit 1
test "$(git rev-parse HEAD)" = "$EXPECTED_SHA" || exit 1
if ! working_tree_status=$(git status --porcelain); then
  echo "git status failed" >&2
  exit 1
fi
test -z "$working_tree_status" || { echo "working tree not clean" >&2; exit 1; }
```

If a branch or PR head moved since the owner's request, do not silently build the
new head; report the mismatch and get the commit confirmed. If any sync step
fails after acquiring the lock (fetch, ref mismatch, checkout, HEAD check or
dirty tree), release it before reporting or retrying:

```sh
ssh rusttube-vm 'rmdir ~/.rusttube-build.lock'
```

### 3. Build, package and validate inside the VM

The verified helper [tools/macos-vm/build-intel.sh](tools/macos-vm/build-intel.sh)
runs the Intel CI build recipe and bundle checks from the current clean checkout.
If the checked-out commit does not yet contain the helper, copy it first:

```sh
scp tools/macos-vm/build-intel.sh rusttube-vm:~/build-intel.sh
ssh rusttube-vm 'cd ~/rusttube && RUSTTUBE_LOCK_HELD=1 bash ~/build-intel.sh'
```

`RUSTTUBE_LOCK_HELD=1` tells the helper that the caller already holds
`~/.rusttube-build.lock` across checkout, build and retrieval: it verifies the
lock directory exists, fails if it is missing, and leaves the lock in place on
exit. Direct invocation without `RUSTTUBE_LOCK_HELD=1` still self-locks and
releases on exit for build-only use, but the full workflow must hold the lock
from checkout through verified artifact retrieval.

If `build-intel.sh` exits non-zero, stop and do not transfer or deploy any
artifact. Release the lock before reporting or retrying
(`ssh rusttube-vm 'rmdir ~/.rusttube-build.lock'`). The script clears `dist/`
before building, so a failed build leaves no stale archive or checksum.

The lock (`~/.rusttube-build.lock`) serializes checkout, build and artifact
retrieval across sessions. While it is held, do not check out another commit,
start another build or otherwise change the guest checkout. The helper captures
`SOURCE_SHA` once from the clean checkout immediately before clearing `dist/`,
and aborts if `HEAD` changes during build or packaging. Verify the transferred
`SOURCE_SHA` matches the expected commit before deploying.

The script uses `MACOSX_DEPLOYMENT_TARGET=11.0`, `RUST_TARGET=x86_64-apple-darwin`,
`RUST_TOOLCHAIN=1.101.0`, `CARGO_TARGET_DIR=target`, verifies the
`gpui-pre-apple` `runtime_shaders` feature, runs the cold/incremental
`cargo +1.101.0 build --release --locked --target x86_64-apple-darwin`, assembles
and verifies `dist/RustTube.app`, and writes `dist/RustTube-macos-x86_64.tar.gz`,
its `.sha256` and `dist/SOURCE_SHA` (the captured `SOURCE_SHA`). It requires
x86_64, CLT/SDK, the installed Rust toolchain and a clean working tree. It never
runs `cargo clean` or reinstalls the toolchain.

### 4. Transfer the artifact back to Windows

Use a fresh local directory for every transfer attempt so files from an earlier
failed download cannot satisfy later verification, and stop if `scp` fails:

```powershell
$EXPECTED_SHA = "<expected-requested-commit-sha>"
$artifactDir = Join-Path "$env:LOCALAPPDATA\Temp\opencode" (
    "rusttube-artifact-{0}-{1}" -f
    (Get-Date -Format 'yyyyMMdd-HHmmss'),
    ([guid]::NewGuid().ToString('N').Substring(0, 8))
)
New-Item -ItemType Directory -Path $artifactDir -ErrorAction Stop | Out-Null
scp rusttube-vm:/Users/build/rusttube/dist/RustTube-macos-x86_64.tar.gz `
    rusttube-vm:/Users/build/rusttube/dist/RustTube-macos-x86_64.tar.gz.sha256 `
    rusttube-vm:/Users/build/rusttube/dist/SOURCE_SHA `
    $artifactDir
if ($LASTEXITCODE -ne 0) {
    throw "scp failed with exit code $LASTEXITCODE"
}
```

Verify the transferred SHA-256 against the `.sha256` file (which matches the VM
copy) and require `SOURCE_SHA` to equal the expected requested commit in that
fresh directory before deploying:

```powershell
$expectedHash = ((Get-Content -Raw "$artifactDir\RustTube-macos-x86_64.tar.gz.sha256").Trim() -split '\s+')[0].ToLowerInvariant()
$actualHash = (Get-FileHash "$artifactDir\RustTube-macos-x86_64.tar.gz" -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualHash -ne $expectedHash) {
    throw "artifact SHA-256 $actualHash does not match $expectedHash"
}
$sourceSha = (Get-Content "$artifactDir\SOURCE_SHA").Trim()
if ($sourceSha -ne $EXPECTED_SHA) {
    throw "SOURCE_SHA $sourceSha does not match expected $EXPECTED_SHA"
}
Write-Output "Verified artifact directory: $artifactDir"
```

Keep the guest lock held through the transfer and this verification. If
transfer or verification fails, release the lock before reporting or retrying.
After the artifact is verified, release the lock:

```sh
ssh rusttube-vm 'rmdir ~/.rusttube-build.lock'
```

Only after releasing the lock may the checkout be changed or another build
started.

### Explicitly authorized physical Big Sur Mac deployment

Use the existing strict SSH access documented locally in
[tapioaali/random#131](https://github.com/tapioaali/random/issues/131) (keep the
physical Mac's hostname, user and key path in the local environment or local SSH
configuration; do not commit them). Obtain explicit authorization before
deployment to `~/Applications/RustTube Dev.app` or rollback. The helper uses no
`sudo` and does not touch `/Applications/RustTube.app`,
IINA, user data or user settings.

The deployment CLI is
[tools/macos-vm/deploy-bigsur.sh](tools/macos-vm/deploy-bigsur.sh) (coordinator
side, POSIX shell such as Git Bash or WSL) with the bash 3.2-compatible remote
helper [tools/macos-vm/deploy-bigsur-remote.sh](tools/macos-vm/deploy-bigsur-remote.sh).
Run it from Git Bash or WSL, not PowerShell. It takes the SSH host, private key
and pinned known-hosts file from flags (`--host`, `--key`, `--known-hosts`) or
from `MAC_HOST`, `MAC_KEY` and `MAC_KNOWN_HOSTS`. Git Bash and WSL do not
reliably load the Windows OpenSSH config or known-hosts file, so the script
explicitly passes `-i`, `BatchMode=yes`, `IdentitiesOnly=yes`,
`PreferredAuthentications=publickey`, `StrictHostKeyChecking=yes`,
`UserKnownHostsFile="$MAC_KNOWN_HOSTS"`, `GlobalKnownHostsFile=none`, a
bounded `ConnectTimeout` (8 seconds by default; `MAC_CONNECT_TIMEOUT` can lower
it) and bounded SSH keepalive (`ServerAliveInterval=15`,
`ServerAliveCountMax=2`). It never embeds credentials, never disables host-key
verification and never modifies the local SSH configuration. The dedicated pin
file is the only trusted host-key source; never use
`StrictHostKeyChecking=no` or accept a host key you have not verified.

After the artifact is verified in section 4, deploy the exact built commit
without rebuilding:

```sh
MAC_HOST="<user>@<bigsur-host>"
MAC_KEY="<path-to-existing-private-key>"
MAC_KNOWN_HOSTS="<path-to-existing-pinned-known-hosts-file>"
EXPECTED_SHA="<exact-40-hex-requested-commit>"
ARTIFACT_DIR="<posix-path-to-verified-artifact-dir>"
sh tools/macos-vm/deploy-bigsur.sh \
  --commit "$EXPECTED_SHA" \
  "$ARTIFACT_DIR"
```

`ARTIFACT_DIR` is an already-built artifact directory containing
`RustTube-macos-x86_64.tar.gz`, `RustTube-macos-x86_64.tar.gz.sha256` and
`SOURCE_SHA` (the exact source commit). The script also accepts an archive form
directly, which is useful for deploying an existing artifact later without
rebuilding:

```sh
sh tools/macos-vm/deploy-bigsur.sh \
  --commit "$EXPECTED_SHA" \
  "<path-to>/RustTube-macos-x86_64.tar.gz"
```

For archive form, the sibling `<archive>.sha256` is required and a sibling
`SOURCE_SHA` is verified if present; `--commit` is always required and records
the exact 40-hex source commit. Directory form requires `SOURCE_SHA` matching
`--commit`. Missing/invalid commit or checksum, mismatched `SOURCE_SHA`, archive
member paths outside `RustTube.app/`, absolute/`..` paths and link/special
archive members fail hard before any network or deployment action. The script
then transfers to a temporary location on the Mac, verifies the staged checksum
and `SOURCE_SHA`, extracts there, checks the bundle layout, `Info.plist` identity
(`CFBundleIdentifier io.github.rusttube.RustTube`, executable/package/icon
values and `LSMinimumSystemVersion 11.0`), `x86_64`-only architecture, macOS
11.0 `minos` and allowed `/usr/lib`/`/System/Library` dependencies. It stages
the replacement on the same volume, transactionally replaces the stable app and
retains one previous working deployment under
`~/Library/Application Support/RustTube Deploy/`. If the development app is
running, an explicitly authorized deployment or rollback can stop it:
verified instances are sent `SIGTERM` first with a
bounded graceful wait (default 10 seconds, allowed 1..60,
`RUSTTUBE_DEPLOY_CLOSE_TIMEOUT`), then remaining verified instances are sent
`SIGKILL` with a bounded termination-verification wait (default 5 seconds,
allowed 1..30, `RUSTTUBE_DEPLOY_FORCE_TIMEOUT`). Both timeout variables are read
on the remote Mac side only; the local `deploy-bigsur.sh` invocation and SSH do
not forward them, so they must already be present in the remote environment.
Both timeouts are validated before any signal is sent. A target is matched only
by the current user's UID, the exact executable path
`~/Applications/RustTube Dev.app/Contents/MacOS/rusttube` and its recorded
process start identity, which is rescanned immediately before each signal;
process name, bundle ID, path substrings and process groups are never used.
Normal `/Applications/RustTube.app`, IINA, lookalike processes and other users'
processes are never signaled. The helper reports `RUNNING_DEV_APP_PIDS`,
`DEV_SHUTDOWN=not-running|graceful|forced|unconfirmed` and
`CLOSED_DEV_APP=yes` when stopped. A Dev instance relaunched during the
graceful wait is included in the force phase (`SIGKILL` after bounded grace),
while a Dev instance appearing after confirmed shutdown is caught by the
pre-transaction rescan and defers. If a verified Dev instance survives the
bounded force wait, or the pre-transaction rescan finds one still running, the
operation leaves current/previous bundles and metadata unchanged and exits 2
with `DEPLOY_STATUS=deferred-running` (and `DEV_SHUTDOWN=unconfirmed` where
applicable). Process inspection errors (`ps` failure, empty/malformed scans or
ambiguous path whitespace), identity verification failures and invalid timeout
values fail hard with exit 1 (`DEPLOY_STATUS=deploy_failed` or `error-*`)
without changing bundles or metadata. User data and settings are never deleted.
If replacement verification fails, the helper restores the original bundle
layout when it can confirm the stable app is stopped. Otherwise it leaves the
transaction for recovery.

The SSH script does not launch or relaunch the app by default.
`--launch` is an explicit opt-in test/launch flag (used after deployment or
rollback) that opens the stable dev app and reports a verified `LAUNCHED_PID`.
LaunchServices `-10827` (`kLSNoExecutableErr`) failures are retried within the
same budget used to wait for the exact Dev process (remote
`RUSTTUBE_DEPLOY_LAUNCH_TIMEOUT`, default 15 seconds, allowed 1..60). After
`open` accepts the request, the helper polls for the process without opening
the app again. `deployed_launch_failed` or `rolled_back_launch_failed` exits 1
with the verified bundle and its metadata still committed.

Status and exit semantics:

| Exit | Final line | Meaning |
| --- | --- | --- |
| `0` | `DEPLOY_STATUS=deployed` or `rolled_back` | Deployment/rollback succeeded. |
| `2` | `DEPLOY_STATUS=deferred-running` | A verified Dev instance remained running or was relaunched at shutdown or the pre-transaction rescan, survived the bounded graceful-then-forced shutdown, or termination was not confirmed within the bounded force wait; current/previous bundles and metadata unchanged. |
| `3` | `DEPLOY_STATUS=skipped-unreachable` | Physical Mac asleep/offline/unreachable, including dropping out during prepare or artifact transfer; artifact preserved and no deployment applied. Build success is separate from deployment status. |
| `1` | `DEPLOY_STATUS=error-*`, `deploy_failed*` or `*_failed` | Hard error: input/artifact/config, SSH auth or host-key, non-unreachable transfer, remote verification/replacement or explicit launch failure, or process scan/identity/timeout validation error (`ps` failure, empty/malformed/ambiguous scan, invalid timeout, unconfirmed identity), including `--status` inspection failure. Auth, host-key and configuration errors are hard errors and are never reported as skipped-unreachable. |
| `1` | `DEPLOY_STATUS=recovery_completed` | The rollback invocation repaired an interrupted transaction. No new rollback or launch was performed. |

Deploying an existing artifact later is the same command: keep the verified
artifact directory (or archive plus `.sha256`) and run
`deploy-bigsur.sh --commit <exact-sha> <artifact>` without rebuilding. To check
the current and retained previous commits read-only:

```sh
sh tools/macos-vm/deploy-bigsur.sh --status
```

`--status` reports current/previous deployment metadata and running Dev app PIDs
read-only; if `ps` process inspection fails or returns empty/malformed output it
hard-fails with exit 1 and `DEPLOY_STATUS=error-status` instead of reporting an
empty running list.

`CURRENT_DEPLOYED_AT` and `PREVIOUS_DEPLOYED_AT` follow their bundles across
deployments and rollbacks. Each timestamp records the original deployment of
that artifact; a legacy record with no timestamp stays blank.

After an SSH disconnect or interrupted deploy/rollback:

1. Run `--status`. `RECOVERY_REQUIRED=yes` and `RECOVERY_LAYOUT` show the
   observed current, previous, parked and staged bundle identities (`-`
   indicates absence). Until recovery, metadata can describe the pre-swap
   bundle rather than the observed slot. Status and its preflight never write
   deployment state or signal the app.
2. If the reported layout is recoverable, rerun deploy with the verified
   artifact, or run `--rollback` to repair without applying a new swap. The
   helper acquires the deployment lock, validates the request, stops the
   verified stable-path Dev process if necessary and rescans before repair.
   An unverified swap is reversed; a verified swap with incomplete metadata
   publication is finished. If a Dev instance prevents recovery, exit 2
   leaves the pending state unchanged.
3. Check `--status` again. After `recovery_completed`, issue a fresh
   `--rollback` only if you still want the retained previous bundle. If
   `RECOVERY_ACTION=ambiguous` or the helper refuses the paths, preserve the
   bundles, metadata and journal for inspection. This includes older
   missing-current layouts where stale records cannot identify the retained
   bundle.

Deploy, rollback and repair use a kernel lock; a concurrent writer fails
without changing the deployment. Keep the lock file in place: the kernel
releases the lock when its holders exit. The swap uses adjacent same-filesystem
renames, so there is a brief window where the stable path may be absent.
The journal handles process interruption and SSH loss; it does not guarantee
durability across sudden power loss or disk failure. A killed helper can leave
an unused `work.*` scratch directory; the active journal is `transaction`.

To manually roll back to the retained previous deployment (no artifact or
commit needed; `--launch` is optional and off by default):

```sh
sh tools/macos-vm/deploy-bigsur.sh --rollback
```

Rollback swaps the retained previous app into `~/Applications/RustTube Dev.app`
and keeps the former current app as the new previous deployment. It uses the
same authorized graceful-then-forced Dev-instance shutdown and safe-defer
behavior as deployment. The stable app path is suitable for a persistent
Finder/Dock shortcut; updates replace it in place without changing
bundle identity or deleting user settings.

Prerequisites and limits: runtime libmpv discovery for normal Finder launches
is documented in [docs/macos-libmpv-discovery.md](docs/macos-libmpv-discovery.md),
including the IINA fallback added for
[tapioaali/random#143](https://github.com/tapioaali/random/issues/143);
deployment does not inject `DYLD_LIBRARY_PATH`, modify IINA/libmpv, edit
`Info.plist` identity or create a new app bundle ID. The existing IINA 1.3.5
stack and normal `/Applications/RustTube.app` remain untouched. Artifacts are
unsigned; do not disable Gatekeeper or change system-wide security settings, and
do not bypass any Gatekeeper warning. Keep the existing
`.github/workflows/macos-intel.yml` CI unchanged as the fallback.

#### Explicit test-only scratch launch (pre-#143 workaround)

The earlier scratch-deployment flow below is an explicit test-only workaround
for launching with the IINA stack and pre-#143 `DYLD_LIBRARY_PATH`; it is not
the owner updater workflow. Do not use it to replace the stable dev app,
and never overwrite existing installations or the IINA stack. Set local
variables for the existing host and key, create a new scratch directory for the
build, and choose a shell-readable POSIX path for `MAC_KNOWN_HOSTS` and
`ARTIFACT_DIR` (for example `~/.ssh/known_hosts` in Git Bash, or
`/mnt/c/Users/<user>/.ssh/known_hosts` in WSL):

```sh
MAC_HOST="<user>@<bigsur-host>"
MAC_KEY="<path-to-existing-private-key>"
MAC_KNOWN_HOSTS="<path-to-existing-pinned-known-hosts-file>"
PR_N=3
SHORT_SHA="<shortsha>"
TEST_DIR="rt-pr${PR_N}-${SHORT_SHA}"
ARTIFACT_DIR="<posix-path-to-verified-artifact-dir>"
test -f "$ARTIFACT_DIR/SOURCE_SHA" || { echo "verified artifact directory $ARTIFACT_DIR is missing or incomplete" >&2; exit 1; }
ssh -i "$MAC_KEY" -o BatchMode=yes -o IdentitiesOnly=yes \
  -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=none \
  -o UserKnownHostsFile="$MAC_KNOWN_HOSTS" "$MAC_HOST" \
  "mkdir '$TEST_DIR'" || {
  echo "scratch directory $TEST_DIR already exists or could not be created; refusing to overwrite" >&2
  exit 1
}
scp -i "$MAC_KEY" -o BatchMode=yes -o IdentitiesOnly=yes \
  -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=none \
  -o UserKnownHostsFile="$MAC_KNOWN_HOSTS" \
  "$ARTIFACT_DIR/RustTube-macos-x86_64.tar.gz" \
  "$ARTIFACT_DIR/RustTube-macos-x86_64.tar.gz.sha256" \
  "$MAC_HOST:$TEST_DIR/" || exit 1
ssh -i "$MAC_KEY" -o BatchMode=yes -o IdentitiesOnly=yes \
  -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=none \
  -o UserKnownHostsFile="$MAC_KNOWN_HOSTS" "$MAC_HOST" \
  "cd ~/$TEST_DIR && shasum -a 256 -c RustTube-macos-x86_64.tar.gz.sha256 && tar -xzf RustTube-macos-x86_64.tar.gz" || exit 1
```

Launch in the logged-in desktop session with the read-only IINA 1.3.5 stack
(`IINA_STACK="$HOME/rt133.4yNdUv/stack"` on the verified Mac; see
[tapioaali/random#131](https://github.com/tapioaali/random/issues/131)):

```sh
TEST_DIR="rt-pr3-<shortsha>"
cd ~/"$TEST_DIR" || exit 1
export IINA_STACK="$HOME/rt133.4yNdUv/stack"
DYLD_LIBRARY_PATH="$IINA_STACK" STREAMTUBE_PERF=1 \
  ./RustTube.app/Contents/MacOS/rusttube
```

Confirm the process stays alive, the log shows `first frame`/`window open`/mpv
playback without dyld, signing or unavailable-API errors, and `lsof -p <pid>`
shows the IINA stack's `libmpv.2.dylib`, `libavcodec` and `libavformat` rather
than another installation. (RustTube's perf log may print candidate path
`/opt/homebrew/lib/libmpv.2.dylib`; when `/opt/homebrew` is absent, dyld resolves
the basename from `DYLD_LIBRARY_PATH` to the IINA stack copy.) Stop the test
process afterward unless the owner asks to leave it open.

## WSL2 KVM module loading and recovery

Verified on this host (Windows build 26300.10253, WSL 3.0.5.0, kernel
6.18.58.1-microsoft-standard-WSL2, Docker Desktop 4.103.0, AMD Ryzen 7 5800X) on
2027-01-02.

### Diagnosis

The WSL kernel is built with `CONFIG_KVM=m`, `CONFIG_KVM_AMD=m` and
`CONFIG_KVM_INTEL=m` and ships the modules under
`/lib/modules/6.18.58.1-microsoft-standard-WSL2/kernel/arch/x86/kvm/`. Since WSL
2.5.1, kernel modules are distributed in a separate virtual drive, and WSL only
auto-loads the default modules (`tun`, `ip_tables`, `br_netfilter`) at VM
startup. Additional modules must be configured in `%USERPROFILE%\.wslconfig` or
loaded manually per boot.

Without that configuration the observed failing state was: `/dev/kvm` did not
exist in `docker-desktop`; `kvm` was absent from `/proc/misc`; no `kvm` or
`kvm_amd` module appeared in `/proc/modules` or `/sys/module`; the CPU still
exposed `svm` on all 16 logical CPUs; and `dmesg` reported
`Hyper-V: Nested features: 0x4a0000`. Because the module never loaded, there was
no KVM initialization error in the kernel log. Retrying `docker start macos`
cannot fix this state and always fails with
`error gathering device information while adding custom device "/dev/kvm": no
such file or directory`. Loading the existing module with
`wsl -d docker-desktop -- modprobe kvm_amd` succeeds immediately, logs
`kvm_amd: Nested Virtualization enabled` / `Nested Paging enabled` / Hyper-V TLB
messages, creates `/dev/kvm` (character device 10:232) and reports
`/sys/module/kvm_amd/parameters/nested` as `1`.

This is distinct from a startup readiness race (host `/dev/kvm` appears shortly
after VM boot) and from the AMD nested-virtualization regression reported after
Windows update KB5127648, which presents as no `svm` in `/proc/cpuinfo`,
`Hyper-V: Nested features: 0x0`, and `modprobe kvm_amd` failing with
`SVM not supported by CPU`. At recovery time no relevant Windows, WSL or Docker
Desktop update was observed around the failure; the loaded module is ephemeral
and was absent after the WSL VM/Windows restart because no persistent
`loadKernelModules` setting existed.

### Read-only diagnostics

Run from PowerShell without starting or retrying the container:

```powershell
wsl --version
wsl -l -v
wsl -d docker-desktop -- sh -c 'ls -l /dev/kvm; grep -i kvm /proc/misc; grep -E "^(kvm|kvm_amd|kvm_intel) " /proc/modules; grep -c svm /proc/cpuinfo; dmesg | grep -iE "kvm|Nested features" | tail -20'
docker inspect macos --format '{{.State.Status}} {{json .HostConfig.Devices}}'
```

### Recovery procedure

1. If `/dev/kvm` is missing, `/proc/misc` has no `kvm`, and `svm` (AMD) or
   `vmx` (Intel) is exposed, load the existing module without touching
   container or volume state:

   ```powershell
   wsl -d docker-desktop -- modprobe kvm_amd   # kvm_intel on Intel
   wsl -d docker-desktop -- ls -l /dev/kvm
   ```

   This is immediate but temporary across `wsl --shutdown` or a Windows reboot.
2. Make loading persistent with the documented WSL setting in
   `%USERPROFILE%\.wslconfig` (create the file if absent and preserve any
   existing unrelated entries):

   ```ini
   [wsl2]
   loadKernelModules=kvm_amd
   ```

   Use `kvm_intel` on an Intel host. Do not set other WSL options as part of this
   recovery.
3. Optional, owner-approval-gated cold-start verification. Stopping Docker
   Desktop or running `wsl --shutdown` restarts the entire WSL2 environment, so
   agents must not run these commands and they are not required for routine
   recovery. Only if the owner explicitly approves and performs the cold start
   after confirming no unrelated containers or WSL distros have active work,
   the owner can run:

   ```powershell
   # Owner-performed only; requires explicit owner approval.
   docker desktop stop
   wsl --shutdown
   docker desktop start
   wsl -d docker-desktop -- sh -c 'ls -l /dev/kvm; grep -E "^(kvm|kvm_amd) " /proc/modules; cat /sys/module/kvm_amd/parameters/nested'
   ```

   Expected: `/dev/kvm` exists, `kvm_amd` and `kvm` are loaded, `nested` is `1`,
   and `dmesg` shows `kvm_amd: Nested Virtualization enabled`. On the verified
   owner-performed cold restart the module loaded and `/dev/kvm` appeared at
   about 0.45s of VM boot, before any container start. Without this optional
   owner check, the `.wslconfig` setting takes effect on the next
   owner-initiated WSL/Docker Desktop/Windows restart.
4. Start the existing container and verify real KVM usage plus build readiness:

   ```sh
   sh tools/macos-vm/ensure-build-vm.sh
   docker exec macos sh -c 'ls -l /dev/kvm'
   ```

   While the container runs, QEMU launches with `-accel kvm -enable-kvm` and
   `/proc/modules` shows nonzero use counts for `kvm_amd`/`kvm`. The helper
   reports `BUILD_VM_STATUS=ready` only after guest SSH and build readiness
   checks pass.
5. If `svm`/`vmx` is absent, `dmesg` reports `Hyper-V: Nested features: 0x0`,
   or `modprobe` fails with `SVM not supported by CPU`, stop: this is a
   host/hypervisor nested-virtualization issue (for example the KB5127648
   regression) and needs owner-approved Windows update investigation, not a
   container or WSL module workaround.

Never recreate or delete the existing `macos` container or `macos-data` volume,
reset Docker Desktop, unregister WSL distros, or repeatedly retry `docker start`
while host `/dev/kvm` is missing. Only the owner may perform the optional
cold-start verification in step 3; agents must never run `wsl --shutdown`,
terminate WSL distros, or stop/start Docker Desktop to test this setting.

## Troubleshooting

- **Docker engine unavailable:** allow sufficient time for Docker Desktop and
  its WSL2 virtualization environment to initialize; a cold start or VM restart
  can take minutes, and `docker info` may respond before virtualization devices
  are ready. Use `sh tools/macos-vm/ensure-build-vm.sh` for a bounded wait and
  retries. If it still reports `BUILD_VM_STATUS=not-ready`, collect
  non-destructive diagnostics before declaring a blocker: `docker info`,
  `docker ps -a --filter name=macos`, `docker inspect macos`, `docker logs macos`,
  `wsl -l -v`, whether `/dev/kvm` exists in the `docker-desktop` distro
  (`wsl -d docker-desktop -e sh -c 'ls -l /dev/kvm'` when the engine is
  running), and Docker Desktop log/VM init-log timestamps. Do not restart the
  entire WSL2 environment or change BIOS/Hyper-V/WSL/Docker settings yourself;
  apart from the documented narrow KVM module recovery, stop and ask the owner
  only after bounded retries and diagnostics show a persistent problem, and do
  not assume a root cause from a single error.
- **Container not running or missing:** `docker ps -a --filter name=macos`; use
  `ensure-build-vm.sh` or, after confirming host `/dev/kvm` exists, start an
  existing stopped container with `docker start macos` and wait for SSH/build
  readiness. A startup error such as
  `error gathering device information while adding custom device "/dev/kvm":
  no such file or directory` is only a transient readiness race if host
  `/dev/kvm` appears after a bounded wait and the VM log shows `kvm_amd`
  initializing; the helper waits for host `/dev/kvm` before attempting container
  start. If host `/dev/kvm` is absent because the WSL KVM module is not loaded,
  follow [WSL2 KVM module loading and recovery](#wsl2-kvm-module-loading-and-recovery)
  and do not retry `docker start`; never recreate the container or delete
  `macos-data` to fix startup. If the container or volume is missing, treat it
  as owner-approved recovery and check `docker logs macos` first.
- **KVM missing:** distinguish the persistent WSL module state from a container
  configuration problem. Check `wsl -d docker-desktop -e sh -c 'ls -l /dev/kvm; grep -i kvm /proc/misc; grep -E "^(kvm|kvm_amd) " /proc/modules'`
  and whether `svm`/`vmx` and `Hyper-V: Nested features` are present. Missing
  device plus unloaded modules with `svm`/`vmx` present is the documented WSL
  module-loading recovery above (temporary `modprobe` or persistent
  `loadKernelModules` in `.wslconfig`); missing `svm`/`vmx` with
  `Nested features: 0x0` is a host nested-virtualization issue requiring owner
  approval, not a container workaround. If the container is running but logs
  show `/dev/kvm` missing/exit 88, or `docker inspect macos` shows the container
  lacks `--device=/dev/kvm`, that is a container configuration problem;
  creating a replacement container needs owner approval.
- **SSH unavailable:** verify Docker Desktop and `macos` are running, the proxy
  script exists at `/storage/stdio_proxy.py`, and Docker CLI is on Windows
  `PATH`. Use `ensure-build-vm.sh` to wait for guest boot and SSH/build
  readiness with bounded retries. Test guest port 22 from the container with
  `docker exec macos python3 -c "import socket; s=socket.create_connection(('172.30.0.2',22),3); print(s.recv(64))"`.
  For key failures, check guest `~/.ssh` mode 700 and `authorized_keys` mode 600,
  the configured `IdentityFile`, and the pinned known-host entry. Wait for guest
  boot after a container restart and gather these diagnostics before declaring
  SSH blocked.
- **Insufficient memory:** the guest is allocated 4 GiB inside a Docker Desktop
  VM with about 8 GiB total. Check `docker stats --no-stream macos`, guest
  `vm_stat`/`sysctl vm.swapusage`, and avoid concurrent heavy host workloads. Do
  not change `RAM_SIZE`/container resources or host settings without owner
  approval; avoid unnecessary parallel builds.
- **Build failures:** run `xcode-select -p`, `xcrun --show-sdk-version` and
  `xcrun clang --version`; verify the commit's `Cargo.lock` and the pinned
  `RUST_TOOLCHAIN`/`RUST_TARGET`; re-run the feature check for
  `gpui-pre-apple feature "runtime_shaders"`. Do not patch production code or CI
  to make the experiment pass, and do not run `cargo clean` unless the owner
  approves; preserve logs and report missing dependencies or SDK/toolchain
  errors. Remember `xcodebuild -version` failing is expected under CLT-only.

GitHub Actions (`macos-intel.yml`) remains available as a fallback and for
upstream compatibility checks; prefer the local environment for routine Intel
macOS development and testing.
