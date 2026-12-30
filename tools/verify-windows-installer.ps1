param(
    [Parameter(Mandatory=$true)][string]$Installer,
    [Parameter(Mandatory=$true)][string]$Version,
    [Parameter(Mandatory=$true)][string]$Evidence
)
$ErrorActionPreference = 'Stop'
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$Evidence = [IO.Path]::GetFullPath($Evidence)
New-Item -ItemType Directory -Force -Path $Evidence | Out-Null
$fixture = Join-Path $env:RUNNER_TEMP ("strata-installer-qa-" + [Guid]::NewGuid().ToString('N'))
$install = Join-Path $fixture 'installed'
$state = Join-Path $fixture 'state'
$fixtureHome = Join-Path $fixture 'home'
$cwdA = Join-Path $fixture 'cwd-a'
$cwdB = Join-Path $fixture 'cwd-b'
New-Item -ItemType Directory -Force -Path $state,$fixtureHome,$cwdA,$cwdB,(Join-Path $fixtureHome 'Downloads') | Out-Null
$env:STRATA_HOME = $fixtureHome
$env:STRATA_STATE = $state
$env:STRATA_TRACE = '1'
Remove-Item Env:GPUI_HEADLESS -ErrorAction SilentlyContinue
$settings = Join-Path $state 'settings'
$history = Join-Path $state 'history'
[IO.File]::WriteAllLines($settings, @('sky=night','clean-old-trash=off','clean-idle-builds=off','tray=off','alerts=on','panel=512','processes=off'), [Text.UTF8Encoding]::new($false))
[IO.File]::WriteAllText($history, "fixture history", [Text.UTF8Encoding]::new($false))
$stateHash = (Get-FileHash -Algorithm SHA256 $settings).Hash
$historyHash = (Get-FileHash -Algorithm SHA256 $history).Hash
$appExe = Join-Path $install 'strata.exe'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8DF4CC0D-48B8-4B92-AC57-F1B0C7BA35D1}_is1'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Strata.lnk'
$ownedInstall = $false
$app = $null

# A fresh CI runner must not already contain this application's registration.
if ((Test-Path -LiteralPath $key) -or (Test-Path -LiteralPath $link)) {
    throw 'An existing Strata install was found on this runner. Refusing to modify it.'
}

function Invoke-Checked([string]$File,[string[]]$Arguments,[string]$Label,[int]$Seconds=90) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -PassThru
    try {
        if (-not $p.WaitForExit($Seconds*1000)) {
            throw "$Label timed out"
        }
        if ($p.ExitCode -ne 0) { throw "$Label exited with code $($p.ExitCode)" }
    } finally {
        if (-not $p.HasExited) { $p.Kill(); $p.WaitForExit() }
        $p.Dispose()
    }
}

function Assert-State {
    if ((Get-FileHash -Algorithm SHA256 $settings).Hash -ne $stateHash) { throw 'Preferences changed unexpectedly' }
    if ((Get-FileHash -Algorithm SHA256 $history).Hash -ne $historyHash) { throw 'History changed unexpectedly' }
}

function Assert-Install {
    if (-not (Test-Path -LiteralPath $appExe -PathType Leaf)) { throw 'Installed executable is missing' }
    if ((Get-Item -LiteralPath $appExe).VersionInfo.ProductVersion -ne $Version) { throw 'Installed EXE version mismatch' }
    $bytes = [IO.File]::ReadAllBytes($appExe)
    $pe = [BitConverter]::ToInt32($bytes,0x3c)
    if ([BitConverter]::ToUInt16($bytes,$pe+4) -ne 0x8664) { throw 'Installed EXE is not x64' }
    if (-not (Test-Path -LiteralPath $key)) { throw 'Per-user Add/Remove Programs registration is missing' }
    $reg = Get-ItemProperty -LiteralPath $key
    if ($reg.DisplayVersion -ne $Version) { throw 'Uninstall registration version mismatch' }
    if (-not (Test-Path -LiteralPath $link -PathType Leaf)) { throw 'Start Menu shortcut is missing' }
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($link)
    if ([IO.Path]::GetFullPath($shortcut.TargetPath) -ne [IO.Path]::GetFullPath($appExe)) {
        throw 'Start Menu shortcut targets the wrong executable'
    }
    $vpArgs = @{
        FilePath=$appExe; ArgumentList='--version'; PassThru=$true
        RedirectStandardError=(Join-Path $Evidence 'version.stderr.txt')
        RedirectStandardOutput=(Join-Path $Evidence 'version.stdout.txt')
    }
    $vp = Start-Process @vpArgs
    try {
        if (-not $vp.WaitForExit(20000)) { throw '--version did not exit' }
        if ($vp.ExitCode -ne 0) { throw '--version failed' }
    } finally {
        if (-not $vp.HasExited) { $vp.Kill(); $vp.WaitForExit() }
        $vp.Dispose()
    }
    # GUI-subsystem binaries may lack redirected std handles. The PE resource
    # and registry version above are mandatory; if text is available, check it.
    $reported = ([string](Get-Content (Join-Path $Evidence 'version.stderr.txt') -Raw) +
                 [string](Get-Content (Join-Path $Evidence 'version.stdout.txt') -Raw)).Trim()
    if ($reported -and $reported -ne "Strata $Version") { throw '--version text mismatch' }
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class StrataWindowQA {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out Rect rect);
}
'@

function Capture-Window($Process,[string]$Label) {
    try {
        Add-Type -AssemblyName System.Drawing
        $rect = New-Object StrataWindowQA+Rect
        if (-not [StrataWindowQA]::GetWindowRect($Process.MainWindowHandle,[ref]$rect)) { throw 'No window rectangle' }
        $width=$rect.Right-$rect.Left
        $height=$rect.Bottom-$rect.Top
        if ($width -lt 200 -or $height -lt 200) { throw 'Window rectangle too small' }
        $bitmap = [System.Drawing.Bitmap]::new($width,$height)
        try {
            $graphics=[System.Drawing.Graphics]::FromImage($bitmap)
            try { $graphics.CopyFromScreen($rect.Left,$rect.Top,0,0,$bitmap.Size) }
            finally { $graphics.Dispose() }
            $bitmap.Save((Join-Path $Evidence "$Label.png"),[System.Drawing.Imaging.ImageFormat]::Png)
        } finally { $bitmap.Dispose() }
    } catch {
        "Screenshot unavailable on CI desktop: $_" | Add-Content (Join-Path $Evidence 'capture.log')
    }
}
function Launch-And-Close([string]$Cwd,[string]$Label) {
    $launchArgs = @{
        FilePath=$appExe; WorkingDirectory=$Cwd; PassThru=$true
        RedirectStandardOutput=(Join-Path $Evidence "$Label.stdout.txt")
        RedirectStandardError=(Join-Path $Evidence "$Label.stderr.txt")
    }
    $script:app = Start-Process @launchArgs
    $until = [DateTime]::UtcNow.AddSeconds(45)
    do {
        Start-Sleep -Milliseconds 250
        $script:app.Refresh()
        if ($script:app.HasExited) { throw "Native GUI exited before opening ($($script:app.ExitCode))" }
    } while (($script:app.MainWindowHandle -eq [IntPtr]::Zero -or $script:app.MainWindowTitle -ne 'Strata') -and [DateTime]::UtcNow -lt $until)
    if ($script:app.MainWindowHandle -eq [IntPtr]::Zero -or $script:app.MainWindowTitle -ne 'Strata') { throw 'Native Strata main window did not open' }
    Start-Sleep -Seconds 2
    $script:app.Refresh()
    if ($script:app.HasExited) { throw 'Native GUI exited unexpectedly' }
    Capture-Window $script:app $Label
    "Opened actual Strata window: $Label" | Add-Content (Join-Path $Evidence 'assertions.log')
    if (-not $script:app.CloseMainWindow()) { throw 'Could not request normal Strata close' }
    if (-not $script:app.WaitForExit(20000)) { throw 'Strata did not close normally' }
    if ($script:app.ExitCode -ne 0) { throw 'Strata exited unsuccessfully' }
    $script:app.Dispose()
    $script:app=$null
}

try {
    $ownedInstall = $true
    $installArgs=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-',('/DIR="{0}"' -f $install),('/LOG="{0}"' -f (Join-Path $Evidence 'install.log')))
    Invoke-Checked $Installer $installArgs 'Install'
    Assert-Install
    Assert-State
    Launch-And-Close $cwdA 'initial-window'
    Assert-State

    # Real installer update/reinstall with the same stable AppId: no second
    # registration, no preference or history rewrite, same installed version.
    $upgradeArgs=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-',('/DIR="{0}"' -f $install),('/LOG="{0}"' -f (Join-Path $Evidence 'reinstall.log')))
    Invoke-Checked $Installer $upgradeArgs 'Reinstall'
    Assert-Install
    Assert-State
    Launch-And-Close $cwdB 'reopened-window'
    Assert-State
    $uninstaller = Join-Path $install 'unins000.exe'
    Invoke-Checked $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/LOG="{0}"' -f (Join-Path $Evidence 'uninstall.log'))) 'Uninstall'
    for ($i=0;$i -lt 30 -and (Test-Path -LiteralPath $appExe);$i++) { Start-Sleep -Milliseconds 200 }
    if ((Test-Path -LiteralPath $appExe) -or (Test-Path -LiteralPath $key) -or (Test-Path -LiteralPath $link)) { throw 'Uninstall left an executable, registration or shortcut' }
    Assert-State
    $ownedInstall=$false
    'Windows x64 install, native window open/close, reinstall and uninstall passed; preferences/history preserved.' |
        Add-Content (Join-Path $Evidence 'assertions.log')
} finally {
    if ($app -and -not $app.HasExited) {
        # Only our recorded fixture process, on this ephemeral CI runner.
        if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(5000)) { $app.Kill(); $app.WaitForExit() }
    }
    if ($ownedInstall -and (Test-Path -LiteralPath (Join-Path $install 'unins000.exe'))) {
        try { Invoke-Checked (Join-Path $install 'unins000.exe') @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART') 'Cleanup fixture installer' }
        catch { Write-Warning "Fixture uninstall cleanup: $_" }
    }
    Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction SilentlyContinue
}
