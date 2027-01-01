# Experimental macOS libmpv/FFmpeg optimization (#152)

> **Research-only, opt-in experiment.** This guide packages the verified
> `tapioaali/random#152` optimization/benchmark recipe and tooling. It does not
> change RustTube production code, Cargo files, production defaults, CI
> workflows, IINA handling or any installed app. Do not replace the default
> IINA stack or treat this as a release recipe.
>
> **Recommendation:** retain IINA 1.3.5 / the existing stack as the default and
> fallback. Keep the generic x86_64 NASM build as an opt-in standalone
> candidate for further experiments only. It substantially improves software
> H.264 decoding and preserves the exercised fallback and A/V behavior, but it
> does not close the direct VideoToolbox CPU gap. The playback stack is **not
> ready for a production integration ticket**. Before reconsidering adoption:
> instrument first-render and steady-state IOSurface/OpenGL synchronization
> against IINA, do owner-visible playback/audio/seek and controller-driven
> cache checks, and validate signed distribution and licensing.

The #151 patched mpv 0.42.0 / FFmpeg 9.1 bundle works on the physical Intel
Big Sur Mac independently of IINA, but the original build omitted NASM/x86
assembly and matched offscreen 1080p60 runs showed roughly 19.6–20.1% CPU and
five output drops versus IINA's ~14.2% and zero drops. This follow-up makes the
pinned build reproducible from an empty work directory, enables runtime-
dispatched FFmpeg x86 assembly with MacPorts NASM, and measures the effect while
keeping the macOS 11.0 deployment target and x86_64 compatibility. The generic
assembly build improves software decoding about 38% but leaves direct
VideoToolbox CPU and steady-state render cadence essentially unchanged.

Historical #151 record: [macos-libmpv-poc-151.md](macos-libmpv-poc-151.md).
Dependency/license inventory: [macos-libmpv-poc-151-licenses.md](macos-libmpv-poc-151-licenses.md).

## Provenance and scope

- Historical provenance: the original implementation used the Windows checkout
  `D:\projektit\RustTube-152`, branch `issue-152-libmpv-optimization`, starting
  commit `f697904349edbe81fd7928fb1c9dd66dd564227c` (stacked on the #151 package
  PR #8 branch `issue-151-libmpv-poc`). Issue-numbered Windows checkouts are
  retired historical paths; do not create or rely on them. Portable
  reproduction entry point: use the canonical checkout `D:\projektit\RustTube`
  on `main`, or an isolated Git worktree outside `D:\projektit` at that pinned
  commit, and run the scripts under `tools/macos-libmpv-poc` from that
  checkout. This guide and tooling are the implementation stage for
  `tapioaali/random#152`; no production code or defaults are changed.
- Inputs: [tracker #152](https://github.com/tapioaali/random/issues/152),
  [#151 investigation](https://github.com/tapioaali/random/issues/151#issuecomment-8247978862),
  and the independent review on [RustTube PR #8](https://github.com/tapioaali/RustTube/pull/8).
- Build VM: x86_64 macOS 15.8.5, SDK 15.2, Apple clang 16.0.0
  (`clang-1600.0.26.6`), Python 3.9.6. Physical Mac: x86_64 Big Sur 11.7.11,
  Core i5-4258U, system CPU flags include AVX2 and FMA. Both used strict SSH;
  the physical display reported state 0 of 4 (asleep).
- The retained #151 workspace and installed apps were treated as read-only.
  Retrospective work used VM `~/mpv-152`, physical Mac `~/mpv-152`, and a local
  evidence directory outside the repository. No evidence logs, app archives,
  dylibs, fixtures/media or keys are committed.

## Experimental tools

All reusable tooling lives under [tools/macos-libmpv-poc](../../tools/macos-libmpv-poc)
unless noted. Existing #151 scripts were updated with the verified fixes:

| File | Purpose / #152 change |
| --- | --- |
| `fetch-sources.sh` | Pinned-wheel allow-list and unpack fix: only the explicitly listed wheels are unpacked, so a stale extra wheel in a cache cannot inject Python tooling into a new build. |
| `build-ffmpeg.sh` | Baseline still defaults to `--disable-x86asm`. Setting `NASM` to an absolute path (for example `/opt/local/bin/nasm`) switches to `--x86asmexe=<path>` after checking `"$NASM" -v`. |
| `package.py` | Stricter validation: rejects archive link/special members and unsafe paths, refuses output ancestors of protected paths, requires exact `minos 11.0`, verifies every non-system bundle edge is a sibling `@loader_path/<name>` and that dylibs have no `LC_RPATH`, and uses the distinct `.mpv152` scratch identity. |
| `run-app.sh` | Adds `POC_RUN_SECONDS`, `POC_H264_DURATION` (passed to the inventory helper), optional `POC_PROFILE=1` `/usr/bin/sample` capture, optional `POC_SEEK_HELPER` PID seek helper at 14 s/24 s, and safer cleanup of the test process/profiler. |
| `probes/probe.c` | Optional `POC_TEST_DISPATCH` hook including `dispatch.h` to force FFmpeg CPU dispatch flags in the probe. |
| `build-deps.sh`, `build-mpv.sh`, `SOURCES.sha256`, `mpv-0.42.0-embedded-macos.patch`, `probes/probe-validation.c`, `probes/tls-probe.c` | Retained #151 inputs/scripts; unchanged behavior and content. |

New reusable replay, measurement and validation helpers:

| File | Purpose |
| --- | --- |
| `replay.sh` | One-shot clean replay: requires a new work directory, copies cached inputs by manifest filename, verifies the pinned SHA-256 manifest, fetches/extracts/builds/packages in order, and archives `RustTube-mpv152.tar.gz` + `.sha256`. Optional 4th argument is an absolute NASM path. |
| `check-assembly.sh` | Verifies `HAVE_X86ASM`, `HAVE_AVX2_EXTERNAL`, `HAVE_FMA3_EXTERNAL`, `CONFIG_RUNTIME_CPUDETECT`, assembler selection, NASM translation-unit count and pre-install AVX2/FMA3 text symbols. |
| `check-replay-env.sh` | Verifies a packaged variant: strict code signature, `x86_64` executable, `vtool` build metadata, dependency listings, absence of `LC_RPATH` and frameworks directory size. |
| `bench.sh` | Matched offscreen probe benchmark over the four fixtures with rotating probe order, recording display/thermal/CPU state, fixture hashes and order. |
| `bench-decode.sh` | FFmpeg CLI software-decode comparison (baseline, assembly, masked AVX2/FMA3) with rotated order. |
| `bench-dispatch.sh` | Runs the dispatch-enabled probe with `POC_DISPATCH=native|masked` for VideoToolbox and software decode/render. |
| `profile.sh` | Runs probes and captures `/usr/bin/sample` stacks for render-path profiling. |
| `validate.sh` | Physical-Mac validation helper: GPU/default/fallback/YouTube app runs plus the A/V seek/cache probe and copy-back/CPU decode probes. |
| `link-probes.sh` | Compiles `probe`, `probe-validation` and the dispatch-enabled `probe-dispatch` against a variant bundle's frameworks. |
| `package-ffmpeg-probe.sh` | Copies the FFmpeg CLI and its libraries into a separate self-contained probe directory for software-decode controls. |
| `stage-variant.sh` | Verifies a variant archive checksum, extracts it and stages matching `probe`/`probe-validation` binaries. Requires `POC_PROBE_BIN_DIR` with `probe` and `probe-validation` executables. |
| `summarize-bench.py` | Parses probe logs into per-run CPU/RSS/drops/gap/render CSV rows. |
| `summarize-startup.py` | Extracts first-render timing and startup-versus-final drop counts from 1080p60 probe logs. |
| `install-macports-vm.py` | Optional VM-side helper for the approved MacPorts/NASM restoration; expects the downloaded package and `SHA256SUMS` in `$HOME/mpv-152/macports-setup` on the VM and receives the VM sudo secret from a local file path over the SSH tty. See `DOCKER-BUILD.md` for the manual commands. |
| `macports/nasm.Portfile` | Retained MacPorts `nasm` `3.02_1` Portfile for VM rebuild/recovery if the live ports tree moves. |
| `probes/dispatch.h` | Test-only `POC_DISPATCH=native|masked` hook that calls `av_get_cpu_flags`/`av_force_cpu_flags` to mask AVX2/FMA3 before `mpv_create`. |
| `probes/ffmpeg-cpu.c` | Small `libavutil` probe printing FFmpeg version/configuration and CPU flag mask. |
| `probes/post-seek.c` | Optional direct `CGEventPostToPid` J/L keystroke helper for `POC_SEEK_HELPER`; targeted app-level seek keys were not observed to reach mpv and app-level seek remains unverified. |

Also updated: [tools/macos-gpu-benchmark/inventory.py](../../tools/macos-gpu-benchmark/inventory.py)
now reads `POC_CLIP_DURATION`, `POC_VCODEC` and `POC_ACODEC` (with #151
defaults of 15 s, `avc1.42C02A`, `aac`) so longer full-app runs and the #152
validation script can advertise the real fixture duration/codecs.

## Pinned sources and build configuration

`tools/macos-libmpv-poc/SOURCES.sha256` is the authoritative checksum manifest
for every source and build-tool wheel. Paths are relative to the work
directory. Pinned inputs match #151:

| Input | Pinned identity |
| --- | --- |
| mpv 0.42.0 | tag `v0.42.0`, commit `b0841e8c4d156b8403dc1876c4cbd9011eb583f3` |
| FFmpeg 9.1 | commit `74e4393595cf2b5857f0da925c4e0dd74ea306e5` |
| libplacebo 7.387.0 | tag `v7.387.0`, commit `275f7dea27924cdd34ab2e6c20e448b6bc4fab65` |
| fast_float submodule | commit `97b54ca9e75f5303507699d27c6b4f4efe4641a1` |
| Vulkan-Headers submodule | commit `74d8a6cb930c68ef617b202c3ff3c59d919e086b` |
| pkgconf 2.5.1, FriBidi 1.0.16, FreeType 2.14.1, HarfBuzz 12.3.2, libass 0.17.4 | release tarballs pinned in `SOURCES.sha256` |
| Meson 1.10.2, Ninja 1.13.0, Jinja2 3.1.6, MarkupSafe 3.0.3 | pinned wheels in `SOURCES.sha256` |

RustTube packaging input is executable commit
`b568e078b7438601de3e5d996f4ee0e1fc9ac32a` (includes #149), archive
`RustTube-macos-x86_64.tar.gz` SHA-256
`a492d0d468ca214b6c258feba14e993230e46421edaa32489b0265b6d497f753`.

Both variants use `MACOSX_DEPLOYMENT_TARGET=11.0` throughout, Meson release
configuration for dependencies/mpv, `-Werror=unguarded-availability-new` in
C/C++/Objective-C where applicable, and
`-Wl,-headerpad_max_install_names` for mpv. No generic `-march=haswell` or LTO
flags were added. The `ffbuild/config.mak` and normalized configuration
difference between baseline and assembly is the assembler selection and
derived external assembly features:

- **Baseline (#151, no NASM):** FFmpeg configure has `--enable-shared
  --disable-static --disable-autodetect --enable-videotoolbox
  --enable-securetransport --enable-zlib --disable-x86asm --disable-doc
  --disable-debug --extra-cflags=-Werror=unguarded-availability-new`.
  `HAVE_X86ASM=0`, `HAVE_AVX2_EXTERNAL=0`, `HAVE_FMA3_EXTERNAL=0`,
  `HAVE_INLINE_ASM=1`, `CONFIG_RUNTIME_CPUDETECT=1`. This is a NASM-disabled
  baseline, not a build without all x86 inline assembly.
- **Assembly variant (generic x86_64):** uses
  `--x86asmexe=/opt/local/bin/nasm` in place of `--disable-x86asm`.
  `ffbuild/config.mak` selects `/opt/local/bin/nasm` with
  `-f macho64 -DPREFIX`; `HAVE_X86ASM=1`, `HAVE_AVX2_EXTERNAL=1`,
  `HAVE_FMA3_EXTERNAL=1`, `CONFIG_RUNTIME_CPUDETECT=1`; 163 NASM translation
  units. Runtime dependencies stay in their own build prefix; `/opt/local` is
  not added to build/link search paths and NASM is a VM-host executable only.

Recipe archive checksums from the investigation (not committed; archives depend
on work prefix and are not claimed byte-identical across prefixes):

| Variant | Archive SHA-256 |
| --- | --- |
| Fresh baseline (first replay) | `66bdab99a493fb704a155388d819888742148fdd54c92c0b742d85581b05116e` (`RustTube-mpv152-baseline.tar.gz`) |
| Baseline final one-shot `replay.sh` | `aeb342c197e72bebc8a0be08241dd23a500437133bbeefff129ae891093de1f3` (`RustTube-mpv152.tar.gz`) |
| Assembly generic x86_64 | `9b2d27cbc544d11284bd2e084082bb632df88e174a6edca3bdfd1eee349218de` (`RustTube-mpv152.tar.gz`) |

The evidence-only `runtime-notices.tar.gz` (SHA-256
`14bafac3cc4045388f91353f27587c75d5d28294195c801b88359c9c506b96a5`) was
captured from the exact unpacked runtime sources and remains outside the repo.

## MacPorts/NASM VM toolchain

The Intel macOS 15 build VM permanently uses **MacPorts 2.12.7** and **NASM
3.02**, port revision **3.02_1**, as build-time tooling. Homebrew's official
installer rejects Intel Macs; follow the installation, signature verification,
`PATH`/absolute-path notes, executable SHA-256
(`327fbc78e8736a915c81d5e4d53b6947f3b120845d90f493eb91fdd8a168e42c`) and
recovery details in
[DOCKER-BUILD.md](../../DOCKER-BUILD.md#macports-and-nasm-for-the-experimental-libmpvffmpeg-build).

NASM is a VM-native build-time executable (`minos 15.0`) and is never bundled
or deployed. Runtime libraries must be built for `MACOSX_DEPLOYMENT_TARGET=11.0`
or independently verified for Big Sur 11.0; MacPorts libraries/executables are
not evidence of Big Sur compatibility. Non-interactive SSH may not include
`/opt/local/bin` in `PATH`; use `/opt/local/bin/nasm` explicitly.

## Clean one-shot replay

Run on the x86_64 macOS build VM from the repository checkout. Use a **new**
work directory for every replay; `replay.sh` refuses to reuse an existing
work/extracted tree/prefix and sets a clean `PATH` and sanitized build flags.
The second argument is a pinned cache directory containing archives/wheels
whose filenames match `SOURCES.sha256` (the retained #151 work directory can
supply them); `replay.sh` copies those inputs into the new work directory and
verifies their checksums. The third argument is the verified RustTube input
archive (available in the retained #151 workspace/input).

Baseline (#151 stack, no NASM):

```sh
cd /path/to/RustTube
JOBS=3 bash tools/macos-libmpv-poc/replay.sh \
  "$HOME/mpv-152/replay-base" \
  "$HOME/mpv-151" \
  "$HOME/mpv-151/input/RustTube-macos-x86_64.tar.gz"
```

Assembly-enabled generic x86_64 build (absolute NASM path):

```sh
JOBS=3 bash tools/macos-libmpv-poc/replay.sh \
  "$HOME/mpv-152/replay-asm" \
  "$HOME/mpv-151" \
  "$HOME/mpv-151/input/RustTube-macos-x86_64.tar.gz" \
  /opt/local/bin/nasm
```

If transferring a recipe/checkout from Windows, normalize scratch text files to
LF before running (`shasum -c` otherwise treats CR as part of filenames):

```sh
find /path/to/recipe -type f \
  \( -name '*.sh' -o -name '*.py' -o -name '*.patch' -o -name '*.sha256' \) \
  -exec perl -pi -e 's/\r$//' {} +
```

Each replay writes per-stage logs (`toolchain.log`, `fetch-sources.log`,
`build-ffmpeg.log`, `build-deps.log`, `build-mpv.log`, `package.log`) and
`RustTube-mpv152.tar.gz` plus `.sha256` in the new work directory. The replay
is reproducible in pinned configuration and closure; it does not claim
byte-identical archives across different work prefixes.

Manual stage equivalent (use a new `MPV_POC_WORK` directory; the scripts still
default to `$HOME/mpv-151-poc` for #151 compatibility):

```sh
export MPV_POC_WORK="$HOME/mpv-152/asm-manual"
export JOBS=3
bash tools/macos-libmpv-poc/fetch-sources.sh
NASM=/opt/local/bin/nasm bash tools/macos-libmpv-poc/build-ffmpeg.sh
bash tools/macos-libmpv-poc/build-deps.sh
bash tools/macos-libmpv-poc/build-mpv.sh
python3 tools/macos-libmpv-poc/package.py --work-dir "$MPV_POC_WORK" \
  --input /path/to/RustTube-macos-x86_64.tar.gz
```

For a freshly built RustTube input archive that is not byte-identical to the
pinned archive, pass `--skip-input-hash-check` or `--input-sha256 ''` to
`package.py`. Never use `--force` on a protected path; the packager rejects
output ancestors of the work/prefix/input/home directories.

### VM replay timings measured in #152

| Replay stage | Fresh baseline (first) | Baseline final one-shot | Assembly one-shot |
| --- | ---: | ---: | ---: |
| Source verification/extraction | 7.14 s | 6.85 s | 6.91 s |
| FFmpeg | 218.88 s | 217.20 s | 272.91 s |
| Dependency batch | 117.13 s | 105.74 s | 103.62 s |
| mpv | 24.45 s | 22.42 s | 21.94 s |
| Packaging and verification | 3.21 s | 2.63 s | 2.63 s |
| Summed measured stages | 370.81 s | 354.84 s | 408.01 s |

FFmpeg assembly build time rose about 54 s (~25%) versus baseline. Times
exclude archive creation and transfer.

## Verification steps

Run these after a replay on the VM (or appropriate variant host):

```sh
# All static checks against the package directory:
bash tools/macos-libmpv-poc/check-replay-env.sh "$HOME/mpv-152/replay-base/package"
bash tools/macos-libmpv-poc/check-replay-env.sh "$HOME/mpv-152/replay-asm/package"

# Assembly-enabled build only:
bash tools/macos-libmpv-poc/check-assembly.sh "$HOME/mpv-152/replay-asm"
```

Expected checks:

- `package.py` prints the 11 x86_64 dylibs and verifies `minos 11.0` exactly,
  strict `codesign --verify --deep --strict`, no dylib `LC_RPATH`, every
  non-system Mach-O edge resolving to a sibling `@loader_path/<name>` in
  `Contents/Frameworks`, and no IINA edge. The RustTube executable is x86_64,
  `minos 11.0`, SDK 15.2; its static edges are system libraries/frameworks and
  libmpv is loaded dynamically. Each bundle's Info.plist identity is
  `io.github.rusttube.RustTube.mpv152` / `RustTube mpv 152` with
  `CFBundleURLTypes` removed.
- Expected framework closure (11 dylibs): `libmpv.2.dylib`,
  `libplacebo.387.dylib`, `libavcodec.63.dylib`, `libavfilter.12.dylib`,
  `libavformat.63.dylib`, `libavutil.61.dylib`, `libswresample.7.dylib`,
  `libswscale.10.dylib`, `libfreetype.6.dylib`, `libfribidi.0.dylib`,
  `libharfbuzz.0.dylib`. `libavdevice` is outside the reachable closure.
- For the assembly variant, `check-assembly.sh` requires
  `#define HAVE_X86ASM 1`, `#define HAVE_AVX2_EXTERNAL 1`,
  `#define HAVE_FMA3_EXTERNAL 1`, `#define CONFIG_RUNTIME_CPUDETECT 1`, the
  `/opt/local/bin/nasm` selection with `-f macho64 -DPREFIX`, 163 NASM
  translation units, and AVX2/FMA3 definitions in the linked pre-install
  dylibs (for example AVX2 motion-filter symbols and
  `_ff_ac3_downmix_3_to_1_fma3`). Installed `make install` strips private
  symbol names; keep the pre-install symbol check.
- The assembly bundle returned FFmpeg 9.1 and CPU mask `0x24fd3db` (AVX2 and
  FMA3 present) on the physical machine. The mask alone does not prove
  assembly was compiled; use the configure/symbol evidence above.
- Mapped-library checks (`lsof`/`probe-validation` `IMAGE` lines) must show the
  app loading `libmpv`, `libav*`, `libplacebo`, etc. from its own
  `Contents/Frameworks`, not IINA or `DYLD_LIBRARY_PATH`. The scratch bundle
  contains neither NASM nor libraries from MacPorts.

The fresh scratch bundle passed `codesign --verify --deep --strict`;
`spctl --assess --type execute --verbose=2` returned 3 (`rejected`). Ad-hoc
signing only checks local bundle integrity; see distribution limitations below.

## Measurement and validation tooling

The physical-Mac helpers expect an explicit scratch layout and placeholders for
existing local SSH/fixture inputs (never commit host/user/key values or large
media):

```text
$SCRATCH/
  run-app.sh                      # copy of tools/macos-libmpv-poc/run-app.sh
  inventory.py, loopback.py       # copies from tools/macos-gpu-benchmark/ (inventory.py executable)
  probe.c, probe-validation.c, tls-probe.c, dispatch.h, ffmpeg-cpu.c, post-seek.c
  probe, probe-validation         # retained/built per-stack probes, staged by variant
  helpers/                        # BENCH_TOOLS_DIR: inventory.py, loopback.py, fixtures
    640x360-30.mp4                # VP9 fallback fixture (POC_VP9_CLIP override)
    1920x1080-60.mp4              # software-render fixture (POC_SW_CLIP override)
  <variant>/RustTube.app          # extracted from verified package archive
  <variant>/probe*, validation/   # created by validate.sh
```

Fixture media is generated locally and never committed. The #151 docs show
synthetic fixture generation; the #152 app/API validation also used a
90.474-second local H.264/AAC synthetic fixture made by replaying the supplied
#151 local tone fixture six times with FFmpeg stream copy:

```sh
ffmpeg -v error -nostdin -stream_loop 5 -i tone.mp4 \
  -map 0:v:0 -map 0:a:0 -c copy -movflags +faststart tone-long.mp4
```

Output SHA-256:
`63d99f7c7be552936f6410953b4edd7e5ee0de5d8c8f407e8c93dfef3b439a2d`.
The inventory helper requires the `WIDTHxHEIGHT-FPS.mp4` filename convention
and `POC_H264_DURATION` supplies the real longer duration for the app run.

Typical measurement sequence on the physical Mac:

```sh
# Matched offscreen benchmark over the four 15 s fixtures:
bash bench.sh "$FIXTURES" "$LOGS" /path/to/iina/probe /path/to/baseline/probe /path/to/asm/probe

# CSV summaries:
python3 summarize-bench.py "$LOGS" > bench.csv
python3 summarize-startup.py "$LOGS" > startup.csv

# Software decode CLI controls (each FFmpeg CLI packaged with
# package-ffmpeg-probe.sh so its own closure is used):
bash bench-decode.sh /path/to/baseline-ffmpeg /path/to/asm-ffmpeg \
  /path/to/1920x1080-60.mp4 "$DECODE_LOGS"

# AVX2/FMA3 runtime dispatch mask controls with dispatch-enabled probe:
bash bench-dispatch.sh /path/to/probe-dispatch /path/to/1920x1080-60.mp4 "$DISPATCH_LOGS"

# Render-path sampling:
bash profile.sh /path/to/1920x1080-60.mp4 "$PROFILE_LOGS" /path/to/probe ...

# Full-app + library validation for a staged variant:
POC_PROBE_BIN_DIR=/path/to/matching-probes \
BENCH_TOOLS_DIR="$SCRATCH/helpers" \
POC_SW_CLIP="$SCRATCH/helpers/1920x1080-60.mp4" \
bash validate.sh "$SCRATCH" <variant> /path/to/tone-long.mp4
```

Compile the optional probes from the scratch directory after copying the mpv
public headers (`client.h`, `render.h`, `render_gl.h` from
`$MPV_POC_WORK/prefix/include/mpv/`), as in the #151 guide, or use
`link-probes.sh VARIANT_DIR MPV_SOURCE FFMPEG_SOURCE` (it also builds
`probe-dispatch` with `-DPOC_TEST_DISPATCH` and `-I probes`). Compile
`probes/ffmpeg-cpu.c` with `-I "$MPV_POC_WORK/prefix/include"` and link against
the packaged `libavutil` (or framework path) to inspect FFmpeg versions/CPU
mask; compile `probes/post-seek.c` with
`-framework ApplicationServices` if testing direct PID keystrokes. Probes are
ad-hoc signed in the scratch directory and use `@loader_path` relative to the
variant app.

`validate.sh` runs `gpu` (70 s) and `default`/`fallback`/`youtube` (25 s) app
modes with disposable profiles, records display/thermal state, runs the 30 s
A/V seek/cache probe, and runs copy-back/CPU decode probes. It uses
`POC_H264_DURATION` (default `90.474333`), `POC_RUN_SECONDS`,
`POC_SW_CLIP`, `POC_VP9_CLIP`, `BENCH_TOOLS_DIR` and optional
`POC_YOUTUBE_URL` for owner-approved YouTube runs. `stage-variant.sh` verifies
and stages a variant archive and copies matching probes from
`POC_PROBE_BIN_DIR`.

## Measured results

All physical comparisons use the #151 SHA-256-verified 15 s H.264 inputs,
1280x720 offscreen CGL viewport, 15.4 s elapsed, audio disabled, direct
VideoToolbox decoder + `videotoolbox` pixel format, strict SSH and disposable
scratch directories. CPU is percentage of one core; RSS is peak MiB; output
and decoder drops are mpv's separate cumulative properties from the last
sample. The probe reports total process user+system CPU through the timed run
divided by playback-loop wall time (including small pre-loop initialization
costs); render-gap and render-plus-flush percentiles use the 2–14 s window.
These are offscreen replay numbers, not compositor or display timing.

### Matched fresh-baseline runs vs IINA (two runs, alternating order)

| Input | IINA CPU / RSS / output drops | Fresh baseline CPU / RSS / output drops | IINA callback-gap median (ms) | Fresh baseline callback-gap median (ms) |
| --- | --- | --- | --- | --- |
| 720p30 | 9.1/8.9%; 34.9/34.6; 0/0 | 11.4/11.1%; 26.8/27.2; 0/0 | 33.22/33.35 | 32.87/33.61 |
| 1080p30 | 9.2/9.4%; 36.9/36.9; 0/0 | 11.2/11.5%; 34.8/34.7; 0/0 | 33.29/33.47 | 33.04/33.44 |
| 720p60 | 13.3/13.3%; 36.5/36.2; 0/0 | 18.3/17.9%; 29.5/28.4; 1/1 | 16.26/16.31 | 16.79/16.69 |
| 1080p60 | 14.1/13.7%; 39.1/39.1; 0/0 | 19.4/20.0%; 37.0/37.0; 5/6 | 16.72/16.73 | 16.85/16.85 |

At 1080p60 the median render-plus-`glFlush` call took 1.14/1.21 ms for the
fresh baseline and 0.50/0.50 ms for IINA in the shared steady-state 2–14 s
window. The first call began at ~0.175–0.178 s for baseline versus IINA's
~0.168–0.171 s, but lasted **64.0–67.2 ms** versus **7.3–7.7 ms**. Both baseline
runs had already recorded five output drops at the first (1 s) sample and held
that count through 13 s; one run added a sixth late drop. From 1–13 s the
baseline recorded 120 renders per 2-second sample. Most measured drops are
startup events; the steady-state render-cost difference is separate.

Retained-stack controls (the original #151 FFmpeg 9.1 stack, two rounds with
reversed stack order) reproduced the same behavior: at 1080p60 IINA was
14.1/13.6% CPU with 0 drops, while the retained build was 19.6/20.4% CPU with
5/5 drops; callback-gap medians were 16.72/16.71 ms versus 16.90/16.81 ms; the
median render call was 0.50/0.50 ms versus 1.16/1.20 ms. Every decoder-drop
count was zero.

### Matched IINA / baseline / NASM comparison (three rounds, 36 probes)

Each clip ran in `IINA → baseline → NASM`, then `baseline → NASM → IINA`, then
`NASM → IINA → baseline` order. No thermal warnings were recorded before/after;
reported scheduler and speed limits were 100. All decoder drops were zero.
Each cell gives the three raw repeats in round order.

| Input | IINA CPU % / RSS MiB / output drops | Fresh baseline CPU % / RSS MiB / output drops | NASM CPU % / RSS MiB / output drops |
| --- | --- | --- | --- |
| 720p30 | 9.1/9.0/9.0; 34.5/34.8/34.6; 0/0/0 | 11.4/11.3/11.4; 26.5/27.0/26.6; 0/0/0 | 11.7/11.5/11.0; 26.8/26.7/27.3; 0/0/0 |
| 1080p30 | 9.4/9.2/9.2; 36.9/36.8/36.7; 0/0/0 | 11.5/11.2/11.2; 34.8/34.9/34.9; 0/0/0 | 11.1/11.3/11.3; 35.0/34.9/35.2; 0/0/0 |
| 720p60 | 13.9/13.5/13.7; 36.1/36.4/36.6; 0/0/0 | 18.2/18.1/18.3; 29.5/28.7/29.3; 1/1/1 | 18.1/18.2/18.4; 28.7/29.1/28.6; 1/0/1 |
| 1080p60 | 13.6/14.2/14.0; 38.9/39.0/39.0; 0/0/0 | 19.8/19.8/19.8; 37.0/37.0/37.0; 5/5/5 | 19.5/19.8/20.1; 37.1/37.1/37.1; 2/3/5 |

| Input | IINA median callback gap (ms) | Fresh baseline (ms) | NASM (ms) |
| --- | --- | --- | --- |
| 720p30 | 33.08/33.61/33.10 | 33.40/33.38/33.47 | 33.19/33.34/33.08 |
| 1080p30 | 33.22/33.31/33.47 | 33.45/33.46/33.44 | 33.43/33.37/33.44 |
| 720p60 | 16.23/16.42/16.25 | 16.57/16.50/16.45 | 16.65/16.47/16.44 |
| 1080p60 | 16.75/16.75/16.75 | 16.94/16.84/16.86 | 16.82/16.90/16.85 |

At 1080p60 both new builds had median **19.8% CPU** versus **14.0%** IINA
(~41% higher); NASM did not measurably improve direct VideoToolbox CPU or
render cadence at any of the four matched inputs. It reduced recorded 1080p60
output drops in two runs, but the third equaled baseline; all drops in this
three-way 1080p60 comparison occurred by the first sample, so that difference
is startup behavior. First render-plus-flush took **60.1/61.1/61.8 ms** with
NASM, **63.7/62.5/61.4 ms** baseline, and **8.0/7.8/7.4 ms** with IINA. After
startup, median render-plus-flush remained **1.16/1.17/1.20 ms** with NASM,
**1.19/1.18/1.20 ms** baseline, and **0.50 ms** in every IINA run.

### Software decoding and Haswell dispatch mask

Scratch FFmpeg CLI controls used the same FFmpeg 9.1 libraries, one decode
thread, no hardware acceleration/audio/subtitles, the same H.264 1080p60
fixture and null output; each run processed all 900 frames and order was
rotated. These CLI controls have their own closure with `libavdevice` and do
not modify the packaged app.

| FFmpeg software decode | Wall time, 3 runs (s) | Median wall time | Median throughput |
| --- | ---: | ---: | ---: |
| NASM-disabled baseline | 4.375 / 4.290 / 4.317 | 4.317 s | ~208 fps |
| NASM, native CPU dispatch | 2.705 / 2.696 / 2.672 | 2.696 s | ~334 fps |
| NASM with `-cpuflags -avx2-fma3` | 2.747 / 2.665 / 2.688 | 2.688 s | ~335 fps |

NASM cut median wall time about **38%** (~**1.60×** throughput) in this
software workload. Removing only AVX2/FMA3 left performance within run
variation, consistent with dispatch still using older external SSE/AVX
kernels; this mask is deliberately narrower than the NASM-disabled baseline
(it retains other external kernels).

The independent libmpv probe forced the narrower CPU mask before `mpv_create`
(`0x24fd3db → 0x24e53db`) and reversed order for a repeat. Direct VideoToolbox
with native vs masked dispatch was **20.5/20.7% vs 20.1/20.5% CPU**, about
36.8–37.0 MiB RSS, **3/3 vs 3/3 output drops**, and steady gaps of
**16.85/16.72 vs 16.79/16.90 ms**. Software decoding plus software rendering
was **122.3/122.0% vs 122.5/122.7% CPU**, about 61.3–61.5 MiB RSS,
**336/335 vs 337/343 output drops**, and steady gaps of **26.05/26.04 vs
26.16/26.76 ms**. Decoder drops were zero throughout. These small differences
do not justify a separate Haswell deployment target; the software renderer
remains below 60 fps in this stress test despite faster decoder processing.

FFmpeg `configure` enables runtime CPU detection by default and probes NASM for
external AVX2. `libavutil/x86/cpu.c` uses CPUID and XGETBV, and swscale x86
implementations gate AVX2/FMA3 routines with runtime feature checks.
`av_get_cpu_flags()` establishes runtime detection; generated `HAVE_*_EXTERNAL`
macros and symbols establish external kernels were compiled; neither proves a
particular application playback route called those kernels. On the physical
Mac both IINA's FFmpeg 6.0 (`0x20fd3db`) and the NASM-disabled FFmpeg 9.1
(`0x24fd3db`) reported SSE4.2, AVX, AVX2 and FMA3. IINA FFmpeg additionally
enables GPL/version3, GnuTLS, libzimg, libsoxr, dav1d and other libraries; the
new build is the intentionally minimal LGPL build with Secure Transport. The
#152 app logs reproduce the #151 rejections of `ytdl`, `osc` and `zimg` under
the minimal mpv profile. Do not remove features, change cache/sync defaults, or
infer equivalent quality/color handling across profiles from these fixtures.

FFmpeg already uses `-O3`; the dependency and mpv Meson builds report
optimization `3` and `b_lto=false`. The fresh baseline kept the toolchain
default (`x86_64-apple-macosx11.0.0`, CPU `penryn`, no global AVX/FMA
preprocessor features); the NASM path adds runtime-dispatched kernels. The
direct-playback profiles justify neither a Haswell-specific global target nor
an LTO experiment: substantial observed wait time resides in macOS
driver/framework calls that the application/compiler does not rebuild. These
experiments were not run; this is a prioritization based on the workload, not
a general claim that either option could never improve an isolated compute
path.

### Profiling findings

Matching Big Sur `sample` runs (8 s at 5 ms, 3 s into 1080p60; excluded from
performance figures) saw 6 render-call samples in one IINA stack branch versus
66 in the corresponding retained FFmpeg 9.1 stack branch.
`CGLTexImageIOSurface2D` appeared under `ra_hwdec_mapper_map` in both, more
often in the newer stack; driver/kernel calls and IOSurface attachment
retrieval were visible there. VideoToolbox callbacks and IOSurface attachment
operations also appear on other threads. This was elapsed-time sampling
including waits; counts localize a comparison target but do not prove an
exclusive CPU percentage, a demux bottleneck, or the causal mpv/FFmpeg
revision.

A separate full-app 720p60 baseline sample on Big Sur found the same IOSurface
mapping under the libmpv render call (21 sampled stacks in the
`CGLTexImageIOSurface2D` branch), plus a larger synchronization residency in
`glFinish_Exec → IOAccelContextFinish` (459 samples within that branch). This
establishes render synchronization as a significant wait path in the full app;
it does not mean 459 samples consumed CPU, and the offscreen harness does not
call `glFinish` on each frame. Keep the two workloads distinct. Prioritize a
matched render-path and surface-lifetime comparison over compiler flags if the
generic assembly build leaves the gap intact.

The upstream mpv source at IINA's reported base
`f79458476b88e02c79ed6777941bb3a53f1e130a` has the same core per-plane
`CGLTexImageIOSurface2D` mapping sequence as 0.42.0; 0.42.0 moved VideoToolbox
setup into common code. This reference is not claimed to reconstruct IINA's
dirty build. FFmpeg 6.0 versus 9.1 has substantial VideoToolbox/CVBuffer
metadata changes, but source inspection alone cannot assign the sampled
IOSurface costs to them. A follow-up should instrument first-render stages and
steady-state mapping/surface-lifetime calls separately rather than remove
color or cache features.

## Physical application and API validation

The 90.474-second local H.264/AAC synthetic fixture was used for longer app
runs; the inventory helper needed the real duration via the updated
`POC_CLIP_DURATION` (otherwise longer runs initialized the renderer but did
not start playback).

- **Baseline fresh bundle:** the corrected 70-second GPU app run selected
  direct H.264 VideoToolbox / NV12, Intel Iris OpenGL, IOSurface-backed Metal
  composition and 48 kHz stereo CoreAudio. The steady renderer log reported
  ~60 render callbacks/s, late counters showed zero decoder, output, mailbox
  and pool drops, and `gl_finish` was ~6.3–6.4 ms/frame. The 25-second
  default-renderer run used copy-back (`videotoolbox-copy`, NV12) and
  CoreAudio; late logs were about 47 render callbacks/s with 258 cumulative
  output drops and zero decoder drops.
- **NASM bundle:** the 70-sample extended 720p60 GPU run used direct
  VideoToolbox, OpenGL/IOSurface/Metal and 48 kHz stereo CoreAudio, with late
  ~60 callbacks/s, ~6.4 ms `gl_finish`, and zero decoder/output/mailbox/pool
  drops in late counters. The 25-sample default render run used hardware
  copy-back (NV12) and CoreAudio; it rendered about 47 callbacks/s late,
  reporting 294 output drops and zero decoder drops. The bundle passed strict
  code-signature verification, mapped its own dylibs without IINA, and left no
  scratch app process after the run.
- **Fallback:** both fresh baseline and NASM VP9 runs fell back from direct
  hardware decoding to the app's software renderer, then played at 640×360
  with `decoder=no`, `pixelformat=yuv420p`, restart at 0.767 s. Independent
  offscreen H.264 runs exercised VideoToolbox copy-back (`nv12`) and CPU decode
  (`yuv420p`); decoder drops were zero, but output dropped 486/487 frames
  respectively at the software-render 1080p60 stress workload. Do not equate
  this software-render probe with AO/GUI performance. In the isolated 1080p60
  software-render stress probe, NASM copy-back went from **416 → 566** render
  calls (output drops **486 → 336**), software decode from **415 → 553**
  (output drops **487 → 349**); these are single runs per profile, separate
  from the repeated decoder-only controls above.
- **YouTube:** ordinary signed-out `visionos` YouTube route played the spoken
  ambient test fixture `jNQXAC9IVRw` using the rebuilt bundle. The selected
  320×240 stream decoded in software; CoreAudio opened stereo at 44.1 kHz and
  playback restarted with audio ready, video playing. This is network-path and
  fallback coverage, not high-rate hardware YouTube validation. It did not
  establish direct hardware YouTube playback at 1080p60.
- **A/V seek and disk cache (library API):** the bundled libmpv A/V probe
  opened CoreAudio at 48 kHz stereo, set `demuxer-cache-dir` before
  initialization, enabled `file-local-options/cache-on-disk`, observed a real
  `mpv-cache-*.dat`, and resumed A/V after exact seeks to 10.000 then 2.000 s;
  switching the property back to `no` and shutting down left the directory
  empty. The NASM library's 30 s probe reproduced restart at **10.000 s** then
  **2.000 s** with the same cache-file/cleanup behavior. The full app
  configured the cache path and logs reported `demuxer-cache-dir` accepted,
  but controller-driven cache transitions were not exercised end to end. This
  covers the library API behind #149, not the app UI.
- **App-level seek:** targeted `J`/`L` keystrokes sent to the scratch PID (via
  the optional seek helper) did not produce `seek` messages in the log for
  either baseline or NASM. Full-app keyboard/UI seek remains unverified.
- The captured inventory helper expected a `WIDTHxHEIGHT-FPS.mp4` name and
  fixed 15-second duration; the first longer GPU/default runs initialized the
  renderer but did not start playback until retried under the required filename
  with the updated scratch inventory supplying the real duration.

## Explicitly unverified owner-visible checks

The physical display was asleep (state 0 of 4) and checks ran over SSH. Render
callbacks, IOSurface import, Metal callbacks, `gl_finish` timing and CoreAudio
software logs do **not** verify visible motion, audible output, A/V sync,
sustained scanout, or owner interactions. Process-wide presentation callbacks
were sparse on the sleeping display. A person at the Mac should, before any
adoption claim:

1. Watch a sustained 1080p60 run and confirm visible motion/color/quality.
2. Confirm audible audio and A/V sync through the physical output.
3. Exercise forward/backward app-level seeking (keyboard/UI) and verify seek
   behavior.
4. Record controller-driven disk-cache transitions (#149) end to end in the
   app, not only the libmpv API probe.
5. Validate normal YouTube/hardware path and any fallback behavior at higher
   resolution/rate if claimed.

## Closure, minimum OS, licensing and distribution limitations

- **Closure and min OS:** both baseline and NASM bundles contain the same 11
  x86_64 dylibs, all reporting exact `minos 11.0`, with every non-system edge
  a verified sibling `@loader_path` and no dylib `LC_RPATH` or IINA edge. The
  frameworks directory is 29,888 KiB allocated in baseline versus 32,076 KiB
  in NASM (~2.1 MiB increase). The RustTube executable is x86_64, `minos 11.0`,
  SDK 15.2; libmpv is loaded dynamically. The bundle contains neither NASM nor
  any library from MacPorts.
- **Platform scope:** only x86_64 macOS 11.0 deployment target was built and
  only Big Sur 11.7.11 was executed. macOS 11.0 itself was not boot-tested and
  arm64/universal was not built/tested.
- **Licensing retention:** retain the #151 LGPL libmpv/FFmpeg/libplacebo
  notices, exact corresponding source/patch/build information and library
  replacement/relinking rights; also retain the FreeType License option,
  FriBidi LGPL-2.1-or-later, HarfBuzz Old MIT/per-file notices, libass ISC
  (static) and applicable fast_float header notices. The assembly variant uses
  the same pinned sources and LGPL FFmpeg configuration; add the NASM
  version/hash and `--x86asmexe` build detail to corresponding build
  information. NASM itself (BSD build-time tool, MacPorts `minos 15.0`) is not
  bundled or distributed. `runtime-notices.tar.gz` captured the primary
  upstream notices from the exact unpacked sources (evidence-only, not
  committed); cached archives/patched sources stay in the VM for
  corresponding-source verification. See
  [macos-libmpv-poc-151-licenses.md](macos-libmpv-poc-151-licenses.md).
- **Signing/distribution:** the scratch bundle is ad-hoc signed. The fresh
  bundle passed `codesign --verify --deep --strict`; `spctl --assess --type
  execute --verbose=2` returned 3 (`rejected`). Developer ID signing,
  notarization, hardened runtime/library validation, quarantine/library-
  validation tests and a complete notice/source audit are still required
  before distribution. Big Sur 11.7.11 runtime evidence does not establish a
  boot test on 11.0.

## Limitations and follow-up

- The recipe reproduces the pinned configuration and closure but does not
  claim byte-identical archives across different work prefixes.
- Haswell-specific global targets and LTO were not run; profiling prioritizes
  first-render/steady-state IOSurface/OpenGL synchronization and surface
  lifetime over compiler flags. The software renderer remains below 60 fps in
  the 1080p60 stress test.
- Direct VideoToolbox performance remains ~41% higher CPU than IINA at
  1080p60 in the matched offscreen probe, with most output drops occurring at
  startup (first render-plus-flush is ~60–67 ms versus ~7–8 ms for IINA).
  The CPU and output-drop gap are not closed by NASM.
- Generic assembly is confirmed compiled and runtime-dispatched (AVX2/FMA3
  and older kernels); it is not evidence that direct hardware VideoToolbox
  playback calls those kernels, and the CPU gap is not explained by FFmpeg
  revision/source inspection alone.

## Adoption recommendation

Keep IINA 1.3.5 / the existing stack as the **default and fallback**. Preserve
the generic x86_64 NASM bundle and this reproducible recipe as experimental
tooling for further investigation only. The playback stack is not ready for a
production integration ticket. Before reconsidering adoption:

1. Instrument first-render and steady-state IOSurface/OpenGL synchronization
   and surface lifetime against IINA to locate the remaining CPU/render gap.
2. Complete owner-visible playback/audio/seek and controller-driven cache
   checks on the physical Mac.
3. Validate Developer ID signing, notarization, quarantine, library validation,
   and the complete license/notice/corresponding-source obligations.
4. Repeat matched measurements if any new build/configuration changes; keep
   the generic runtime-dispatched build separate from any CPU-specific
   experiment and do not raise the minimum CPU requirement silently.
