# Windows PowerShell 5.1. Dot-source this file from the setup UI.
function Install-ComiNeeViewScripts {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ScriptDirectory,
        [Parameter(Mandatory)][string]$AppDirectory,
        [string]$TemplateDirectory = (Join-Path $AppDirectory 'neeview-scripts')
    )
    $ErrorActionPreference = 'Stop'
    $app = (Get-Item -LiteralPath $AppDirectory).FullName
    $exe = Get-Item -LiteralPath (Join-Path $app 'ComiColorMate.exe')
    if ($exe.PSIsContainer) { throw "Expected an executable: $($exe.FullName)" }
    $source = (Get-Item -LiteralPath $TemplateDirectory).FullName
    $dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ScriptDirectory)
    if ([IO.Path]::GetFullPath($source).TrimEnd('\') -eq [IO.Path]::GetFullPath($dir).TrimEnd('\')) {
        throw 'Choose the script folder configured in NeeView, not the templates inside ComiColorMate.'
    }
    $literal = ConvertTo-Json -Compress -InputObject ($exe.FullName.Replace('\','/'))
    $literal = $literal.Replace([string][char]0x2028,'\u2028').Replace([string][char]0x2029,'\u2029')
    $utf8 = New-Object Text.UTF8Encoding($false, $true)
    $exeLine = [regex]'(?m)^[ \t]*var[ \t]+exe[ \t]*=[ \t]*(?:"(?:\\.|[^"\\\r\n])*"|''(?:\\.|[^''\\\r\n])*'')[ \t]*;?[ \t]*(?=\r?$)'
    $changes = New-Object 'Collections.Generic.List[object]'

    function Read-Script([string]$path) {
        if ([IO.Directory]::Exists($path)) { throw "A folder already has this file name: $path" }
        if (![IO.File]::Exists($path)) { return $null }
        $bytes = [IO.File]::ReadAllBytes($path)
        # Keep an existing UTF-8 BOM in Text, so adding a hook preserves the original bytes.
        try { return $utf8.GetString($bytes) }
        catch { throw "This script is not valid UTF-8. Existing file preserved: $path" }
    }
    function Code-WithoutPath([string]$s) {
        $s = $s.TrimStart([char]0xfeff).Replace("`r`n","`n")
        if ($exeLine.Matches($s).Count -ne 1) { return '' }
        $s = [regex]::Replace($s, ($exeLine.ToString() + '\n?'), '')
        # Header comments are editable NeeView metadata (shortcuts, gestures, names).
        return ([regex]::Replace($s, '\A(?:(?:[ \t]*//[^\n]*)?[ \t]*\n)*', '')).Trim()
    }
    function Set-Exe([string]$s) {
        if ($exeLine.Matches($s).Count -ne 1) { throw 'Expected one editable executable path in the bundled script.' }
        return $exeLine.Replace($s, [Text.RegularExpressions.MatchEvaluator]{param($m) 'var exe = ' + $literal + ';'})
    }
    function Script-Hash([string]$s) {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($utf8.GetBytes($s))).Replace('-','').ToLowerInvariant() }
        finally { $sha.Dispose() }
    }
    function Script-Header([string]$s) {
        return [regex]::Match($s, '\A\uFEFF?(?:(?:[ \t]*//[^\r\n]*)?[ \t]*\r?\n)*').Value
    }
    function Add-Change([string]$name, $old, [string]$new) {
        if ($null -eq $old -or $old -cne $new) {
            $changes.Add([pscustomobject]@{ Name=$name; Old=$old; New=$new; Replaced=$false })
        }
    }
    # Up to v0.6.0 the GIF command ran FFmpeg through two .ps1 files. An unedited
    # one (its FFmpeg path aside) is replaced; the file name keeps its shortcut.
    # The .ps1 files are left there: an edited command may still use them.
    function Test-OldRecorder([string]$s) {
        $s = $s.TrimStart([char]0xfeff).Replace("`r`n","`n")
        $s = [regex]::Replace($s, '(?m)^[ \t]*var[ \t]+ffmpegPath[ \t]*=[^\n]*\n?', '')
        $s = [regex]::Replace($s, '\A(?:(?:[ \t]*//[^\n]*)?[ \t]*\n)*', '').Trim()
        return (Script-Hash $s) -ceq 'c72cba23f876d8677eeb555ace95f7fb2cdcf5c5bd5949dde1a780b6af84cf0d'
    }
    $gifReady = $true
    foreach ($name in 'ComiColorMate-On.nvjs','ComiColorMate-Off.nvjs','ComiColorMate-Toggle.nvjs',
                        'ComiColorMate-Quit.nvjs','ComiColorMateMenu.nvjs',
                        'ComiColorMate-RecordGif.nvjs','ComiColorMate-RecordWebp.nvjs','ComiColorMate-RecordMp4.nvjs') {
        $template = Read-Script (Join-Path $source $name)
        if (!$template) { throw "Missing template: $name" }
        $header = Script-Header $template
        $code = Code-WithoutPath $template
        $old = Read-Script (Join-Path $dir $name)
        if ($null -ne $old) {
            $previous = Code-WithoutPath $old
            $header = Script-Header $old
            # Newer templates may update a previously installed command, but
            # never replace a command whose executable statements were edited.
            $known = $previous -ceq $code -or
                $header.TrimStart([char]0xfeff) -cmatch "(?m)^// ComiColorMate command $(Script-Hash $previous)\r?$"
            if (!$known -and $name -ceq 'ComiColorMate-RecordGif.nvjs' -and (Test-OldRecorder $old)) {
                $header = [regex]::Replace($header, '(?m)^//[^\r\n]*FFmpeg[^\r\n]*\r?\n', '', 'IgnoreCase')
                $known = $true
            }
            if (!$known -and $name -clike 'ComiColorMate-Record*') {
                $gifReady = $false # An edited recorder goes on working as it is.
                continue
            }
            if (!$known) {
                throw "A custom command already uses this name. Existing file preserved: $name"
            }
            if ($previous -ceq $code) { $template = $old }
        }
        $header = [regex]::Replace($header, '(?m)(?<=^|\uFEFF)// ComiColorMate command [0-9a-f]{64}\r?\n', '')
        $statements = $template.Substring((Script-Header $template).Length)
        Add-Change $name $old ($header + "// ComiColorMate command $(Script-Hash $code)`r`n" + (Set-Exe $statements))
    }

    $event = 'OnPageChanged.nvjs'
    $template = Read-Script (Join-Path $source $event)
    $body = Code-WithoutPath $template
    if (!$body.StartsWith('(function () {')) { throw "Missing or invalid template: $event" }
    $menuLine = '    try { include("ComiColorMateMenu.nvjs"); } catch (e) { log(String(e)); }'
    $current = Script-Hash $body
    function Test-PageScript([string]$s) {
        $candidate = Code-WithoutPath $s
        if (!$candidate.StartsWith('(function () {')) { return $false }
        $candidate = $candidate.Replace("(function () {`n$menuLine`n", "(function () {`n")
        $fingerprint = Script-Hash $candidate
        # The first public prefetch script used ViewPages.Index directly (v0.3.11).
        return $fingerprint -eq $current -or $fingerprint -eq '799489467ae258a8928602e35235fdaf56078c44b41faeaa8b0f9f7106c99879' -or
            $s.TrimStart([char]0xfeff) -cmatch "(?m)^// ComiColorMate page hook $fingerprint\r?$"
    }
    # Scope exe to the hook itself even when another event script includes it.
    $newPage = "// ComiColorMate page hook $current`r`n" +
        $body.Insert('(function () {'.Length, "`r`n    var exe = $literal;`r`n$menuLine") + "`r`n"
    function Updated-Page([string]$prior) {
        $header = Script-Header $prior
        $header = [regex]::Replace($header, '(?m)(?<=^|\uFEFF)// ComiColorMate page hook [0-9a-f]{64}\r?\n', '')
        return $header + $newPage
    }
    $oldEvent = Read-Script (Join-Path $dir $event)
    $mode = 'direct'
    if ($null -eq $oldEvent -or (Test-PageScript $oldEvent)) {
        Add-Change $event $oldEvent (Updated-Page $oldEvent)
    } else {
        $mode = 'include'
        $helper = 'ComiColorMatePages.nvjs'
        $existingIncludes = @()
        # Support the one-line relative include in the manual, including a renamed
        # local copy. Do not follow arbitrary directories or edit outside this folder.
        $includes = [regex]::Matches($oldEvent.TrimStart([char]0xfeff), '(?m)^[ \t]*;?[ \t]*include[ \t]*\([ \t]*(["''])([^"''\r\n]+)\1[ \t]*\)[ \t]*;?[ \t]*(?://[^\r\n]*)?\r?$')
        foreach ($match in $includes) {
            $name = $match.Groups[2].Value -replace '^\.[/\\]', ''
            if ([IO.Path]::GetFileName($name) -ne $name -or $name -notmatch '\.nvjs$') { continue }
            if ($name -eq $helper) { $existingIncludes += $helper; continue }
            $file = Join-Path $dir $name
            # Only inspect local .nvjs includes. Unrelated encodings remain untouched.
            if (Test-Path -LiteralPath $file -PathType Leaf) {
                try { $included = Read-Script $file } catch { continue }
                if (Test-PageScript $included) { $existingIncludes += $name }
                elseif ($included.Contains('--command=pages')) { throw "A custom page hook is already included. Existing file preserved: $name" }
            }
        }
        if ($existingIncludes.Count -gt 1 -or $oldEvent.Contains('--command=pages') -or
            ($existingIncludes.Count -eq 0 -and $oldEvent.IndexOf($helper, [StringComparison]::OrdinalIgnoreCase) -ge 0)) {
            throw "Existing event has a custom or ambiguous ComiColorMate page hook. Existing file preserved: $event"
        }
        if ($existingIncludes.Count -eq 1) { $helper = $existingIncludes[0] }
        $oldHelper = Read-Script (Join-Path $dir $helper)
        if ($null -ne $oldHelper -and !(Test-PageScript $oldHelper)) {
            throw "A custom script already uses this name. Existing file preserved: $helper"
        }
        Add-Change $helper $oldHelper (Updated-Page $oldHelper)
        if ($existingIncludes.Count -eq 0) {
            $nl = if ($oldEvent.Contains("`r`n")) { "`r`n" } else { "`n" }
            Add-Change $event $oldEvent ($oldEvent + $nl + ';include("ComiColorMatePages.nvjs");' + $nl)
        }
    }

    # The book hook (the book's path for the cover colors). It takes no application
    # path. Our own copy (as bundled, an older bundled one, or the manual copy of
    # the docs) is updated in place; a custom OnBookLoaded.nvjs keeps its code and
    # includes ComiColorMateBook.nvjs, as the manual setup did.
    $bookEvent = 'OnBookLoaded.nvjs'
    $bookHelper = 'ComiColorMateBook.nvjs'
    function Book-Code([string]$s) {
        $s = $s.TrimStart([char]0xfeff).Replace("`r`n","`n")
        return ([regex]::Replace($s, '\A(?:(?:[ \t]*//[^\n]*)?[ \t]*\n)*', '')).Trim()
    }
    $bookTemplate = Read-Script (Join-Path $source $bookEvent)
    if (!$bookTemplate) { throw "Missing template: $bookEvent" }
    $bookCode = Book-Code $bookTemplate
    $bookHash = Script-Hash $bookCode
    function Test-BookScript([string]$s) {
        $code = Book-Code $s
        return $code -ceq $bookCode -or $code.Contains('ComiColorMate-NeeView-') -or
            $s.TrimStart([char]0xfeff) -cmatch "(?m)^// ComiColorMate book hook $(Script-Hash $code)\r?$"
    }
    function Updated-Book($prior) {
        $header = if ($null -eq $prior) { Script-Header $bookTemplate } else { Script-Header $prior }
        $header = [regex]::Replace($header, '(?m)(?<=^|\uFEFF)// ComiColorMate book hook [0-9a-f]{64}\r?\n', '')
        return $header + "// ComiColorMate book hook $bookHash`r`n" + $bookCode + "`r`n"
    }
    function Add-Book([string]$name, $old) {
        $new = Updated-Book $old
        if ($null -eq $old -or (Book-Code $old) -cne $bookCode -or $old -cne $new) { Add-Change $name $old $new }
    }
    $oldBook = Read-Script (Join-Path $dir $bookEvent)
    if ($null -eq $oldBook -or (Test-BookScript $oldBook)) {
        Add-Book $bookEvent $oldBook
    } else {
        $oldHelperBook = Read-Script (Join-Path $dir $bookHelper)
        if ($null -ne $oldHelperBook -and !(Test-BookScript $oldHelperBook)) {
            throw "A custom script already uses this name. Existing file preserved: $bookHelper"
        }
        Add-Book $bookHelper $oldHelperBook
        if ($oldBook.IndexOf($bookHelper, [StringComparison]::OrdinalIgnoreCase) -lt 0) {
            $nl = if ($oldBook.Contains("`r`n")) { "`r`n" } else { "`n" }
            Add-Change $bookEvent $oldBook ($oldBook + $nl + ';include("ComiColorMateBook.nvjs");' + $nl)
        }
    }

    if ($changes.Count -gt 0) {
        [void][IO.Directory]::CreateDirectory($dir)
        $stage = Join-Path $dir ('.ComiColorMate-setup-' + [guid]::NewGuid().ToString('N'))
        [void][IO.Directory]::CreateDirectory($stage)
        $rollbackComplete = $true
        try {
            foreach ($item in $changes) {
                [IO.File]::WriteAllText((Join-Path $stage ($item.Name + '.new')), $item.New, $utf8)
            }
            foreach ($item in $changes) {
                $target = Join-Path $dir $item.Name
                $temp = Join-Path $stage ($item.Name + '.new')
                if ($null -eq $item.Old) {
                    [IO.File]::Move($temp, $target)
                } else {
                    if ((Read-Script $target) -cne $item.Old) { throw "File changed during setup: $target" }
                    [IO.File]::Replace($temp, $target, (Join-Path $stage ($item.Name + '.old')))
                }
                $item.Replaced = $true
            }
        } catch {
            $installError = $_
            for ($i = $changes.Count - 1; $i -ge 0; $i--) {
                $item = $changes[$i]
                if (!$item.Replaced) { continue }
                $target = Join-Path $dir $item.Name
                try {
                    if ((Read-Script $target) -cne $item.New) { throw 'Changed again' }
                    if ($null -eq $item.Old) { [IO.File]::Delete($target) }
                    else { [IO.File]::Replace((Join-Path $stage ($item.Name + '.old')), $target, (Join-Path $stage ($item.Name + '.undo'))) }
                } catch { $rollbackComplete = $false }
            }
            if (!$rollbackComplete) { throw "Setup interrupted. Original files retained in $stage" }
            throw $installError
        } finally {
            if ($rollbackComplete) {
                foreach ($item in $changes) {
                    foreach ($suffix in '.new','.old','.undo') { [IO.File]::Delete((Join-Path $stage ($item.Name + $suffix))) }
                }
                [IO.Directory]::Delete($stage)
            }
        }
    }
    [pscustomobject]@{ ScriptDirectory=$dir; Changed=$changes.Count; EventMode=$mode; GifReady=$gifReady }
}
