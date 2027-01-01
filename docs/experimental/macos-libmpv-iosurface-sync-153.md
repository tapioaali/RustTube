# Experimental macOS libmpv VideoToolbox/IOSurface/OpenGL synchronization (#153)

> **Research-only, opt-in investigation package.** This guide packages the
> verified `tapioaali/random#153` instrumentation, controls, probes and
> experiments. It does not change RustTube production code, Cargo files,
> production defaults, CI workflows, mpv build defaults, IINA handling or any
> installed app or dependency. Do not treat the matrix-prewarm patch as a
> production renderer change or this as a release recipe.
>
> **Recommendation:** keep IINA 1.3.5 / the existing stack as the default and
> fallback, and keep the #152 generic x86_64 NASM standalone build as an
> opt-in experiment only. The 1080p60 cold-start gap is mostly renderer-default
> CPU work (first-use fruit dither generation costs ~27-29 ms plus newer
> resampling setup/passes). The separate steady-state gap persists with
> old-style options; CGL per-plane mapping calls cost more despite equal mapping
> counts. The matrix-prewarm patch is a research-only startup scheduling
> experiment, not a steady-state optimization or a passed production adoption
> gate.

Historical records:
[#152 optimization recipe](macos-libmpv-optimization-152.md),
[#151 POC package](macos-libmpv-poc-151.md), and
[#151 license/dependency inventory](macos-libmpv-poc-151-licenses.md).
Tracker input: [tapioaali/random#153](https://github.com/tapioaali/random/issues/153);
published investigation report and evidence map:
[#153 report comment](https://github.com/tapioaali/random/issues/153#issuecomment-8252419762).

## Provenance and scope

- Historical provenance: the original implementation used the Windows checkout
  `D:\projektit\RustTube-153`, branch `issue-153-videotoolbox-iosurface-sync`,
  based on commit `fa4e790a0b2b4012d24b02bec4a8f26b77831f56` (after RustTube
  PR #9 merged #152). Issue-numbered Windows checkouts are retired historical
  paths; do not create or rely on them. Portable reproduction entry point: use
  the canonical checkout `D:\projektit\RustTube` on `main`, or an isolated Git
  worktree outside `D:\projektit` at that pinned commit, and run the scripts
  under `tools/macos-libmpv-poc/153` from that checkout. This guide and
  `tools/macos-libmpv-poc/153/` are the implementation packaging for #153; no
  production behavior or defaults were changed.
- Build VM: x86_64 macOS 15.8.5 (24H350), Apple clang 16.x command-line tools,
  NASM 3.02 from MacPorts. Physical Mac: Intel Core i5-4258U, Big Sur 11.7.11
  (20G1443), accelerated offscreen OpenGL, 1280x720 viewport. Both used the
  existing strict SSH host identities. The physical display was asleep during
  the automated runs, so these numbers do not measure display scanout.
- Retained #151/#152 workspaces and installed apps were treated as read-only.
  Scratch work used VM `~/mpv-153` and physical Mac `~/mpv-153`. Retained
  reproduction evidence (`REPORT.md`, raw logs, CSVs and archives) remains in
  the investigation evidence directory outside the repository; this package
  commits only reusable scripts, probes, patches, and small source/header
  archives. No built dylibs, app archives, raw logs, fixtures/media or keys are
  committed.

Retained physical-Mac prerequisites used by the scripts (override with the
environment variables listed under [Experimental tools](#experimental-tools)):

| Retained input | Path on physical Mac | Verified identity |
| --- | --- | --- |
| #152 scratch/recipe | `~/mpv-152` | Candidate archive SHA-256 `9b2d27cbc544d11284bd2e084082bb632df88e174a6edca3bdfd1eee349218de`; `asm/`, `recipe/`, `codec-probes/`, `helpers/`, `run-app.sh`, `tone-long.mp4`, `probe-validation` |
| IINA 1.3.5 retained stack | `~/rt133.4yNdUv/stack` | `libmpv.2.dylib` `ad8e659a26ed476e955560437ace92352e9ebdebcc3f36f8da1268f283135ca5`; `libavcodec.60.dylib` `888ff2fe965e6bbf7f40dfeff4504cb3f3bebb1c5f920aca21a6faf5350630c3`; `libavformat.60.dylib` `576607842c8cbfb0c94392dac6ae5956fab536ff5c8a2538dfc02c6419ddd891`; reports `0.35.0-419-gf79458476b-dirty` / FFmpeg 6.0 |
| Matched 15 s H.264 fixtures | `~/rt136.oQn1Bs` | `1280x720-30.mp4` `48dc80b82df24f39b39aba22a79619718545354dc4fcd7bdda31b77846625363`; `1920x1080-30.mp4` `f9eadc6840d601af90641e492047e50a082bd956a91b901ccd9344eb74aa5139`; `1280x720-60.mp4` `605c53677f204e660bf65e8c943057dd4119bf3ee99f6d7a3fe716d2a2dff0d7`; `1920x1080-60.mp4` `8c5776369490061ca2c5102a4c6df37374f276e4bc4e6dd967df994a15fcb65e` |
| #152 NASM candidate | `~/mpv-152/asm/RustTube.app` | Same #152 archive; NASM 3.02, deployment target macOS 11.0 |

The candidate under test is #152's generic x86_64 assembly-enabled mpv 0.42.0 /
FFmpeg 9.1 (archive `9b2d27cbc544d11284bd2e084082bb632df88e174a6edca3bdfd1eee349218de`);
IINA is the retained comparison control. Upstream mpv commit `f79458476b` is a
source comparison base only and does not reconstruct IINA's dirty build.

## Experimental tools

All reusable tooling lives under
[tools/macos-libmpv-poc/153](../../tools/macos-libmpv-poc/153). The scripts copy
the investigation workflow and expect to be copied flat into the physical Mac or
VM scratch directory `~/mpv-153` (or set `MPV153_DIR` to another work
directory). Optional overrides: `MPV152_DIR` (retained #152 scratch, default
`~/mpv-152`), `MPV153_IINA_STACK` (default `~/rt133.4yNdUv/stack`) and
`MPV153_FIXTURES` (default `~/rt136.oQn1Bs`).

| File | Purpose |
| --- | --- |
| `trace.c` | Diagnostic `DYLD_INSERT_LIBRARIES` interposer for `CGLTexImageIOSurface2D`, `CVPixelBufferGetIOSurface`, `CVBufferGetAttachment`, VideoToolbox decode/wait and selected OpenGL calls. Emits per-frame `TRACE` records. |
| `trace-extra.c` | Expanded interposer built on `trace.c`: additional attachment setters/removers, dictionary getter, color-space factory, CVPixelBuffer retain/release and extra GL calls, with cumulative `EXTRA` snapshots at first frame and after 2 s and 14 s. |
| `probe-original.c` | Retained copy of the #151/#152 libmpv offscreen probe used as the generation input (identical to `../probes/probe.c`). |
| `make-probe.py`, `probe.c`, `probe.diff` | Generates the trace-enabled probe from the original: optional `trace_*` dlsym hooks, `RT_DUMB`/`RT_LEGACY_SCALE` diagnostic options, `CONTEXT` timing and per-frame CPU/wall tracing. |
| `make-preroll.py`, `preroll.c`, `preroll.diff` | Generates the paused-first-render experiment (`RT_PREROLL`, `RT_DITHER`) from the traced probe. |
| `build-trace.sh`, `trace-bench.sh` | Builds `trace.dylib` and IINA/NASM probes from the retained stacks; runs the reversed-order 1080p60 base/trace and dumb/legacy controls. |
| `extra-bench.sh` | Builds `trace-extra.dylib` and runs one extended metadata trace per stack. |
| `preroll-bench.sh` | Builds `nasm/preroll` and runs reversed-order baseline, ordered-dither, legacy-scaling+dither-off and paused-preroll trials. |
| `app-bench.sh` | Separate full-app scratch-bundle workload: builds synchronized 1080p60 A/V fixture, runs scratch `gpu`/`default`/`fallback`/`youtube` modes, library seek/cache probe, and copy-back/CPU stress probes. |
| `dither-probe.c`, `dither-bench.sh`, `dither-source.tgz` | Isolated CPU matrix probe compiled from exact mpv `dither.c`/`ta` sources plus matched headers, linked against the candidate `libavutil.61`. |
| `make-dither-prewarm.py`, `build-dither-prewarm.sh`, `dither-prewarm.patch` | Research-only source patch generator/build script and generated patch for prewarming the default fruit matrix during `gl_video_init()`. |
| `prewarm-bench.sh`, `prewarm-app.sh` | Physical-Mac validation of the rebuilt experimental `libmpv.2.dylib` against stock NASM: reversed offscreen runs, scratch-app GPU/fallback, seek/cache and short software-render probes. |
| `summarize.py` | Reproduces per-run CSV rows from probe log directories (wall-clock milliseconds unless a column ends in `_cpu_ms`; `TRACE` nanoseconds). |
| `headers.tgz` | Matched mpv public headers (`mpv/client.h`, `render.h`, `render_gl.h`, `stream_cb.h`, `render_d3d11.h`) for compiling the probes. |

## Findings and recommendation

### Unmodified physical controls

Two reversed rounds on the physical Mac used the untouched #152 probe binaries,
identical SHA-256-verified 15 s H.264 fixtures, audio disabled, 1280x720
offscreen accelerated OpenGL. Both stacks reported direct VideoToolbox and zero
decoder drops in all 16 runs. CPU is percent of one core; RSS is peak MiB.
Startup drops are at the 1 s sample; later drops are the difference through the
final sample.

| Input | IINA CPU / RSS | NASM CPU / RSS | First render+flush ms, IINA / NASM | Median steady ms, IINA / NASM | Output drops (startup + later), IINA / NASM |
| --- | --- | --- | --- | --- | --- |
| 720p30 | 9.4/9.2%; 34.7/34.5 | 11.5/10.9%; 26.6/27.1 | 9.37/8.19 vs 53.09/50.35 | 0.49/0.49 vs 1.03/0.98 | 0+0/0+0 vs 0+0/0+0 |
| 1080p30 | 9.1/9.1%; 36.9/36.8 | 11.6/11.7%; 34.5/35.1 | 8.24/7.72 vs 65.32/61.16 | 0.49/0.50 vs 1.06/1.02 | 0+0/0+0 vs 0+0/0+0 |
| 720p60 | 13.6/13.5%; 36.2/36.4 | 18.3/17.7%; 28.3/28.6 | 7.88/8.02 vs 49.85/53.42 | 0.49/0.50 vs 1.03/0.98 | 0+0/0+0 vs 1+0/1+0 |
| 1080p60 | 13.3/13.4%; 39.1/39.1 | 20.2/21.0%; 37.2/37.1 | 9.13/8.95 vs 62.48/65.26 | 0.50/0.49 vs 1.20/1.19 | 0+2/0+0 vs 5+0/5+0 |

At 1080p60 the first call **started** 180-181 ms into the loop on NASM and
185-195 ms on IINA: the latency regression is in the call, not waiting for the
first update. Callback-gap medians were 16.73-16.89 ms versus 16.63-16.72 ms.
The two late IINA drops in one run are real; the startup asymmetry repeated.
No thermal warnings were recorded and display power state was 0/4.

### 1080p60 timing and renderer isolation

The same rebuilt probe with and without tracing, run in reversed orders,
bounded instrumentation perturbation: process CPU changed by +0.9-1.0
percentage points on IINA and -1.0/+0.7 on NASM; steady call medians changed
+0.01 ms on IINA and -0.01/+0.04 ms on NASM; RSS increased ~5.5-5.7 MiB on IINA
and ~2.0 MiB on NASM. First-call times vary across repeats and are not a
sub-millisecond startup instrument. `TRACE` printing is outside `FRAME` cost
but included in process CPU.

| 1080p60 traced mode | CPU % | First render+flush ms | Median render+flush ms | Startup + later drops | First shader compiles / program links / draws |
| --- | --- | --- | --- | --- | --- |
| IINA default | 14.8/14.6 | 8.54/8.25 | 0.51/0.51 | 0+0/0+0 | 2 / 1 / 1 |
| IINA forced dumb | 14.4/14.2 | 7.87/7.77 | 0.51/0.51 | 0+0/0+0 | 2 / 1 / 1 |
| NASM default | 20.5/21.5 | 66.34/58.77 | 1.23/1.25 | 5+0/2+0 | 10 / 5 / 5 |
| NASM forced dumb | 16.7/16.9 | 37.51/37.07 | 0.77/0.77 | 0+0/0+0 | 2 / 1 / 1 |
| NASM legacy scaling | 16.1/16.9 | 37.10/37.31 | 0.60/0.77 | 0+0/0+0 | 2 / 1 / 1 |

- **Startup is mostly renderer CPU work.** At default settings the measured
  render thread consumed 58.36-63.50 ms CPU in 58.75-66.32 ms elapsed across
  render+flush in NASM, versus 8.04-8.36 ms CPU in 8.23-8.52 ms elapsed in
  IINA. GL render-context creation itself took ~3 ms for both. First-call NASM
  stage times: shader compilation 11.47-13.01 ms, link 3.10-3.14 ms, draws
  9.99-10.28 ms, texture allocation ~0.45-1.00 ms, per-plane mapping
  0.41-0.45 ms, flush 3.07-3.23 ms. IINA was ~2.9-3.0 ms compile,
  ~0.55-0.68 ms link, ~1.66-1.80 ms draw, ~0.055-0.058 ms mapping,
  1.67-1.80 ms flush. CPU includes executing OpenGL driver code; GL submission
  wall time is not GPU execution time.
- **Steady state:** exactly two map calls and one IOSurface lookup per
  typically mapped frame in both stacks; lookup was under ~1 us median. CGL
  mapping took 0.417-0.434 ms in default NASM versus 0.109 ms in IINA
  (~0.31-0.33 ms incremental), mostly render-thread CPU at this granularity.
  Default NASM uses five draws per frame versus one, and more binds. No
  per-frame shader recompiles or texture-name generation appeared in the steady
  window. `glFinish` was absent from timed offscreen frames; the post-run
  readback is outside that window.
- **Surface reuse is present in both:** six unique mapped surface IDs in NASM
  versus four in IINA across a ~720-frame steady window; IDs did not repeat on
  consecutive mapped frames. Each mapped frame's two planes agreed on the
  surface; no CGL errors. Hundreds of CVPixelBuffer addresses were observed
  across those surfaces. This is compatible with underlying surface reuse and
  different in-flight/pool behavior; addresses or IDs alone are never
  lifetime/generation or readiness proof. There is no evidence for a redundant
  third mapping per frame or for caching one frame's mapping as the next
  frame's without synchronization.
- **VideoToolbox:** both submitted ~719 decode calls in the steady 12 s window.
  The wait API totaled only a few ms cumulatively (not ~5 ms per frame); the
  decode API itself spent ~3.7-3.9 s cumulatively on its calling thread,
  including elapsed work and waits, and ran concurrently with the renderer.
  The callback was not timed independently. No getter calls were seen at the
  interposed `CVBufferGetAttachment` boundary; that says nothing about setters,
  dictionaries or internal driver metadata.
- **Extended metadata trace (single run per stack):** across the 2-14 s window,
  NASM called the public setters 1,440 times, removers 3,600 times, dictionary
  getter and color-space factory 720 times each, totaling ~57.2 ms elapsed
  versus ~9.2 ms for IINA's 1,440 setters and no calls to the other three
  instrumented operations. That is ~0.067 ms incremental per captured output
  frame, on multiple threads; first-frame totals were <0.5 ms.
  `CVPixelBufferRetain`/`Release` were comparably cheap (combined ~22.5 versus
  ~21.4 ms elapsed across the window); no ownership was inferred from call
  counts alone. This confirms extra metadata activity but does not explain the
  large first-render gap in direct elapsed cost. Driver-internal attachment
  work and indirect effects on later CGL mapping were not isolated. The
  extended GL trace also measured ~3.0 ms in five first-frame framebuffer
  status calls on NASM versus ~0.08 ms for one call in IINA.
- **Correctness scope:** direct VideoToolbox and zero decoder drops persisted
  across option trials, and the post-benchmark CGL readback reported no GL
  error. The endpoint sample changed for simplified profiles (default NASM
  `65,65,253,255`; simplified `0,14,255,255`; IINA `0,15,255,255`). A 4x4
  center readback does not establish color or scaling equivalence. Simplified
  modes are causal controls, not proposed production changes.

### Dithering, scheduling, and startup causality

The old upstream OpenGL defaults set `dither_depth=-1` (off). The newer
defaults implicitly use zero (automatic depth); both default to the fruit
algorithm when dithering is active. Candidate logs confirm `Dither to 8`; IINA
did not log that path in these trials. `pass_dither()` lazily computes the
default 64x64 matrix on first use. The isolated physical-Mac probe compiled the
same mpv matrix and allocator source against candidate libavutil: eight fruit
calls cost **27.05-28.95 ms elapsed and 27.03-28.89 ms thread CPU** each; their
float matrices were byte-identical across repeats. Ordered matrix generation
cost 0.0006-0.0016 ms. These measurements reflect the CPU matrix function, not
shader compilation or GPU upload.

| NASM 1080p60 traced mode | CPU % | First render+flush ms | Median steady call ms | Startup + later drops |
| --- | --- | --- | --- | --- |
| Default, contemporaneous control | 21.3/21.1 | 60.36/58.38 | 1.22/1.22 | 5+0/2+0 |
| Ordered dither, otherwise default | 20.8/20.4 | 31.90/31.44 | 1.20/1.25 | 0+0/3+0 |
| Legacy scaling and dither off | 16.8/17.4 | 8.04/8.82 | 0.75/0.81 | 0+0/0+0 |
| Pause through first configured render | 20.4/21.7 | 57.98/58.25 | 1.18/1.22 | 2+0/0+0 |

Changing only the dither algorithm removes ~27-28 ms from the default first
call with no consistent steady improvement; it is not a quality-neutral switch.
Legacy scaling plus disabling dither brings first-call time into IINA range
using the same newer FFmpeg and two-plane mapper. Combined with shader/draw
counts and the isolated matrix function, default renderer quality/initialization
explains most of the first-call gap. It does not explain the full remaining
per-frame gap: even the old-style candidate maps in ~0.40-0.42 ms versus IINA's
~0.11 ms and draws once, with render+flush ~0.75-0.81 ms versus ~0.51 ms traced.
Render scheduling or surface/metadata behavior can still affect that cost; the
precise cause is unresolved.

Paused preroll rendered frame 0 then unpaused at ~230-234 ms. It moved the
expensive first render ahead of playback clock start and reduced startup drops
in those two trials without changing rendering settings, but did not make the
first frame cheaper or alter steady cost. The single-digit drop spread in the
controls precludes claiming elimination, and A/V/UI startup sequencing under
this experiment is untested.

### Same-quality source proof of concept: matrix prewarm

The scratch mpv patch computes the same default-size fruit matrix at
`gl_video_init()` on the existing context thread after options are resolved. It
adds no concurrency, retains lazy GL texture creation and on-demand handling of
other sizes, and does not change pixel-buffer ownership, metadata, draw order or
fences. The VM rebuilt mpv against a scratch copy of the #152 build prefix;
physical tests reused the identical NASM FFmpeg and other dylibs. The
experimental libmpv was x86_64 `minos 11.0`, SHA-256
`114be7b20e20ef5399642f34a855b2f33e2f6b80deedfd82399438e671091169`; all
additional non-system bindings pointed at existing siblings.

| 1080p60, two reversed traced runs | Stock NASM | Matrix prewarm |
| --- | ---: | ---: |
| Context creation (ms) | 3.09 / 3.06 | 30.68 / 29.78 |
| First render+flush (ms) | 59.82 / 60.22 | 31.64 / 32.91 |
| Context + loop-to-first + first render (ms) | 235.83 / 235.36 | 241.85 / 232.30 |
| Steady render+flush (ms) | 1.18 / 1.19 | 1.23 / 1.20 |
| Process CPU % / peak RSS MiB | 20.6 / 20.6%; 39.4 / 39.5 | 21.2 / 20.7%; 37.9 / 37.8 |
| Startup output drops | 3 / 3 | 0 / 0 |

This moves the ~27 ms of work out of the first render (IINA remained ~8 ms)
with **no measured net startup or steady improvement**. It reduced startup
drops in these two runs. Both exercised direct VideoToolbox, zero decoder
drops, zero CGL errors, five first-frame draws and the same endpoint pixel.
Across the two repeats steady map cost remained ~0.45-0.46 ms. Do not equate
identical endpoint readback or repeatable CPU matrix bytes with a full
scene-by-scene image-quality validation. A real integration would need to
account for longer context creation, including possible wasted work when an
auto-selected depth/format ultimately disables fruit dithering or falls back to
another algorithm. **Keep this patch as a research-only startup scheduling
experiment; it does not change production renderer defaults, app behavior, mpv
build defaults, installed apps or dependencies.**

### Full app and correctness/fallback coverage

The full-app checks are a separate workload from the offscreen probe and reuse
the unchanged #152 NASM candidate:

- The 70-sample loopback 1080p60 run used direct VideoToolbox/NV12, Intel Iris
  CGL, IOSurface-backed Metal composition and 48 kHz stereo CoreAudio; playback
  restarted with audio and video playing. Late intervals reported a median
  60.0 mpv renders/s and **8.81 ms/frame in `glFinish`** (~53% of a 16.67 ms
  frame period as elapsed time). Final telemetry had zero decoder/output drops
  and pool skips, one cumulative mailbox drop, and one process-wide Metal
  completion/presentation callback. Sampled process CPU median was 23.8%; peak
  observed RSS 144.3 MiB. The profiler was active for one interval; this is a
  functional run, not a clean paired full-app CPU comparison against IINA.
- The 8 s full-app sample captured **642** samples in the main
  `glFinish_Exec -> IOAccelContextFinish` branch and **27** in the
  `CGLTexImageIOSurface2D` branch. Elapsed sampling and the app's elapsed
  `glFinish` timer independently identify a wait path; they do not measure CPU
  spent or show a library-version regression in `glFinish`. #153 did not run an
  equivalent IINA-backed full-app A/B. RustTube finishes GL writes before
  exposing the shared target to Metal; removing that call without a proven
  cross-API ownership/completion mechanism is unsafe.
- Forced default mode used VideoToolbox copy-back/NV12 and stereo CoreAudio;
  late ~47.5 renders/s, 238 cumulative output drops, zero decoder drops. The VP9
  test restarted in CPU fallback at 0.766667 s, 640x360/yuv420p with zero
  decoder/output drops. Separate 1080p60 software-render probes confirmed
  copy-back/NV12 and CPU/yuv420p, with 340 and 339 output drops respectively and
  zero decoder drops; fallback works but does not sustain that offscreen
  workload. These are stress controls.
- The signed-out network YouTube route played the previously approved test
  fixture at 320x240 on CPU fallback, with CoreAudio opening at 44.1 kHz stereo.
  High-rate YouTube direct hardware decode was not exercised; no visibility or
  audibility is inferred from logs.
- The candidate library probe resumed audio/video after exact forward seek to
  10.000 s and backward seek to 2.000 s; setting `cache-on-disk=yes` created a
  real `mpv-cache-*` file, switching back to `no` was accepted, and the cache
  directory was empty after close. This demonstrates the library API behind
  #149, not controller-triggered transitions or UI seeks.
- The prewarm scratch app separately reached ~60 renders/s during the
  25-sample 1080p60 run, late `glFinish` 8.79-9.02 ms/frame, zero
  decoder/output/mailbox/pool drops in final telemetry, direct VT/Metal and
  48 kHz stereo CoreAudio. It reproduced VP9 fallback at 0.766667 s; short
  offscreen probes also exercised `videotoolbox-copy` and CPU decode. The
  patched library repeated both exact A/V seeks and disk-cache enable/disable,
  with an empty cache on exit. These were smoke checks, not a paired full-app
  latency or image-quality comparison; YouTube was repeated only on unchanged
  NASM. Both app sets used separate disposable launch profiles and exited.

## Reproducing the investigation

### Prerequisites

1. Use the existing verified strict SSH host identities: `rusttube-vm` for the
   macOS 15.8.5 build VM and the physical Intel Big Sur Mac for accelerated
   tests. Recover #151/#152 sources from the retained manifests and replay
   recipe; do not reuse a build prefix for a new build.
2. On the physical Mac, retain the #152 scratch `~/mpv-152` layout described
   above, the SHA-256-verified IINA stack at `~/rt133.4yNdUv/stack`, and the
   fixtures at `~/rt136.oQn1Bs`.
3. Copy the contents of `tools/macos-libmpv-poc/153/` flat into physical
   `~/mpv-153` and create the directories required by the scripts. On the VM,
   transfer the `.sh`/`.c` files with LF endings, plus `headers.tgz` and
   `dither-source.tgz` as needed, to VM `~/mpv-153`. On Windows preserve ASCII
   or UTF-8 without a BOM; normalize scratch text files to LF before running
   (`perl -pi -e 's/\r$//' ...`).
4. The variable overrides (`MPV153_DIR`, `MPV152_DIR`, `MPV153_IINA_STACK`,
   `MPV153_FIXTURES`) can point the scripts at equivalent scratch paths. Each
   benchmark requires fresh output directories.

### Probe generation and instrumentation

From physical `~/mpv-153`, the traced probes can be regenerated:

```sh
python3 make-probe.py probe-original.c >probe.c      # probe.diff: traced/option probe
python3 make-preroll.py probe.c >preroll.c           # preroll.diff: paused-first-render probe
```

`trace.c` interposes the CGL per-plane mapping, IOSurface lookup, single-value
attachment getter and VideoToolbox decode/wait APIs, and intercepts selected GL
functions through `trace_gl` resolved by the probe. `trace-extra.c` adds the
metadata getter/setter/remover, color-space, retain/release and extra GL
counters; its counters are process-wide and snapshots at first frame, 2 s and
14 s can straddle decoder work. The probe hooks `trace_gl`, `trace_begin` and
`trace_end` via `dlsym`; when `trace.dylib` is not injected, the same probe is
the unmodified control. `FRAME` cost excludes trace text output; process CPU
includes it. `TRACE` raw durations are nanoseconds.

Diagnostic option controls use environment variables in the probe and are causal
controls, not proposed production settings:

| Variable | Effect |
| --- | --- |
| `RT_DUMB=1` | Forces mpv `gpu-dumb-mode=yes` (simplest renderer). |
| `RT_LEGACY_SCALE=1` | Sets `scale`, `dscale`, `cscale` to `bilinear` and disables `correct-downscaling`, `linear-downscaling`, `sigmoid-upscaling`. |
| `RT_DITHER=ordered` / `no` | Sets mpv `dither` algorithm for the preroll experiment. |
| `RT_PREROLL=1` | Starts paused, renders until `vo-configured` and a valid `time-pos`, then unpauses. |

### Run sequence on physical Big Sur

Run the suites sequentially from physical `~/mpv-153` to avoid
cross-contamination:

```sh
# Untouched #152 controls (16 runs, reversed order):
bash ~/mpv-152/bench.sh ~/rt136.oQn1Bs controls \
  ~/mpv-152/iina/probe ~/mpv-152/asm/probe

# Build trace.dylib and IINA/NASM probes, then traced/renderer controls:
bash build-trace.sh
bash trace-bench.sh

# Separate full-app workload, fallbacks, library seek/cache and stress probes:
bash app-bench.sh

# Extended attachment/CVPixelBuffer trace:
bash extra-bench.sh

# Paused preroll, ordered dither and legacy+dither-off comparisons:
bash preroll-bench.sh

# Isolated fruit/ordered dither matrix CPU probe:
bash dither-bench.sh
```

Copy the output log directories to the evidence directory and reproduce the
per-run summary (the full-app runs are deliberately separate):

```sh
python3 summarize.py controls trace-logs extra-logs preroll-logs prewarm-logs >measurements.csv
```

`dither-bench.sh` extracts `dither-source.tgz` into `dither-source/`, compiles
`dither-probe.c` with exact mpv `dither.c`, `ta` and allocator sources against
the candidate `libavutil.61`, and runs eight fruit plus ordered matrix repeats.

### Matrix-prewarm build and validation

For the source experiment, transfer `make-dither-prewarm.py` and
`build-dither-prewarm.sh` to VM `~/mpv-153`, then run:

```sh
bash ~/mpv-153/build-dither-prewarm.sh
```

The script copies the retained patched mpv source, tools and full installed
build prefix from `~/mpv-152/asm/` into a new `prewarm-build/` directory, runs
`make-dither-prewarm.py` on `video/out/gpu/video.c`, writes
`dither-prewarm.patch`, and invokes the retained #152
`~/mpv-152/recipe/tools/macos-libmpv-poc/build-mpv.sh` with the scratch
`MPV_POC_WORK`. It then copies `libmpv.2.dylib`, rewrites non-system dependency
edges to `@loader_path/<sibling>`, checks there is no `LC_RPATH`, ad-hoc signs
the library and prints `otool -L`, `LC_BUILD_VERSION` and SHA-256. The recorded
experimental library SHA-256 is
`114be7b20e20ef5399642f34a855b2f33e2f6b80deedfd82399438e671091169`.

Copy the resulting `libmpv.2.dylib` to physical `~/mpv-153`, verify the SHA-256,
then run sequentially:

```sh
bash prewarm-bench.sh    # reverse-order stock vs prewarm traced offscreen runs
bash prewarm-app.sh      # scratch app GPU/fallback, seek/cache, copy-back/CPU probes
```

The patch generated by `make-dither-prewarm.py` is retained as
`dither-prewarm.patch` for review. It extracts a
`prepare_fruit_dither_matrix()` helper, replaces the lazy allocation in
`pass_dither()` with that helper, and calls it from `gl_video_init()` only when
`dither_algo == DITHER_FRUIT`, `dither_depth >= 0` and `dither_size == 6`. It is
explicitly a **research-only startup scheduling experiment**: it does not alter
production renderer defaults, app behavior, mpv build defaults, installed apps
or dependencies.

## Correctness and negative results

- Positive results: first-use fruit matrix generation (~27-29 ms) and newer
  renderer defaults explain most of the 1080p60 first-call gap; ordered dither
  and legacy+dither-off controls isolate startup cost; paused preroll and
  matrix prewarm move the expensive first render out of the playback clock
  start in the tested runs; equal two-plane mapping counts, surface reuse,
  direct VideoToolbox, zero decoder drops and zero CGL errors are verified in
  the exercised paths.
- Negative results: neither dither algorithm change, paused preroll nor matrix
  prewarm improved steady-state render/map cost; matrix prewarm produced no
  measured net startup or steady improvement (IINA remained ~8 ms first
  render); legacy scaling plus dither off still maps in ~0.40-0.42 ms versus
  IINA ~0.11 ms; the exact cause of slower steady CGL mapping/cost, independent
  callback timing, per-object lifetime and mpv-versus-FFmpeg revision
  attribution remain unresolved.
- Arbitrary FFmpeg swaps are not viable: mpv 0.42.0 requires
  `libavcodec >= 60.31.102`, `libavformat >= 60.16.100` and
  `libavutil >= 58.29.100`; IINA's FFmpeg 6.0 is older than those floors.
  Config-only controls use the same candidate mpv/FFmpeg and driver; they do not
  reconstruct IINA.
- Default renderers are not matched for processing quality: old upstream mpv
  uses bilinear luma/chroma and inherited downscale; 0.42.0 uses Lanczos scale,
  Hermite downscale, inherited chroma, corrected/linear downscaling and sigmoid
  upscaling. These matter even in fixed-viewport comparisons because both 1080p
  to 720p and chroma reconstruction involve resampling. The simplified profiles
  are not proposed production changes.

## Limitations and follow-up

- **Owner-visible validation still required:** automated runs had the Big Sur
  display asleep and ran over SSH. Render callbacks, IOSurface import, Metal
  callbacks, `gl_finish` timing and CoreAudio logs do not verify visible motion,
  audible output, A/V sync, sustained scanout or owner interactions. With the
  display awake, use a new disposable profile and separate scratch bundle:
  play the 1080p60 A/V fixture for at least 60 seconds and confirm continuous
  motion and audible output; verify sync with a fixture containing an
  identifiable synchronous cue; repeat via an available normal YouTube route
  and record selected codec/resolution; exercise visible controls to seek
  forward and backward and record time and audio resumption. For #149, on
  non-live media make a forward jump leaving a gap, seek backward into that gap
  outside buffered ranges while not loading, let it refill, and collect the
  controller's accepted `file-local-options/cache-on-disk` enable/disable
  replies and creation/removal of the actual cache file. These checks require a
  person at the machine; telemetry from a sleeping display cannot settle them.
- **Signing, distribution and licensing:** the retained 11-library
  LGPL-oriented closure is independent of IINA. Retain the exact source,
  patches, rebuild instructions and dynamic replacement/relinking rights for
  mpv, FFmpeg and libplacebo; preserve FreeType, FriBidi, HarfBuzz, libass and
  applicable header notices (see
  [the #151 inventory](macos-libmpv-poc-151-licenses.md)). The scratch archive
  is ad-hoc signed; #152's Gatekeeper assessment rejected it. Developer ID
  signing/notarization, hardened runtime, quarantine/library-validation tests,
  a full notice/source audit and actual macOS 11.0 runtime remain outstanding.
  Only x86_64 with deployment target 11.0 was built and only Big Sur 11.7.11
  was executed; macOS 11.0 itself was not boot-tested and arm64/universal was
  not built or tested.
- **Next technical steps:** compare a compatible intermediate FFmpeg meeting
  mpv's declared floors and/or a source-matched fixture decode+map microbench
  with surface and color data intact. If delayed context creation can be
  scheduled in spare work without blocking the caller/UI, prewarm could be
  revisited as a scheduling change; otherwise keep it in research. Complete
  the awake owner-visible checklist and distribution validation before any
  production consideration. Keep IINA as default/fallback and the standalone
  NASM stack opt-in until these gaps are closed.
