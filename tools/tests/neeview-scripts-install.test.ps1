# Windows PowerShell 5.1: registers the NeeView scripts into temporary folders.
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot)
. (Join-Path $root 'tools/neeview-scripts-install.ps1')
$utf8 = New-Object Text.UTF8Encoding($false, $true)
$work = Join-Path ([IO.Path]::GetTempPath()) ('ccm-nv-test-' + [guid]::NewGuid().ToString('N'))
$app = Join-Path $work 'app'
$null = [IO.Directory]::CreateDirectory($app)
[IO.File]::WriteAllText((Join-Path $app 'ComiColorMate.exe'), 'test')
$exeLine = 'var exe = "' + (Get-Item (Join-Path $app 'ComiColorMate.exe')).FullName.Replace('\','/') + '";'
$templates = Join-Path $root 'neeview-scripts'
$gif = 'ComiColorMate-RecordGif.nvjs'
$old = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'old-RecordGif.nvjs'), $utf8)

function Check([bool]$ok, [string]$what) { if (!$ok) { throw "FAILED: $what" }; "ok  $what" }
# The app opens the dialog with Windows PowerShell, which reads a file without a BOM in
# the system's code page: Japanese text then breaks the script before its first line runs.
foreach ($name in 'install-neeview.ps1','neeview-profile.ps1','neeview-scripts-install.ps1') {
    $path = Join-Path $root "tools/$name"
    $bytes = [IO.File]::ReadAllBytes($path)
    $marked = $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF
    Check ($marked -or !($bytes -gt 127)) "${name}: a BOM, or ASCII only"
    $tokens = $null; $problems = $null
    [void][Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$problems)
    Check ($problems.Count -eq 0) "${name}: parses"
}
function Register([string]$name, $existing) {
    $dir = Join-Path $work $name
    $null = [IO.Directory]::CreateDirectory($dir)
    if ($null -ne $existing) { [IO.File]::WriteAllText((Join-Path $dir $gif), $existing, $utf8) }
    $script:result = Install-ComiNeeViewScripts -ScriptDirectory $dir -AppDirectory $app -TemplateDirectory $templates
    $script:text = [IO.File]::ReadAllText((Join-Path $dir $gif), $utf8)
    $script:dir = $dir
}
try {
    Register 'new' $null
    foreach ($pair in @(@('Gif','save-gif'), @('Webp','save-webp'), @('Mp4','save-mp4'))) {
        $s = [IO.File]::ReadAllText((Join-Path $dir "ComiColorMate-Record$($pair[0]).nvjs"), $utf8)
        Check ($s.Contains($exeLine) -and $s.Contains('system(exe, "--command=' + $pair[1] + '")')) "new: $($pair[1])"
    }
    Check ($result.GifReady -and !(Test-Path (Join-Path $dir '*.ps1'))) 'new: ready, no .ps1 files'
    $again = Install-ComiNeeViewScripts -ScriptDirectory $dir -AppDirectory $app -TemplateDirectory $templates
    Check ($again.Changed -eq 0 -and $again.GifReady) 'registering twice changes nothing'

    foreach ($nl in "`r`n","`n") {
        $keyed = "// @shortcut Ctrl+G`r`n" + $old.Replace('var ffmpegPath = "";', 'var ffmpegPath = "D:/FFmpeg/bin/ffmpeg.exe";')
        Register "old$($nl.Length)" $keyed.Replace("`r`n", $nl)
        Check ($result.GifReady -and $text.Contains($exeLine) -and $text.Contains('--command=save-gif')) 'old recorder: replaced'
        Check ($text.Contains('// @shortcut Ctrl+G') -and $text.Contains('// @name ComiColorMate')) 'old recorder: shortcut and name stay'
        Check ($text -notmatch 'ffmpeg|powershell') 'old recorder: nothing about FFmpeg is left'
        $again = Install-ComiNeeViewScripts -ScriptDirectory $dir -AppDirectory $app -TemplateDirectory $templates
        Check ($again.Changed -eq 0) 'old recorder: settled after one registration'
    }

    $edited = $old.Replace('conhost.exe', 'my-recorder.exe')
    Check ($edited -cne $old) 'the fixture can be edited'
    Register 'edited' $edited
    Check (!$result.GifReady -and $text -ceq $edited) 'edited recorder: untouched'
    Check (Test-Path (Join-Path $dir 'ComiColorMate-RecordMp4.nvjs')) 'edited recorder: the others are added'

    $refused = $false
    $custom = Join-Path $work 'custom'
    $null = [IO.Directory]::CreateDirectory($custom)
    [IO.File]::WriteAllText((Join-Path $custom 'ComiColorMate-On.nvjs'), 'log("mine")', $utf8)
    try { $null = Install-ComiNeeViewScripts -ScriptDirectory $custom -AppDirectory $app -TemplateDirectory $templates } catch { $refused = $true }
    Check ($refused -and @(Get-ChildItem $custom).Count -eq 1) 'a custom command of the same name still stops it'
    'PASS'
} finally { Remove-Item -LiteralPath $work -Recurse -Force }
