# Intel Dev archive redistribution inventory (#166)

This is a factual dependency, notice and embedded-asset inventory for the exact
retained Intel Dev archive built from `tapioaali/RustTube` revision
`f6de0f756a00c82e2ac485d01a224c8b007cc378`. It records what is in the archive and
what obligations and notice gaps were observed. It is not legal advice and it is
not an owner approval or a compliance certification. The publication gate
remains closed until the owner decides on the review and supplies an explicit
approval record.

## Exact artifact and build provenance

| Field | Value |
| --- | --- |
| Repository / revision | `tapioaali/RustTube` at `f6de0f756a00c82e2ac485d01a224c8b007cc378` |
| Retained archive (Windows host) | `C:\Users\steph\AppData\Local\RustTube Intel Dev\f6de0f756a00c82e2ac485d01a224c8b007cc378\RustTube-macos-x86_64.tar.gz` |
| Size | `18,209,001` bytes |
| SHA-256 | `89d35149b6c53f6b1011ea5abf80f2f4fb5df01ffd5c0b7be3874eba7c82bb07` |
| Manifest | schema `1`, channel `dev-macos-intel`, target `x86_64-apple-darwin`, minimum OS `11.0`, sequence `2` |
| Build recipe | `tools/macos-vm/build-intel.sh` with Rust `1.101.0`, `MACOSX_DEPLOYMENT_TARGET=11.0`; `cargo +1.101.0 build --release --locked --target x86_64-apple-darwin` |
| Verified at source | `cargo +1.101.0 tree --locked --offline --target x86_64-apple-darwin -e normal,build --prefix none` and `cargo +1.101.0 metadata --locked --offline --format-version 1 --filter-platform x86_64-apple-darwin` in an isolated VM scratch copy of `f6de0f7` |
| Archive verification | `publish-dev.py` allowlist/notices check and Ruby `RustTubeDev.verify_archive(path, f6de0f7...)` both pass on a verified VM scratch copy of the exact archive |

The VM scratch copy was created outside the persistent guest checkout; the
guest checkout was not switched or modified during this inventory. The exact
archive was transferred to a new VM scratch directory and verified as
`89d35149...` (18,209,001 bytes) before verification.

### Archive members

Every member is under `RustTube.app/`; no links, special files, unexpected
members or trailing data are present. Text hashes below are the LF Git-blob
bytes at `f6de0f7` and match the archive byte-for-byte.

| Member | Bytes | SHA-256 |
| --- | ---: | --- |
| `RustTube.app/Contents/MacOS/rusttube` | 45,795,040 | `e5b7688d9f6967bf144bae960fa009e259b7623990cae9f64cf5875ab80c4690` |
| `RustTube.app/Contents/Info.plist` | 1,410 | `97e3a7c3433746ac9e2d8d31d21990114437a816e4247f01740424a4f92640ed` |
| `RustTube.app/Contents/Resources/rusttube.icns` | 1,427,072 | `caaef1b95d46af107968022cfb17bd6b1c00227bbdbb90dec71b2c3780267e9b` |
| `RustTube.app/Contents/Resources/SOURCE_SHA` | 41 | `6fca5b338bea7ddede5e819c83973cbcbbde40c0f3e5d5e688561b366a91b731` |
| `RustTube.app/Contents/Resources/LICENSE` | 1,073 | `9617884f427e262539d7af81b64b392ed663ad03a99e09ee3c52c220da012dd0` |
| `RustTube.app/Contents/Resources/LICENSE-ExoPlayer-Apache-2.0` | 11,358 | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `RustTube.app/Contents/Resources/LICENSE-SmartTube-MIT` | 1,072 | `8e3cfc52890feae676fa35c38bf939d9d386a341d7c21a323937b5a9f87dc70d` |

The three notice files in the archive match `git show f6de0f7:<source path>`
byte-for-byte: `LICENSE`, `third_party/smarttube-subtitles/LICENSE-ExoPlayer-Apache-2.0`
and `third_party/smarttube-subtitles/LICENSE-SmartTube-MIT`.

### Executable inspection

- Thin x86_64 Mach-O executable; `file` reports
  `Mach-O 64-bit executable x86_64`; `lipo -archs` reports `x86_64`; `LC_BUILD_VERSION`
  reports `platform MACOS`, `minos 11.0`, `sdk 15.2`; `codesign -dv` reports
  `code object is not signed at all`.
- `otool -L` names only Apple system frameworks and libraries: `CoreFoundation`,
  `IOKit`, `MediaPlayer`, `OpenGL`, `CoreServices`, `ApplicationServices`,
  `CoreVideo`, `Carbon`, `AppKit`, `Foundation`, `libSystem`, `libobjc`,
  `UserNotifications`, `CoreText`, `Security`, `CoreGraphics`, `CoreData`,
  `CoreImage`, `CloudKit`, `QuartzCore`, `UniformTypeIdentifiers`, `Metal`,
  `IOSurface`, `libiconv`, `ColorSync`. There are no bundled third-party
  dylibs and no `libmpv`, `mpv`, FFmpeg, IINA, Vulkan, MoltenVK or ShaderCache
  members or load commands.
- Binary strings confirm components embedded into the executable:
  `SQLite format 3` and `3.54.1`; `QuickJS`/`QuickJS-ng`; `#include <metal_stdlib>`;
  `icons/accessibility.svg`; and `1,830` occurrences of `viewBox="0 0 24 24"`
  (the embedded Lucide/GPUI Kit SVG catalog). Strings do not contain the
  yt-dlp/ejs solver bodies (`jsc=function` count 0; only filenames and the
  release URL appear), and do not contain bundled font bytes; `Lilex` and
  `IBM Plex Sans` appear only as font names/asset-key strings.
- `tools/macos-vm/build-intel.sh` also rejects any linked dependency outside
  `/usr/lib/` and `/System/Library/`, which is consistent with the `otool -L`
  result above.

## Active locked Cargo dependencies and features (x86_64-apple-darwin)

`cargo tree --locked --offline --target x86_64-apple-darwin -e normal,build`
resolves **444** active locked packages from `Cargo.lock` (which locks 824
packages for all platforms/features). Classification in the companion TSV:

| Scope | Count | Meaning |
| --- | ---: | --- |
| `runtime` | 375 | Active normal dependency closure excluding proc-macro crates; compiled/linked into the Intel executable (including the path packages `rusttube`, `vendor/gpui-pre`, `vendor/gpui-pre-apple`). |
| `proc-macro` | 30 | Compile-time procedural-macro crates invoked by rustc; not linked as runtime code. |
| `build` | 39 | Build-dependency/build-script closure; runs on the build host and is not distributed in the app archive. |

All 444 active packages have a Cargo SPDX license expression; none lacked one.
Provenance is 441 crates.io registry packages locked by `Cargo.lock` checksum
and 3 repository path packages (`rusttube` root MIT; `vendor/gpui-pre` and
`vendor/gpui-pre-apple`, both Apache-2.0). No active `NOTICE`, `NOTICE.*` or
`NOTICE-*` file was found in the guest Cargo registry source scan. Some crates
contain `LICENSE*`, `COPYING*` or `COPYRIGHT` files, including ones for GPUI,
Lucide, rusqlite/libsqlite3-sys, QuickJS, ring, encoding_rs, Unicode,
webpki-roots, option-ext and zed-font-kit; none of those crate license files
are archive members.

The full machine-readable inventory of every active package (name, version,
scope, Cargo license expression, exact active features, repository, source and
`Cargo.lock` checksum) is in
[macos-intel-dev-redistribution-166-crates.tsv](macos-intel-dev-redistribution-166-crates.tsv).
License-expression counts across the 444 active packages are:

| License expression | Packages |
| --- | ---: |
| `MIT OR Apache-2.0` | 194 |
| `MIT` | 70 |
| `Apache-2.0 OR MIT` | 45 |
| `MIT/Apache-2.0` | 23 |
| `Apache-2.0` | 22 |
| `Unicode-3.0` | 22 |
| `Zlib OR Apache-2.0 OR MIT` | 18 |
| `MIT OR Apache-2.0 OR Zlib` | 4 |
| `Apache-2.0/MIT` | 2 |
| `MIT / Apache-2.0` | 2 |
| `MIT OR Zlib OR Apache-2.0` | 2 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 |
| `BSD-3-Clause OR Apache-2.0` | 2 |
| `0BSD` | 2 |
| `Zlib` | 2 |
| `Unlicense OR MIT` | 6 |
| `Unlicense/MIT` | 2 |
| `MPL-2.0` | 2 |
| `BSD-3-Clause` | 6 |
| `ISC` | 3 |
| `BSD-2-Clause` | 1 |
| `Apache-2.0 AND ISC` | 1 |
| `Apache-2.0 OR BSL-1.0` | 1 |
| `Apache-2.0 OR ISC OR MIT` | 1 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 1 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 2 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `BSD-2-Clause OR MIT OR Apache-2.0` | 1 |
| `CC0-1.0` | 1 |
| `CDLA-Permissive-2.0` | 1 |
| `MIT OR BSD-3-Clause` | 1 |

### Notable license notices / obligations observed

The archive currently ships only the three notice files listed above. The
following obligations arise from active components; the archive does not carry
a combined third-party notice bundle.

| Component / license group | Active examples | Observed obligation | How satisfied in current archive |
| --- | --- | --- | --- |
| MIT (single and dual-option groups) | `rquickjs`, `rquickjs-core`, `rquickjs-sys`, `rusqlite`, `libsqlite3-sys`, `rust-embed*`, `rust-i18n*`, `tracing*`, `fontdb`, `rustybuzz`, `taffy`, `tiff`, `objc2*`, `serde` dual options, etc. | Retain copyright notice and permission text in copies/substantial portions. | Only RustTube's own MIT `LICENSE` and SmartTube's `LICENSE-SmartTube-MIT` are shipped; no per-crate MIT notices for the other crates are shipped. |
| Apache-2.0 (single and dual-option groups) | `gpui-base`, `gpui-component`, `gpui-kit`, `gpui-kit-assets`, `gpui-pre*`, `similar`, `unicode-linebreak`, plus dual-option crates and `ring` (Apache part) | Include Apache License 2.0 copy; retain copyright/patent/NOTICE attribution; state changes for modified files. | `LICENSE-ExoPlayer-Apache-2.0` ships the Apache-2.0 license text for ExoPlayer, but no GPUI/Zed/gpui-kit copyright/NOTICE attribution, no vendor `LICENSE-APACHE` copy, and no change statement for patched vendored files are in the archive. |
| BSD-2/BSD-3 | `arrayref`, `exr`, `instant`, `lebe`, `subtle`, `tiny-skia`, `tiny-skia-path`, `av1-grain`-style options, `encoding_rs` (`... AND BSD-3-Clause`), etc. | Retain copyright notice, conditions and disclaimer. | No separate BSD notice bundle is shipped. |
| ISC | `libloading`, `untrusted`, `rustls-webpki`, `ring` (ISC part), Lucide icons in `gpui-kit-assets` | Retain copyright and permission notice. | No ISC notice bundle is shipped; `LICENSE-LUCIDE` (ISC, Copyright 2026 Lucide Icons and Contributors) is not shipped. |
| `Apache-2.0 AND ISC` | `ring 0.17.14` (BoringSSL-derived C/assembly, fiat-crypto, once_cell polyfill) | Satisfy both Apache-2.0 and ISC notice/license terms; retain `LICENSE`, `LICENSE-BoringSSL`, `LICENSE-other-bits`, `third_party/fiat/LICENSE` and once_cell notices. | None of the ring license files are shipped. |
| MPL-2.0 | `option-ext 0.2.0` (runtime); `cbindgen 0.28.0` (build-only) | Include MPL-2.0 license text and make source available for MPL-covered files (and modifications); build-only cbindgen is not present in the app runtime. | No option-ext source or license text is shipped; cbindgen is not distributed. |
| Unicode-3.0 | 22 ICU4X crates plus `unicode-ident`/`unicode-properties` combined expressions | Retain Unicode copyright/permission notice. | No Unicode license text/notice bundle is shipped. |
| `Zlib`, `0BSD`, `CC0-1.0`, `CDLA-Permissive-2.0`, `Unlicense OR MIT`/`Unlicense/MIT`, `BSL-1.0` option, Apache/LLVM exception option | `foldhash`, `slotmap`, `enum-iterator*`, `notify`, `webpki-roots`, six `Unlicense OR MIT`, two `Unlicense/MIT`, etc. | Depending on the chosen alternative, retain attribution/license text or rely on public-domain/dedication terms. `webpki-roots` carries a `LICENSE` file (CDLA-Permissive-2.0); dual-option crates require choosing an applicable option for distribution. | No corresponding notice bundle or explicit license choices are recorded/shipped in the archive. |

**Factual notice finding:** the exact archive is not notice-complete against
the active locked inventory above. The publisher's existing allowlist includes
only RustTube's MIT license plus the SmartTube and ExoPlayer files. Adding a
third-party notice/license/source bundle, or relying on the owner's review of
any alternative disposition, requires an explicit owner compliance decision.
The publisher gate validates only that `sha`, `archive_sha256` and a nonblank
`inventory_review` are present; it does not establish compliance.

## Vendored code (repository patches active on macOS)

Only the repository path packages listed by `cargo tree` are active on
`x86_64-apple-darwin`: `rusttube` (root, MIT, `LICENSE` shipped) and the two
vendored crates below. The other vendored directories in `Cargo.toml`
(`gpui-pre-linux`, `gpui-pre-wgpu`, `gpui-pre-windows`, `xim-ctext`) are
inactive for this target and are not compiled/embedded in the Intel archive.

### `vendor/gpui-pre` 0.3.12

- Provenance: copy of crates.io `gpui-pre 0.3.12` (Zed `gpui` crate snapshot,
  `zed-rev d2a4fb6...`), Apache-2.0; repository path with local patches
  documented in `vendor/gpui-pre/PATCHES.md`.
- Active features: `default`, `font-kit`, `wayland`, `windows-manifest`, `x11`
  (target-specific code is compiled for macOS as resolved by Cargo).
- License file in repository: `vendor/gpui-pre/LICENSE-APACHE` (Git-blob bytes
  10,768, SHA-256 `752daf2fb234ca4a1fa372c073fe127f44b7b90fd2529ae44273a64f9d53da7a`);
  not shipped in the archive. Patch/change statement is in `PATCHES.md`, not
  shipped.

### `vendor/gpui-pre-apple` 0.3.12 (`runtime_shaders`)

- Provenance: copy of crates.io `gpui-pre-apple 0.3.12` (Zed `gpui_apple`
  crate snapshot, `zed-rev d2a4fb6...`), Apache-2.0, with the Stream Tube macOS
  IOSurface/Metal composition patch documented in
  `vendor/gpui-pre-apple/PATCHES.md`.
- Active features verified by `cargo tree -e features`: `default`, `font-kit`,
  `runtime_shaders`. `build-intel.sh` explicitly greps for
  `gpui-pre-apple feature "runtime_shaders"`.
- `runtime_shaders` behavior: `build.rs` generates `scene.h` with cbindgen from
  `vendor/gpui-pre-apple/src/metal_renderer.rs` and the vendored
  `vendor/gpui-pre-apple/vendor/gpui/src/{scene,geometry,color,window,platform}.rs`,
  then writes `OUT_DIR/stitched_shaders.metal` by concatenating that header with
  `src/shaders.metal`. `metal_renderer.rs` embeds the stitched source using
  `include_str!(concat!(env!("OUT_DIR"), "/stitched_shaders.metal"))`.
  `src/shaders.metal` (Git-blob bytes 50,218, SHA-256
  `436647169d914d26092fcf3bfd4020a6638a97d1ea3b39466fd2d4641d1c219e`)
  is therefore embedded into the executable; `strings` confirms
  `#include <metal_stdlib>`.
- License file in repository: `vendor/gpui-pre-apple/LICENSE-APACHE` (same
  10,768-byte Apache-2.0 text, SHA-256 `752daf...`); not shipped. The
  associated `PATCHES.md` and change statement are not shipped. The vendored
  `vendor/gpui/src/*.rs` files are used at build time for the generated shader
  header and are part of the same Apache-2.0 source provenance.

## Native / statically compiled inputs

| Input | Provenance / lock | License and notice requirement | In archive? |
| --- | --- | --- | --- |
| `rusqlite` 0.43.0 + `libsqlite3-sys` 0.40.0, features `bundled` | crates.io locked checksums; `libsqlite3-sys` builds bundled `sqlite3/sqlite3.c` (SQLite 3.54.1, Fossil check-in `555e07ef...`) and `sqlite3.h`; `src/libsqlite3-sys-0.40.0/LICENSE` is MIT (Copyright (c) 2014 The rusqlite developers) | SQLite public-domain dedication/blessing; retain rusqlite MIT notice/license. Binary strings confirm `SQLite format 3`/`3.54.1`. | C code statically compiled into executable; neither SQLite blessing nor rusqlite MIT notice is shipped separately. |
| `rquickjs` 0.14.0 + `rquickjs-core` 0.14.0 + `rquickjs-sys` 0.14.0 | crates.io locked checksums; `rquickjs-sys/build.rs` compiles bundled `quickjs/{libregexp,libunicode,quickjs,dtoa}.c` with `cc` | `quickjs/LICENSE` is MIT (Copyright (c) 2017-2026 Fabrice Bellard; 2017-2024 Charlie Gordon; 2023-2026 Ben Noordhuis; 2023-2026 Saúl Ibarra Corretgé); retain QuickJS MIT notice plus rquickjs MIT notices. Binary strings confirm QuickJS. | C code statically compiled into executable; QuickJS/rquickjs license notices are not shipped. |
| `ring` 0.17.14 | crates.io locked checksum; C/assembly from BoringSSL-derived code, fiat-crypto and once_cell polyfill built with `cc` | `Apache-2.0 AND ISC`; crate carries `LICENSE` (ISC), `LICENSE-BoringSSL` (Apache-2.0), `LICENSE-other-bits` (ISC), `third_party/fiat/LICENSE` (Apache-2.0) and once_cell `LICENSE-APACHE`/`LICENSE-MIT` notices. | Compiled statically into executable; none of the ring/fiat/once_cell license texts are shipped. |
| Build-only tools | `cbindgen 0.28.0` (MPL-2.0), `cc 1.11.3` (`MIT OR Apache-2.0`), `pkg-config`, `vcpkg`, etc. in `scope=build` TSV rows | Build-time only; not distributed in the app archive. | Not in executable/archive. |

No IINA, libmpv, mpv, FFmpeg, Vulkan/MoltenVK or ShaderCache binary or library
is bundled or statically linked. RustTube discovers a separately installed
local libmpv at runtime on macOS; that separate stack is not part of this
archive and its redistribution compliance has not been established. It must
remain excluded from the release.

## Embedded assets and code/data

| Asset | Source and use | License/provenance observation | In archive / executable? |
| --- | --- | --- | --- |
| Brand/logo raster images | `assets/brand/rusttube-dark.png` (182,541 bytes, `77ec4e...`), `assets/brand/rusttube-light.png` (146,230 bytes, `f14553...`), `assets/brand/rusttube.png` (same bytes as dark, 182,541, `77ec4e...`), `assets/logo.png` (839,430 bytes, `edc7a0...`). `src/assets.rs` includes dark/light/logo via `include_bytes!`; `now_playing.rs` also has a test-only `include_bytes!` reference under `#[cfg(test)]`. | Repository assets added through upstream commits `31412ac`, `8b6695a`, `3017acc`, `0df6c83`, `8f5066f`, etc. Root repository `LICENSE` is MIT (Copyright (c) 2026 Avaneesh Inamdar); no separate asset license/attribution file was found. Owner should confirm asset authorship/rights and attribution requirements. | Embedded in executable (binary carries `brand/rusttube-dark.png`/`brand/rusttube-light.png` strings); archive `LICENSE` covers repository root notice only. |
| Logo SVG / dynamic accents | `assets/logo.svg` (Git-blob 1,117 bytes, SHA-256 `89e959fb6633e826f6a836510252bab63aaa666229ca7b8c3016cb6c20e804e2`). `src/assets.rs` includes it via `include_bytes!`; `src/ui/app_icon.rs` includes it via `include_str!` and dynamically recolors `#FF5A5F`/`#F0307E`/`#7A3CF5` for `brand/logo-<hex>.svg`. | Same repository asset provenance; no separate license. | Embedded in executable; archive root `LICENSE` only. |
| macOS icon | `packaging/macos/rusttube.icns` (1,427,072 bytes, SHA-256 `caaef1b95d46af107968022cfb17bd6b1c00227bbdbb90dec71b2c3780267e9b`), generated from `assets/logo.png` by `packaging/macos/make_icns.sh` (`sips`/`iconutil`). | Derived from repository `assets/logo.png`; root MIT notice context; no separate license file. | Shipped as an archive member (hash matches source). |
| Accent icons (non-macOS) | `assets/accent/*.ico` and `*.png` generated by `tools/accent_icons.py`; `assets/streamtube.ico` and `assets/streamtube.rc` for Windows. `src/ui/app_icon.rs` includes accent PNGs only in `#[cfg(target_os = "linux")]`; `.ico` resources are Windows-only. | Generated repository assets; not used in the macOS build. | Not embedded in/archive for Intel macOS. |
| Lucide / GPUI Kit SVG catalog | `gpui-kit-assets 0.10.0` `AllAssets` is used as the fallback in `src/assets.rs`. `gpui-kit-assets/build.rs` generates `include_bytes!` for all `assets/icons/*.svg`; `README.md` states `AllAssets` embeds all 1,830 SVGs (1,818 Lucide 1.43.0 + 12 GPUI Kit icons). `lucide.json` pins Lucide 1.43.0 archive SHA-256 `d57793fa...`; `LICENSE-LUCIDE` is ISC, Copyright (c) 2026 Lucide Icons and Contributors. | `gpui-kit-assets` is Apache-2.0 (part of the gpui-kit packages; `gpui-base`/`gpui-component` carry `LICENSE-APACHE` in the registry package; `gpui-kit` package did not include a license file in its registry source tree but its Cargo license is Apache-2.0). Lucide icons are ISC. Neither `LICENSE-LUCIDE` nor gpui-kit Apache license/attribution is shipped. | Embedded in executable (strings confirm 1,830 `viewBox="0 0 24 24"` and `icons/accessibility.svg`); not separate archive files. |
| Inline extra SVG paths | `src/assets.rs` `EXTRA` array (10 inline SVG bodies described as solid YouTube-style versions of Lucide icons, including `cc-outline.svg`, `cc-fill.svg`, `play-fill.svg`, `pause-fill.svg`, `thumbs-up-fill.svg`, `thumbs-down-fill.svg`, `user-plus.svg`, `history.svg`, `incognito.svg`, `trash-2.svg`). | In-repository source; root MIT context, no separate attribution identified. Owner may review provenance of YouTube-styled paths. | Embedded in executable via `Assets::load`. |
| Metal shader code | `vendor/gpui-pre-apple/src/shaders.metal` embedded by `runtime_shaders` as stitched Metal source (see vendored section). | Apache-2.0 (Zed gpui_apple), modified locally per `PATCHES.md`; `LICENSE-APACHE`/change statement not shipped. | Embedded source string in executable (`#include <metal_stdlib>` present). |
| Localization JSON | `src/i18n/locales/*.json` included via `include_str!` by `src/i18n.rs`. | Repository data; root MIT context; no separate third-party license found. | Embedded in executable. |
| Fonts | No `.ttf`/`.otf` font files are archive members or present in the repository `assets/fonts` tree. `vendor/gpui-pre-apple/src/text_system.rs` and `vendor/gpui-pre/src/svg_renderer.rs` reference `fonts/lilex/Lilex-Regular.ttf` and `fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf` only in `#[cfg(test)]` constants (test code not compiled in release) or as asset-source lookup keys/fallback family names. The executable strings contain only names/keys, no TTF payload, and the archive allowlist admits no font files. | No third-party font files redistributed in this archive. | Not present as font data. |
| yt-dlp/ejs solver scripts (repository-only) | `third_party/ejs/yt.solver.core.min.js` (Git-blob 6,945 bytes, SHA-256 `18da6ce0...`) and `yt.solver.lib.min.js` (151,561 bytes, SHA-256 `c55987fe...`) are tracked repository files; `src/api/jsc.rs` references the filenames/`https://github.com/yt-dlp/ejs/releases/latest/download` and fetches solver scripts into the user data directory at runtime. | Headers state Unlicense with bundled dependencies including `meriyah 6.1.4` (ISC) and `astring 1.9.0` (MIT). | Not embedded in executable and not archive members (`jsc=function` absent from binary strings; only filenames and URL appear). Runtime download is external to this release. |
| Windows-only shader | `src/player/mpv/sample.hlsl` referenced by `d3d11.rs` under Windows target. | Project source (MIT context). | Not compiled into x86_64-apple-darwin executable. |

## Planned release notice disposition and remaining owner decision

`publish-dev.py` and `update-dev.rb` enforce an application-only archive
allowlist: the only notice/license resources the release can currently contain
are `LICENSE`, `LICENSE-ExoPlayer-Apache-2.0` and
`LICENSE-SmartTube-MIT`. The exact archive ships those three, and they match
the source revision, but the archive does not contain notices/license texts
for the active third-party Rust crates, vendored GPUI Apache-2.0 components,
Lucide ISC icons, QuickJS MIT, SQLite/rusqlite MIT, ring Apache-2.0/ISC, ICU
Unicode-3.0, option-ext MPL-2.0 or other listed components.

Consequently, this inventory does not claim that the exact archive is ready
for public redistribution as-is. Before any publication, the owner must decide
whether to:

1. **Remediate notice compliance** (for example add a reviewed third-party
   notice/license bundle, including `LICENSE-APACHE`/GPUI attribution, Lucide
   ISC notice, QuickJS/rusqlite/ring/Unicode/option-ext materials and MPL-2.0
   source availability as applicable), which changes the archive allowlist and
   requires a new verified build and owner review; or
2. explicitly accept/approve redistribution of this exact archive as-is based
   on the owner's own compliance review (the agent cannot make that legal
   decision or fabricate approval); or
3. withhold publication and retain the local artifact.

Until the owner makes that decision and supplies a genuine approval record
with matching `sha`, `archive_sha256` and `inventory_review`, the fail-closed
publisher gate must remain closed. No release or tag was created during this
work; the fork still has no `dev-macos-intel-*` release/tag.

> Historical note: the owner subsequently chose "Remediate notices and
> rebuild". The checked-in notice bundle, verifier/allowlist changes and
> rebuild workflow are documented in
> [macos-intel-dev-redistribution-166-remediation.md](macos-intel-dev-redistribution-166-remediation.md).
> This `f6de0f7` inventory remains a historical record of that older artifact
> and does not claim the old archive is notice-complete.
