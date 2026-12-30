# Agent notes

## Intel macOS builds

Before building, packaging, deploying, testing or troubleshooting the Intel
macOS app, read [DOCKER-BUILD.md](DOCKER-BUILD.md).

Use the existing local Docker-based macOS build environment (`ssh rusttube-vm`)
for routine Intel macOS development and testing instead of waiting for
GitHub-hosted runners. Preserve the VM storage and Cargo build cache, and follow
the routine authorization boundaries documented in `DOCKER-BUILD.md`. Keep
GitHub Actions available as a fallback and for upstream compatibility checks.
