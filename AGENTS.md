# Agent notes

## Intel macOS builds

Before building, packaging, deploying, testing or troubleshooting the Intel
macOS app, read [DOCKER-BUILD.md](DOCKER-BUILD.md).

Use the existing local Docker-based macOS build environment (`ssh rusttube-vm`)
for routine Intel macOS development and testing instead of waiting for
GitHub-hosted runners. Preserve the VM storage and Cargo build cache, and follow
the routine authorization boundaries documented in `DOCKER-BUILD.md`. Keep
GitHub Actions available as a fallback and for upstream compatibility checks.

Routine deployment to the physical Big Sur Mac is authorized only for the
stable development app at `~/Applications/RustTube Dev.app` when the Mac is
reachable, using `sh tools/macos-vm/deploy-bigsur.sh --commit <exact-40-hex>
<artifact-dir|archive>` with the existing local SSH host/key/known-hosts values
supplied via flags or `MAC_HOST`/`MAC_KEY`/`MAC_KNOWN_HOSTS` (never commit
credentials or disable host-key checking). The script does not use `sudo` or
modify `/Applications/RustTube.app`, IINA, user data/settings, and it does not
launch the app unless `--launch` is explicitly requested. `--rollback` restores
the one retained previous development build; `--status` reports current and
previous commits read-only. An unreachable/asleep Mac exits 3 with
`DEPLOY_STATUS=skipped-unreachable` and preserves the artifact (build success is
separate); auth/host-key/config errors are hard failures. Normal Finder-launch
libmpv discovery, including the IINA fallback added for #143, is documented in
[docs/macos-libmpv-discovery.md](docs/macos-libmpv-discovery.md); never bypass
Gatekeeper or system security settings. See `DOCKER-BUILD.md` for artifact
forms, exact status/exit semantics, manual rollback and the existing test-only
scratch/`DYLD_LIBRARY_PATH` workaround.
