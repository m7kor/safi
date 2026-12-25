<#
.SYNOPSIS
  Sign and/or verify `safi_apo.dll` using Windows SDK `signtool.exe` (SHA-256 + RFC 3161 timestamp).

.DESCRIPTION
  Production Windows 10/11 Protected Audio (`audiodg.exe`) requires an Authenticode-signed APO DLL.
  This script does NOT bypass Windows security checks; it wraps the official `signtool.exe` utility.

.PARAMETER DllPath
  Path to `safi_apo.dll`. Defaults to `<repo>\target\release\safi_apo.dll`.

.PARAMETER CertThumbprint
  SHA-1 thumbprint of a code-signing certificate installed in the Windows Certificate Store.

.PARAMETER PfxPath
  Path to a `.pfx` code-signing certificate file (used with -PfxPassword).

.PARAMETER PfxPassword
  Password for the `.pfx` file.

.PARAMETER TimestampUrl
  RFC 3161 timestamp server URL (default: DigiCert).

.PARAMETER VerifyOnly
  Verify the existing signature without signing.
#>
param(
    [string]$DllPath = "",
    [string]$CertThumbprint = "",
    [string]$PfxPath = "",
    [string]$PfxPassword = "",
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$VerifyOnly
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($DllPath)) {
    $repoRoot = Split-Path -Parent $PSScriptRoot
    $DllPath = Join-Path $repoRoot "target\release\safi_apo.dll"
}
if (-not (Test-Path $DllPath)) {
    throw "safi_apo.dll not found at: $DllPath (run: cargo build --release -p safi-apo)"
}

# Locate official Windows SDK signtool.exe
$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1
if (-not $signtool) {
    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $signtool = Get-ChildItem -Path $kitsRoot -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\signtool\.exe$" } |
            Sort-Object FullName -Descending |
            Select-Object -ExpandProperty FullName -First 1
    }
}
if (-not $signtool) {
    throw "signtool.exe not found. Install the Windows 10/11 SDK (Signing Tools for Desktop Apps)."
}

if ($VerifyOnly) {
    Write-Host "Verifying signature on $DllPath ..." -ForegroundColor Cyan
    & $signtool verify /pa /v $DllPath
    exit $LASTEXITCODE
}

$argsList = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256")
if (-not [string]::IsNullOrWhiteSpace($CertThumbprint)) {
    $argsList += @("/sha1", $CertThumbprint)
} elseif (-not [string]::IsNullOrWhiteSpace($PfxPath)) {
    if (-not (Test-Path $PfxPath)) {
        throw "PFX file not found: $PfxPath"
    }
    $argsList += @("/f", $PfxPath)
    if (-not [string]::IsNullOrWhiteSpace($PfxPassword)) {
        $argsList += @("/p", $PfxPassword)
    }
} else {
    throw "Provide either -CertThumbprint (from Windows Cert Store) or -PfxPath (or pass -VerifyOnly)."
}
$argsList += $DllPath

Write-Host "Signing $DllPath with $signtool ..." -ForegroundColor Cyan
& $signtool @argsList
if ($LASTEXITCODE -ne 0) {
    throw "signtool failed with exit code $LASTEXITCODE"
}

Write-Host "Verifying signature ..." -ForegroundColor Cyan
& $signtool verify /pa /v $DllPath
if ($LASTEXITCODE -ne 0) {
    throw "Signature verification failed with exit code $LASTEXITCODE"
}

Write-Host "Signed and verified successfully: $DllPath" -ForegroundColor Green
