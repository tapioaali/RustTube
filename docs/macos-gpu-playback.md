# macOS GPU video playback (opt-in)

On macOS RustTube keeps its established libmpv software render + copy-back
path by default. The new **Settings → Playback → macOS GPU video composition**
preference (stored as `macos_gpu_composition`, default `false`) switches new
playback engines to an OpenGL → BGRA IOSurface → GPUI Metal path. It is read
when a player's mpv engine is created. Changing it does not reconfigure the
current player's engine; restart RustTube (or open a video in a newly created
player/window) to apply the new value.

## Pipeline

1. **CGL renderer, owned by the render thread** (`src/player/mpv/macos.rs`):
   - chooses an accelerated OpenGL 3.2 Core CGL pixel format on the render
     thread and creates the context there;
   - probes a BGRA IOSurface-backed FBO and asks `gpui-pre-apple` to import the
     same IOSurface on the actual GPUI compositor Metal device before enabling
     the path;
   - owns all FBOs, rectangle textures, GL cleanup and `glFinish` completion on
     that thread;
   - asks libmpv for its OpenGL render API with `hwdec=videotoolbox`, renders
     into the IOSurface FBO with `MPV_RENDER_PARAM_FLIP_Y=0` (verified on the
     Intel Big Sur target with an asymmetric top-red/bottom-blue H.264 fixture
     through CGL → IOSurface → Metal; flipping inverted the picture), and
     publishes a frame only after `glFinish` plus a clean `glGetError`.
2. **Bounded IOSurface pool**:
   - up to 8 slots; a slot is reused only when no mailbox frame, cached scene,
     controller frame, or Metal command buffer holds an `Arc<MacOSImage>`.
   - pool exhaustion skips a render instead of blocking the player; skips are
     reported as `pool skips`.
   - size/backing-scale changes allocate new-size slots while in-flight old
     frames remain alive; slots are pruned once no consumer holds them.
   - the last completed picture is held by the controller while surfaces are
     replaced.
3. **GPUI Metal composition** (`vendor/gpui-pre` + `vendor/gpui-pre-apple`):
   - `RenderImage::from_macos` carries a GPU-backed image through the normal
     `Window::paint_image` geometry, clipping, masks, rounded corners,
     grayscale and opacity path, without entering the sprite atlas.
   - `gpui-pre-apple` imports the IOSurface on the compositor's `MTLDevice`,
     caches imports per renderer/device with weak image references, and draws
     it through the Apple polychrome sprite pipeline in normal scene order.
   - CoreVideo surfaces keep their existing path; GPU and CoreVideo surfaces
     can coexist in one scene in draw order.
   - the frame completion handler retains the IOSurface image (and CoreVideo
     wrappers) until the Metal command buffer completes. Recycled IOSurfaces
     are never handed back to Metal while a command buffer still references
     them.
   - render/import errors are attached to the `MacOSImage` pictures in the
     failing window's scene, so a compositor error in another window cannot
     trigger fallback in an unrelated player.
4. **Direct VideoToolbox verification**:
   - the mpv event thread observes `hwdec-current` and
     `video-params/pixelformat`.
   - direct mode is accepted only when both report `videotoolbox`; if playback
     selects copy-back or software (for example `videotoolbox-copy`, `no`, or
     `yuv420p`), RustTube does not count it as a direct GL session.
   - verification starts only after the file has loaded and playback has
     restarted, is suspended across seeks and transient decoder-property
     updates, and only fails after the non-direct state persists for a 750 ms
     grace period. This avoids sticky fallback while the decoder, filters or
     video parameters are still settling.
   - instead it switches to the established copy-back engine with a visible
     reason (toast plus **Video renderer** / **Renderer fallback** rows in
     Stats for nerds).

## Fallback and lifecycle

Startup probe failure, persistent unsupported decode, runtime GL failure, a
compositor error attributed to this player's pictures, or a compositor device
change raises a render failure. The player increments its
engine generation (invalidating old callbacks/frames), keeps the last picture
while a software engine is built, rebuilds the mpv engine with copy-back, and
restores the source/position, pause state, volume, mute, speed, selected audio
track, rotation, captions and other live controls. A forced software flag
prevents repeated recovery loops for the rest of that player session; previews
continue to use the established software path. Source switches/HLS keep using
the same proxy, stream-selection, audio and caption code paths.

Hover previews remain on the established renderer. Windows/Linux and all
non-macOS paths are unchanged; ARM Big Sur deployment constraints are preserved
by retaining `gpui-pre-apple`'s existing `runtime_shaders` feature/build setup.

## Instrumentation and evidence distinction

With `STREAMTUBE_PERF=1`, RustTube logs:

- `[perf]` mpv render cadence, render call time, `gl_finish ms/frame`, and
  separate **Metal command-buffer completions** and **drawable presentation
  callbacks**, both explicitly labeled process-wide across all GPUI windows;
- `[renderer]` active renderer, hardware decoder, pixel format, and separate
  per-player decoder drops, mpv VO drops, mailbox drops, and pool skips. The
  Metal command-buffer completion and drawable presentation callback totals in
  the `GPU pipeline` stats row are process-wide GPUI compositor counters, not
  per-player counters.

With `STREAMTUBE_BENCH=1`, `[bench]` lines record the measured video rectangle
(logical, backing pixels and scale). **Metal command-buffer completion is a GPU
timing metric, not proof of scanout.** Drawable presentation callbacks (`-
[MTLDrawable addPresentedHandler:]`, `presentedTime`) are reported separately
as presentation evidence where available; actual scanout/optical and acoustic
verification still requires owner-visible/audible confirmation.

## Hardware verification on the target Mac

The target Mac (Intel Big Sur 11.7.11, Intel Iris) has the read-only IINA 1.3.5
libmpv stack at `~/rt133.4yNdUv/stack`. Use the strict SSH settings from #131
and the locally generated fixtures. Do not install system packages or modify
system settings. The new binary must be built by free CI (Intel Big Sur
workflow) or on a separate Mac; the target itself has no Rust toolchain.

On macOS, normal launches also discover libmpv from installed IINA bundles;
see [macOS libmpv discovery](macos-libmpv-discovery.md). The checks below use
the existing isolated stack for repeatable GPU tests.

Manual checks after launch with `DYLD_LIBRARY_PATH=$HOME/rt133.4yNdUv/stack`:

1. Enable the preference and restart RustTube, then play an H.264 fixture;
   confirm `hwdec-current=videotoolbox`, `video-params/pixelformat=videotoolbox`,
   and Stats **Video renderer: Metal GPU (OpenGL IOSurface)**.
2. Check orientation, channels, alpha, rounded corners/masks, overlays and
   captions; pause/seek, resize/backing scale, fullscreen enter/exit,
   minimize/restore, PiP, source changes, A/V sync and bounded memory.
3. Force failure paths (disable hardware decode, use an unsupported codec, or
   change the compositor device) and confirm one visible fallback with the
   reason in Stats, state restoration, and no recovery loop.
4. Repeat with the preference off and compare HLS/default copy-back behavior.

## Reproducible matched benchmark vs IINA

`tools/macos-gpu-benchmark/benchmark.sh` generates local H.264 720p/1080p ×
30/60 fixtures with a 440 Hz generated audio tone burst every second, serves
them over a loopback-only bounded-range server, calibrates RustTube's measured
video backing rectangle, and runs randomized-order repeated runs of:

- RustTube with `macos_gpu_composition=true` (`RUSTTUBE_GPU_BIN`),
- RustTube default copy-back (`RUSTTUBE_DEFAULT_BIN`),
- IINA 1.3.5 (`IINA_BIN`, default `~/Applications/IINA.app/...`) with the same
  read-only libmpv stack and matched geometry.

Example on the target (after obtaining both CI app executables):

```sh
RUSTTUBE_GPU_BIN=$PWD/RustTube-gpu.app/Contents/MacOS/rusttube \
RUSTTUBE_DEFAULT_BIN=$PWD/RustTube-default.app/Contents/MacOS/rusttube \
REPEATS=3 tools/macos-gpu-benchmark/benchmark.sh
```

The script records `environment-start/end.txt` (power/thermal/display awake
state), `provenance.txt` (IINA bundle version/signature, IINA executable and
libmpv/FFmpeg stack SHA-256 hashes, and bundled-vs-stack library hashes), per-run
`app.log`, `mpv.log`, `process.txt` (CPU/RSS), IINA `ipc.txt`, and `[bench]`
backing geometry; `summarize.py` writes the table and exits non-zero if
GPU/default/IINA backing rectangles differ. Before treating results as a
matched IINA 1.3.5 comparison, check `provenance.txt` and confirm the stack's
libmpv/FFmpeg libraries and IINA bundle provenance are the expected read-only
IINA 1.3.5 stack (record any difference). Report startup and fullscreen drop
counters separately from steady-state; fullscreen transitions and
audible/visible confirmation must be coordinated with the owner. Coverage
limits for GPU completion vs presentation, GPU/power/thermal sensors, and any
host toolchain/CI publication limits must be stated with the results.
