#Requires -Version 7.4
# Requires Git, Rust stable MSVC and 7-Zip.
[CmdletBinding()]
param(
    [string]$Revision = 'HEAD',
    [string]$SevenZip = "$env:ProgramFiles\7-Zip\7z.exe",
    [string]$VulkanLoader
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
function Assert-CleanRevision {
    if ((git rev-parse HEAD) -cne $sha -or (git status --porcelain)) {
        throw "Expected a clean checkout at $sha"
    }
}

function Assert-X64PE([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid DOS header: $Path" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected x64 PE: $Path"
        }
    } finally { $reader.Dispose() }
}

function Assert-Runtime([string]$Loader, [string]$Mpv) {
    Assert-X64PE $Loader
    $vulkan = [Runtime.InteropServices.NativeLibrary]::Load($Loader)
    try {
        $lib = [Runtime.InteropServices.NativeLibrary]::Load($Mpv)
        [Runtime.InteropServices.NativeLibrary]::Free($lib)
    } finally { [Runtime.InteropServices.NativeLibrary]::Free($vulkan) }
    Write-Host "Verified libmpv load with $Loader ($((Get-Item $Loader).VersionInfo.FileVersion))"
}

Push-Location (Join-Path $PSScriptRoot '..')
try {
    $sha = git rev-parse --verify --end-of-options "$Revision^{commit}"
    Assert-CleanRevision
    $env:Path = "$HOME\.cargo\bin;$env:Path"
    $target = 'x86_64-pc-windows-msvc'
    rustc +stable -Vv
    cargo +stable build --release --locked --target $target
    cargo +stable test --release --locked --target $target
    Assert-CleanRevision
    $binary = Join-Path (cargo +stable metadata --no-deps --format-version 1 | ConvertFrom-Json).target_directory "$target/release/rusttube.exe"
    $root = Join-Path $env:LOCALAPPDATA 'RustTube Dev'
    $versions = Join-Path $root 'versions'
    New-Item -ItemType Directory -Force -Path $versions, (Join-Path $root 'data') | Out-Null
    $id = [guid]::NewGuid().ToString('N')
    $stage = Join-Path $versions ".stage-$id"
    New-Item -ItemType Directory $stage | Out-Null
    try {
        $workflow = Get-Content .github/workflows/windows.yml -Raw
        $url = [regex]::Match($workflow, '(?m)^  MPV_URL: (https://github\.com/shinchiro/\S+)\s*$').Groups[1].Value
        $hash = [regex]::Match($workflow, '(?m)^  MPV_SHA256: ([0-9a-f]{64})\s*$').Groups[1].Value
        if (!$url -or !$hash) { throw 'Could not read the pinned libmpv asset from windows.yml' }
        $archive = Join-Path $stage 'mpv.7z'
        Invoke-WebRequest $url -OutFile $archive -TimeoutSec 300
        if ((Get-FileHash $archive).Hash -ne $hash) { throw 'Pinned libmpv checksum mismatch' }
        & $SevenZip e -y $archive libmpv-2.dll "-o$stage"
        Remove-Item -LiteralPath $archive
        $mpv = Join-Path $stage 'libmpv-2.dll'
        Copy-Item $binary $stage
        Assert-X64PE (Join-Path $stage 'rusttube.exe')
        Assert-X64PE $mpv
        $loader = Join-Path $env:WINDIR 'System32\vulkan-1.dll'
        if ($VulkanLoader) {
            $fallback = Join-Path $stage 'vulkan'
            New-Item -ItemType Directory $fallback | Out-Null
            $fallbackDll = Join-Path $fallback 'vulkan-1.dll'
            Copy-Item -LiteralPath $VulkanLoader -Destination $fallbackDll
            Assert-Runtime $fallbackDll $mpv
        }
        if (Test-Path $loader) {
            Assert-Runtime $loader $mpv
        } elseif (!$VulkanLoader) {
            throw 'No system Vulkan loader; supply the pinned CI fallback via -VulkanLoader'
        }
        Write-Host "libmpv source: $url (archive SHA256=$hash)"
        Set-Content -LiteralPath (Join-Path $stage 'SOURCE_SHA') -Value $sha -Encoding ascii
        New-Item -ItemType File (Join-Path $stage 'rusttube.dev') | Out-Null
        $version = "$sha-$id"
        [IO.Directory]::Move($stage, (Join-Path $versions $version))
        $launcher = Join-Path $root 'RustTube Dev.cmd'
        $pending = Join-Path $root ".launcher-$id"
        try {
            $commands = @(
                '@echo off'
                'setlocal'
                'set "RUSTTUBE_DATA_DIR=%~dp0data"'
                ('cd /d "%~dp0versions\{0}" || exit /b 1' -f $version)
                'start "" "%CD%\rusttube.exe"'
            )
            Set-Content -LiteralPath $pending -Value $commands -Encoding ascii
            [IO.File]::Move($pending, $launcher, $true)
        } finally {
            if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending }
        }
        Write-Host "Built and staged $sha at $versions\$version"
        Write-Host "Launcher: $launcher"
    } finally {
        if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse }
    }
} finally { Pop-Location }
