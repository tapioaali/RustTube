# Dependency and license inventory for the macOS libmpv 0.42.0 POC (#151)

This inventory covers the experimental scratch bundle produced by
`tools/macos-libmpv-poc/package.py`. It is research documentation, not legal
advice. The scratch test artifact was ad-hoc signed and is **not cleared for
redistribution**. Before any distribution, verify the notices, source offer,
and relinking/replacement mechanics with the actual signed artifact.

> **#152 note:** the optimization follow-up in
> [macos-libmpv-optimization-152.md](macos-libmpv-optimization-152.md) builds
> both a NASM-disabled baseline and a generic x86_64 assembly-enabled variant of the
> same pinned runtime components with the `.mpv152` scratch identity. The
> notice/source/replacement obligations above apply equally to both variants.
> The assembly variant keeps the same pinned sources and LGPL FFmpeg
> configuration with no GPL/nonfree components; its corresponding build
> information additionally records the MacPorts NASM 3.02 (`3.02_1`) version,
> executable SHA-256 and `--x86asmexe=/opt/local/bin/nasm` configuration. NASM
> is a BSD-licensed VM build-time executable (`minos 15.0`) and is not bundled
> or distributed. Retain the same notices/fast_float/Vulkan-Headers and
> corresponding-source materials for whichever variant is ever distributed.

## Runtime components

| Component | Version / identity | Build configuration (captured) | License | Role in bundle | Redistribution obligations and notes |
| --- | --- | --- | --- | --- | --- |
| mpv | 0.42.0 (`b0841e8c4d156b8403dc1876c4cbd9011eb583f3`) + `mpv-0.42.0-embedded-macos.patch` | Minimal libmpv: `-Dcplayer=false -Dlibmpv=true -Dgpl=false -Db_lundef=true -Dbuild-date=false -Dcocoa=enabled -Dgl=enabled -Dgl-cocoa=enabled -Dvideotoolbox-gl=enabled -Dcoreaudio=enabled -Dswift-build=disabled`; patch removes clipboard-mac backend, guards Swift-only calls, links IOSurface | LGPL-2.1-or-later (built with `-Dgpl=false`; default mpv without that flag is GPLv2+) | `libmpv.2.dylib` | Include LGPL-2.1-or-later text and mpv copyright/license notices; provide exact corresponding source (mpv 0.42.0 tarball + patch + build scripts/flags) and enable replacement/relinking of the dynamic library; document patch provenance and any modifications. |
| FFmpeg | 9.1 (`74e4393595cf2b5857f0da925c4e0dd74ea306e5`) | `--enable-shared --disable-static --disable-autodetect --enable-videotoolbox --enable-securetransport --enable-zlib --disable-x86asm --disable-doc --disable-debug --extra-cflags=-Werror=unguarded-availability-new`; no `--enable-gpl`, no nonfree/external codec libraries, no NASM/x86 assembly | LGPL-2.1-or-later (LGPL configuration; GPL/nonfree components and external codec libraries omitted) | `libavcodec.63.dylib`, `libavfilter.12.dylib`, `libavformat.63.dylib`, `libavutil.61.dylib`, `libswresample.7.dylib`, `libswscale.10.dylib` (`libavdevice` outside closure) | Include FFmpeg LGPL text/notices and configuration; provide corresponding source and build instructions; keep the six FFmpeg dylibs dynamically replaceable/relinkable and document how to rebuild them. `--enable-zlib` and system frameworks (`VideoToolbox`, `Security`, etc.) do not add a bundled third-party dependency. |
| libplacebo | 7.387.0 (`275f7dea27924cdd34ab2e6c20e448b6bc4fab65`) | `--auto-features=disabled -Ddemos=false`; header-only submodules fast_float `97b54ca...` and Vulkan-Headers `74d8a6c...` | LGPL-2.1-or-later; fast_float header code under available permissive licenses (Apache-2.0/MIT/BSL-1.0); Vulkan-Headers are Apache-2.0 build-time headers | `libplacebo.387.dylib` (no Vulkan loader bundled) | Include LGPL text/notices and any applicable fast_float/permissive notices; provide corresponding source and build scripts; keep the dylib replaceable/relinkable. Vulkan-Headers are used at build time, not as a bundled runtime loader/library; retain their notice in source/build materials. |
| FreeType | 2.14.1 | `-Dharfbuzz=disabled -Dbrotli=disabled -Dbzip2=disabled -Dpng=disabled`; system zlib only | FreeType License (FTL) option (FreeType is dual-licensed FTL / GPLv2; this distribution uses the FTL option) | `libfreetype.6.dylib` | Include the FTL text and FreeType copyright notices; provide corresponding source/build scripts; dynamic library replacement/relinking remains possible. Do not rely on GPLv2 terms. |
| FriBidi | 1.0.16 | `-Ddocs=false -Dbin=false -Dtests=false` | LGPL-2.1-or-later | `libfribidi.0.dylib` | Include LGPL text and FriBidi notices; provide corresponding source and build scripts; preserve dynamic replacement/relinking. |
| HarfBuzz | 12.3.2 | `--auto-features=disabled -Dtests=disabled -Dfreetype=enabled -Dutilities=disabled` | MIT-style ("Old MIT"; retain applicable per-file notices) | `libharfbuzz.0.dylib` | Retain HarfBuzz copyright and per-file license notices; provide source/build materials with the bundle's corresponding-source set; no GLib/ICU dependency was enabled. |
| libass | 0.17.4 | `--auto-features=disabled -Dcoretext=enabled` | ISC | Statically linked into `libmpv.2.dylib` (no separate libass dylib in closure); CoreText font selection | Include the ISC copyright/permission notice in distribution documentation; provide corresponding source (libass tarball and build script) with the source materials. ISC does not require LGPL-style relinking, but the notice and source availability should still be preserved. |

## Build-only tools (not bundled)

| Component | Version | License | Notes |
| --- | --- | --- | --- |
| pkgconf | 2.5.1 | ISC | Static build tool (`--default-library=static`); not shipped in the app archive. |
| Meson | 1.10.2 | Apache-2.0 | Python build tool wheel unpacked to the work tree; not shipped. |
| Ninja | 1.13.0 | Apache-2.0 | Build executable from wheel; not shipped. |
| Jinja2 | 3.1.6 | BSD-3-Clause | Meson dependency; build only; not shipped. |
| MarkupSafe | 3.0.3 | BSD-3-Clause | Meson dependency; build only; not shipped. |

Build-time header submodules are listed with libplacebo above. No bundled Swift
runtime, Vulkan loader, Fontconfig, or third-party TLS library is present.
macOS system frameworks and libraries supply VideoToolbox, OpenGL, IOSurface,
CoreAudio/AudioUnit/AudioToolbox, CoreText, CoreVideo, CoreFoundation,
CoreServices, CoreMedia, Security, Foundation, libobjc, libiconv, libz,
libc++, and libSystem; Apple's system components are not redistributed in this
repository or app archive.

## Corresponding source and signed-distribution notes

For an LGPL-compliant distribution of this bundle:

1. **Retain notices.** Ship the applicable license texts and copyright notices
   for mpv, FFmpeg, libplacebo (and fast_float/Vulkan-Headers as applicable),
   FreeType under FTL, FriBidi, HarfBuzz, and libass. The existing app
   `Resources` license files do not replace the library notices above.
2. **Provide exact corresponding source.** Make available the exact pinned
   source archives (commits/checksums in `tools/macos-libmpv-poc/SOURCES.sha256`),
   `mpv-0.42.0-embedded-macos.patch`, the parameterized build/package scripts,
   and the recorded configuration/build instructions (including the
   `-Dgpl=false` and LGPL FFmpeg configurations). A written offer or a stable
   accompanying source archive is typical; keep it aligned with the exact
   binary distributed.
3. **Preserve replacement/relinking rights.** mpv, FFmpeg, libplacebo, FriBidi,
   FreeType, and HarfBuzz are bundled as dynamic dylibs under
   `Contents/Frameworks` with `@loader_path` install names, which is the basis
   for replacing or relinking modified libraries. Do not add technical
   restrictions that prevent a recipient from using a modified version of an
   LGPL library with the application.
4. **Signing/hardened-runtime impact.** The experimental artifact is ad-hoc
   signed; `codesign --verify --deep --strict` passed but `spctl --assess`
   rejected it. Developer ID signing, notarization, quarantine, and library
   validation were not validated. Hardened runtime library validation can
   reject a user-modified or differently signed replacement dylib; before
   distribution, choose and document a compliant mechanism (for example
   documented re-signing/replacement guidance combined with an appropriate
   library-validation policy, or a relinking path) and confirm it against the
   actual signed/notarized artifact. Do not claim redistribution readiness
   until that validation and the notice/source checks are complete.
5. **No GPL/nonfree code in this profile.** The captured configurations use
   `-Dgpl=false` for mpv and the LGPL FFmpeg configuration without
   `--enable-gpl`/nonfree or external codec libraries, so no GPL-only or
   nonfree component is expected in the closure. Re-audit the final build's
   configuration and closure before redistribution; `libass` is statically
   linked into libmpv under ISC and should be documented as such.
