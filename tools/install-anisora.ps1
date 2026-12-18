# Install the AniSora pack into ComiColorMate-data/ai-pack-anisora from its
# GitHub release: stored ZIPs, every file checked against the pack's SHA-256
# list. Files over 2 GiB come as numbered parts (name.part00, ...) joined here.
[CmdletBinding()]
param([string]$AppDirectory, [string]$ArchiveDirectory, [string]$ProgressFile)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
if (-not $AppDirectory) { $AppDirectory = Split-Path -Parent $PSScriptRoot }
if (-not $ArchiveDirectory) { $ArchiveDirectory = $AppDirectory }
$app = (Resolve-Path -LiteralPath $AppDirectory).ProviderPath
$dataDir = [IO.Directory]::CreateDirectory((Join-Path $app 'ComiColorMate-data')).FullName
$destination = Join-Path $dataDir 'ai-pack-anisora'
$release = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'anisora-release.json') -Raw | ConvertFrom-Json
$prefix = 'ai-pack-anisora/'
$manifestName = 'files.sha256'
# The app treats the pack as installed once this file holds the release tag.
$marker = 'installed-anisora.txt'

# The app reads this file to show the progress bar: the stage, and either the
# file being downloaded (whose size it measures) or the bytes done so far.
function Set-Progress([hashtable]$Fields) {
    if (-not $ProgressFile) { return }
    try {
        $text = ($Fields.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "`n"
        [IO.File]::WriteAllText($ProgressFile, $text)
    } catch { }
}

function Get-Digest([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
        finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

function Read-Manifest([string]$Path) {
    if ((Get-Digest $Path) -ne $release.manifest_sha256) { throw 'Invalid AniSora file manifest' }
    foreach ($line in [IO.File]::ReadLines($Path)) {
        if ($line -notmatch '^([a-f0-9]{64})  ([^:\\]+)$') { throw 'Invalid manifest entry' }
        $name = $Matches[2]
        $hash = $Matches[1]
        if ($name.StartsWith('/') -or $name.Split('/') -contains '..' -or $name.Split('/') -contains '.') {
            throw 'Invalid relative path'
        }
        [pscustomobject]@{ Name = $name; Digest = $hash }
    }
}

function Find-Entry([string]$Name) {
    foreach ($archive in $archives) {
        $item = $archive.GetEntry($prefix + $Name)
        if ($item) { return $item }
    }
    return $null
}

function Confirm-Installed {
    $manifest = Join-Path $destination $manifestName
    if (-not [IO.File]::Exists($manifest) -or (Get-Digest $manifest) -ne $release.manifest_sha256) { return $false }
    if (-not [IO.File]::Exists((Join-Path $destination $marker))) { return $false }
    foreach ($entry in (Read-Manifest $manifest)) {
        $file = Join-Path $destination $entry.Name
        if (-not [IO.File]::Exists($file) -or (Get-Digest $file) -ne $entry.Digest) { return $false }
    }
    return $true
}

$lock = [IO.File]::Open((Join-Path $dataDir 'anisora-install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$stage = Join-Path $dataDir ('anisora-install-' + [Guid]::NewGuid().ToString('N'))
$archives = @()
try {
    Set-Progress @{ stage = 'check' }
    if (Confirm-Installed) { Write-Host 'The AniSora pack is ready.'; return }
    $payload = [IO.Directory]::CreateDirectory((Join-Path $stage 'payload')).FullName
    $downloadTotal = [int64]0
    foreach ($part in $release.archives) { $downloadTotal += [int64]$part.zip_bytes }
    $base = [int64]0
    foreach ($part in $release.archives) {
        $zip = Join-Path $ArchiveDirectory $part.name
        if (-not [IO.File]::Exists($zip)) {
            $zip = Join-Path $stage $part.name
            $url = "https://github.com/zufall-upon/ComiColorMate/releases/download/$($release.tag)/$($part.name)"
            Write-Host "Downloading $($part.name) ..."
            Set-Progress @{ stage = 'download'; file = $zip; base = $base; total = $downloadTotal }
            if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
                & curl.exe --fail --location --silent --show-error --retry 3 --output $zip $url
                if ($LASTEXITCODE) { throw 'AniSora pack download failed' }
            } else {
                $ProgressPreference = 'SilentlyContinue'
                Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
            }
        }
        if ((Get-Item -LiteralPath $zip).Length -ne [int64]$part.zip_bytes) { throw "Unexpected size: $($part.name)" }
        $base += [int64]$part.zip_bytes
        $archives += [IO.Compression.ZipFile]::OpenRead($zip)
    }
    $manifestEntry = $archives[0].GetEntry($prefix + $manifestName)
    if (-not $manifestEntry -or $manifestEntry.Length -gt 1048576) { throw 'Missing AniSora manifest' }
    $manifest = Join-Path $payload $manifestName
    [IO.Compression.ZipFileExtensions]::ExtractToFile($manifestEntry, $manifest)
    $entries = @(Read-Manifest $manifest)
    $total = [int64]$release.payload_bytes
    $done = [int64]0
    foreach ($entry in $entries) {
        Set-Progress @{ stage = 'extract'; done = $done; total = $total }
        # the file itself, or its parts name.part00, name.part01, ... in order
        $items = @()
        $item = Find-Entry $entry.Name
        if ($item) { $items = @($item) }
        else {
            for ($i = 0; ($item = Find-Entry ('{0}.part{1:D2}' -f $entry.Name, $i)); $i++) { $items += $item }
        }
        if (-not $items.Count) { throw "Missing file: $($entry.Name)" }
        $target = Join-Path $payload $entry.Name
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
        $writer = [IO.File]::Create($target)
        try {
            foreach ($item in $items) {
                $reader = $item.Open()
                try { $reader.CopyTo($writer, 4MB) } finally { $reader.Dispose() }
                $done += $item.Length
                Set-Progress @{ stage = 'extract'; done = $done; total = $total }
            }
        } finally { $writer.Dispose() }
        if ((Get-Digest $target) -ne $entry.Digest) { throw "SHA-256 mismatch: $($entry.Name)" }
    }
    foreach ($archive in $archives) { $archive.Dispose() }
    $archives = @()
    Set-Progress @{ stage = 'finish' }
    [IO.File]::WriteAllText((Join-Path $payload $marker), $release.tag)
    $backup = $null
    if ([IO.Directory]::Exists($destination)) {
        $backup = Join-Path $dataDir ('ai-pack-anisora-old-' + [Guid]::NewGuid().ToString('N'))
        try { [IO.Directory]::Move($destination, $backup) }
        catch { throw 'Close ComiColorMate from the tray and install the AniSora pack again.' }
    }
    try { [IO.Directory]::Move($payload, $destination) }
    catch {
        if ($backup) { [IO.Directory]::Move($backup, $destination) }
        throw
    }
    # The old pack is several GB: removed once the new one is in place.
    if ($backup) { Remove-Item -LiteralPath $backup -Recurse -Force -ErrorAction SilentlyContinue }
    Write-Host 'AniSora pack installed.'
} finally {
    foreach ($archive in $archives) { $archive.Dispose() }
    try {
        if ([IO.Directory]::Exists($stage) -and [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($stage)) -eq $dataDir) {
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    } finally { $lock.Dispose() }
}
