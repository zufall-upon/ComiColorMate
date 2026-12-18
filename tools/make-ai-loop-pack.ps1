# Build the AI loop pack for GitHub Releases: two stored ZIPs (GitHub takes at
# most 2 GiB per file), each file listed with its SHA-256 in files.sha256, and
# tools/ai-loop-release.json for install-ai-loop.ps1.
[CmdletBinding()]
param(
    [string]$Source,
    [string]$OutputDirectory,
    [string]$Tag = 'ai-loop-pack-1'
)
$ErrorActionPreference = 'Stop'
# Windows PowerShell has no $PSScriptRoot yet while it binds the parameters.
if (-not $Source) { $Source = Join-Path $PSScriptRoot '..\temp\wan22-dml\ai-pack' }
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot '..\dist' }
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$src = (Resolve-Path -LiteralPath $Source).ProviderPath.TrimEnd('\')
$null = [IO.Directory]::CreateDirectory($OutputDirectory)
$out = (Resolve-Path -LiteralPath $OutputDirectory).ProviderPath
$prefix = 'ai-pack/'
# The sizzle presets are not part of this pack yet.
$skip = @('presets/sizzle.bin', 'presets/sizzle_free.bin')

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
} | Where-Object { $skip -notcontains $_.Name -and $_.Name -ne 'files.sha256' -and $_.Name -ne 'NOTICE.txt' })
$files += [pscustomobject]@{ Name = 'NOTICE.txt'; Path = (Join-Path $root 'third-party\AiLoop-NOTICE.txt') }
$files = @($files | Sort-Object Name)

$manifest = Join-Path $out 'ai-loop-files.sha256'
$payload = [int64]0
$lines = foreach ($file in $files) {
    $payload += (Get-Item -LiteralPath $file.Path).Length
    "$(Get-Digest $file.Path)  $($file.Name)"
}
[IO.File]::WriteAllText($manifest, (($lines -join "`n") + "`n"))

# The second half of the core weights goes into the second archive.
$late = @($files | Where-Object { $_.Name -match '^core/part[4-7]\.bin$' })
$early = @($files | Where-Object { $_.Name -notmatch '^core/part[4-7]\.bin$' })
$early += [pscustomobject]@{ Name = 'files.sha256'; Path = $manifest }

function New-Pack([string]$Name, $Entries) {
    $path = Join-Path $out $Name
    $temp = "$path.tmp"
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    $zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $Entries) {
            $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $entry.Path, $prefix + $entry.Name, [IO.Compression.CompressionLevel]::NoCompression)
        }
    } finally { $zip.Dispose() }
    Move-Item -LiteralPath $temp -Destination $path -Force
    $size = (Get-Item -LiteralPath $path).Length
    if ($size -ge 2GB) { throw "$Name is 2 GiB or larger" }
    [ordered]@{ name = $Name; zip_bytes = $size }
}

$archives = @(
    (New-Pack "ComiColorMate-$Tag-a.zip" $early),
    (New-Pack "ComiColorMate-$Tag-b.zip" $late)
)
$release = [ordered]@{
    tag = $Tag
    archives = $archives
    manifest_sha256 = (Get-Digest $manifest)
    payload_bytes = $payload
}
$json = ConvertTo-Json -InputObject $release -Depth 4
[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'ai-loop-release.json'), $json + "`n")
Remove-Item -LiteralPath $manifest
$archives | ForEach-Object { [pscustomobject]$_ }
