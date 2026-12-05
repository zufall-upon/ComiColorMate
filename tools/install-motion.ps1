# Installs the pinned official release packs alongside ComiColorMate.exe.
[CmdletBinding()]
param(
    [string]$AppDirectory,
    [string]$ArchiveDirectory
)
function Get-ModelHash([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
        finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

# The existing scene/Qwen archives remain usable offline. Only an online installation
# or an explicitly supplied wd-tagger folder adds the optional expression model.
function Install-ExpressionModel {
    $name = 'wd-tagger'
    $target = Join-Path $destination $name
    $files = [ordered]@{
        'model.onnx' = 'e6774bff34d43bd49f75a47db4ef217dce701c9847b546523eb85ff6dbba1db1'
        'selected_tags.csv' = '298633d94d0031d2081c0893f29c82eab7f0df00b08483ba8f29d1e979441217'
    }
    $local = Join-Path $ArchiveDirectory $name
    $missing = @($files.Keys | Where-Object {
        $path = Join-Path $target $_
        -not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-ModelHash $path) -ne $files[$_]
    })
    if (-not $missing.Count) { return }
    if ($usingLocalPacks -and -not (Test-Path -LiteralPath $local -PathType Container)) {
        Write-Host 'Offline model packs installed. Expressions will use Qwen.'
        return
    }
    $incoming = [IO.Directory]::CreateDirectory((Join-Path $stage $name)).FullName
    $url = 'https://huggingface.co/SmilingWolf/wd-swinv2-tagger-v3/resolve/627aef95638667ddcaa3ac8ae625e88ea5b02f51'
    foreach ($file in $missing) {
        $from = Join-Path $local $file
        $to = Join-Path $incoming $file
        if (Test-Path -LiteralPath $from -PathType Leaf) {
            [IO.File]::Copy($from, $to)
        } elseif ($usingLocalPacks) {
            throw "Missing offline expression model file: $file"
        } elseif (Get-Command curl.exe -ErrorAction SilentlyContinue) {
            & curl.exe --fail --location --silent --show-error --retry 2 --output $to "$url/$file"
            if ($LASTEXITCODE) { throw "Could not download $file" }
        } else {
            Invoke-WebRequest -UseBasicParsing -Uri "$url/$file" -OutFile $to
        }
        if ((Get-ModelHash $to) -ne $files[$file]) { throw "Expression model SHA-256 mismatch: $file" }
    }
    [void][IO.Directory]::CreateDirectory($target)
    foreach ($file in @('selected_tags.csv','model.onnx')) {
        if ($missing -notcontains $file) { continue }
        $from = Join-Path $incoming $file
        $to = Join-Path $target $file
        if ([IO.File]::Exists($to)) {
            [IO.File]::Replace($from, $to, (Join-Path $incoming "$file.previous"))
        } else {
            [IO.File]::Move($from, $to)
        }
    }
    Write-Host 'Installed WD SwinV2 Tagger v3 for expressions.'
}

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if (-not $AppDirectory) { $AppDirectory = Split-Path -Parent $PSScriptRoot }
if (-not $ArchiveDirectory) { $ArchiveDirectory = $AppDirectory }
$app = (Resolve-Path -LiteralPath $AppDirectory).Path
$dataDir = [IO.Directory]::CreateDirectory((Join-Path $app 'ComiColorMate-data')).FullName
$destination = Join-Path $dataDir 'qwen-motion'
$release = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'motion-release.json') -Raw | ConvertFrom-Json
$usingLocalPacks = -not @($release.assets | Where-Object { -not (Test-Path -LiteralPath (Join-Path $ArchiveDirectory $_.name) -PathType Leaf) }).Count
$marker = 'installed-motion.txt'
$identity = ($release.assets.sha256 -join ' ')
$lock = [IO.File]::Open((Join-Path $dataDir 'motion-install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$stage = Join-Path $dataDir ('motion-install-' + [Guid]::NewGuid().ToString('N'))
try {
    $required = @('worker.py', 'runtime/python.exe', 'rtdetr/model-dml.onnx', 'animeseg/isnetis.onnx',
        'koharu-layout/koharu-layout-highres-dml.onnx', 'koharu-layout/koharu-layout-highres-mask-head.onnx',
        'ground/model.onnx', 'qwen/onnx/decoder_model_merged_q4.onnx_data', 'qwen/onnx/vision_encoder_q4_dml.onnx')
    if ((Test-Path -LiteralPath (Join-Path $destination $marker) -PathType Leaf) -and
        ((Get-Content -LiteralPath (Join-Path $destination $marker) -Raw).Trim() -eq $identity) -and
        -not @($required | Where-Object { -not (Test-Path -LiteralPath (Join-Path $destination $_) -PathType Leaf) }).Count) {
        Write-Host 'The base motion packs are already installed.'
        Install-ExpressionModel
        return
    }
    $null = [IO.Directory]::CreateDirectory($stage)
    foreach ($asset in $release.assets) {
        $zip = Join-Path $ArchiveDirectory $asset.name
        if (-not (Test-Path -LiteralPath $zip -PathType Leaf)) {
            $zip = Join-Path $stage $asset.name
            $url = "https://github.com/zufall-upon/ComiColorMate/releases/download/$($release.tag)/$($asset.name)"
            Write-Host "Downloading $($asset.name) ..."
            if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
                & curl.exe --fail --location --show-error --retry 3 --output $zip $url
                if ($LASTEXITCODE -ne 0) { throw "Download failed: $($asset.name)" }
            } else {
                Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
            }
        }
        if ((Get-ModelHash $zip) -ne $asset.sha256) {
            throw "The SHA-256 does not match: $zip"
        }
        Write-Host "Extracting $($asset.name) ..."
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $stage)
    }
    $payload = Join-Path $stage 'ComiColorMate-data/qwen-motion'
    foreach ($file in $required) {
        if (-not (Test-Path -LiteralPath (Join-Path $payload $file) -PathType Leaf)) { throw "Missing file: $file" }
    }
    [IO.File]::WriteAllText((Join-Path $payload $marker), $identity)
    $backup = $null
    if (Test-Path -LiteralPath $destination) {
        $backup = Join-Path $dataDir ('qwen-motion-backup-' + [Guid]::NewGuid().ToString('N'))
        try { [IO.Directory]::Move($destination, $backup) }
        catch { throw 'Close ComiColorMate from its tray menu, then run this installer again.' }
    }
    try { [IO.Directory]::Move($payload, $destination) }
    catch {
        if ($backup) { [IO.Directory]::Move($backup, $destination) }
        throw
    }
    Write-Host "Installed motion pack in $destination"
    if ($backup) { Write-Host "Previous files are in $backup" }
    Install-ExpressionModel
    Write-Host 'Start ComiColorMate, select your GPU and turn on Qwen motion in the tray menu.'
} finally {
    try {
        if (([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($stage)) -eq $dataDir) -and
            (Test-Path -LiteralPath $stage -PathType Container)) {
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    } finally { $lock.Dispose() }
}
