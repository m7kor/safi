param(
    [string]$MicGuid = ""
)

$ErrorActionPreference = "Stop"
$clsid = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}"
$backupPath = Join-Path $env:APPDATA "SAFI\apo_backup.json"
$audioKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio"
$apoRegKey = "HKLM:\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\$clsid"
$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid"
$inprocKey = "$clsidKey\InprocServer32"

$backup = $null
if (Test-Path $backupPath) {
    $backup = Get-Content -Path $backupPath -Raw | ConvertFrom-Json
    if ([string]::IsNullOrWhiteSpace($MicGuid) -and $backup.MicGuid) {
        $MicGuid = $backup.MicGuid
    }
}

if (-not [string]::IsNullOrWhiteSpace($MicGuid)) {
    $subKey = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$MicGuid\FxProperties"
    $fxKeyPath = "HKLM:\$subKey"
    if (Test-Path $fxKeyPath) {
        $fxProps = Get-ItemProperty -Path $fxKeyPath -ErrorAction SilentlyContinue
        $currentSfx = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5'
        $rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
            $subKey,
            [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
            [System.Security.AccessControl.RegistryRights]::SetValue
        )
        if ($null -ne $rk) {
            try {
                if ($null -ne $backup -and $null -ne $backup.SFX_5 -and "$($backup.SFX_5)" -ne "") {
                    $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $backup.SFX_5, [Microsoft.Win32.RegistryValueKind]::String)
                } elseif ("$currentSfx" -eq $clsid) {
                    $rk.DeleteValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $false)
                }

                if ($null -ne $backup -and $null -ne $backup.FX_Assoc_0 -and "$($backup.FX_Assoc_0)" -ne "") {
                    $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0", $backup.FX_Assoc_0, [Microsoft.Win32.RegistryValueKind]::String)
                } elseif ("$currentSfx" -eq $clsid) {
                    $rk.DeleteValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0", $false)
                }

                # Remove orphaned PKEY_SFX_ProcessingModes_Supported_For_Streaming added by install_apo.ps1
                if ("$currentSfx" -eq $clsid -or [string]::IsNullOrWhiteSpace("$currentSfx")) {
                    $rk.DeleteValue("{d3993a3f-99c2-4402-b5ec-a92a0367664b},5", $false)
                }
            } finally {
                $rk.Close()
            }
        }
    }
}

if ($null -ne $backup -and $null -ne $backup.DisableProtectedAudioDG) {
    Set-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -Value ([int]$backup.DisableProtectedAudioDG) -Type DWord
} elseif ($null -ne $backup) {
    Remove-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -ErrorAction SilentlyContinue
}

if (Test-Path $apoRegKey) {
    Remove-Item -Path $apoRegKey -Recurse -Force
}

if ($null -ne $backup -and $null -ne $backup.PreviousClsidDll -and "$($backup.PreviousClsidDll)" -ne "") {
    New-Item -Path $inprocKey -Force | Out-Null
    Set-ItemProperty -Path $inprocKey -Name "(Default)" -Value "$($backup.PreviousClsidDll)"
} elseif (Test-Path $clsidKey) {
    Remove-Item -Path $clsidKey -Recurse -Force
}

if (Test-Path $backupPath) {
    Remove-Item -Path $backupPath -Force
}

Restart-Service -Name Audiosrv -Force

$protectedDll = Join-Path $env:ProgramFiles "SAFI\safi_apo.dll"
if (Test-Path $protectedDll) {
    Remove-Item -Path $protectedDll -Force -ErrorAction SilentlyContinue
}

Write-Output "SAFI APO removed & original Windows settings restored cleanly."
