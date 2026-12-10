param(
    [string] $Binary = "target/release/tapshift.exe",
    [string] $OutputDirectory = "dist"
)

$ErrorActionPreference = 'Stop'
$nsisVersion = '3.12'
$nsisSha256 = '56581f90db321581c5381193d796fffcf2d24b2f8fed2160a6c6a3baa67f2c4f'
$nsisPath = "project/nsis/NSIS%203/$nsisVersion/nsis-$nsisVersion.zip"
$mirrors = @(
    'pilotfiber.dl.sourceforge.net'
    'netix.dl.sourceforge.net'
    'deac-riga.dl.sourceforge.net'
    'downloads.sourceforge.net'
)
$version = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).packages[0].version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^\d+\.\d+\.\d+([+-][A-Za-z0-9.-]+)?$') {
    throw "Could not read the TapShift version from Cargo."
}

$binaryPath = (Resolve-Path -LiteralPath $Binary).Path
$outputPath = Join-Path (New-Item -Path $OutputDirectory -ItemType Directory -Force).FullName 'TapShift-x64-Setup.exe'
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "tapshift-nsis-$([Guid]::NewGuid())"
New-Item -Path $scratch -ItemType Directory | Out-Null
try {
    $archive = Join-Path $scratch 'nsis.zip'
    $valid = $false
    foreach ($mirror in $mirrors) {
        & curl.exe --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --connect-timeout 8 --max-time 30 --output $archive "https://$mirror/$nsisPath"
        if ($LASTEXITCODE -eq 0) {
            $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
            if ($hash -eq $nsisSha256) {
                $valid = $true
                break
            }
            Write-Warning "NSIS archive from $mirror has unexpected SHA-256 $hash."
        }
    }
    if (-not $valid) {
        throw "Could not download the verified NSIS $nsisVersion archive."
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $scratch
    $compiler = Join-Path $scratch "nsis-$nsisVersion/makensis.exe"
    & $compiler /V2 /WX /INPUTCHARSET UTF8 "/DVERSION=$version" "/DBINARY=$binaryPath" "/DOUTPUT=$outputPath" (Join-Path $PSScriptRoot 'TapShift.nsi')
    if ($LASTEXITCODE -ne 0) {
        throw "NSIS exited with code $LASTEXITCODE."
    }
} finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force
}
