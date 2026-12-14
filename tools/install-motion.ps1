# Install only the verified motion models from the standalone Windows release.
# Since v0.4.0 the app runs them itself; the release's Python runtime and
# scripts are not extracted.
[CmdletBinding()]
param([string]$AppDirectory, [string]$ArchiveDirectory, [string]$ProgressFile)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
if (-not $AppDirectory) { $AppDirectory = Split-Path -Parent $PSScriptRoot }
if (-not $ArchiveDirectory) { $ArchiveDirectory = $AppDirectory }
$app = (Resolve-Path -LiteralPath $AppDirectory).ProviderPath
$dataDir = [IO.Directory]::CreateDirectory((Join-Path $app 'ComiColorMate-data')).FullName
$destination = Join-Path $dataDir 'qwen-motion'
$release = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'motion-release.json') -Raw | ConvertFrom-Json
$prefix = 'ComiColorMate-data/qwen-motion/'
$manifestName = 'files.sha256'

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
    if ((Get-Digest $Path) -ne $release.manifest_sha256) { throw 'Invalid motion file manifest' }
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

# The models, their licenses and the pack marker; not runtime/ or *.py.
function Test-Model([string]$Name) {
    -not ($Name.StartsWith('runtime/') -or $Name.EndsWith('.py'))
}

function Confirm-Installed {
    $manifest = Join-Path $destination $manifestName
    if (-not [IO.File]::Exists($manifest) -or (Get-Digest $manifest) -ne $release.manifest_sha256) { return $false }
    foreach ($entry in (Read-Manifest $manifest | Where-Object { Test-Model $_.Name })) {
        $file = Join-Path $destination $entry.Name
        if (-not [IO.File]::Exists($file) -or (Get-Digest $file) -ne $entry.Digest) { return $false }
    }
    return $true
}

$lock = [IO.File]::Open((Join-Path $dataDir 'motion-install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$stage = Join-Path $dataDir ('motion-install-' + [Guid]::NewGuid().ToString('N'))
try {
    if (Confirm-Installed) { Write-Host 'The GPU motion pack is ready.'; return }
    $payload = [IO.Directory]::CreateDirectory((Join-Path $stage 'payload')).FullName
    $zip = Join-Path $ArchiveDirectory $release.name
    if (-not [IO.File]::Exists($zip)) {
        $zip = Join-Path $stage $release.name
        $url = "https://github.com/zufall-upon/ComiColorMate/releases/download/$($release.tag)/$($release.name)"
        Write-Host "Downloading $($release.name) ..."
        Set-Progress @{ stage = 'download'; file = $zip; base = 0; total = [int64]$release.zip_bytes }
        if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
            & curl.exe --fail --location --silent --show-error --retry 3 --output $zip $url
            if ($LASTEXITCODE) { throw 'Motion pack download failed' }
        } else {
            $ProgressPreference = 'SilentlyContinue'
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
        }
    }
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $manifestEntry = $archive.GetEntry($prefix + $manifestName)
        if (-not $manifestEntry -or $manifestEntry.Length -gt 1048576) { throw 'Missing motion manifest' }
        $manifest = Join-Path $payload $manifestName
        [IO.Compression.ZipFileExtensions]::ExtractToFile($manifestEntry, $manifest)
        $entries = @(Read-Manifest $manifest | Where-Object { Test-Model $_.Name })
        $total = [int64]0
        foreach ($entry in $entries) {
            $item = $archive.GetEntry($prefix + $entry.Name)
            if ($item) { $total += $item.Length }
        }
        $done = [int64]0
        foreach ($entry in $entries) {
            Set-Progress @{ stage = 'extract'; done = $done; total = $total }
            $item = $archive.GetEntry($prefix + $entry.Name)
            if (-not $item) { throw "Missing file: $($entry.Name)" }
            $target = Join-Path $payload $entry.Name
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($item, $target)
            if ((Get-Digest $target) -ne $entry.Digest) { throw "SHA-256 mismatch: $($entry.Name)" }
            $done += $item.Length
        }
        Set-Progress @{ stage = 'finish' }
    } finally { $archive.Dispose() }
    $backup = $null
    if ([IO.Directory]::Exists($destination)) {
        $backup = Join-Path $dataDir ('qwen-motion-backup-' + [Guid]::NewGuid().ToString('N'))
        try { [IO.Directory]::Move($destination, $backup) }
        catch { throw 'Close ComiColorMate from the tray and run Install-Motion.cmd again.' }
    }
    try { [IO.Directory]::Move($payload, $destination) }
    catch {
        if ($backup) { [IO.Directory]::Move($backup, $destination) }
        throw
    }
    Write-Host 'GPU motion pack installed.'
    if ($backup) { Write-Host "Previous pack saved in $backup" }
} finally {
    try {
        if ([IO.Directory]::Exists($stage) -and [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($stage)) -eq $dataDir) {
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    } finally { $lock.Dispose() }
}
