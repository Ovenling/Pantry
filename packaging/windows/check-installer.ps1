#Requires -Version 5.1
# Run only in a disposable Windows profile. Installs and removes the candidate.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$Version,
    [string]$Avif = "$PSScriptRoot\..\..\tests\fixtures\previews\avif-alpha-rotated.avif",
    [string]$Identity = "$PSScriptRoot\..\browser\identity.json"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess -or $env:OS -ne 'Windows_NT') {
    throw 'Use 64-bit PowerShell on Windows.'
}
$Installer = (Resolve-Path -LiteralPath $Installer).ProviderPath
$browser = Get-Content -Raw -Encoding UTF8 -LiteralPath $Identity | ConvertFrom-Json
$local = [Environment]::GetFolderPath('LocalApplicationData')
$install = Join-Path $local 'Programs\Pantry'
$data = Join-Path $local 'ing.ovenl.pantry'
$config = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'ing.ovenl.pantry'
$cli = Join-Path $install 'pantry.exe'
$launcher = Join-Path $install 'pantry-launcher.exe'
$browserHost = Join-Path $install 'pantry-browser-host.exe'
$uninstall = Join-Path $install 'Uninstall.exe'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'Pantry'
$settingsLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'Pantry Settings.lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Pantry.lnk'
$notificationKey = 'HKCU:\Software\Classes\AppUserModelId\ing.ovenl.pantry'
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ing.ovenl.pantry'
$firefox = "HKCU:\Software\Mozilla\NativeMessagingHosts\$($browser.host)"
$chrome = "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$($browser.host)"
$chromium = "HKCU:\Software\Chromium\NativeMessagingHosts\$($browser.host)"
$firefoxManifest = Join-Path $data "NativeMessagingHosts\firefox\$($browser.host).json"
$chromeManifest = Join-Path $data "NativeMessagingHosts\chrome\$($browser.host).json"
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runName = 'ing.ovenl.pantry'
$startup = '"{0}" --daemon' -f $launcher
$session = (Get-Process -Id $PID).SessionId

function Get-Startup {
    if (Test-Path -LiteralPath $runKey) { (Get-Item -LiteralPath $runKey).GetValue($runName) }
}
$shelf = 'InstallerTest'
$note = 'Pantry-' + [guid]::NewGuid().ToString('N')

function Wait-Until([scriptblock]$Condition, [string]$Failure) {
    $limit = [DateTime]::UtcNow.AddSeconds(30)
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $limit)
    throw $Failure
}

function Get-TestProcess {
    Get-Process -Name 'pantry' -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq $session -and $_.Path -eq $cli }
}

# Wait for the CLI itself, not the resident it may start.
function Invoke-Binary([string]$File, [string]$Arguments, [int]$Expected = 0) {
    $info = [Diagnostics.ProcessStartInfo]::new($File, $Arguments)
    $info.UseShellExecute = $false
    $proc = [Diagnostics.Process]::Start($info)
    if (!$proc.WaitForExit(90000)) { throw "Timed out running $File $Arguments" }
    if ($proc.ExitCode -ne $Expected) {
        throw "$File $Arguments exited with $($proc.ExitCode), expected $Expected."
    }
}

function Test-BinaryVersion([string]$File) {
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($File)
    $fixed = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart).$($info.FilePrivatePart)"
    if ($info.FileVersion -cne $Version -or $info.ProductVersion -cne $Version -or
        $fixed -ne "$Version.0" -or $info.ProductName -cne 'Pantry') {
        throw "Unexpected version metadata in $File ($fixed, $($info.ProductVersion))."
    }
}

function Test-Registration([string]$Key, [string]$Path) {
    if ((Get-Item -LiteralPath $Key).GetValue('') -ne $Path) {
        throw "Wrong manifest path for $Key"
    }
    $manifest = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    if ($manifest.path -ne $browserHost -or $manifest.name -cne $browser.host -or $manifest.type -ne 'stdio') {
        throw "Wrong native host in $Path"
    }
    if ($Key -eq $firefox) {
        if (($manifest.allowed_extensions -join ',') -cne $browser.firefoxId) { throw 'Wrong Firefox ID.' }
    } elseif (($manifest.allowed_origins -join ',') -cne "chrome-extension://$($browser.chromeId)/") {
        throw 'Wrong Chrome ID.'
    }
}

function Test-Installation {
    foreach ($file in @($cli, $launcher, $browserHost)) { Test-BinaryVersion $file }
    $notification = Get-ItemProperty -LiteralPath $notificationKey
    if ($notification.DisplayName -ne 'Pantry' -or $notification.ShowInSettings -ne 1 -or
        $notification.IconUri -ne (Join-Path $install 'pantry.png') -or
        !(Test-Path -LiteralPath $notification.IconUri -PathType Leaf)) {
        throw 'Incorrect notification registration.'
    }
    $registration = Get-ItemProperty -LiteralPath $entry
    if ($registration.InstallLocation -ne $install -or $registration.DisplayVersion -ne $Version -or
        $registration.QuietUninstallString -ne ('"' + $uninstall + '" /S')) {
        throw 'Incorrect per-user installation registration.'
    }
    $notices = Join-Path $install 'THIRD-PARTY-NOTICES.txt'
    foreach ($file in @($uninstall, (Join-Path $install 'LICENSE'), $notices)) {
        if ((Get-Item -LiteralPath $file).Length -eq 0) { throw "Empty file $file" }
    }
    foreach ($notice in @('libavif 1.', 'dav1d 1.', 'Lucide icons', 'Material icons', 'Twemoji graphics (CC-BY-4.0)', 'eframe ')) {
        if (!(Select-String -LiteralPath $notices -SimpleMatch $notice -Quiet)) {
            throw "Missing dependency notice for $notice"
        }
    }
    $shell = New-Object -ComObject WScript.Shell
    if (Test-Path -LiteralPath $menu) { throw "Unexpected extra Start menu folder: $menu" }
    foreach ($path in @($desktop, $settingsLink)) {
        if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shortcut $path" }
        $link = $shell.CreateShortcut($path)
        if ($link.TargetPath -ne $launcher -or $link.Arguments -ne 'settings') {
            throw "Wrong settings shortcut: $path"
        }
    }
    Test-Registration $firefox $firefoxManifest
    foreach ($key in @($chrome, $chromium)) {
        if ($browser.chromeId) {
            Test-Registration $key $chromeManifest
        } elseif (Test-Path -LiteralPath $key) {
            throw "Registered $key without a Chrome extension ID."
        }
    }
    if (Get-TestProcess) { throw 'Silent setup unexpectedly started Pantry.' }
    Invoke-Binary $cli '--version'
}

function Stop-TestDaemon {
    if (Get-TestProcess) {
        Invoke-Binary $launcher '--stop-daemon'
        Wait-Until { !(Get-TestProcess) } 'The installed daemon did not exit.'
    }
}

function Add-Avif {
    $bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Avif).ProviderPath)
    $info = [Diagnostics.ProcessStartInfo]::new($cli, '--shelf AvifTest add --background')
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
        $process.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    } finally {
        $process.StandardInput.Close()
    }
    if (!$process.WaitForExit(30000) -or $process.ExitCode -ne 0) {
        throw 'Failed to import the AVIF fixture through the installed executable.'
    }
}

function Test-Avif {
    $manifest = Get-Content -Raw -Encoding UTF8 -LiteralPath "$data\AvifTest\manifest.json" | ConvertFrom-Json
    if ($manifest.items.Count -ne 1 -or $manifest.items[0].content.kind -cne 'png') {
        throw 'The AVIF import did not produce a saved PNG.'
    }
    $id = ([guid]$manifest.items[0].id).ToString('N')
    $png = [IO.File]::ReadAllBytes("$data\AvifTest\objects\$id.png")
    # PNG IHDR stores big-endian width, height, bit depth and color type.
    if ($png.Length -lt 33 -or ($png[0..7] -join ',') -ne '137,80,78,71,13,10,26,10' -or
        ($png[16..25] -join ',') -ne '0,0,0,4,0,0,0,6,8,6') {
        throw 'Expected a rotated 4x6 RGBA image.'
    }
    Write-Host 'Installed AVIF decoder produced the expected 4x6 RGBA image.'
}

function Test-Note {
    $path = Join-Path $data "$shelf\manifest.json"
    $manifest = Get-Content -Raw -Encoding UTF8 -LiteralPath $path | ConvertFrom-Json
    if ($manifest.items.Count -ne 1 -or $manifest.items[0].content.kind -cne 'text') {
        throw 'Missing or unexpected shelf content.'
    }
    $id = ([guid]$manifest.items[0].id).ToString("N")
    $text = Join-Path $data "$shelf\objects\$id.txt"
    if ([IO.File]::ReadAllText($text) -cne $note) { throw 'Saved note changed.' }
}

Test-BinaryVersion $Installer
if ($null -ne (Get-Startup)) { throw "Use a clean account without a $runName startup entry." }
foreach ($path in @($install, $menu, $settingsLink, $desktop, $entry, $notificationKey, $data, $config, $firefox, $chrome, $chromium)) {
    if (Test-Path -LiteralPath $path) { throw "Use a clean test account. Found $path" }
}
if ($env:LOCALAPPDATA -ne $local -or (Get-Process -Name 'pantry' -ErrorAction SilentlyContinue |
    Where-Object { $_.SessionId -eq $session })) {
    throw 'Use a fresh Windows user session.'
}

try {
    Invoke-Binary $Installer '/S'
    Test-Installation
    if ((Get-Startup) -cne $startup) { throw 'Wrong sign-in command.' }
    Start-Process -FilePath $launcher -ArgumentList '--daemon'
    Wait-Until { @(Get-TestProcess).Count -eq 1 } 'Expected a background daemon at sign-in.'
    Wait-Until { (& $cli list-shelves 2>$null | Out-Null); $LASTEXITCODE -eq 0 } 'The sign-in daemon did not become ready.'
    Stop-TestDaemon
    Invoke-Binary $cli "--shelf $shelf add --background text $note"
    Add-Avif
    Invoke-Binary $cli "--shelf $shelf show"
    Invoke-Binary $cli "--shelf $shelf hide"
    if (@(Get-TestProcess).Count -ne 1) { throw 'Expected one resident.' }
    Invoke-Binary $Installer '/S' 2
    if (!(Get-TestProcess)) { throw 'Upgrade stopped the active resident.' }
    Stop-TestDaemon
    Test-Note
    Test-Avif
    Write-Host 'Installation, shortcuts, shelf, browser and busy-file checks passed.'

    # Test the upgrade path using the same candidate with a stale version entry.
    Set-ItemProperty -LiteralPath $entry -Name DisplayVersion -Value '0.0.0'
    Invoke-Binary $Installer '/S'
    Test-Installation
    if ((Get-Startup) -cne $startup) { throw 'Upgrade changed sign-in startup.' }
    Remove-ItemProperty -LiteralPath $runKey -Name $runName
    Invoke-Binary $Installer '/S'
    if ((Get-Startup) -cne $startup) { throw 'Upgrade did not restore sign-in startup.' }
    $shelves = @(& $cli list-shelves)
    if ($LASTEXITCODE -ne 0 -or $shelf -notin $shelves) { throw 'Missing shelf after upgrade.' }
    Invoke-Binary $cli "--shelf $shelf show"
    Stop-TestDaemon
    Test-Note
    if (!$browser.chromeId) {
        $browser.chromeId = 'abcdefghijklmnopabcdefghijklmnop'
        Invoke-Binary $browserHost ("install --chrome-id " + $browser.chromeId)
        Test-Registration $chrome $chromeManifest
        Test-Registration $chromium $chromeManifest
    }
    Write-Host 'In-place reinstallation, persistence and Chrome registration passed.'

    Invoke-Binary $uninstall '/S'
    Wait-Until {
        !(Test-Path -LiteralPath $install) -and !(Test-Path -LiteralPath $entry)
    } 'Uninstaller did not finish.'
    if ($null -ne (Get-Startup)) { throw 'Uninstaller left a sign-in command.' }
    foreach ($path in @($menu, $settingsLink, $desktop, $notificationKey, $firefox, $chrome, $chromium, $firefoxManifest, $chromeManifest)) {
        if (Test-Path -LiteralPath $path) { throw "Uninstaller left $path" }
    }
    Test-Note
    Write-Host "Pantry $Version uninstalled. User data preserved."
} finally {
    Stop-TestDaemon
    if (Test-Path -LiteralPath $uninstall) { Invoke-Binary $uninstall '/S' }
}

# Only this test's disposable profile contained the fixture shelf.
foreach ($path in @($data, $config)) {
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
}
