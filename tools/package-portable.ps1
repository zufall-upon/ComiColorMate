# Run build.ps1 first. Package only the standard runtime and reader documentation.
[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '..\dist'),
    [string]$ReleaseVersion,
    # The light animation models (not in git): the folder shipped next to the EXE.
    [string]$MotionLiteDirectory,
    # rife-flow.onnx (tools/rife/README.md), not in git either.
    [string]$RifeDirectory,
    [string]$AppExe,
    [string]$WorkerExe,
    [string]$AniSoraUpdateDirectory,
    # ccm-ffn.dll (ai-loop/native/ffn/build.cmd) and the ggml DLLs it was linked with (not in git).
    [string]$FastDllDirectory,
    [switch]$NeeViewSetupOnly
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (!$AppExe) { $AppExe = Join-Path $root 'dist\ComiColorMate.exe' }
if (!$WorkerExe) { $WorkerExe = Join-Path $root 'ai-loop\target\release\ComiColorMate-AiLoop.exe' }
if (!$NeeViewSetupOnly -or !$ReleaseVersion) { $exe = Get-Item -LiteralPath $AppExe }
if (!$ReleaseVersion) { $ReleaseVersion = $exe.VersionInfo.FileVersion }
$motionRelease = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'motion-release.json') -Raw | ConvertFrom-Json
# The GPU motion pack is reused across app releases (install-motion.ps1 downloads it from its own tag).
if ($ReleaseVersion -notmatch '^\d+\.\d+\.\d+$' -or $motionRelease.tag -notmatch '^v\d+\.\d+\.\d+$') {
    throw 'The portable release version and the motion pack tag must look like 1.2.3 / v1.2.3.'
}
$null = [IO.Directory]::CreateDirectory($OutputDirectory)
$suffix = if ($NeeViewSetupOnly) { 'NeeView-Setup' } else { 'windows-x64' }
$destination = Join-Path $OutputDirectory "ComiColorMate-v$ReleaseVersion-$suffix.zip"
$temp = "$destination.$([guid]::NewGuid().ToString('N')).tmp"
$files = [ordered]@{}
foreach ($relative in @('LICENSE','Install-NeeView.cmd','tools/install-neeview.ps1','tools/neeview-profile.ps1','tools/neeview-scripts-install.ps1')) {
    $files[$relative] = Join-Path $root $relative
}
foreach ($name in @('ComiColorMate-On.nvjs', 'ComiColorMate-Off.nvjs', 'ComiColorMate-Toggle.nvjs', 'ComiColorMate-Quit.nvjs', 'OnPageChanged.nvjs', 'ComiColorMateMenu.nvjs',
                    'ComiColorMate-RecordGif.nvjs', 'ComiColorMate-RecordWebp.nvjs', 'ComiColorMate-RecordMp4.nvjs', 'OnBookLoaded.nvjs')) {
    $relative = "neeview-scripts/$name"
    $files[$relative] = Join-Path $root $relative
}
if ($NeeViewSetupOnly) {
    $files['README.txt'] = Join-Path $root 'neeview-scripts/README.txt'
} else {
    $files['ComiColorMate.exe'] = $exe.FullName
    # Swaps the files of a later update; the app refuses a ZIP without it.
    $files['ComiColorMate-Updater.exe'] = (Get-Item -LiteralPath (Join-Path $exe.DirectoryName 'ComiColorMate-Updater.exe') -ErrorAction Stop).FullName
    # The AI generation tool (its models come separately as the AniSora pack).
    $files['ComiColorMate-AiLoop.exe'] = (Get-Item -LiteralPath $WorkerExe).FullName
    # Keep the original installed pack unchanged. The worker reads this update
    # only for the matching base pack; fresh installs retain the old setup.
    # (Since v0.5.1; later releases keep shipping it for packs installed before.)
    if ($true) {
        if (!$AniSoraUpdateDirectory) { $AniSoraUpdateDirectory = Join-Path $PSScriptRoot 'anisora-v051' }
        foreach ($name in @('stock-manifest.txt','manifest.txt','tables.bin','stack_960.onnx','text-ctx-viscous-jet.f16','expression.f16','files.sha256','README.txt')) {
            $path = Join-Path $AniSoraUpdateDirectory $name
            $files["tools/anisora-v051/$name"] = (Get-Item -LiteralPath $path -ErrorAction Stop).FullName
        }
        foreach ($line in [IO.File]::ReadLines($files['tools/anisora-v051/files.sha256'])) {
            if ($line -notmatch '^([0-9a-f]{64})  ([a-zA-Z0-9_.-]+)$') { throw 'Invalid AniSora update checksum list' }
            $key = "tools/anisora-v051/$($Matches[2])"
            if (!$files.Contains($key) -or (Get-FileHash -LiteralPath $files[$key] -Algorithm SHA256).Hash -ne $Matches[1]) {
                throw "Invalid AniSora update file: $key"
            }
        }
    }
    # The fast AniSora path: the Vulkan FFN DLLs, and the stage graphs the app adds to the
    # installed pack with "高速版にする" (src/fast_pack.rs checks them with this list).
    if (!$FastDllDirectory) { $FastDllDirectory = Join-Path $root 'dist\ffn' }
    foreach ($name in @('ccm-ffn.dll', 'ggml-base.dll', 'ggml-vulkan.dll')) {
        $files[$name] = (Get-Item -LiteralPath (Join-Path $FastDllDirectory $name) -ErrorAction Stop).FullName
    }
    $fastList = Join-Path $PSScriptRoot 'anisora-fast\files.sha256'
    $files['tools/anisora-fast/files.sha256'] = (Get-Item -LiteralPath $fastList -ErrorAction Stop).FullName
    foreach ($line in [IO.File]::ReadLines($fastList)) {
        if ($line -notmatch '^([0-9a-f]{64})  ([a-zA-Z0-9_.-]+)$') { throw 'Invalid fast AniSora checksum list' }
        $path = Join-Path $PSScriptRoot "anisora-fast\$($Matches[2])"
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $Matches[1]) { throw "Invalid fast AniSora file: $($Matches[2])" }
        $files["tools/anisora-fast/$($Matches[2])"] = (Get-Item -LiteralPath $path).FullName
    }
    foreach ($relative in @('README.md', 'docs/details-ja.md', 'docs/animation-tuning.md', 'docs/benchmarks.md', 'docs/npu.md', 'tools/npu/convert.py', 'docs/prompt-setup.html', 'docs/comfyui/README.md', 'docs/comfyui/ccm_keys.py', 'docs/comfyui/workflow.json', 'docs/comfyui/workflow_hq.json', 'docs/comfyui/workflow_act.json', 'docs/comfyui/workflow_low_only.json', 'docs/comfyui/workflow_hq_low_only.json', 'docs/comfyui/sample/ccm-key0.png', 'docs/comfyui/sample/ccm-key1.png', 'docs/comfyui/sample/ccm-key2.png', 'docs/comfyui/sample/ccm-key3.png', 'docs/comfyui/sample/ccm-key4.png', 'neeview-scripts/README.txt', 'Install-Motion.cmd', 'tools/install-motion.ps1', 'tools/motion-release.json', 'tools/install-sana.ps1', 'tools/sana-directml.json', 'tools/sana-NOTICE.txt', 'third-party/Rust-NOTICES.txt', 'third-party/Practical-RIFE-LICENSE.txt',
                          'tools/install-anisora.ps1', 'tools/anisora-release.json', 'tools/anisora-prompt-encode.py', 'third-party/AniSora-NOTICE.txt', 'third-party/ggml-MIT.txt')) {
        $files[$relative] = Join-Path $root $relative
    }
    foreach ($guide in (Get-ChildItem -LiteralPath $root -File -Filter '*.html')) {
        # Its heading names the version (v0.6.0 went out with 0.5.0 in it).
        if (![IO.File]::ReadAllText($guide.FullName).Contains("portable $ReleaseVersion<")) { throw "$($guide.Name) does not name version $ReleaseVersion." }
        $files[$guide.Name] = $guide.FullName
    }
    foreach ($image in (Get-ChildItem -LiteralPath (Join-Path $root 'docs') -File)) {
        if ($image.Extension -in @('.jpg', '.png', '.gif')) { $files['docs/' + $image.Name] = $image.FullName }
    }
    foreach ($notice in (Get-ChildItem -LiteralPath (Join-Path $root 'portable-assets\licenses') -File)) {
        $files['licenses/' + $notice.Name] = $notice.FullName
    }
    # The light animation models and their notices (motion-lite/README.txt points to licenses/motion-lite-NOTICE.txt).
    # wd-tagger-int8.onnx is only a fallback when wd-convnext-int8.onnx is missing (src/lite.rs), so it stays out.
    if (!$MotionLiteDirectory) { $MotionLiteDirectory = Join-Path $root 'motion-lite' }
    foreach ($name in @('README.txt', 'animeface-2009.bin', 'koharu-layout-768-int8.onnx', 'rtdetr-1280-int8.onnx', 'rtdetr-640-int8.onnx', 'selected_tags.csv', 'wd-convnext-int8.onnx')) {
        $files['motion-lite/' + $name] = (Get-Item -LiteralPath (Join-Path $MotionLiteDirectory $name)).FullName
    }
    if ((Get-FileHash -LiteralPath $files['motion-lite/rtdetr-640-int8.onnx'] -Algorithm SHA256).Hash -ne '213C2F48DEEE0674907179AEAA7B22C6052AF9C36EE11B39B2D7A69FF978466E') { throw 'Not the checked rtdetr-640-int8.onnx.' }
    # The in-between motion of the AI's parts; without it they play as in v0.7.1.
    if (!$RifeDirectory) { $RifeDirectory = Join-Path $root 'rife' }
    $rife = Join-Path $RifeDirectory 'rife-flow.onnx'
    if ((Get-FileHash -LiteralPath $rife -Algorithm SHA256).Hash -ne 'F94C662ADDF0EF95715701936E51B61E4979C5DF194321AF5A23F4FFCB452A38') { throw 'Not the checked rife-flow.onnx.' }
    $files['rife/rife-flow.onnx'] = $rife
    $files['rife/Practical-RIFE-LICENSE.txt'] = Join-Path $root 'third-party\Practical-RIFE-LICENSE.txt'
    # animeface-2009.bin (the other AnimeFace notice is for the cascade built into the EXE).
    $files['licenses/AnimeFace2009-MIT.txt'] = Join-Path $root 'third-party\AnimeFace2009-MIT.txt'
    foreach ($notice in (Get-ChildItem -LiteralPath (Join-Path $root 'third-party\motion-lite-licenses') -File)) {
        $files['licenses/' + $notice.Name] = $notice.FullName
    }
}
try {
    $archive = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $files.GetEnumerator()) {
            $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $entry.Value, $entry.Key, [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally { $archive.Dispose() }
    Move-Item -LiteralPath $temp -Destination $destination -Force
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
}
Get-Item -LiteralPath $destination
