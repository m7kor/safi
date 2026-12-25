param(
    [string]$DllPath = "",
    [string]$MicGuid = ""
)

$ErrorActionPreference = "Stop"
$clsid = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}"
$backupDir = Join-Path $env:APPDATA "SAFI"
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
$backupPath = Join-Path $backupDir "apo_backup.json"

# Auto-discover safi_apo.dll relative to script location
if ([string]::IsNullOrWhiteSpace($DllPath)) {
    $repoRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
    $candidate = Join-Path $repoRoot "target\release\safi_apo.dll"
    if (Test-Path $candidate) {
        $DllPath = $candidate
    } else {
        throw "safi_apo.dll not found. Pass -DllPath explicitly or run: cargo build --release -p safi-apo"
    }
}
if (-not (Test-Path $DllPath)) {
    throw "safi_apo.dll not found at: $DllPath"
}

# Auto-detect first active physical capture microphone if -MicGuid omitted
if ([string]::IsNullOrWhiteSpace($MicGuid)) {
    $capRoot = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture"
    $found = Get-ChildItem $capRoot -ErrorAction SilentlyContinue | Where-Object {
        (Get-ItemProperty $_.PSPath -Name DeviceState -ErrorAction SilentlyContinue).DeviceState -eq 1
    } | Select-Object -First 1
    if ($null -eq $found) {
        throw "No active capture microphone found. Pass -MicGuid explicitly."
    }
    $MicGuid = $found.PSChildName
}

$audioKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio"
$apoRegKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio\AudioProcessingObjects\$clsid"
$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid"
$inprocKey = "$clsidKey\InprocServer32"
$subKey = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$MicGuid\FxProperties"
$fxKeyPath = "HKLM:\$subKey"

# Capture rollback backup ONCE before modifying system state
if (-not (Test-Path $backupPath)) {
    $audioProps = Get-ItemProperty -Path $audioKey -ErrorAction SilentlyContinue
    $fxProps = Get-ItemProperty -Path $fxKeyPath -ErrorAction SilentlyContinue
    $prevClsid = (Get-ItemProperty -Path $inprocKey -ErrorAction SilentlyContinue).'(default)'
    @{
        MicGuid = $MicGuid
        DisableProtectedAudioDG = $audioProps.DisableProtectedAudioDG
        PreviousClsidDll = $prevClsid
        SFX_5 = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5'
    } | ConvertTo-Json | Set-Content -Path $backupPath -Encoding UTF8
}

$didCom = $false
$didApoReg = $false
$didDg = $false
$didFx = $false

try {
    # 1. Register COM InprocServer32
    New-Item -Path $inprocKey -Force | Out-Null
    Set-ItemProperty -Path $clsidKey -Name "(Default)" -Value "SAFI Pure Rust Audio Processing Object"
    Set-ItemProperty -Path $inprocKey -Name "(Default)" -Value $DllPath
    Set-ItemProperty -Path $inprocKey -Name "ThreadingModel" -Value "Both"
    $didCom = $true

    # 2. Register AudioEngine\AudioProcessingObjects metadata
    New-Item -Path $apoRegKey -Force | Out-Null
    Set-ItemProperty -Path $apoRegKey -Name "FriendlyName" -Value "SAFI Pure Rust Audio Processor"
    Set-ItemProperty -Path $apoRegKey -Name "Copyright" -Value "SAFI Audio (MIT OR Apache-2.0)"
    Set-ItemProperty -Path $apoRegKey -Name "MajorVersion" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MinorVersion" -Value 0 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "Flags" -Value 0x0F -Type DWord
    $didApoReg = $true

    # 3. Allow unsigned local test APO in Windows dev mode
    Set-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -Value 1 -Type DWord
    $didDg = $true

    # 4. Attach to target microphone using SetValue right only
    $rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
        $subKey,
        [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
        [System.Security.AccessControl.RegistryRights]::SetValue
    )
    if ($null -eq $rk) {
        throw "Failed to open FxProperties with SetValue rights for $MicGuid"
    }
    try {
        $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $clsid, [Microsoft.Win32.RegistryValueKind]::String)
        $didFx = $true
    } finally {
        $rk.Close()
    }

    Restart-Service -Name Audiosrv -Force
    Write-Output "SAFI APO installed on $MicGuid -> $DllPath"
    Write-Output "Backup saved at: $backupPath"
} catch {
    Write-Warning "Installation failed ($($_.Exception.Message)) — rolling back changes..."
    if ($didFx -or $didDg -or $didApoReg -or $didCom) {
        & (Join-Path $PSScriptRoot "uninstall_apo.ps1") -MicGuid $MicGuid -ErrorAction SilentlyContinue
    }
    throw
}
