# Intel Dev redistribution notice remediation (#166)

This document describes the owner-directed "Remediate notices and rebuild"
implementation for the Intel macOS Dev archive. It supersedes only the notice
distribution gap recorded in the historical
[f6de0f7 inventory](macos-intel-dev-redistribution-166.md); that inventory and
its [crate TSV](macos-intel-dev-redistribution-166-crates.tsv) remain historical
evidence for the retained `f6de0f7` archive and that older artifact is still not
claimed to be notice-complete.

## Checked-in notice bundle

The source-controlled notice bundle is under
[`third_party/notices/`](../third_party/notices/). It is copied byte-for-byte
into `RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/` by
`tools/macos-vm/build-intel.sh` and contains:

- `THIRD-PARTY-NOTICES.txt` — human-readable third-party notice, attribution,
  change-statement and source-availability summary, including the asset rights
  review item and excluded separate-stack statement.
- `COMPONENTS.tsv` — machine-readable mapping for all 444 active locked Cargo
  packages (375 runtime, 30 proc-macro, 39 build) plus vendored GPUI, native
  embedded inputs, embedded assets and excluded components. Every row records
  license expression, selected distribution option, license/notice files,
  source availability, repository, lock checksum/features and authors/notes.
- `LICENSES/` — verbatim unique license files from the locked crates.io
  packages plus generated standard MIT/Apache-2.0/Zlib notices for the 43
  package versions that publish no separate license file (using their locked
  authors/repository metadata).
- `LICENSES-INDEX.tsv` — provenance index for every license file.
- `VENDOR/` — exact `LICENSE-APACHE`, `PATCHES.md` and the embedded modified
  `src/shaders.metal` for the modified vendored GPUI (`gpui-pre`) and GPUI Apple
  (`gpui-pre-apple`, `runtime_shaders`) components.
- `NOTICES/` — named copies for Lucide ISC (`LICENSE-LUCIDE`), QuickJS MIT,
  rusqlite/libsqlite3-sys MIT, the SQLite 3.54.1 public-domain blessing, all six
  ring/BoringSSL/fiat/once_cell license texts, and the GPUI attribution/change
  statement.
- `SOURCE/option-ext-0.2.0/` — complete unchanged corresponding source for the
  runtime MPL-2.0 component (Cargo manifests, README, MPL license, cargo VCS
  metadata, `src/lib.rs`, `src/impl.rs`), alongside crates.io and upstream
  source URLs. `cbindgen` 0.28.0 is MPL-2.0 but build-only and not distributed;
  its license text is still included in `LICENSES/`.
- `MANIFEST.tsv` — sorted `path`, `bytes`, `sha256` list of every payload file
  except itself.

The bundle deliberately keeps IINA/libmpv/mpv/FFmpeg/Vulkan/MoltenVK out of the
archive and makes no compliance claim for that separate local runtime stack.
Repository brand/logo assets, the generated `rusttube.icns`, inline SVG paths
and localization data are recorded with their factual provenance under the root
MIT license; no separate third-party asset license was found, so the owner must
confirm authorship/rights and any attribution during redistribution review.

## Generation and verification

Inside the Intel macOS build VM from a clean checkout with the locked registry
sources present, regenerate or check the bundle deterministically with:

```sh
/usr/bin/python3 tools/macos-vm/generate-third-party-notices.py \
  --registry-src "$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f" \
  --check
```

The generator asserts the exact 444-package inventory and scope counts
(375/30/39), includes every active crate license file verbatim with text line
endings normalized to LF, generates the standard notices for packages without
license files, and writes only deterministic LF bytes. Regenerate when the locked active dependency inventory
changes; review the diff and rebuild/re-review the exact new archive.

Verification is layered:

- `build-intel.sh` verifies the checked-in bundle against `MANIFEST.tsv`, rejects
  links/special files/extra or missing files, copies the exact LF bytes into
  `Contents/Resources/THIRD-PARTY-NOTICES/`, and verifies the copied bundle.
- `publish-dev.py` reads `third_party/notices/` from the exact Git source
  revision via `git archive`, validates the manifest and source hashes, builds
  the archive allowlist from that manifest plus the existing base members, and
  requires every archive member and every notice file to match the exact source
  revision bytes. It still verifies the base LICENSE/SmartTube/ExoPlayer notices
  and embedded source revision as before.
- `update-dev.rb` fetches
  `https://raw.githubusercontent.com/tapioaali/RustTube/<sha>/third_party/notices/MANIFEST.tsv`
  for the exact selected source revision (after verifying the release tag), then
  verifies the archive manifest byte-for-byte, the full dynamic member
  allowlist, every notice file's size and SHA-256, and rejects missing, extra,
  tampered or malformed notices.
- `deploy-bigsur-remote.sh` additionally validates the notice bundle directory,
  manifest rows, file sizes/hashes and exact file inventory before accepting a
  staged/candidate/previous bundle. For migration from pre-notice deployments
  (for example `48082f1` / `e3a1c64`), a completely absent
  `THIRD-PARTY-NOTICES` directory is tolerated only while verifying existing,
  retained-previous, rollback-installed or launch-failure rollback bundles.
  Candidate, incoming and newly installed deploy bundles remain strictly
  verified, and any existing/previous notice directory that is present
  (including a linked or non-directory path) is still validated fully.

Focused tests cover valid archives plus missing notice files, same-size payload
tampering, tampered manifests, extra members, malformed manifests and the
source-revision manifest URL in the Python, Ruby and shell suites.

## Publication and Desktop updater implications

The publisher's `--redistribution-approval` gate is unchanged. Publication of
the rebuilt archive still requires the owner's explicit review and approval
record for the exact new source `sha` and new `archive_sha256`; do not pass the
historical draft record or fabricate approval. The old `f6de0f7` archive and its
retained staging remain historical and are not declared compliant by this
remediation.

`update-dev.rb` and `deploy-bigsur-remote.sh` changed for the new notice
contract. After merge and owner approval of the new release, the three Desktop
updater files on the physical Intel Big Sur Mac must be synchronized from the
new trusted source revision under the existing one-time authorization before
testing the new archive, because the previously installed updater rejects the
new notice bundle members. The deploy helper's exit cleanup removes the shared
stage directory on failure, so `update-dev.rb` now tolerates the stage already
being gone (no masking `ENOENT`) and reports the original local-update failure.
No physical Mac changes were made by this remediation branch.
