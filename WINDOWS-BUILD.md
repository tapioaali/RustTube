# Windows x64 Dev build

Use Windows Dev for platform-independent development and functional testing.
Intel Big Sur compatibility and performance still need owner-authorized physical
Mac checks. See [DOCKER-BUILD.md](DOCKER-BUILD.md) for the separate Intel build
and public Dev channel.

## Prerequisites

- Windows 11 x64, PowerShell 7.4 or newer, Git, 7-Zip, and an MSVC C++ development
  installation with a Windows SDK. The local baseline is VS 2019 16.11,
  MSVC 14.29.30133 and Windows SDK 10.0.19041.0.
- Official Rustup with stable `x86_64-pc-windows-msvc` (Rust 1.101.0 at the
  time of this workflow change). From an x64 Developer PowerShell, check
  `rustc -Vv`, `cargo -V` and `where.exe link` if build tools are not found.
- Network access to Cargo dependencies and the pinned Shinchiro asset.
  Windows' system Vulkan loader is preferred. The packaged fallback is the
  Khronos Vulkan-Loader `v1.3.296`, as pinned in
  [.github/workflows/windows.yml](.github/workflows/windows.yml).

## Build, test and stage

From the clean checkout of the exact source revision:

```powershell
pwsh -NoProfile -File tools/build-windows-dev.ps1 -Revision (git rev-parse HEAD)
```

The script runs the upstream release build and tests with `--locked` and the
explicit MSVC target. It verifies the archive checksum from the Windows
workflow, extracts `libmpv-2.dll` beside `rusttube.exe`, checks x64 PE headers
and tests native load with the selected Vulkan loader. It stages a new immutable
version directory under `%LOCALAPPDATA%\RustTube Dev\versions`, records
`SOURCE_SHA` there, then switches `%LOCALAPPDATA%\RustTube Dev\RustTube Dev.cmd`
with a same-filesystem replacement. Previous directories remain available.
`rusttube.dev` disables the upstream updater for the staged executable.

On a host without a system Vulkan loader, build the fallback in a separate
scratch directory as in CI (run from an x64 MSVC environment with CMake and
Python on `PATH`; CMake's dependency installer invokes `cmake` by name):

```powershell
git clone --depth 1 --branch v1.3.296 https://github.com/KhronosGroup/Vulkan-Loader.git vulkan-loader
cmake -S vulkan-loader -B vulkan-loader/build -A x64 -D UPDATE_DEPS=ON -D BUILD_TESTS=OFF -D CMAKE_BUILD_TYPE=Release
cmake --build vulkan-loader/build --config Release --target vulkan
Get-ChildItem vulkan-loader/build -Recurse -Filter vulkan-1.dll
```

Pass the absolute x64 DLL path via `-VulkanLoader`; the staged fallback is at
`vulkan\vulkan-1.dll`. Pass `-SevenZip` if 7-Zip is installed elsewhere.

## Verify and smoke-test

Inspect the launcher for its selected version directory and read that
directory's `SOURCE_SHA`; compare it with `git rev-parse HEAD`. From an x64
Developer Prompt run `dumpbin /headers rusttube.exe` and
`dumpbin /dependents rusttube.exe libmpv-2.dll` in that directory for loader
diagnostics. libmpv is loaded dynamically, so it will not appear as a static
import of RustTube. Native load verifies DLL closure; it does not verify driver
or playback functionality.

Open `RustTube Dev.cmd` to launch with `RUSTTUBE_DATA_DIR` pointing at
`%LOCALAPPDATA%\RustTube Dev\data`. Use the launcher rather than opening the
executable directly, which does not set the Dev data directory. Verify home
feed and ordinary playback, then check D3D11/hardware decoding if available.
Record sign-in, notification refresh/pagination/background tabs, play-on-open
and session restore separately. Use owner-assisted Browser Sign-in; do not
transfer or log credentials or notification content.
