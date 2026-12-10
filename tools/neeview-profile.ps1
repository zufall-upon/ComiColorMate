# Read-only discovery for the NeeView setup dialog (Windows PowerShell 5.1+).
# NeeView distinguishes its settings directory from its user-editable data directory.
function Get-NeeViewScriptLocations {
    [CmdletBinding()]
    param([string]$SettingPath, [string]$NeeViewExe)

    $candidates = [Collections.Generic.List[object]]::new()
    $seen = @{}
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    $documents = [Environment]::GetFolderPath('MyDocuments')
    $override = $env:NEEVIEW_PROFILE

    function Test-AbsolutePath([string]$Path) {
        $Path -match '^(?:[A-Za-z]:[\\/]|[\\/]{2}[^\\/]+[\\/][^\\/]+)'
    }
    function Add-Location([string]$ConfigPath, [string]$DefaultFolder) {
        if (!(Test-AbsolutePath $ConfigPath) -or ![IO.File]::Exists($ConfigPath)) { return }
        try {
            $config = [IO.File]::ReadAllText($ConfigPath) | ConvertFrom-Json -ErrorAction Stop
            if (-not ($config.Format -like 'NeeView/*') -or $null -eq $config.Config) { return }
            $scriptSettings = $config.Config.PSObject.Properties['Script']
            $path = $DefaultFolder
            $enabled = $false
            if ($scriptSettings -and $scriptSettings.Value) {
                $folder = $scriptSettings.Value.PSObject.Properties['ScriptFolder']
                if ($folder -and $folder.Value) { $path = ([string]$folder.Value).Trim() }
                $flag = $scriptSettings.Value.PSObject.Properties['IsScriptFolderEnabled']
                $enabled = $flag -and ($flag.Value -is [bool]) -and $flag.Value
            }
            if (!(Test-AbsolutePath $path)) { return }
            $path = [IO.Path]::GetFullPath($path)
            $key = $path.TrimEnd('\','/')
            if (!$seen.ContainsKey($key)) {
                $seen[$key] = $true
                $candidates.Add([pscustomobject]@{
                    Folder = $path; SettingPath = [IO.Path]::GetFullPath($ConfigPath)
                    Enabled = [bool]$enabled; Exists = [IO.Directory]::Exists($path)
                })
            }
        } catch {
            Write-Verbose "Could not read NeeView settings at $ConfigPath"
        }
    }
    function Add-Installation([string]$Exe, [string]$CustomSetting) {
        if (![IO.File]::Exists($Exe) -or [IO.Path]::GetFileName($Exe) -ne 'NeeView.exe') { return }
        $install = [IO.Path]::GetDirectoryName($Exe)
        if (Test-AbsolutePath $override) {
            $profile = $override
            $scripts = Join-Path $override 'Scripts'
        } else {
            $profile = Join-Path $install 'Profile'
            $scripts = Join-Path $profile 'Scripts'
            $configFile = Join-Path $install 'NeeView.settings.json'
            if ([IO.File]::Exists($configFile)) {
                try {
                    $mode = [IO.File]::ReadAllText($configFile) | ConvertFrom-Json -ErrorAction Stop
                    if ($mode.UseLocalApplicationData) {
                        if ($mode.PackageType -eq 'Appx') {
                            # The Store redirects LocalApplicationData. Its physical settings
                            # path is discovered separately below.
                            if (!$CustomSetting) { return }
                        }
                        $profile = Join-Path $local 'NeeLaboratory/NeeView'
                        $userData = if ($documents) { Join-Path $documents 'NeeLaboratory/NeeView' } else { $profile }
                        $scripts = Join-Path $userData 'Scripts'
                    }
                } catch { return }
            }
        }
        if (!$CustomSetting) { $CustomSetting = Join-Path $profile 'UserSetting.json' }
        Add-Location $CustomSetting $scripts
    }
    function Get-SettingArgument([string]$Arguments) {
        if ($Arguments -match '(?i)(?:^|\s)(?:--setting|-x)(?:=|\s+)(?:"([^"]+)"|(\S+))') {
            if ($Matches[1]) { return $Matches[1] }
            return $Matches[2]
        }
    }

    if ($SettingPath -or $NeeViewExe) {
        if ($NeeViewExe) {
            Add-Installation $NeeViewExe $SettingPath
        } else {
            # A custom --setting file does not relocate the default Scripts folder.
            # Without an executable, use only an explicit ScriptFolder.
            Add-Location $SettingPath ''
        }
        return $candidates.ToArray()
    }

    try {
        foreach ($process in (Get-CimInstance Win32_Process -Filter "Name='NeeView.exe'" -ErrorAction Stop)) {
            Add-Installation $process.ExecutablePath (Get-SettingArgument $process.CommandLine)
        }
    } catch {
        foreach ($process in (Get-Process -Name NeeView -ErrorAction SilentlyContinue)) {
            Add-Installation $process.Path ''
        }
    }
    # Portable copies can live anywhere. Resolve existing shortcuts without launching them.
    try {
        $shell = New-Object -ComObject WScript.Shell -ErrorAction Stop
        foreach ($special in 'DesktopDirectory','CommonDesktopDirectory','Programs','CommonPrograms') {
            $dir = [Environment]::GetFolderPath($special)
            if (![IO.Directory]::Exists($dir)) { continue }
            $recursive = $special -like '*Programs'
            foreach ($file in (Get-ChildItem -LiteralPath $dir -Filter '*NeeView*.lnk' -File -Recurse:$recursive -ErrorAction SilentlyContinue)) {
                $link = $shell.CreateShortcut($file.FullName)
                Add-Installation $link.TargetPath (Get-SettingArgument $link.Arguments)
            }
        }
    } catch { Write-Verbose 'Could not resolve a NeeView shortcut.' }
    if (Test-AbsolutePath $override) {
        Add-Location (Join-Path $override 'UserSetting.json') (Join-Path $override 'Scripts')
    } elseif ($local) {
        $profile = Join-Path $local 'NeeLaboratory/NeeView'
        $scripts = if ($documents) { Join-Path $documents 'NeeLaboratory/NeeView/Scripts' } else { Join-Path $profile 'Scripts' }
        Add-Location (Join-Path $profile 'UserSetting.json') $scripts
        $packages = Join-Path $local 'Packages'
        foreach ($package in (Get-ChildItem -LiteralPath $packages -Directory -Filter '*NeeView*' -ErrorAction SilentlyContinue)) {
            $store = Join-Path $package.FullName 'LocalCache/Local/NeeLaboratory-NeeView'
            $storeScripts = if ($documents) { $scripts } else { Join-Path $store 'Scripts' }
            Add-Location (Join-Path $store 'UserSetting.json') $storeScripts
        }
    }
    $candidates.ToArray()
}
