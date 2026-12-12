# Dot-sourced by Record-ComiColorMateGif.ps1; requires Windows PowerShell 5.1+.
function Enable-CcmRecordingMode {
    param([int]$OverlayPid, [int]$NeeViewPid, [bool]$Excluded)
    if (-not $Excluded) { return }

    if (-not ('CcmGifRestart' -as [type])) {
        Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class CcmGifRestart {
    [DllImport("shell32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
    private static extern IntPtr CommandLineToArgvW(string command, out int argc);
    [DllImport("kernel32.dll")] private static extern IntPtr LocalFree(IntPtr ptr);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    private static extern IntPtr FindWindowW(string className, string title);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);

    public static uint TrayOwner() {
        IntPtr tray = FindWindowW("ComiColorMate.Tray", "ComiColorMate.Tray");
        uint pid = 0;
        if (tray != IntPtr.Zero) GetWindowThreadProcessId(tray, out pid);
        return pid;
    }
    public static string[] Args(string line) {
        int count;
        IntPtr args = CommandLineToArgvW(line, out count);
        if (args == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            string[] result = new string[count];
            for (int i = 0; i < count; ++i) {
                result[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(args, i * IntPtr.Size));
            }
            return result;
        } finally { LocalFree(args); }
    }
}
'@
    }
    $old = Get-Process -Id $OverlayPid -ErrorAction Stop
    # Open the handle now so HasExited continues to identify this instance after the prompt.
    $null = $old.Handle
    if ($old.ProcessName -ine 'ComiColorMate' -or [CcmGifRestart]::TrayOwner() -ne $OverlayPid) {
        throw 'トレイと表示レイヤーのアプリが一致しません。対象のComiColorMateだけを起動して、もう一度実行してください。'
    }
    $reader = Get-Process -Id $NeeViewPid -ErrorAction Stop
    $null = $reader.Handle
    if ($reader.ProcessName -ine 'NeeView') { throw '呼び出し元のNeeViewを特定できません。' }
    $info = Get-CimInstance Win32_Process -Filter "ProcessId=$OverlayPid" -ErrorAction Stop
    $exe = $old.Path
    if (!$exe -or !$info -or !$info.CommandLine -or $info.ExecutablePath -ine $exe -or $old.HasExited) {
        throw 'ComiColorMateの起動方法を確認できません。手動で終了し、同じexeに --verify-display を付けて起動してください。'
    }
    $newArgs = @('--verify-display')
    $only = $false
    $caller = $false
    foreach ($arg in ([CcmGifRestart]::Args($info.CommandLine) | Select-Object -Skip 1)) {
        if ($arg -ceq '--verify-display') {
            throw '録画用起動がすでに指定されています。ComiColorMateの動きが表示されてからもう一度試してください。'
        } elseif ($arg -ceq '--cpu') {
            $newArgs += $arg
        } elseif ($arg -imatch '^--only=NeeView\.exe$' -and !$only) {
            $newArgs += $arg
            $only = $true
        } elseif ($arg -ceq "--caller-pid=$NeeViewPid" -and !$caller) {
            $newArgs += $arg
            $caller = $true
        } else {
            throw '現在の起動オプションを安全に引き継げません。ComiColorMateを手動で録画用に起動してください。'
        }
    }
    if ($caller -and !$only) { throw '呼び出し元の起動オプションを確認できません。' }
    Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
    $prompt = "ComiColorMateを録画用に起動し直してGIFを作りますか？`r`n`r`n現在のページはNeeViewで開いたままです。この起動中はほかの画面録画にも着色と動きが映ります。普段の方法で起動し直すと元の設定に戻ります。"
    $answer = [Windows.Forms.MessageBox]::Show($prompt, 'ComiColorMate GIF録画', 'YesNo', 'Question')
    if ($answer -ne [Windows.Forms.DialogResult]::Yes) {
        throw [OperationCanceledException]::new('GIF録画をキャンセルしました。')
    }
    if ($old.HasExited -or $reader.HasExited -or [CcmGifRestart]::TrayOwner() -ne $OverlayPid) {
        throw '確認中に対象のアプリが変わりました。NeeViewからもう一度実行してください。'
    }
    $dir = [IO.Path]::GetDirectoryName($exe)
    $quit = Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList '--command=quit' -WindowStyle Hidden -PassThru -ErrorAction Stop
    if (!$quit.WaitForExit(10000) -or $quit.ExitCode -ne 0) { throw 'ComiColorMateへ終了要求を送れませんでした。' }
    if (!$old.WaitForExit(30000)) { throw 'ComiColorMateがまだ終了処理中です。終了後に録画用で起動してください。' }
    if ($reader.HasExited) { throw 'NeeViewが終了したため録画を中止しました。' }
    if ([CcmGifRestart]::TrayOwner() -ne 0) { throw '別のComiColorMateが先に起動しました。もう一度実行してください。' }
    $null = Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList $newArgs -WindowStyle Hidden -PassThru -ErrorAction Stop
}
