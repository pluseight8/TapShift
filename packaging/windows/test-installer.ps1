param([string] $Installer = "dist/TapShift-x64-Setup.exe")

# Run this in a fresh user profile, as provided by the CI runner.
$ErrorActionPreference = 'Stop'
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
$install = Join-Path $env:LOCALAPPDATA 'Programs/TapShift'
$control = Join-Path $env:APPDATA 'TapShift/controls'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'TapShift.lnk'
$registry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\TapShift'
$payload = Join-Path $install 'tapshift.exe'
$uninstaller = Join-Path $install 'Uninstall.exe'
foreach ($path in @($install, $control, $shortcut, $registry)) {
    if (Test-Path -LiteralPath $path) { throw "A fresh user profile is required: $path already exists." }
}

function Invoke-VerifiedProcess($Path, $Arguments) {
    $result = Start-Process -FilePath $Path -ArgumentList $Arguments -Wait -PassThru
    if ($result.ExitCode -ne 0) { throw "$Path exited with code $($result.ExitCode)." }
}

Invoke-VerifiedProcess $installerPath '/S'
foreach ($path in @($payload, $uninstaller, $shortcut, $registry)) {
    if (-not (Test-Path -LiteralPath $path)) { throw "Missing installed entry: $path." }
}
$installedHash = (Get-FileHash -LiteralPath $payload).Hash
$installedVersion = (Get-ItemProperty -LiteralPath $registry).DisplayVersion
if ([string]::IsNullOrWhiteSpace($installedVersion)) { throw 'Missing installed version.' }

New-Item -Path (Split-Path $control) -ItemType Directory -Force | Out-Null
Set-Content -LiteralPath $control -Value 'W A S D'
Invoke-VerifiedProcess $installerPath '/S'
if ((Get-FileHash -LiteralPath $payload).Hash -ne $installedHash -or (Get-Content $control -Raw).Trim() -ne 'W A S D') {
    throw 'Reinstallation did not preserve the expected files.'
}

# NSIS runs itself from a temporary copy. -Wait waits for the full process tree.
Invoke-VerifiedProcess $uninstaller '/S'
foreach ($path in @($payload, $shortcut, $registry)) {
    if (Test-Path -LiteralPath $path) { throw "Leftover installed entry: $path." }
}
if ((Get-Content -LiteralPath $control -Raw).Trim() -ne 'W A S D') {
    throw 'Removal did not preserve user settings.'
}
