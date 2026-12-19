# Run build.ps1 first. Package only the standard runtime and reader documentation.
[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '..\dist'),
    [string]$ReleaseVersion,
    # The light animation models (not in git): the folder shipped next to the EXE.
    [string]$MotionLiteDirectory,
    [switch]$NeeViewSetupOnly
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (!$NeeViewSetupOnly -or !$ReleaseVersion) { $exe = Get-Item -LiteralPath (Join-Path $root 'dist\ComiColorMate.exe') }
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
                    'ComiColorMate-RecordGif.nvjs', 'Record-ComiColorMateGif.ps1', 'Start-ComiColorMateRecording.ps1')) {
    $relative = "neeview-scripts/$name"
    $files[$relative] = Join-Path $root $relative
}
if ($NeeViewSetupOnly) {
    $files['README.txt'] = Join-Path $root 'neeview-scripts/README.txt'
} else {
    $files['ComiColorMate.exe'] = $exe.FullName
    # The AI generation tool (its models come separately as the AniSora pack).
    $files['ComiColorMate-AiLoop.exe'] = (Get-Item -LiteralPath (Join-Path $root 'ai-loop\target\release\ComiColorMate-AiLoop.exe')).FullName
    foreach ($relative in @('README.md', 'docs/details-ja.md', 'neeview-scripts/README.txt', 'Install-Motion.cmd', 'tools/install-motion.ps1', 'tools/motion-release.json', 'tools/install-sana.ps1', 'tools/sana-directml.json', 'tools/sana-NOTICE.txt', 'third-party/Rust-NOTICES.txt',
                          'tools/install-anisora.ps1', 'tools/anisora-release.json', 'third-party/AniSora-NOTICE.txt')) {
        $files[$relative] = Join-Path $root $relative
    }
    foreach ($guide in (Get-ChildItem -LiteralPath $root -File -Filter '*.html')) {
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
    foreach ($name in @('README.txt', 'animeface-2009.bin', 'koharu-layout-768-int8.onnx', 'rtdetr-1280-int8.onnx', 'selected_tags.csv', 'wd-convnext-int8.onnx')) {
        $files['motion-lite/' + $name] = (Get-Item -LiteralPath (Join-Path $MotionLiteDirectory $name)).FullName
    }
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
