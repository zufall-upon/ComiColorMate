# Windows PowerShell 5.1 / PowerShell 7 on Windows
[CmdletBinding()]
param(
    [int]$NeeViewPid,
    [string]$FFmpegPath,
    [string]$OutputDirectory,
    [ValidateRange(2,15)][int]$Seconds = 6,
    [switch]$Quiet
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
. (Join-Path $PSScriptRoot 'Start-ComiColorMateRecording.ps1')
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CcmGifWindow {
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
  [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
  [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls, string title);
  public static IntPtr Overlay() { return FindWindow("ComiColorMate.Color", null); }
  [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr hwnd);
  [DllImport("user32")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
  [DllImport("user32")] public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
  [DllImport("user32")] public static extern bool ClientToScreen(IntPtr hwnd, ref Point pt);
  [DllImport("user32")] public static extern bool GetWindowDisplayAffinity(IntPtr hwnd, out uint value);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
  public static int Pid(IntPtr hwnd) { int pid; GetWindowThreadProcessId(hwnd,out pid); return pid; }
}
'@
[void][CcmGifWindow]::SetThreadDpiAwarenessContext([IntPtr](-4))

function Resolve-FFmpeg {
    $settings = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'ComiColorMate-GIF'
    $remember = Join-Path $settings 'ffmpeg-path.txt'
    if ($FFmpegPath) {
        if (!(Test-Path -LiteralPath $FFmpegPath -PathType Leaf)) { throw "FFmpeg が見つかりません。指定先を確認してください。`n$FFmpegPath" }
        return (Resolve-Path -LiteralPath $FFmpegPath).Path
    }
    $beside = Join-Path $PSScriptRoot 'ffmpeg.exe'
    if (Test-Path -LiteralPath $beside -PathType Leaf) { return $beside }
    if (Test-Path -LiteralPath $remember) {
        $saved = [IO.File]::ReadAllText($remember).Trim()
        if ($saved -and (Test-Path -LiteralPath $saved -PathType Leaf)) { return $saved }
    }
    $found = Get-Command ffmpeg.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) { return $found.Source }
    if ($Quiet) { throw 'FFmpeg を指定してください。' }
    $picker = New-Object Windows.Forms.OpenFileDialog
    try {
        $picker.Title = 'GIF録画に使う ffmpeg.exe を選んでください（初回のみ）'
        $picker.Filter = 'FFmpeg (ffmpeg.exe)|ffmpeg.exe'
        if ($picker.ShowDialog() -ne 'OK') { return }
        $chosen = $picker.FileName
        [void][IO.Directory]::CreateDirectory($settings)
        [IO.File]::WriteAllText($remember,$chosen)
        return $chosen
    } finally { $picker.Dispose() }
}

function Read-RecordingArea([IntPtr]$reader,[IntPtr]$overlay) {
    if ($reader -eq [IntPtr]::Zero -or $reader -ne [CcmGifWindow]::GetForegroundWindow() -or
        ![CcmGifWindow]::IsWindowVisible($overlay)) { return }
    $rect = New-Object CcmGifWindow+Rect
    $client = New-Object CcmGifWindow+Rect
    $origin = New-Object CcmGifWindow+Point
    if (![CcmGifWindow]::GetWindowRect($overlay,[ref]$rect) -or
        ![CcmGifWindow]::GetClientRect($reader,[ref]$client) -or
        ![CcmGifWindow]::ClientToScreen($reader,[ref]$origin)) { return }
    $art = [Drawing.Rectangle]::FromLTRB($rect.Left,$rect.Top,$rect.Right,$rect.Bottom)
    $view = [Drawing.Rectangle]::new($origin.X,$origin.Y,$client.Right,$client.Bottom)
    $area = [Drawing.Rectangle]::Intersect($art,$view)
    $area = [Drawing.Rectangle]::Intersect($area,[Windows.Forms.SystemInformation]::VirtualScreen)
    if ($area.Width -ge 32 -and $area.Height -ge 32) { return $area }
}

$mutex = New-Object Threading.Mutex($false,'Local\ComiColorMate-GifRecording')
$locked = $false
$encoder = $null
$tempGif = $null
try {
    try { $locked = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) { return }
    $ffmpeg = Resolve-FFmpeg
    if (!$ffmpeg) { return }
    $overlay = [CcmGifWindow]::Overlay()
    if ($overlay -eq [IntPtr]::Zero) { throw 'ComiColorMateを起動し、NeeViewでアニメが見えてからもう一度押してください。' }
    $appPid = [CcmGifWindow]::Pid($overlay)
    if ((Get-Process -Id $appPid).ProcessName -ne 'ComiColorMate') { throw '録画するComiColorMateを特定できません。' }
    $reader = [IntPtr]::Zero
    $deadline = [DateTime]::UtcNow.AddSeconds(6)
    do {
        $hwnd = [CcmGifWindow]::GetForegroundWindow()
        $viewPid = [CcmGifWindow]::Pid($hwnd)
        $viewProcess = if ($viewPid) { Get-Process -Id $viewPid -ErrorAction SilentlyContinue }
        if ($viewProcess -and $viewProcess.ProcessName -eq 'NeeView' -and (!$NeeViewPid -or $viewPid -eq $NeeViewPid)) { $reader = $hwnd; break }
        Start-Sleep -Milliseconds 120
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($reader -eq [IntPtr]::Zero) { throw '読みたいページをNeeViewの手前に表示してから実行してください。' }
    [uint32]$affinity = 0
    if (![CcmGifWindow]::GetWindowDisplayAffinity($overlay,[ref]$affinity)) {
        throw '録画用のレイヤーを確認できません。ComiColorMateを終了し、--verify-display を付けて起動してください。'
    }
    if ($affinity -ne 0) {
        if ($Quiet) { throw '録画用の起動が必要です (--verify-display)。' }
        Enable-CcmRecordingMode -OverlayPid $appPid -NeeViewPid $viewPid -Excluded $true
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $overlay = [CcmGifWindow]::Overlay()
        $area = Read-RecordingArea $reader $overlay
        if ($area -and [CcmGifWindow]::GetWindowDisplayAffinity($overlay,[ref]$affinity) -and $affinity -eq 0) { break }
        $area = $null
        Start-Sleep -Milliseconds 150
    } while ([DateTime]::UtcNow -lt $deadline)
    if (!$area) { throw 'NeeViewを手前にしてアニメをオンにし、絵が動き始めたらもう一度実行してください。' }
    if (!$OutputDirectory) { $OutputDirectory = Join-Path ([Environment]::GetFolderPath('MyVideos')) 'ComiColorMate' }
    $dir = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
    $id = [Guid]::NewGuid().ToString('N').Substring(0,8)
    $tempGif = Join-Path $dir ('.recording-' + $id + '.gif')
    $out = Join-Path $dir ("ComiColorMate-{0:yyyyMMdd-HHmmss}-{1}.gif" -f (Get-Date),$id)
    $filter = "scale=w='min(800,iw)':h='min(800,ih)':force_original_aspect_ratio=decrease:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse=dither=bayer"
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $ffmpeg
    $psi.Arguments = '-nostdin -hide_banner -loglevel error -f gdigrab -draw_mouse 0 -framerate 12 -offset_x {0} -offset_y {1} -video_size {2}x{3} -t {4} -i desktop -filter_complex "{5}" -loop 0 -n "{6}"' -f $area.Left,$area.Top,$area.Width,$area.Height,$Seconds,$filter,$tempGif
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardError = $true
    $encoder = [Diagnostics.Process]::Start($psi)
    $errors = $encoder.StandardError.ReadToEndAsync()
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds + 30)
    while (!$encoder.WaitForExit(110)) {
        $now = Read-RecordingArea $reader $overlay
        if (!$now -or !$now.Equals($area)) { throw '録画中に表示ウィンドウか録画範囲が変わったため、中断しました。' }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'FFmpegの録画がタイムアウトしました。' }
    }
    if ($encoder.ExitCode -ne 0) { throw ("FFmpegで録画できませんでした。`n" + $errors.Result) }
    # GIF containers can have many frames with exactly the same decoded pixels.
    $hashes = @(& $ffmpeg -nostdin -loglevel error -ignore_loop 1 -i $tempGif -vf 'scale=320:-1' -pix_fmt rgb24 -f framemd5 -)
    if ($LASTEXITCODE -ne 0) { throw '保存したGIFを読み直せませんでした。' }
    $distinct = @($hashes | Where-Object { $_ -match '^\s*0\s*,' } | ForEach-Object { ($_ -split ',')[-1].Trim() } | Sort-Object -Unique)
    if ($distinct.Count -lt 2) { throw '録画中に絵の変化がありませんでした。「動きをリピート」をオンにして、動きが見えるページで試してください。' }
    [IO.File]::Move($tempGif,$out)
    if ($Quiet) { Write-Output $out }
    else { Start-Process explorer.exe -ArgumentList ('/select,"' + $out + '"') }
} catch [OperationCanceledException] {
    if ($Quiet) { throw }
} catch {
    if ($Quiet) { throw }
    [void][Windows.Forms.MessageBox]::Show($_.Exception.Message,'ComiColorMate GIF録画')
} finally {
    if ($encoder) {
        if (!$encoder.HasExited) { $encoder.Kill(); $encoder.WaitForExit() }
        $encoder.Dispose()
    }
    if ($tempGif -and [IO.File]::Exists($tempGif)) { [IO.File]::Delete($tempGif) }
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
