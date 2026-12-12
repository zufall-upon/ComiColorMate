[CmdletBinding()]
param([string]$AppDirectory, [string]$ScriptDirectory)

$ErrorActionPreference = 'Stop'
$package = Split-Path -Parent $PSScriptRoot
$templates = Join-Path $package 'neeview-scripts'
. (Join-Path $PSScriptRoot 'neeview-scripts-install.ps1')

# Supplying both folders is the unattended form of the same registration.
if ($ScriptDirectory -and $AppDirectory) {
    Install-ComiNeeViewScripts -ScriptDirectory $ScriptDirectory -AppDirectory $AppDirectory -TemplateDirectory $templates
    return
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[Windows.Forms.Application]::EnableVisualStyles()
$ja = [Globalization.CultureInfo]::CurrentUICulture.TwoLetterISOLanguageName -eq 'ja'
function T([string]$Japanese, [string]$English) { if ($ja) { $Japanese } else { $English } }
$title = T 'NeeView に ComiColorMate を登録' 'Add ComiColorMate to NeeView'
try {
    . (Join-Path $PSScriptRoot 'neeview-profile.ps1')
    $locations = @(Get-NeeViewScriptLocations)
    $form = New-Object Windows.Forms.Form
    $form.Text = $title
    $form.StartPosition = 'CenterScreen'
    $form.AutoScaleMode = 'Font'
    $form.Font = New-Object Drawing.Font('Segoe UI', 10)
    $form.FormBorderStyle = 'FixedDialog'
    $form.MaximizeBox = $false
    $form.MinimizeBox = $false
    $form.ClientSize = New-Object Drawing.Size(620, 258)

    function New-Field($control, $x, $y, $w, $h, $label) {
        $control.SetBounds($x,$y,$w,$h)
        if ($label) { $control.Text = $label }
        $form.Controls.Add($control)
        $control
    }
    $null = New-Field (New-Object Windows.Forms.Label) 16 15 575 24 'ComiColorMate.exe'
    $exe = New-Field (New-Object Windows.Forms.TextBox) 16 40 494 28 ''
    if (!$AppDirectory) { $AppDirectory = $package }
    $beside = Join-Path $AppDirectory 'ComiColorMate.exe'
    if (Test-Path -LiteralPath $beside -PathType Leaf) { $exe.Text = [IO.Path]::GetFullPath($beside) }
    $browseText = T '参照…' 'Browse…'
    $chooseExe = New-Field (New-Object Windows.Forms.Button) 520 37 84 31 $browseText
    $chooseExe.Add_Click({
        $picker = New-Object Windows.Forms.OpenFileDialog
        try {
            $picker.Title = T '普段使う ComiColorMate.exe を選択' 'Choose your ComiColorMate.exe'
            $picker.Filter = 'ComiColorMate.exe|ComiColorMate.exe'
            if ($picker.ShowDialog($form) -eq 'OK') { $exe.Text = $picker.FileName }
        } finally { $picker.Dispose() }
    })
    $null = New-Field (New-Object Windows.Forms.Label) 16 81 575 24 (T 'NeeView のスクリプトフォルダー' 'NeeView script folder')
    $folder = New-Field (New-Object Windows.Forms.ComboBox) 16 107 494 28 ''
    foreach ($loc in $locations) { [void]$folder.Items.Add($loc.Folder) }
    if ($ScriptDirectory) { $folder.Text = $ScriptDirectory }
    elseif ($folder.Items.Count -eq 1) { $folder.SelectedIndex = 0 }
    $chooseFolder = New-Field (New-Object Windows.Forms.Button) 520 104 84 31 $browseText
    $chooseFolder.Add_Click({
        $picker = New-Object Windows.Forms.FolderBrowserDialog
        try {
            $picker.Description = T 'NeeView の「オプション → スクリプト フォルダーを開く」で表示される場所を選んでください。' 'Choose the folder shown in NeeView under Options → Open script folder.'
            if ([IO.Directory]::Exists($folder.Text)) { $picker.SelectedPath = $folder.Text }
            if ($picker.ShowDialog($form) -eq 'OK') { $folder.Text = $picker.SelectedPath }
        } finally { $picker.Dispose() }
    })
    $hint = T 'フォルダーは NeeView の「オプション → スクリプト フォルダーを開く」で確認できます。' 'In NeeView, use Options → Open script folder to find the destination.'
    $null = New-Field (New-Object Windows.Forms.Label) 16 146 585 52 $hint
    $install = New-Field (New-Object Windows.Forms.Button) 398 207 110 34 (T '登録する' 'Install')
    $cancel = New-Field (New-Object Windows.Forms.Button) 518 207 86 34 (T '閉じる' 'Close')
    $form.AcceptButton = $install
    $form.CancelButton = $cancel
    $cancel.Add_Click({ $form.Close() })
    $install.Add_Click({
        try {
            $file = $exe.Text.Trim().Trim('"')
            if (![IO.File]::Exists($file) -or [IO.Path]::GetFileName($file) -ne 'ComiColorMate.exe') {
                throw (T '「参照」から普段使う ComiColorMate.exe を選んでください。' 'Browse to your ComiColorMate.exe.')
            }
            $dest = $folder.Text.Trim().Trim('"')
            if (!$dest -or ![IO.Path]::IsPathRooted($dest)) {
                throw (T 'NeeView のスクリプトフォルダーを選んでください。' 'Select the NeeView script folder.')
            }
            $result = Install-ComiNeeViewScripts -ScriptDirectory $dest -AppDirectory ([IO.Path]::GetDirectoryName($file)) -TemplateDirectory $templates
            $message = T 'NeeView の「設定 → スクリプト」を有効にして、本を開くかページをめくってください。' 'Enable scripts in NeeView settings, then open a book or turn a page.'
            $message += [Environment]::NewLine + (T 'NeeView 46.3 では「ファイル → 外部アプリで開く」から操作できます。40.8 では「コマンド設定」でキーを割り当ててください。' 'In NeeView 46.3 use File → Open in external app. In 40.8 assign a shortcut in Command Settings.')
            $message += [Environment]::NewLine
            if ($result.GifReady) {
                $message += T 'GIF録画は「コマンド設定」で「GIF」を検索し、キーを割り当てます。録画には別途 ffmpeg.exe が必要です。' 'To record GIFs, search for GIF in Command Settings and assign a key. Recording requires a separate ffmpeg.exe.'
            } else {
                $message += T '既存のGIF録画スクリプトに変更があるため、録画用の3ファイルは更新していません。手動で更新する場合は README.txt をご覧ください。' 'Existing GIF scripts differ. All three recorder files were left untouched. See README.txt for manual setup.'
            }
            [void][Windows.Forms.MessageBox]::Show($form, ($result.ScriptDirectory + [Environment]::NewLine + [Environment]::NewLine + $message), $title, 'OK', 'Information')
            $form.Close()
        } catch {
            [void][Windows.Forms.MessageBox]::Show($form, $_.Exception.Message, $title, 'OK', 'Warning')
        }
    })
    try { [void]$form.ShowDialog() } finally { $form.Dispose() }
} catch {
    [void][Windows.Forms.MessageBox]::Show($_.Exception.Message, $title, 'OK', 'Error')
    exit 1
}
