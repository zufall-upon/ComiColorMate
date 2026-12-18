# Build the AniSora pack (ComiColorMate-data/ai-pack-anisora) for GitHub
# Releases: stored ZIPs under 2 GiB each (GitHub's limit per file), every file
# listed with its SHA-256 in files.sha256, and tools/anisora-release.json for
# install-anisora.ps1. Files over the part size (the 4-bit weights, ~9 GB) go
# in as numbered parts (name.part00, name.part01, ...) that the installer joins.
[CmdletBinding()]
param(
    [string]$Source,
    [string]$OutputDirectory,
    [string]$Tag = 'anisora-pack-1'
)
$ErrorActionPreference = 'Stop'
# Windows PowerShell has no $PSScriptRoot yet while it binds the parameters.
if (-not $Source) { $Source = Join-Path $PSScriptRoot '..\temp\wan22-dml\pack-anisora-t4b-face' }
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot '..\dist' }
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$src = (Resolve-Path -LiteralPath $Source).ProviderPath.TrimEnd('\')
$null = [IO.Directory]::CreateDirectory($OutputDirectory)
$out = (Resolve-Path -LiteralPath $OutputDirectory).ProviderPath
$prefix = 'ai-pack-anisora/'
# A part of a large file, and the most one archive takes (headers stay far below the rest).
$partBytes = [int64]1536MB
$archiveBytes = [int64]1900MB

function Get-Digest([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

$files = @(Get-ChildItem -LiteralPath $src -Recurse -File | ForEach-Object {
    [pscustomobject]@{ Name = $_.FullName.Substring($src.Length + 1).Replace('\', '/'); Path = $_.FullName }
} | Where-Object { $_.Name -ne 'files.sha256' -and $_.Name -ne 'NOTICE.txt' -and $_.Name -notlike 'installed-*' })
$files += [pscustomobject]@{ Name = 'NOTICE.txt'; Path = (Join-Path $root 'third-party\AniSora-NOTICE.txt') }
$files = @($files | Sort-Object Name)

$manifest = Join-Path $out 'anisora-files.sha256'
$payload = [int64]0
$lines = foreach ($file in $files) {
    $payload += (Get-Item -LiteralPath $file.Path).Length
    "$(Get-Digest $file.Path)  $($file.Name)"
}
[IO.File]::WriteAllText($manifest, (($lines -join "`n") + "`n"))

# ZIP entries: whole files, or byte ranges of the large ones.
$entries = @([pscustomobject]@{ Name = 'files.sha256'; Path = $manifest; Offset = [int64]0; Length = (Get-Item -LiteralPath $manifest).Length })
foreach ($file in $files) {
    $size = (Get-Item -LiteralPath $file.Path).Length
    if ($size -le $partBytes) {
        $entries += [pscustomobject]@{ Name = $file.Name; Path = $file.Path; Offset = [int64]0; Length = $size }
        continue
    }
    $count = [int][Math]::Ceiling($size / $partBytes)
    for ($i = 0; $i -lt $count; $i++) {
        $offset = [int64]$i * $partBytes
        $entries += [pscustomobject]@{ Name = '{0}.part{1:D2}' -f $file.Name, $i; Path = $file.Path; Offset = $offset; Length = [Math]::Min($partBytes, $size - $offset) }
    }
}

# Archives filled in order; files.sha256 is in the first one.
$groups = @()
$group = @()
$fill = [int64]0
foreach ($entry in $entries) {
    if ($group.Count -and $fill + $entry.Length -gt $archiveBytes) {
        $groups += , $group
        $group = @()
        $fill = 0
    }
    $group += $entry
    $fill += $entry.Length
}
if ($group.Count) { $groups += , $group }

function New-Pack([string]$Name, $Items) {
    $path = Join-Path $out $Name
    $temp = "$path.tmp"
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    $zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    $buffer = New-Object byte[] (4MB)
    try {
        foreach ($item in $Items) {
            $entry = $zip.CreateEntry($prefix + $item.Name, [IO.Compression.CompressionLevel]::NoCompression)
            $writer = $entry.Open()
            $reader = [IO.File]::OpenRead($item.Path)
            try {
                $null = $reader.Seek($item.Offset, [IO.SeekOrigin]::Begin)
                $left = $item.Length
                while ($left -gt 0) {
                    $n = $reader.Read($buffer, 0, [int][Math]::Min($buffer.Length, $left))
                    if ($n -le 0) { throw "Short read: $($item.Path)" }
                    $writer.Write($buffer, 0, $n)
                    $left -= $n
                }
            } finally { $reader.Dispose(); $writer.Dispose() }
        }
    } finally { $zip.Dispose() }
    Move-Item -LiteralPath $temp -Destination $path -Force
    $size = (Get-Item -LiteralPath $path).Length
    if ($size -ge 2GB) { throw "$Name is 2 GiB or larger" }
    [ordered]@{ name = $Name; zip_bytes = $size }
}

$letters = 'abcdefghijklmnopqrstuvwxyz'
$archives = @(for ($i = 0; $i -lt $groups.Count; $i++) { New-Pack "ComiColorMate-$Tag-$($letters[$i]).zip" $groups[$i] })
$release = [ordered]@{
    tag = $Tag
    archives = $archives
    manifest_sha256 = (Get-Digest $manifest)
    payload_bytes = $payload
}
$json = ConvertTo-Json -InputObject $release -Depth 4
[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'anisora-release.json'), $json + "`n")
Remove-Item -LiteralPath $manifest
$archives | ForEach-Object { [pscustomobject]$_ }