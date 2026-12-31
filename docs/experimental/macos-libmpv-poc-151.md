# Experimental macOS libmpv 0.42.0 proof of concept (#151)

> **Research-only, opt-in prototype.** This package is an isolated
> reproduction of the `tapioaali/random#151` feasibility experiment. It does
> not change RustTube production code, Cargo files, production defaults, CI
> workflows, existing production tools/docs, or #149 behavior. Do not treat it
> as a release recipe or adopt it as the default stack. Keep IINA 1.3.5 / the
> existing libmpv stack as the default and fallback.

> **Follow-up (#152):** the clean one-shot replay, MacPorts/NASM toolchain,
> assembly-enabled build, matched benchmark results and profiling are recorded
> in [macos-libmpv-optimization-152.md](macos-libmpv-optimization-152.md). The
> #151 record below is retained as the historical feasibility package; the
> recommendation remains keep IINA as default and the standalone stack as an
> opt-in experiment only.

The experiment established that mpv 0.42.0 with FFmpeg 9.1 can be built for
x86_64 macOS 11.0, bundled as a self-contained `RustTube.app` scratch bundle,
and launched on the physical Intel Mac (Big Sur 11.7.11) without IINA or
`DYLD_LIBRARY_PATH`. It played local H.264 and an owner-approved YouTube A/V
fixture, selected direct VideoToolbox through RustTube's OpenGL -> IOSurface ->
Metal path, and fell back to software decoding when direct VideoToolbox was
unavailable. In matched offscreen tests it was slower in CPU and dropped frames
at 1080p60, so the recommendation remains **keep IINA as default/fallback; keep
this as an opt-in experimental prototype only**. See
[License and dependency inventory](macos-libmpv-poc-151-licenses.md).

## Files

All reproduction files live under `tools/macos-libmpv-poc/`:

| File | Purpose |
| --- | --- |
| `fetch-sources.sh` | Downloads, checksum-verifies, and unpacks all pinned sources and build-tool wheels. Parameters: `MPV_POC_WORK`. |
| `build-ffmpeg.sh` | Builds FFmpeg 9.1 with the validated minimal configuration. |
| `build-deps.sh` | Builds pkgconf, FriBidi, FreeType, HarfBuzz, libass, and libplacebo. |
| `build-mpv.sh` | Applies `mpv-0.42.0-embedded-macos.patch` idempotently, builds the minimal libmpv profile, and checks for unbound symbols. |
| `package.py` | Packaging helper: copies the reachable Mach-O closure, rewrites install names/rpaths, ad-hoc signs, and verifies the scratch bundle. |
| `run-app.sh` | Physical-Mac validation helper for `gpu`, `default`, `fallback`, and `youtube` runs with disposable profiles. |
| `probes/probe.c` | Optional libmpv OpenGL/software render probe used for matched performance and direct decode checks. |
| `probes/probe-validation.c` | Optional libmpv probe for cache/seek transitions and decoder variants. |
| `probes/tls-probe.c` | Small FFmpeg HTTPS probe using the bundled `libavformat`/`libavutil`. |
| `mpv-0.42.0-embedded-macos.patch` | The mpv build patch used by the validated experiment. |
| `SOURCES.sha256` | SHA-256 manifest for every build input (paths relative to `MPV_POC_WORK`). |

No app archive, large logs, fixture media, keys, credentials, hostnames, or
generated build outputs are committed.

## Pinned sources and verified identities

`SOURCES.sha256` is the authoritative checksum manifest. Paths in the manifest
are relative to `$MPV_POC_WORK`; verify with
`(cd "$MPV_POC_WORK" && shasum -a 256 -c <repo>/tools/macos-libmpv-poc/SOURCES.sha256)`.

| Source | Pinned identity | Archive SHA-256 |
| --- | --- | --- |
| mpv 0.42.0 | tag `v0.42.0`, commit `b0841e8c4d156b8403dc1876c4cbd9011eb583f3` | `bcfebbfa2b65a6d88dc97ea18117831072373e38b5785a2afb874ed4df5070dd` |
| FFmpeg 9.1 | commit `74e4393595cf2b5857f0da925c4e0dd74ea306e5` | `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433` |
| libplacebo 7.387.0 | tag `v7.387.0`, commit `275f7dea27924cdd34ab2e6c20e448b6bc4fab65` | `f9e62d3774a9c4cfd198ec3abaa88294aaade2e31c04d5ab02bcf4abc98b1df5` |
| fast_float header submodule | commit `97b54ca9e75f5303507699d27c6b4f4efe4641a1` | `2b132274539286e41f37857cac22aa8441d21bd86d55de825a3342b149f66801` |
| Vulkan-Headers header submodule | commit `74d8a6cb930c68ef617b202c3ff3c59d919e086b` | `75967a8288ff16044a86d1af462b96d2e75c435937efb75f2bb4102ab0382f29` |
| pkgconf 2.5.1 | release tarball | `cd05c9589b9f86ecf044c10a2269822bc9eb001eced2582cfffd658b0a50c243` |
| FriBidi 1.0.16 | release tarball | `1b1cde5b235d40479e91be2f0e88a309e3214c8ab470ec8a2744d82a5a9ea05c` |
| FreeType 2.14.1 | release tarball | `32427e8c471ac095853212a37aef816c60b42052d4d9e48230bab3bdf2936ccc` |
| HarfBuzz 12.3.2 | release tarball | `6f6db164359a2da5a84ef826615b448b33e6306067ad829d85d5b0bf936f1bb8` |
| libass 0.17.4 | release tarball | `78f1179b838d025e9c26e8fef33f8092f65611444ffa1bfc0cfac6a33511a05a` |
| Meson 1.10.2, Ninja 1.13.0, Jinja2 3.1.6, MarkupSafe 3.0.3 | pinned wheels in `SOURCES.sha256` | see manifest |

mpv 0.41.0 was inspected only to compare the Cocoa clipboard dependency; it is
not a build input. The retained research manifest recorded its source archive
SHA-256 as `ee21092a5ee427353392360929dc64645c54479aefdb5babc5cfbb5fad626209`.
The patch applied to mpv 0.42.0 is `mpv-0.42.0-embedded-macos.patch`.

Verified RustTube input for packaging:

- Commit `b568e078b7438601de3e5d996f4ee0e1fc9ac32a` (includes #149), built by
  the verified Intel workflow; the packaging helper reuses the executable and
  does not rebuild RustTube.
- Verified input archive `RustTube-macos-x86_64.tar.gz` SHA-256:
  `a492d0d468ca214b6c258feba14e993230e46421edaa32489b0265b6d497f753`.

Verified scratch test archive from the experiment (not committed, ad-hoc signed,
not for redistribution): `RustTube-mpv151-final.tar.gz`, 32,910,383 bytes,
SHA-256 `1aa2021186090e6648a744f3400e17fb04917219ed136b66d87adf3405bdfab7`.

Build environment actually used: local Docker macOS 15 VM, macOS 15.8.5
x86_64, Command Line Tools SDK 15.2, Apple clang 16.0.0 (16.4 / SDK 15.5 was
also compatible), 4 vCPUs, 4 GiB RAM, 128 GiB disk. Measured build stages:
FFmpeg 237.82 s; dependency batch 199.14 s through its first libplacebo
failure, then 5.34 s for the successful libplacebo retry; patched mpv rebuild
16.83 s plus 3.62 s final link-fix rebuild. These are stage timings, not a
clean end-to-end replay. Scratch retained 891 MiB including failed attempts.

## Prerequisites

Build VM (x86_64 macOS, verified on the Docker VM described in
`DOCKER-BUILD.md`):

- macOS Command Line Tools with `clang`, `make`, `otool`, `install_name_tool`,
  `codesign`, `lipo`, `vtool`, `plutil`, `shasum`, `tar`, `unzip`, `patch`, and
  `curl`; `python3`/`pip` with the pinned CLT Python 3.9 wheel set (the pinned
  MarkupSafe wheel is `cp39` x86_64 macOS; another Python version would select
  a different MarkupSafe wheel and fail manifest verification).
- Network access for downloads. Full Xcode is not required (`xcodebuild` is
  expected to be unavailable with CLT only).
- `MACOSX_DEPLOYMENT_TARGET=11.0`, target `x86_64-apple-darwin`, and
  `-Werror=unguarded-availability-new` for C/C++/Objective-C where applicable.
- Enough free space for extracted sources, build trees, prefix, and package
  (the experiment retained ~891 MiB with failed attempts and artifacts).

Physical validation Mac (verified: Intel Mac, Big Sur 11.7.11 x86_64, Intel
Iris):

- Strict, pinned SSH access and local private-key/known-hosts paths kept
  outside the repository, following `DOCKER-BUILD.md` and the local notes for
  #131 (`MAC_HOST`, `MAC_KEY`, `MAC_KNOWN_HOSTS`; placeholders only, never
  commit real values). No `sudo`, no Gatekeeper/security changes, no writes to
  `/Applications/RustTube.app`, IINA, user data, or settings.
- Local `ffmpeg` and `clang` already present for fixtures and probes.
- A new empty scratch directory on the Mac. Do not reuse an existing scratch
  directory or overwrite an earlier run.

The deployment target is 11.0; actual execution was validated on Big Sur
11.7.11. macOS 11.0 itself was not boot-tested, and arm64 was not built or
tested.

## Build and package sequence

Set one work directory and use it consistently. Nothing hardcodes a personal
path; all scripts default to `$HOME/mpv-151-poc` and respect `MPV_POC_WORK`.

```sh
export MPV_POC_WORK="$HOME/mpv-151-poc"   # use a new/non-destructive work directory
cd /path/to/RustTube                       # repo checkout on the experimental branch
bash tools/macos-libmpv-poc/fetch-sources.sh
bash tools/macos-libmpv-poc/build-ffmpeg.sh
bash tools/macos-libmpv-poc/build-deps.sh
bash tools/macos-libmpv-poc/build-mpv.sh
```

1. **Fetch and verify.** `fetch-sources.sh` downloads the three principal
   archives to `$MPV_POC_WORK`, dependency tarballs to `downloads/`, pinned
   build-tool wheels to `wheels/`, verifies everything against `SOURCES.sha256`,
   extracts the principal and dependency trees, extracts the two header-only
   libplacebo submodules into
   `libplacebo-7.387.0/3rdparty/{fast_float,Vulkan-Headers}`, unpacks the wheels
   into `tools/`, and creates the corrected Ninja symlink
   `tools/bin/ninja -> ../ninja-1.13.0.data/scripts/ninja` (the captured
   `fetch.sh` had an incorrect `../ninja/data/bin/ninja` target). Re-running is
   safe: existing downloads are reused after verification, existing extracted
   trees are left in place, and bad checksums fail instead of overwriting.
2. **FFmpeg.** `build-ffmpeg.sh` runs the captured configure recipe in
   `ffmpeg-9.1`: shared libraries, no static libraries, no autodetection,
   VideoToolbox, Secure Transport, zlib, `--disable-x86asm`, no docs/debug,
   `--extra-cflags=-Werror=unguarded-availability-new`. `JOBS` defaults to 3.
3. **Dependencies.** `build-deps.sh` runs Meson/Ninja for pkgconf (static
   build tool), FriBidi, FreeType (HarfBuzz/brotli/bzip2/png disabled),
   HarfBuzz (auto features disabled, FreeType enabled, utilities/tests
   disabled), libass (auto features disabled, CoreText enabled), and
   libplacebo (auto features/demos disabled) into `$MPV_POC_WORK/prefix`.
   The prefix `pkg-config` symlink is forced and existing Meson build
   directories are reconfigured rather than failing on a second run.
   The original experiment fetched the header submodules only after a first
   libplacebo failure; the cleaned script fetches and extracts them before the
   build.
4. **mpv.** `build-mpv.sh` applies `mpv-0.42.0-embedded-macos.patch` to
   `mpv-0.42.0` if it is not already applied (and refuses an unexpected partial
   state), then configures a minimal release libmpv build:
   `--auto-features=disabled -Dcplayer=false -Dlibmpv=true -Dgpl=false
   -Db_lundef=true -Dbuild-date=false -Dcocoa=enabled -Dgl=enabled
   -Dgl-cocoa=enabled -Dvideotoolbox-gl=enabled -Dcoreaudio=enabled
   -Dswift-build=disabled` with the captured compiler/linker flags
   (`-Werror=unguarded-availability-new`,
   `LDFLAGS=-Wl,-headerpad_max_install_names`). The original `build-mpv-linked.sh`
   used `--reconfigure`; on a fresh directory this helper uses `setup` and on an
   existing `b-mpv` directory uses `--reconfigure`. After install it checks
   `nm -m -u` on `prefix/lib/libmpv.2.dylib` and fails if any undefined
   external symbol lacks a library binding (a regression guard for the
   `-Db_lundef=true` and IOSurface link fix; the final successful experiment
   had none).
5. **RustTube input.** Build or reuse the verified Intel RustTube archive at
   commit `b568e078b7438601de3e5d996f4ee0e1fc9ac32a` (the routine helper is
   `tools/macos-vm/build-intel.sh`, or use the verified archive). Put it at
   `$MPV_POC_WORK/input/RustTube-macos-x86_64.tar.gz`. Its expected SHA-256 is
   `a492d0d468ca214b6c258feba14e993230e46421edaa32489b0265b6d497f753`.
   The packaging helper takes `--input`, `--prefix-lib`, `--out`, `--work-dir`,
   `--input-sha256`, `--skip-input-hash-check`, and `--force`; it never
   modifies the input or prefix.
6. **Package the scratch bundle.**

   ```sh
   python3 tools/macos-libmpv-poc/package.py --work-dir "$MPV_POC_WORK"
   ```

   The helper extracts the input archive into `$MPV_POC_WORK/package`
   (refusing an existing output unless `--force`, which replaces only that
   output directory and never the input/prefix), creates
   `RustTube.app/Contents/Frameworks`, recursively copies only the reachable
   non-system Mach-O closure from `$MPV_POC_WORK/prefix/lib`, rewrites install
   names to `@loader_path/<name>`, deletes `LC_RPATH` entries from copied
   dylibs, ad-hoc signs each dylib and the app, and runs
   `codesign --verify --deep --strict`. It rewrites `Info.plist` to a distinct
   scratch identity (`CFBundleIdentifier` suffixed `.mpv151`, name
   `RustTube mpv 151`) and removes `CFBundleURLTypes` so the scratch bundle does
   not register production URL schemes. It checks `x86_64`-only architecture and
   `minos 11.0`, and prints the closure. For a freshly built input archive that
   is not byte-identical to the pinned archive, pass `--skip-input-hash-check`.
   The helper was derived from the captured `package.py` with all paths
   parameterized (no `~/mpv-151` or personal path substitutions), output
   overwrite protection, and archive member validation.
7. **Verify and archive.**

   ```sh
   cd "$MPV_POC_WORK/package"
   codesign --verify --deep --strict RustTube.app
   # Expect no LC_RPATH output:
   otool -l RustTube.app/Contents/Frameworks/*.dylib | grep -A2 LC_RPATH || true
   tar -czf "$MPV_POC_WORK/RustTube-mpv151-final.tar.gz" -C "$MPV_POC_WORK/package" RustTube.app
   (cd "$MPV_POC_WORK" && shasum -a 256 RustTube-mpv151-final.tar.gz > RustTube-mpv151-final.tar.gz.sha256)
   ```

Expected scratch bundle layout:

```text
RustTube.app/
  Contents/
    Info.plist                 # identifier io.github.rusttube.RustTube.mpv151
    MacOS/rusttube             # verified RustTube Intel executable (reused)
    Resources/                 # icon/license files from input archive
    Frameworks/                # 11 x86_64 dylibs, all minos 11.0, ~29 MiB
      libmpv.2.dylib
      libplacebo.387.dylib
      libavcodec.63.dylib
      libavfilter.12.dylib
      libavformat.63.dylib
      libavutil.61.dylib
      libswresample.7.dylib
      libswscale.10.dylib
      libfreetype.6.dylib
      libfribidi.0.dylib
      libharfbuzz.0.dylib
```

`libavdevice` is outside the reachable closure and is not bundled. Every
non-system Mach-O edge in the bundled dylibs resolves to a sibling via
`@loader_path`; bundled dylibs remain signed ad-hoc. The source-built libs are
`libmpv.2.dylib`, `libplacebo.387.dylib`, six FFmpeg `libav*`/`libsw*` dylibs,
and the FreeType/FriBidi/HarfBuzz dylibs; libass is statically linked into
libmpv. System frameworks/libraries (`VideoToolbox`, `OpenGL`, `IOSurface`,
`CoreAudio`, `CoreText`, `CoreVideo`, `Security`, `libSystem`, `libz`, etc.) are
supplied by macOS and not bundled.

## Physical Big Sur validation

The experiment used strict pinned SSH host-key checking and disposable
profiles. Keep host/user/key values in the local environment or local SSH
configuration as described in `DOCKER-BUILD.md`/`#131`; never embed them in
files or disable host-key checking. Transfer only to a new scratch directory
and verify the archive checksum before extracting.

Example transfer/extract outline using the local SSH values from
`DOCKER-BUILD.md` (replace the remote scratch-dir placeholder with a **new**
directory name; keep the strict host-key options):

```sh
SSH_OPTS="-i $MAC_KEY -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=none -o UserKnownHostsFile=$MAC_KNOWN_HOSTS"
scp $SSH_OPTS "$MPV_POC_WORK/RustTube-mpv151-final.tar.gz" \
  "$MPV_POC_WORK/RustTube-mpv151-final.tar.gz.sha256" \
  "$MAC_HOST:<new-scratch-dir>/"
scp $SSH_OPTS tools/macos-libmpv-poc/run-app.sh \
  tools/macos-gpu-benchmark/inventory.py tools/macos-gpu-benchmark/loopback.py \
  tools/macos-libmpv-poc/probes/probe.c \
  tools/macos-libmpv-poc/probes/probe-validation.c \
  tools/macos-libmpv-poc/probes/tls-probe.c \
  "$MAC_HOST:<new-scratch-dir>/"
ssh $SSH_OPTS "$MAC_HOST" \
  "cd '<new-scratch-dir>' && shasum -a 256 -c RustTube-mpv151-final.tar.gz.sha256 && tar -xzf RustTube-mpv151-final.tar.gz"
```

Copy `$MPV_POC_WORK/prefix/include/mpv/{client.h,render.h,render_gl.h}` to the
same scratch directory for the optional probes. `run-app.sh` expects
`inventory.py` to be executable; ensure the copied file is executable in the
scratch directory.

Scratch directory contents used for validation (generic layout):

```text
$POC_ROOT/
  RustTube.app/                    # extracted from verified package archive
  run-app.sh                       # copy of tools/macos-libmpv-poc/run-app.sh
  inventory.py, loopback.py        # copies from tools/macos-gpu-benchmark/ (inventory.py executable)
  probe.c, probe-validation.c, tls-probe.c
  client.h, render.h, render_gl.h  # from $MPV_POC_WORK/prefix/include/mpv/
  fixtures/                        # local synthetic media (not committed)
  disk-cache/                      # created by the cache probe
```

Create local fixtures on the Mac (example commands; fixture media is never
committed). The exact byte hashes of generated media will vary with the local
ffmpeg build; validate behavior, not fixture hashes:

```sh
mkdir -p "$POC_ROOT/fixtures"
ffmpeg -nostdin -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=1280x720:rate=60" \
  -f lavfi -i 'aevalsrc=0.25*sin(2*PI*440*t)*lt(mod(t\,1)\,0.12):s=48000' \
  -t 15 -c:v libx264 -preset ultrafast -crf 23 -pix_fmt yuv420p -g 120 \
  -c:a aac -ac 2 -shortest -y "$POC_ROOT/fixtures/1280x720-60.mp4"
ffmpeg -nostdin -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=640x360:rate=30" -t 15 -an \
  -c:v libvpx-vp9 -b:v 0 -crf 32 -pix_fmt yuv420p \
  -y "$POC_ROOT/fixtures/640x360-30.mp4"
```

Compile the optional probes from the scratch directory after copying the mpv
public headers (`client.h`, `render.h`, `render_gl.h`) there:

```sh
cd "$POC_ROOT"
clang -O2 probe-validation.c -I"$POC_ROOT" \
  -L"$POC_ROOT/RustTube.app/Contents/Frameworks" -lmpv.2 \
  -Wl,-headerpad_max_install_names -framework OpenGL -o probe-validation
install_name_tool -change @loader_path/libmpv.2.dylib \
  @loader_path/RustTube.app/Contents/Frameworks/libmpv.2.dylib probe-validation
codesign --force --sign - probe-validation
# probe.c is compiled the same way (replace the source/output names)
clang -O2 probe.c -I"$POC_ROOT" \
  -L"$POC_ROOT/RustTube.app/Contents/Frameworks" -lmpv.2 \
  -Wl,-headerpad_max_install_names -framework OpenGL -o probe
install_name_tool -change @loader_path/libmpv.2.dylib \
  @loader_path/RustTube.app/Contents/Frameworks/libmpv.2.dylib probe
codesign --force --sign - probe
clang -O2 tls-probe.c -o tls-probe
```

### 1. Loaded libraries and identity

Run a local GPU-mode launch:

```sh
POC_ROOT="$POC_ROOT" bash "$POC_ROOT/run-app.sh" gpu
```

Check `$POC_ROOT/app-gpu/app.log` for:

- `[mpv] loaded .../RustTube.app/Contents/Frameworks/libmpv.2.dylib (client API 2.6)`
- `[renderer] Metal GPU (OpenGL IOSurface) decoder=videotoolbox pixelformat=videotoolbox ...`
- `[cplayer] mpv v0.42.0` and `FFmpeg version: 9.1` in the mpv log.
- `lsof -p <pid>` in `app-gpu/loaded-*.txt` resolves `libmpv`, `libav*`,
  `libplacebo`, etc. from the bundle's `Contents/Frameworks`, not IINA or
  `DYLD_LIBRARY_PATH`.

Run the libmpv identity/closure probe:

```sh
./probe-validation "$POC_ROOT/fixtures/1280x720-60.mp4" gl videotoolbox 1280 720 5 yes 2>&1 | head -30
```

It prints `CLIENT_API 131078` (API 2.6), `VERSION mpv-version=mpv v0.42.0`,
`VERSION ffmpeg-version=9.1`, and one `IMAGE` line per mapped bundle library
(11 x86_64 dylibs under `RustTube.app/Contents/Frameworks`). Its `SAMPLE` lines
should report `hwdec-current=videotoolbox` and
`video-params/pixelformat=videotoolbox`; at close it prints a `RESULT` line, a
readback line with `gl_error=0`, and no missing library errors. The app log's
`Metal GPU (OpenGL IOSurface)` line confirms RustTube's own OpenGL -> BGRA
IOSurface -> GPUI Metal path, and a software OpenGL renderer is not expected on
the Intel Iris target.

### 2. Local media and VideoToolbox

- `gpu` mode sets `macos_gpu_composition=true` and expects direct VideoToolbox:
  log `Using hardware decoding (videotoolbox)`, `Decoder format: ... videotoolbox[nv12]`,
  `AO: [coreaudio] ...`, and `[renderer] Metal GPU (OpenGL IOSurface) decoder=videotoolbox pixelformat=videotoolbox`.
- `default` mode sets `macos_gpu_composition=false` and expects the established
  copy-back path: `Using hardware decoding (videotoolbox-copy)` and
  `[renderer] software copy-back decoder=videotoolbox-copy pixelformat=nv12`.
- The `probe-validation` and `probe` binaries can also check decoder variants
  directly, for example `gl videotoolbox`, `gl videotoolbox-copy`, and
  `sw no` (the CLI syntax is
  `probe FILE gl|sw HWDEC WIDTH HEIGHT SECONDS yes|no`).

### 3. YouTube A/V

Use an owner-approved YouTube fixture URL via `POC_YOUTUBE_URL`; do not hardcode
a video URL in committed files:

```sh
POC_ROOT="$POC_ROOT" POC_YOUTUBE_URL='<owner-approved-url>' bash "$POC_ROOT/run-app.sh" youtube
```

This uses the signed-out `visionos` route over the ordinary network (separate
from the loopback fixture server), H.264 preference, and GPU composition. The
captured validation played a 1080p60 H.264 / 44.1 kHz stereo AAC fixture:
CoreAudio opened stereo, direct `videotoolbox` was selected, render callbacks
sustained near 60 fps, and mapped libraries came from the bundle. Transport
URLs and owner-approved video identities are not stored in the repo.

### 4. Software fallback

Run the VP9/no-audio fixture in `fallback` mode:

```sh
POC_ROOT="$POC_ROOT" bash "$POC_ROOT/run-app.sh" fallback
```

Expected in `app-fallback/app.log`: `GPU renderer failed, restarting in software
copy-back: direct VideoToolbox unavailable (hwdec-current=no,
pixelformat=yuv420p)`, followed by `software copy-back decoder=no
pixelformat=yuv420p` renderer lines and a playback restart around 0.77 s
(`playback restart complete @ 0.766667` observed). Separately, CLI probes can
check `videotoolbox-copy` and `no`:

```sh
./probe-validation "$POC_ROOT/fixtures/1280x720-60.mp4" gl videotoolbox-copy 1280 720 15.4 no
./probe-validation "$POC_ROOT/fixtures/1280x720-60.mp4" sw no 1280 720 15.4 no
```

The first should report `hwdec-current=videotoolbox-copy` with `pixelformat=nv12`;
the second should report `hwdec-current=no` with `pixelformat=yuv420p`.

### 5. Seek and disk cache

Use `probe-validation` with `POC_CACHE_DIR` (the probe sets
`demuxer-cache-dir` before `mpv_initialize`, enables cache, and walks cache
states at ~2 s intervals while seeking exactly to 10 s and back to 2 s):

```sh
mkdir -p "$POC_ROOT/disk-cache"
POC_CACHE_DIR="$POC_ROOT/disk-cache" ./probe-validation \
  "$POC_ROOT/fixtures/1280x720-60.mp4" gl videotoolbox 1280 720 15.4 yes \
  > "$POC_ROOT/validation-cache-audio.log" 2>&1
grep -E 'CACHE|playback restart|RESULT' "$POC_ROOT/validation-cache-audio.log"
```

Expected: `CACHE stage=0 current=yes`, a `CACHE_FILE mpv-cache-*.dat` during
playback, A/V playback restart at `10.000000`, then a backward restart at
`2.000000`, then `CACHE stage=2 current=no`, and `SAMPLE` lines with
`hwdec-current=videotoolbox` and `pixelformat=videotoolbox`. The cache file is
removed at close. This verifies bundled libmpv library behavior underlying #149;
it does not exercise RustTube's seek UI or controller acknowledgements end to
end.

### 6. TLS

Run the bundled-FFmpeg HTTPS probe from the scratch directory containing
`RustTube.app` (it dlopens `RustTube.app/Contents/Frameworks/libavformat.63.dylib`
and `libavutil.61.dylib`, sets `tls_verify=1` and a timeout, and reads 64 bytes
from a GitHub raw URL):

```sh
cd "$POC_ROOT"
./tls-probe
```

Expected: `HTTPS verify=1 open=0` and `HTTPS body bytes=64`. On Big Sur the
FFmpeg HTTPS backend uses Secure Transport; no third-party TLS library is
bundled. This validates the bundled libavformat TLS path.

### 7. Signing and Gatekeeper expectations

The scratch bundle is ad-hoc signed. `codesign --verify --deep --strict
RustTube.app` passed in the experiment, while `spctl --assess` rejected the
artifact. A locally built, non-quarantined scratch copy launched through
Launch Services (`open`) without security changes. Do not disable Gatekeeper or
change system security settings; quarantine behavior for a normal download and
Developer ID signing/notarization were not validated.

### 8. Performance probe (optional)

`probe.c` was used for the matched offscreen comparison against the existing
IINA 1.3.5 stack, with local 15 s H.264 clips rendered offscreen via CGL at
1280x720 with audio disabled and direct VideoToolbox verified. The probe output
includes per-frame timings, `RESULT` CPU/RSS, and a readback check. Reproducing
the full matched benchmark requires the local IINA comparator stack and its
pinned provenance; do not treat results as full-app desktop performance. The
captured results are in the limitations section below.

## Known blockers and limitations

- **mpv patch is required for this embedded profile.** Unmodified minimal builds
  were blocked in two ways: disabling Swift left the Cocoa clipboard source
  including a generated Swift header (`clipboard-mac.m`), and excluding that
  file alone linked a dylib that aborted on Big Sur with unresolved
  `_cocoa_set_input_context`; CLT Swift 6.0.3 targeting x86_64 macOS 11.0 with
  no-Vulkan failed in `video/out/mac/view.swift` because `MetalLayer` was
  unavailable. The tested patch removes the native clipboard backend from
  meson, guards Swift-only input/application/clipboard calls with
  `HAVE_COCOA && HAVE_SWIFT`, and links IOSurface explicitly for
  `videotoolbox-gl`. This establishes the **patched** release as viable for the
  embedded profile; it does not establish an unmodified minimal build. Source
  inspection found the Cocoa clipboard dependency in mpv 0.41.0 too; 0.41.0 was
  not built. An upstream fix or maintained tracked patch is needed before any
  production use.
- **No clean empty-directory replay.** The build is reproducible as a captured
  local research profile with pinned sources/checksums, patch, cleaned scripts,
  and packaging helper, but the final sequence was not replayed end to end from
  an empty directory. The cleaned scripts in this package have been checked for
  syntax and static consistency but were not re-run on the VM or physical Mac
  for this isolated packaging change. Measured stage timings are not a clean
  end-to-end timing. The original capture's fetch symlink defect (fixed in
  `fetch-sources.sh`), personal path assumptions, and non-idempotent steps
  (fixed where feasible) were not exercised in a fresh VM replay.
- **Assembly-disabled performance caveat.** FFmpeg was configured with
  `--disable-x86asm` and no NASM/x86 assembly. In matched 15 s offscreen tests
  at 1280x720 with direct VideoToolbox and no audio (CPU is percent of one core;
  RSS is peak MiB; drops are mpv output drops; decoder drops were zero):

  | Input | IINA 1.3.5 CPU / RSS / drops | New stack CPU / RSS / drops |
  | --- | ---: | ---: |
  | 720p30 | 9.5% / 34.4 / 0 | 11.0% / 26.9 / 0 |
  | 1080p30 | 9.3% / 36.8 / 0 | 11.3% / 34.7 / 0 |
  | 720p60 | 13.2% / 36.2 / 0 | 16.8% / 28.8 / 1 |
  | 1080p60 | 14.2% / 39.1 / 0 | 19.6% / 36.9 / 5 |
  | 1080p60 repeat, reverse order | 14.2% / 39.0 / 0 | 20.1% / 37.1 / 5 |

  The 1080p60 result repeated (roughly 38-42% more probe CPU, lower peak RSS,
  five output drops). At that workload the new stack's software render probes
  recorded 503 output drops with hardware copy-back and 493 with CPU decoding.
  The minimal mpv profile rejected the app's `ytdl`, `osc`, and `zimg` options.
  The experiment does not isolate which build/version differences caused the
  performance gap; an assembly-enabled clean rebuild and further profiling are
  needed.
- **Signing and quarantine.** Ad-hoc signatures passed
  `codesign --verify --deep --strict`, but `spctl --assess` rejected the
  artifact. Launch Services opened the locally built, non-quarantined scratch
  copy without security changes. Developer ID signing, notarization, hardened
  runtime/library validation, and a normal quarantined download are unverified.
  See the license inventory for corresponding-source and relinking/replacement
  obligations before any signed distribution.
- **Visible/audible/sustained-scanout unverified.** The validation display was
  asleep and checks ran over SSH. Audio initialization/playback clocks, render
  callbacks, and Metal import verify software behavior, not visible motion,
  audible output, A/V sync, or sustained scanout. GPUI Metal command-buffer
  completions and drawable presentation callbacks are explicitly not scanout.
  Launch Services checks did not include a physical Finder click. Owner-visible
  playback, audio, seeking, and scanout checks remain required.
- **Seek UI and app-level behavior.** The seek/disk-cache evidence verifies
  bundled libmpv library behavior underlying #149; it does not exercise
  RustTube's seek UI or controller acknowledgements end to end.
- **Platform scope.** Only x86_64 macOS 11.0 deployment target was built and
  only Big Sur 11.7.11 was executed; macOS 11.0 itself and arm64/universal were
  not boot/built/tested. The scratch bundle has a distinct identifier and omits
  production URL scheme registrations.

## Adoption recommendation

Keep IINA 1.3.5 / the existing stack as the **default and fallback**. Preserve
this patched newer stack only as an opt-in experimental prototype if useful for
follow-up. Before any adoption decision:

1. Resolve the mpv Swift/clipboard/IOSurface build guards upstream or maintain a
   tracked patch.
2. Run a clean pinned, assembly-enabled rebuild from an empty directory and
   verify the captured script sequence end to end.
3. Repeat matched full-app benchmarks against IINA 1.3.5 and profile the CPU and
   1080p60 output-drop gap.
4. Complete owner-visible/audible playback, seek UI, A/V sync, and sustained
   scanout checks on the physical target.
5. Validate Developer ID signing, notarization, quarantine, library validation,
   and license/notice/relinking compliance before distribution.

There is no reason to delay #149 or change the IINA fallback for this
experiment.
