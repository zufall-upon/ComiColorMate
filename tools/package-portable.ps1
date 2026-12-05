# Run build.ps1 first. Package only the standard runtime and reader documentation.
[CmdletBinding()]
param([string]$OutputDirectory = (Join-Path $PSScriptRoot '..\dist'))
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$exe = Get-Item -LiteralPath (Join-Path $root 'dist\ComiColorMate.exe')
$version = $exe.VersionInfo.FileVersion
$null = [IO.Directory]::CreateDirectory($OutputDirectory)
$destination = Join-Path $OutputDirectory "ComiColorMate-v$version-windows-x64.zip"
$temp = "$destination.$([guid]::NewGuid().ToString('N')).tmp"
$files = [ordered]@{'ComiColorMate.exe' = $exe.FullName}
foreach ($relative in @('README.md', 'LICENSE', 'Install-Motion.cmd', 'tools/install-motion.ps1', 'tools/motion-release.json', 'tools/install-sana.ps1', 'tools/sana-directml.json', 'tools/sana-NOTICE.txt', 'third-party/Rust-NOTICES.txt','tools/prepare-qwen.py')) {
    $files[$relative] = Join-Path $root $relative
}
$motionSources = Join-Path $root 'tools/qwen_motion'
foreach ($source in Get-ChildItem -LiteralPath $motionSources -Recurse -File) {
    if ($source.Extension -in @('.py','.json','.onnx','.txt') -and $source.Name -notlike 'test_*') {
        $rel = $source.FullName.Substring($root.Length + 1).Replace('\','/')
        $files[$rel] = $source.FullName
    }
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
