# Build a self-contained Windows x64 EXE with the MSVC Rust toolchain.
[CmdletBinding()]
param([switch]$RefreshAssets)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$assets = Join-Path $root 'portable-assets'
$target = 'x86_64-pc-windows-msvc'
$buildDir = Join-Path $root 'target'
$dist = Join-Path $root 'dist'
$required = @(
    'models/colorizer-ref-fp16.onnx', 'models/ref-encoder-fp16.onnx', 'models/null-tokens.bin',
    'onnxruntime.dll', 'onnxruntime_providers_shared.dll', 'DirectML.dll',
    'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_atomic_wait.dll', 'vcruntime140.dll', 'vcruntime140_1.dll',
    'licenses/Apache-2.0.txt', 'licenses/ColorUNet-LICENSE.txt', 'licenses/ColorUNet-NOTICE.md',
    'licenses/ColorUNet-model-card.md', 'licenses/ONNXRuntime-LICENSE.txt', 'licenses/ONNXRuntime-ThirdPartyNotices.txt',
    'licenses/DirectML-LICENSE.txt', 'licenses/DirectML-ThirdPartyNotices.txt', 'licenses/VC-Runtime-en.rtf', 'licenses/VC-Runtime-ja.rtf'
)
function Test-AssetTree([string]$Directory) {
    foreach ($file in $required) {
        if (-not (Test-Path -LiteralPath (Join-Path $Directory $file) -PathType Leaf)) { return $false }
    }
    return $true
}

function Restore-PackagedAssets([string]$PackageExe) {
    # The bundled EXE may already be running. Extract a separate copy next to an isolated data directory.
    $scratch = Join-Path ([IO.Path]::GetTempPath()) ("ComiColorMate-restore-" + [Guid]::NewGuid())
    [void][IO.Directory]::CreateDirectory($scratch)
    try {
        $copy = Join-Path $scratch 'ComiColorMate.exe'
        Copy-Item -LiteralPath $PackageExe -Destination $copy
        $restore = Start-Process -FilePath $copy -ArgumentList '--prepare-only' -Wait -PassThru
        $runtime = Join-Path $scratch 'ComiColorMate-data/runtime-0.1'
        if ($restore.ExitCode -ne 0 -or -not (Test-AssetTree $runtime)) {
            throw 'Could not extract the required files from the bundled EXE.'
        }
        [void][IO.Directory]::CreateDirectory($assets)
        foreach ($item in (Get-ChildItem -LiteralPath $runtime)) {
            Copy-Item -LiteralPath $item.FullName -Destination $assets -Recurse -Force
        }
    } finally { Remove-Item -LiteralPath $scratch -Recurse -Force }
}

$packageExe = Join-Path $root 'ComiColorMate.exe'
if ($RefreshAssets.IsPresent) {
    & (Join-Path $root 'tools/models.ps1') -Destination $assets
} elseif (-not (Test-AssetTree $assets)) {
    if (Test-Path -LiteralPath $packageExe -PathType Leaf) {
        Restore-PackagedAssets $packageExe
    } else {
        & (Join-Path $root 'tools/models.ps1') -Destination $assets
    }
}
$hookDir = Join-Path $assets 'neeview'
[void][IO.Directory]::CreateDirectory($hookDir)
Copy-Item -LiteralPath (Join-Path $root 'neeview-scripts/OnBookLoaded.nvjs') -Destination $hookDir -Force
Copy-Item -LiteralPath (Join-Path $root 'third-party/Rust-NOTICES.txt') -Destination (Join-Path $assets 'licenses') -Force
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $assets 'licenses/ComiColorMate-MIT.txt') -Force

# app.res is compiled by hand: rc.exe /nologo /fo app-assets\app.res app-assets\app.rc (from this folder).
$version = [regex]::Match([IO.File]::ReadAllText((Join-Path $root 'Cargo.toml')), '(?m)^version = "([^"]+)"').Groups[1].Value

Push-Location $root
$flags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    # Keep the builder's folders out of the EXE (this replaces the flags of .cargo/config.toml).
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $env:CARGO_ENCODED_RUSTFLAGS = @('-C', 'target-feature=+crt-static', "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=source") -join [char]0x1f
    & cargo build --locked --release --target $target --target-dir $buildDir
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    $built = Join-Path $buildDir "$target/release/ComiColorMate.exe"
    $updater = Join-Path $buildDir "$target/release/ComiColorMate-Updater.exe"
    $temp = Join-Path ([IO.Path]::GetTempPath()) ("ComiColorMate-build-" + [Guid]::NewGuid())
    [void][IO.Directory]::CreateDirectory($temp)
    try {
        $testExe = Join-Path $temp 'ComiColorMate.exe'
        Copy-Item -LiteralPath $built -Destination $testExe
        if ((Get-Item -LiteralPath $testExe).VersionInfo.FileVersion -ne $version) { throw "app-assets/app.res does not hold version $version." }
        $check = Start-Process -FilePath $testExe -ArgumentList '--prepare-only' -Wait -PassThru
        if ($check.ExitCode -ne 0) { throw "Embedded resource extraction failed ($($check.ExitCode))" }
        $embedded = Join-Path $temp 'ComiColorMate-data/runtime-0.1'
        foreach ($file in ($required + @('neeview/OnBookLoaded.nvjs','licenses/Rust-NOTICES.txt','licenses/ComiColorMate-MIT.txt'))) {
            if (-not (Test-Path -LiteralPath (Join-Path $embedded $file) -PathType Leaf)) { throw "Missing embedded asset: $file" }
        }
        [void][IO.Directory]::CreateDirectory($dist)
        Copy-Item -LiteralPath $built -Destination (Join-Path $dist 'ComiColorMate.exe') -Force
        Copy-Item -LiteralPath $updater -Destination (Join-Path $dist 'ComiColorMate-Updater.exe') -Force
    } finally {
        Remove-Item -LiteralPath $temp -Force -Recurse
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags
    Pop-Location
}
Write-Host "Built $dist\ComiColorMate.exe and ComiColorMate-Updater.exe"
