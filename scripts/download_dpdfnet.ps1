<#
.SYNOPSIS
  Download and SHA-256 verify official DPDFNet ONNX models (Apache-2.0, Ceva via Fovty/HushMic v1.1.0)
  into %APPDATA%\SAFI\models\ for use with SAFI.

.PARAMETER Model
  Which model(s) to download: "all" (default), "dpdfnet2", or "dpdfnet8".
#>
param(
    [ValidateSet("all", "dpdfnet2", "dpdfnet8")]
    [string]$Model = "all"
)

$ErrorActionPreference = "Stop"
$BaseUrl = "https://github.com/Fovty/HushMic/releases/download/v1.1.0"
$ModelsDir = Join-Path $env:APPDATA "SAFI\models"
New-Item -ItemType Directory -Force -Path $ModelsDir | Out-Null

$ChecksumsPath = Join-Path $ModelsDir "sha256sums.txt"
Write-Host "Fetching checksums from $BaseUrl/sha256sums.txt ..."
Invoke-WebRequest -Uri "$BaseUrl/sha256sums.txt" -OutFile $ChecksumsPath -UseBasicParsing

$Files = @()
if ($Model -eq "all" -or $Model -eq "dpdfnet2") { $Files += "dpdfnet2_48khz_hr.onnx" }
if ($Model -eq "all" -or $Model -eq "dpdfnet8") { $Files += "dpdfnet8_48khz_hr.onnx" }

$ChecksumLines = Get-Content $ChecksumsPath

foreach ($File in $Files) {
    $Dest = Join-Path $ModelsDir $File
    $Url = "$BaseUrl/$File"
    Write-Host "Downloading $File -> $Dest ..."
    Invoke-WebRequest -Uri $Url -OutFile $Dest -UseBasicParsing

    $ExpectedLine = $ChecksumLines | Where-Object { $_ -match "\s+(?:\./)?$([regex]::Escape($File))$" } | Select-Object -First 1
    if ($ExpectedLine) {
        $ExpectedHash = ($ExpectedLine -split "\s+")[0].ToUpperInvariant()
        $ActualHash = (Get-FileHash -Path $Dest -Algorithm SHA256).Hash.ToUpperInvariant()
        if ($ActualHash -ne $ExpectedHash) {
            Remove-Item -Path $Dest -Force
            throw "SHA-256 mismatch for $File! Expected $ExpectedHash, got $ActualHash"
        }
        Write-Host "Verified SHA-256 OK: $File" -ForegroundColor Green
    } else {
        Remove-Item -Path $Dest -Force -ErrorAction SilentlyContinue
        throw "No checksum entry found for $File in sha256sums.txt — refusing unverified model."
    }
}

Write-Host "`nDone! Models stored in: $ModelsDir" -ForegroundColor Cyan
Write-Host "Run 'safi.exe --doctor' to confirm detection." -ForegroundColor Gray
