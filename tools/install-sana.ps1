# Optional Sana weights for the portable ComiColorMate executable.
[CmdletBinding()]
param(
    [string]$Destination,
    [string]$SourceDirectory
)
function Get-ModelHash([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
        finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

$ErrorActionPreference='Stop'
if (-not $Destination) { $Destination = Join-Path $PSScriptRoot '..\ComiColorMate-data\models\sana-4ce79a1-dml' }
$revision='4ce79a17ba0d7d18936c6f444ad072ddb79a51d7'
$base="https://huggingface.co/masterofaudio2077/sana-manga-coloring-onnx-int8/resolve/$revision"
$hashes=[ordered]@{
    'encode.onnx'='36406fa7e566523132c909d2c2227b9889d5773ae14db551f1276c490e33a8ad'
    'decode.onnx'='2e5efe4f86ffea2bce1cd36e7141644a713f735ac0f6ff0f37797801be992a53'
    'out.onnx'='cbed3ec81262bbff1aa8c7ea103087db4a4238194821c99a0f3501cf5ba93317'
    'head.onnx'='341859d3ae92965ea753410e789227b77c12b1a078b134e96a91179b0f04c5d5'
    'encode.onnx.data'='c07cdc3be569c456351fbcc8daef4621bfd8a71fac8f4a27eca6693022841422'
    'decode.onnx.data'='2774d47d643e4c0c4ca7088c723e264c1e5332cf87134e65ca3284a08847fc58'
    'blocks.onnx'='a8d97706ad9dfdb57e3f3b72f31cad64fa2fa303faaa5682a848105c6ae2477a'
}
$null=New-Item -ItemType Directory -Force -Path $Destination
$lock=[IO.File]::Open((Join-Path $Destination 'install.lock'),'OpenOrCreate','ReadWrite','None')
try {
$compat=Get-Content -LiteralPath (Join-Path $PSScriptRoot 'sana-directml.json') -Raw | ConvertFrom-Json
foreach ($file in $hashes.Keys) {
    $target=Join-Path $Destination $file
    $entry=$compat.PSObject.Properties[$file]
    $expected=if ($entry) { $entry.Value.sha256 } else { $hashes[$file] }
    if ((Test-Path -LiteralPath $target) -and (Get-ModelHash $target) -eq $expected) { continue }
    $temp=$target+'.'+[guid]::NewGuid().ToString('N')+'.part'
    try {
        if ($SourceDirectory) {
            Copy-Item -LiteralPath (Join-Path $SourceDirectory $file) -Destination $temp
        } else {
            Write-Output "Downloading $file"
            & curl.exe --fail --location --silent --show-error --retry 3 --output $temp "$base/$file"
            if ($LASTEXITCODE -ne 0) {throw "Download failed for $file"}
        }
        if ((Get-ModelHash $temp) -ne $hashes[$file]) { throw "Upstream digest mismatch for $file" }
        if ($entry) {
            # Each offset is the ONNX Reshape allowzero attribute in this exact
            # pinned graph. All page tensors have positive extents. Using the
            # equivalent default removes a DirectML reshape failure on Radeon.
            $stream=[IO.File]::Open($temp,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite)
            try {
                foreach ($offset in $entry.Value.offsets) {
                    $stream.Position=$offset
                    if ($stream.ReadByte() -ne 1) {throw "Unexpected reshape field in $file"}
                    $stream.Position=$offset
                    $stream.WriteByte(0)
                }
            } finally {$stream.Dispose()}
            if ((Get-ModelHash $temp) -ne $expected) {throw "DirectML graph digest mismatch for $file"}
        }
        Move-Item -LiteralPath $temp -Destination $target -Force
    } finally { if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp } }
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'sana-NOTICE.txt') -Destination $Destination -Force
Write-Output "Sana Manga Coloring is ready in $Destination"

} finally { $lock.Dispose() }
