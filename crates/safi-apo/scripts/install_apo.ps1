param(
    [string]$DllPath = "C:\Users\KH\.gemini\antigravity\scratch\safi\target\release\safi_apo.dll",
    [string]$MicGuid = "{fc7caedf-9146-470a-97db-6589e44335c2}"
)

$ErrorActionPreference = "Stop"
$clsid = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}"
$backupDir = Join-Path $env:APPDATA "SAFI"
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null

if (-not (Test-Path $DllPath)) {
    throw "safi_apo.dll not found at: $DllPath"
}

# 1. Register COM InprocServer32
$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid"
$inprocKey = "$clsidKey\InprocServer32"
New-Item -Path $inprocKey -Force | Out-Null
Set-ItemProperty -Path $clsidKey -Name "(Default)" -Value "SAFI Pure Rust Audio Processing Object"
Set-ItemProperty -Path $inprocKey -Name "(Default)" -Value $DllPath
Set-ItemProperty -Path $inprocKey -Name "ThreadingModel" -Value "Both"

# 2. Backup original Audio + FxProperties settings once
$audioKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio"
$subKey = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$MicGuid\FxProperties"
$fxKeyPath = "HKLM:\$subKey"
$backupPath = Join-Path $backupDir "apo_backup.json"
if (-not (Test-Path $backupPath)) {
    $audioProps = Get-ItemProperty -Path $audioKey -ErrorAction SilentlyContinue
    $fxProps = Get-ItemProperty -Path $fxKeyPath -ErrorAction SilentlyContinue
    @{
        MicGuid = $MicGuid
        DisableProtectedAudioDG = $audioProps.DisableProtectedAudioDG
        SFX_5 = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5'
        MFX_6 = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6'
    } | ConvertTo-Json | Set-Content -Path $backupPath -Encoding UTF8
}

# 3. Allow unsigned test/local APO DLL inside audiodg.exe (official Windows dev flag)
Set-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -Value 1 -Type DWord

# 4. Attach SAFI APO CLSID to microphone FxProperties using SetValue right only
$rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
    $subKey,
    [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
    [System.Security.AccessControl.RegistryRights]::SetValue
)
if ($null -eq $rk) {
    throw "Failed to open FxProperties with SetValue rights"
}
try {
    $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $clsid, [Microsoft.Win32.RegistryValueKind]::String)
} finally {
    $rk.Close()
}

Restart-Service -Name Audiosrv -Force
Write-Output "SAFI APO enabled with DisableProtectedAudioDG=1 -> $DllPath"
Write-Output "Audiosrv restarted cleanly."
