# macOS libmpv discovery

RustTube loads libmpv at runtime. On macOS the loader keeps the existing
candidate order and adds an IINA fallback after it, so a normal Finder launch
works without `DYLD_LIBRARY_PATH` when the machine already has a complete IINA
installation.

## Lookup order

macOS candidates are tried in this order (first validated library wins):

1. `../Frameworks/libmpv.2.dylib`, then `../Frameworks/libmpv.dylib` relative to
   the RustTube executable, when present.
2. `/opt/homebrew/lib/libmpv.2.dylib`, then `/opt/homebrew/lib/libmpv.dylib`.
3. `/usr/local/lib/libmpv.2.dylib`, then `/usr/local/lib/libmpv.dylib`.
4. Bare `libmpv.2.dylib` (dyld resolution, including any explicit
   `DYLD_LIBRARY_PATH` in a test shell).
5. `~/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib`, if the user's
   home directory resolves to an absolute path.
6. `/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib`.

A broken or incomplete user-local IINA does not stop the search from trying the
system-wide copy. Non-macOS lookup order and behavior are unchanged.

## IINA bundle fallback

Each IINA candidate is first opened normally at its exact absolute path. IINA
1.3.5's `libmpv.2.dylib` has `@rpath/...` FFmpeg dependencies without an
`LC_RPATH` of its own, so that direct `dlopen` typically fails with a missing
`@rpath` image even though IINA's own executable supplies the runpath.

When direct loading fails, RustTube performs a bounded in-process Mach-O
dependency walk for the selected architecture (the target architecture of the
running binary: `x86_64` or `arm64`; universal files select the matching slice):

- Only `@rpath/...`, `@loader_path/...`, and `@executable_path/...` references
  that resolve inside that candidate's `Contents/Frameworks` directory are
  accepted as bundle dependencies. `/usr/lib/...` and `/System/Library/...`
  edges are left to dyld. Other paths, escaping paths (`..`/symlinks outside
  Frameworks), missing files, malformed Mach-O load commands, duplicate install
  names, cycles, and graphs exceeding the walk bounds are rejected before any
  dependency is opened.
- The validated closure is opened dependency-first with
  `RTLD_NOW | RTLD_LOCAL`, then the exact libmpv path is opened. The sibling
  handles are retained for the lifetime of the selected library; handles for a
  failed candidate are released before the next candidate is tried.
- After opening, `_dyld_get_image_name` verifies that every expected bundle
  image is actually mapped from the selected Frameworks directory. This guards
  against dyld reusing an already-loaded image with a matching install name.
  `dladdr` on the resolved mpv symbol reports the actual loaded image path.

Only the reachable closure is preloaded, not every dylib in the bundle. The
loader never shells out to `otool`/`lipo` and does not parse dyld error strings
as a dependency graph. No crate dependencies are added.

## Validation and diagnostics

Every candidate must resolve the existing libmpv function table and report a
supported client API major before it is cached as the process-wide library. The
supported policy is client API major **2** (current; IINA 1.3.5 reports 2.1) and
legacy major **1** (older `libmpv.dylib` installations already loadable through
the existing candidates; render API symbols are still required individually).
Unknown/future majors such as 0 or 3+ are rejected and the search continues.

Failures continue to the next candidate instead of aborting the search. Error
diagnostics preserve the candidate path and underlying dyld/parser reason for
missing dependencies, architecture mismatch, missing symbols, unsupported
client API versions, and reported signing failures. When no candidate works,
the message mentions Homebrew installation and both checked IINA locations and
requires a complete architecture-compatible IINA app bundle.

With `STREAMTUBE_PERF=1`, the `[mpv] loaded ...` line prints the actual mapped
image path from `dladdr` (and the requested candidate when they differ) plus the
client API version.

## Remaining limitations

- Supported fallback layouts are the IINA `Contents/Frameworks` closure with
  bundle-relative or system edges described above. Arbitrary future IINA layouts
  or dependencies outside those rules are rejected rather than guessed.
- The loader cannot isolate the process from an image that was already mapped
  into the process before this load with a matching Mach-O install name; it
  detects duplicate install names in the closure and rejects a candidate when
  the mapped images do not match the selected bundle, but it does not unload
  unrelated pre-existing images.
- Cross-team library validation for a future hardened-runtime Build of RustTube
  was not part of this change; the existing artifact is unsigned and the target
  IINA library's own signature was verified separately.
- Renderer selection is unchanged: `Mpv::new_inner` initializes the shared mpv
  function table before choosing the default copy-back renderer or the opt-in
  macOS GPU renderer. The macOS 11.0 deployment target and bundle identity are
  unchanged.

## Coverage

`cargo test` on macOS runs the loader unit/fixture tests (filter
`macos_loader::tests`): candidate precedence and home resolution, Mach-O parsing
including universal/wrong architecture/malformed files, closure ordering,
missing transitive dylib, cycles, escaping/unsupported paths, duplicate install
names, client API policy, diagnostics, fixture legacy loading, user-local IINA
discovery, broken-user-to-system fallback, missing symbol and wrong API major
rejection with continuation. The fixture tests compile small temporary dylib
bundles with `cc`; they do not modify or require a real IINA installation.
