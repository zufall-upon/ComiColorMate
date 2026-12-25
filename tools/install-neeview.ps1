[CmdletBinding()]
param([string]$AppDirectory, [string]$ScriptDirectory, [string]$Language)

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
# The app passes its own language; started by hand, it is Windows'.
if ($Language -notin 'ja','en','zh') { $Language = [Globalization.CultureInfo]::CurrentUICulture.TwoLetterISOLanguageName }
function T([string]$Japanese, [string]$English, [string]$Chinese) {
    switch ($Language) { 'ja' { $Japanese } 'zh' { $Chinese } default { $English } }
}
$title = T 'NeeView に ComiColorMate を登録' 'Add ComiColorMate to NeeView' '将 ComiColorMate 注册到 NeeView'
# What is left to do in NeeView once the scripts are there.
function New-Guide([bool]$Done, [string]$Folder, [bool]$GifReady) {
    $guide = New-Object Windows.Forms.Form
    $guide.Text = $title
    $guide.StartPosition = 'CenterScreen'
    $guide.AutoScaleMode = 'Font'
    $guide.Font = New-Object Drawing.Font('Segoe UI', 10)
    $guide.FormBorderStyle = 'FixedDialog'
    $guide.MaximizeBox = $false
    $guide.MinimizeBox = $false
    $guide.AutoSize = $true
    $guide.AutoSizeMode = 'GrowAndShrink'
    $list = New-Object Windows.Forms.FlowLayoutPanel
    $list.FlowDirection = 'TopDown'
    $list.WrapContents = $false
    $list.AutoSize = $true
    $list.Padding = New-Object Windows.Forms.Padding(12, 10, 12, 10)
    $guide.Controls.Add($list)
    function Add-Line([string]$text, [string]$kind) {
        $label = New-Object Windows.Forms.Label
        $label.AutoSize = $true
        $label.UseMnemonic = $false
        $label.MaximumSize = New-Object Drawing.Size(590, 0)
        $label.Margin = New-Object Windows.Forms.Padding(3, 2, 3, 3)
        if ($kind -eq 'title') { $label.Font = New-Object Drawing.Font('Segoe UI', 13, [Drawing.FontStyle]::Bold) }
        if ($kind -eq 'head') {
            $label.Font = New-Object Drawing.Font('Segoe UI', 10, [Drawing.FontStyle]::Bold)
            $label.Margin = New-Object Windows.Forms.Padding(3, 13, 3, 3)
        }
        if ($kind -eq 'note') { $label.ForeColor = [Drawing.SystemColors]::GrayText }
        $label.Text = $text
        $list.Controls.Add($label)
    }
    if ($Done) {
        Add-Line (T '登録できました' 'Registered' '注册完成') 'title'
        Add-Line (T 'あとは NeeView で次の設定をします。' 'Now set up the following in NeeView.' '接下来请在 NeeView 中进行以下设置。')
    } else {
        Add-Line (T '登録したあとの手順' 'After registering' '注册后的步骤') 'title'
    }
    Add-Line (T '必ずやること' 'Needed' '必须完成') 'head'
    Add-Line (T '1.「オプション → 設定」で「スクリプト」のページを開き、「スクリプトを使用する」をオンにします。' '1. Open Option → Settings, go to the Script page and turn on "Use scripts".' '1. 打开“选项 → 设置”中的“脚本”页面，开启“使用脚本”。')
    Add-Line (T '2. 本を開き直します（ページをめくるだけでもかまいません）。' '2. Open the book again (turning a page also works).' '2. 重新打开书（翻一页也可以）。')
    Add-Line (T 'おすすめ：キーひとつで使う「裏方モード」' 'Recommended: one key, working in the background' '推荐：一键启动的“幕后模式”') 'head'
    Add-Line (T '同じ設定の「コマンド設定」で「ComiColorMate 一時停止／再開」を探し、好きなキーを割り当てます。' 'In the same settings, open "Edit commands", find "ComiColorMate 一時停止／再開" (pause / resume) and give it a key you like.' '在同一设置的“命令设置”中找到“ComiColorMate 一時停止／再開”（暂停／继续），分配您喜欢的按键。')
    Add-Line (T 'そのキーで ComiColorMate が起動し、NeeView の漫画だけに色と動きをつけます。もう一度押すと一時停止し、NeeView を閉じると自動で終了します。' 'The key starts ComiColorMate, which then works on the manga in NeeView only. Press it again to pause. It exits by itself when you close NeeView.' '按下该键即可启动 ComiColorMate，只为 NeeView 中的漫画添加颜色和动画。再按一次会暂停，关闭 NeeView 后会自动退出。')
    Add-Line (T '裏方モードは、ComiColorMate が動いていないときにキーを押すと始まります。いま動いている ComiColorMate は、先に終了してください（タスクトレイのアイコンを右クリック →「終了」）。' 'This starts only when ComiColorMate is not running yet. If it is running now, exit it first: right-click its icon in the system tray → Exit.' '幕后模式只有在 ComiColorMate 未运行时按下按键才会启动。如果现在正在运行，请先退出（右键单击系统托盘中的图标 →“退出”）。')
    Add-Line (T 'キーを使わないときや、ブラウザの漫画でも使うときは、ComiColorMate.exe を直接起動してください。' 'Without a key, or to use it in a browser too, start ComiColorMate.exe yourself.' '如果不使用按键，或也想在浏览器中使用，请直接启动 ComiColorMate.exe。') 'note'
    Add-Line (T '使いたい人だけ：動画に保存' 'If you like: save as a video' '可选：保存为动画') 'head'
    if ($GifReady) {
        Add-Line (T '「コマンド設定」で「動きを」を検索し、GIF・WebP・MP4 のうち使うものにキーを割り当てます。' 'Search for 動きを in "Edit commands" and give a key to GIF, WebP or MP4.' '在“命令设置”中搜索「動きを」，为要使用的 GIF、WebP 或 MP4 分配按键。')
    } else {
        Add-Line (T '変更された録画スクリプトがあるため、そのファイルは更新していません。詳しくは README.txt をご覧ください。' 'An edited recording script was left untouched. See README.txt.' '检测到已修改的录制脚本，因此未更新该文件。详情请参阅 README.txt。')
    }
    Add-Line (T '「コマンド設定」に出てこないときは、NeeView を起動し直してください。' 'If a command is not listed, restart NeeView.' '如果命令没有出现在列表中，请重新启动 NeeView。') 'note'
    if ($Folder) { Add-Line ((T '登録した場所：' 'Registered in: ' '注册位置：') + $Folder) 'note' }
    $ok = New-Object Windows.Forms.Button
    $ok.Text = T '閉じる' 'Close' '关闭'
    $ok.Size = New-Object Drawing.Size(110, 34)
    $ok.Anchor = 'Right'
    $ok.Margin = New-Object Windows.Forms.Padding(3, 12, 3, 3)
    $ok.DialogResult = 'OK'
    $list.Controls.Add($ok)
    $guide.AcceptButton = $ok
    $guide.CancelButton = $ok
    $guide
}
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
    $browseText = T '参照…' 'Browse…' '浏览…'
    $chooseExe = New-Field (New-Object Windows.Forms.Button) 520 37 84 31 $browseText
    $chooseExe.Add_Click({
        $picker = New-Object Windows.Forms.OpenFileDialog
        try {
            $picker.Title = T '普段使う ComiColorMate.exe を選択' 'Choose your ComiColorMate.exe' '选择平时使用的 ComiColorMate.exe'
            $picker.Filter = 'ComiColorMate.exe|ComiColorMate.exe'
            if ($picker.ShowDialog($form) -eq 'OK') { $exe.Text = $picker.FileName }
        } finally { $picker.Dispose() }
    })
    $null = New-Field (New-Object Windows.Forms.Label) 16 81 575 24 (T 'NeeView のスクリプトフォルダー' 'NeeView script folder' 'NeeView 的脚本文件夹')
    $folder = New-Field (New-Object Windows.Forms.ComboBox) 16 107 494 28 ''
    foreach ($loc in $locations) { [void]$folder.Items.Add($loc.Folder) }
    if ($ScriptDirectory) { $folder.Text = $ScriptDirectory }
    elseif ($folder.Items.Count -eq 1) { $folder.SelectedIndex = 0 }
    $chooseFolder = New-Field (New-Object Windows.Forms.Button) 520 104 84 31 $browseText
    $chooseFolder.Add_Click({
        $picker = New-Object Windows.Forms.FolderBrowserDialog
        try {
            $picker.Description = T 'NeeView の「オプション → スクリプト フォルダーを開く」で表示される場所を選んでください。' 'Choose the folder NeeView opens with Option → Open scripts folder.' '请选择 NeeView 中“选项 → 打开脚本文件夹”所显示的位置。'
            if ([IO.Directory]::Exists($folder.Text)) { $picker.SelectedPath = $folder.Text }
            if ($picker.ShowDialog($form) -eq 'OK') { $folder.Text = $picker.SelectedPath }
        } finally { $picker.Dispose() }
    })
    $hint = T 'フォルダーは NeeView の「オプション → スクリプト フォルダーを開く」で確認できます。' 'In NeeView, Option → Open scripts folder shows the folder.' '可通过 NeeView 的“选项 → 打开脚本文件夹”查看该文件夹。'
    $null = New-Field (New-Object Windows.Forms.Label) 16 146 585 52 $hint
    $install = New-Field (New-Object Windows.Forms.Button) 398 207 110 34 (T '登録する' 'Register' '注册')
    $steps = New-Field (New-Object Windows.Forms.Button) 16 207 190 34 (T '登録後の手順を見る' 'What to do afterwards' '查看注册后的步骤')
    $steps.Add_Click({
        $guide = New-Guide $false '' $true
        try { [void]$guide.ShowDialog($form) } finally { $guide.Dispose() }
    })
    $cancel = New-Field (New-Object Windows.Forms.Button) 518 207 86 34 (T '閉じる' 'Close' '关闭')
    $form.AcceptButton = $install
    $form.CancelButton = $cancel
    $cancel.Add_Click({ $form.Close() })
    $install.Add_Click({
        try {
            $file = $exe.Text.Trim().Trim('"')
            if (![IO.File]::Exists($file) -or [IO.Path]::GetFileName($file) -ne 'ComiColorMate.exe') {
                throw (T '「参照」から普段使う ComiColorMate.exe を選んでください。' 'Browse to your ComiColorMate.exe.' '请通过“浏览”选择平时使用的 ComiColorMate.exe。')
            }
            $dest = $folder.Text.Trim().Trim('"')
            if (!$dest -or ![IO.Path]::IsPathRooted($dest)) {
                throw (T 'NeeView のスクリプトフォルダーを選んでください。' 'Select the NeeView script folder.' '请选择 NeeView 的脚本文件夹。')
            }
            $result = Install-ComiNeeViewScripts -ScriptDirectory $dest -AppDirectory ([IO.Path]::GetDirectoryName($file)) -TemplateDirectory $templates
            $guide = New-Guide $true $result.ScriptDirectory ([bool]$result.GifReady)
            $form.Hide()
            try { [void]$guide.ShowDialog() } finally { $guide.Dispose() }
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
