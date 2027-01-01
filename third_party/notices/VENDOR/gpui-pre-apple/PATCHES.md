# gpui-pre-apple 0.3.12, patched

Copy of [gpui-pre-apple 0.3.12](https://crates.io/crates/gpui-pre-apple) (Zed's
`gpui_apple` crate, Apache-2.0) with Stream Tube's macOS GPU video composition
patch. The original `vendor/gpui` snapshot and `build.rs` are retained so the
crate builds offline from the repository, including the `runtime_shaders`
feature used by the Intel Big Sur workflow.

- `metal_renderer.rs` imports BGRA IOSurfaces into Metal textures on the
  compositor's actual `MTLDevice`. Imports are cached per renderer/device using
  weak references to the producing image, so a recycled IOSurface reuses its
  texture and a freed slot releases its import. The same polychrome sprite
  pipeline draws the video in normal scene order with masks, clipping, rounded
  corners, grayscale and opacity, without entering the sprite atlas.
- GPU pictures are retained in the frame completion handler until the Metal
  command buffer completes. CoreVideo surfaces keep their existing path; both
  kinds can share one scene and preserve draw order.
- The crate exposes `compositor_device_identity`, `probe_iosurface_import` and
  `presentation_stats` to the playback engine. The counters are process-wide
  across all GPUI windows and must be qualified as such in player diagnostics.
  Command-buffer completion and drawable `addPresentedHandler` callbacks are
  counted separately: completion is GPU timing, while drawable presentation is
  reported by Metal separately from scanout.
- Render/import errors are recorded on the `MacOSImage` surfaces of the failing
  window scene, so one window's failure cannot trigger fallback in an unrelated
  player.
- `objc2-metal` features add the IOSurface and Core Foundation bindings used
  by the import path; the dependency version matches Cargo.lock 0.3.2.
