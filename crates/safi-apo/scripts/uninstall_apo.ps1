param(
    [string]$MicGuid = "{fc7caedf-9146-470a-97db-6589e44335c2}"
)

$ErrorActionPreference = "Stop"
$clsid = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}"
$backupPath = Join-Path $env:APPDATA "SAFI\apo_backup.json"
$audioKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio"
$subKey = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$MicGuid\FxProperties"

$origSfx = $null
$origDg = $null
if (Test-Path $backupPath) {
    $backup = Get-Content -Path $backupPath -Raw | ConvertFrom-Json
    $origSfx = $backup.SFX_5
    $origDg = $backup.DisableProtectedAudioDG
}

$rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
    $subKey,
    [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
    [System.Security.AccessControl.RegistryRights]::SetValue
)
if ($null -ne $rk) {
    try {
        if ($null -ne $origSfx -and "$origSfx" -ne "") {
            $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $origSfx, [Microsoft.Win32.RegistryValueKind]::String)
        } else {
            $rk.DeleteValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $false)
        }
    } finally {
        $rk.Close()
    }
}

if ($null -ne $origDg) {
    Set-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -Value ([int]$origDg) -Type DWord
} else {
    Remove-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -ErrorAction SilentlyContinue
}

$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid"
if (Test-Path $clsidKey) {
    Remove-Item -Path $clsidKey -Recurse -Force
}

Restart-Service -Name Audiosrv -Force
Write-Output "SAFI APO removed & original Windows settings restored cleanly."
