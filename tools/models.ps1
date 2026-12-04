# Rebuild-time asset preparation only. The released portable EXE embeds these files.
[CmdletBinding()]
param([string]$Destination = (Join-Path $PSScriptRoot '..\portable-assets'))

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Destination = [IO.Path]::GetFullPath($Destination)
$models = Join-Path $Destination 'models'
$licenses = Join-Path $Destination 'licenses'
$work = Join-Path ([IO.Path]::GetTempPath()) ("ComiColorMate-deps-" + [Guid]::NewGuid())
foreach ($folder in @($models, $licenses, $work)) { [void][IO.Directory]::CreateDirectory($folder) }

function Get-VerifiedFile([string]$Url, [string]$Path, [string]$Sha) {
    if ((Test-Path -LiteralPath $Path -PathType Leaf) -and
        ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ieq $Sha)) { return }
    $tmp = "$Path.$PID.part"
    try {
        (New-Object Net.WebClient).DownloadFile($Url, $tmp)
        if ((Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash -ine $Sha) {
            throw "Unexpected SHA-256 for $Url"
        }
        Move-Item -Force -LiteralPath $tmp -Destination $Path
    } finally { if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp } }
}
function Copy-ZipEntry($Zip, [string]$Entry, [string]$Target) {
    $item = $Zip.GetEntry($Entry)
    if ($null -eq $item) { throw "Archive entry missing: $Entry" }
    [IO.Compression.ZipFileExtensions]::ExtractToFile($item, $Target, $true)
}
function Expand-Cab([string]$Cab, [string]$To) {
    [void][IO.Directory]::CreateDirectory($To)
    & "$env:SystemRoot\System32\expand.exe" $Cab '-F:*' $To | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "expand.exe failed for $Cab" }
}

try {
    $revision = 'd817d90ad93c7987ab1cf20f7007bf8fdbc48667'
    $release = "https://huggingface.co/PianoNic/ColorUNet-Manga-61M/resolve/$revision/onnx"
    $hashes = @{
        'colorizer-ref-fp16.onnx' = 'c8014245e7554be78849da3013dbf6c1d4603bce2acc4b873e061a46bb91f44e'
        'ref-encoder-fp16.onnx' = 'bde42069e084eb6991ddf9dc0e6782dffc9b2c2b8239bb718663a120b5049a18'
        'null-tokens.bin' = '37523a2703eb1fdf9e2a78c0df34314a39cfb3d0cb737aea8c9075fb6317c402'
    }
    foreach ($name in $hashes.Keys) {
        Get-VerifiedFile "$release/$name" (Join-Path $models $name) $hashes[$name]
    }

    $code = 'https://raw.githubusercontent.com/PianoNic/ColorUNet-Manga/4c7033d4a2ec706a0c30c8c3737fecc5e680e4f9'
    Get-VerifiedFile "$code/LICENSE" (Join-Path $licenses 'ColorUNet-LICENSE.txt') 'c921a713925c35005bd5cc390b83ed07d8d22ca2b932c0b3eae201feb0d364eb'
    Get-VerifiedFile "$code/models/NOTICE.md" (Join-Path $licenses 'ColorUNet-NOTICE.md') 'de1eb065a685a6bd05814fad6e60f0373f4b0f42de96bce2364f55df0e4d64c0'
    Get-VerifiedFile 'https://huggingface.co/PianoNic/ColorUNet-Manga-61M/raw/effe966e86dcdb563dbdb9bf071a8991d5ccd26e/README.md' (Join-Path $licenses 'ColorUNet-model-card.md') '1f8bdc4dbe3960e3428312c685872351fee64c625a9dad9aa4d855ae2e5c138e'
    Get-VerifiedFile 'https://www.apache.org/licenses/LICENSE-2.0.txt' (Join-Path $licenses 'Apache-2.0.txt') 'cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30'

    $nuget = 'https://api.nuget.org/v3-flatcontainer'
    $ortPath = Join-Path $work 'onnxruntime.nupkg'
    Get-VerifiedFile "$nuget/microsoft.ml.onnxruntime.directml/1.22.1/microsoft.ml.onnxruntime.directml.1.22.1.nupkg" $ortPath '210823f9932f81f222e2d05d04531d948a4d75dbf527dfb94195ad61371ab728'
    $ort = [IO.Compression.ZipFile]::OpenRead($ortPath)
    try {
        foreach ($name in @('onnxruntime.dll','onnxruntime_providers_shared.dll')) {
            Copy-ZipEntry $ort "runtimes/win-x64/native/$name" (Join-Path $Destination $name)
        }
        Copy-ZipEntry $ort 'LICENSE' (Join-Path $licenses 'ONNXRuntime-LICENSE.txt')
        Copy-ZipEntry $ort 'ThirdPartyNotices.txt' (Join-Path $licenses 'ONNXRuntime-ThirdPartyNotices.txt')
    } finally { $ort.Dispose() }

    $dxPath = Join-Path $work 'directml.nupkg'
    Get-VerifiedFile "$nuget/microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg" $dxPath '4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9'
    $dx = [IO.Compression.ZipFile]::OpenRead($dxPath)
    try {
        Copy-ZipEntry $dx 'bin/x64-win/DirectML.dll' (Join-Path $Destination 'DirectML.dll')
        foreach ($n in @('LICENSE.txt','ThirdPartyNotices.txt')) {
            Copy-ZipEntry $dx $n (Join-Path $licenses "DirectML-$n")
        }
    } finally { $dx.Dispose() }

    # Extract app-local CRT binaries from the pinned signed redistributable. Its WiX
    # bootstrapper contains two ordinary CAB containers. No installer is executed.
    $vc = Join-Path $work 'VC_redist.x64.exe'
    $vcRoot = 'https://download.visualstudio.microsoft.com/download/pr/e9604e21-4b79-4096-a4b3-1b63d4b55b4d/CC0FF0EB1DC3F5188AE6300FAEF32BF5BEEBA4BDD6E8E445A9184072096B713B'
    Get-VerifiedFile "$vcRoot/VC_redist.x64.exe" $vc 'cc0ff0eb1dc3f5188ae6300faef32bf5beeba4bdd6e8e445a9184072096b713b'
    $bytes = [IO.File]::ReadAllBytes($vc)
    foreach ($offset in @(479744,686152)) {
        if ([Text.Encoding]::ASCII.GetString($bytes,$offset,4) -ne 'MSCF') { throw 'Unexpected redistributable layout' }
        $count = [BitConverter]::ToInt32($bytes, $offset + 8)
        $cab = Join-Path $work "$offset.cab"
        $stream = [IO.File]::Create($cab)
        try { $stream.Write($bytes,$offset,$count) } finally { $stream.Dispose() }
        Expand-Cab $cab (Join-Path $work "$offset")
    }
    $crt = Join-Path $work 'crt'
    Expand-Cab (Join-Path $work '686152\a12') $crt
    foreach ($n in @('msvcp140','msvcp140_1','msvcp140_atomic_wait','vcruntime140','vcruntime140_1')) {
        Copy-Item -Force -LiteralPath (Join-Path $crt "${n}.dll_amd64") -Destination (Join-Path $Destination "$n.dll")
    }
    Copy-Item -Force (Join-Path $work '479744\u4') (Join-Path $licenses 'VC-Runtime-en.rtf')
    Copy-Item -Force (Join-Path $work '479744\u16') (Join-Path $licenses 'VC-Runtime-ja.rtf')
    Write-Host "Portable assets staged in $Destination"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $work
}
