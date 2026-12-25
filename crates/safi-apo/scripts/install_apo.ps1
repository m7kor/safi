param(
    [string]$DllPath = "",
    [string]$MicGuid = ""
)

$ErrorActionPreference = "Stop"
$clsid = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}"
$iapoIid = "{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}"
$assocZero = "{00000000-0000-0000-0000-000000000000}"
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

# Require explicit -MicGuid or detect Windows default capture endpoint
if ([string]::IsNullOrWhiteSpace($MicGuid)) {
    $capRoot = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture"
    $candidates = Get-ChildItem $capRoot -ErrorAction SilentlyContinue | Where-Object {
        (Get-ItemProperty $_.PSPath -Name DeviceState -ErrorAction SilentlyContinue).DeviceState -eq 1
    } | Sort-Object { (Get-ItemProperty ($_.PSPath + '\Properties') -ErrorAction SilentlyContinue).'{b3f8fa53-0004-438e-9003-51a46e139bfc},6' }
    if (-not $candidates) {
        throw "No active capture microphone found. Pass -MicGuid explicitly."
    }
    $found = $candidates | Select-Object -First 1
    $MicGuid = $found.PSChildName
}

$audioKey = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio"
# Official Microsoft AudioEngine APO registration path (NOT CurrentVersion\Audio!)
$apoRegKey = "HKLM:\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\$clsid"
$defaultProcessingMode = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}"
$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid"
$inprocKey = "$clsidKey\InprocServer32"
$subKey = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$MicGuid\FxProperties"
$fxKeyPath = "HKLM:\$subKey"

# Capture rollback backup ONCE before modifying state (or refuse mismatched overwrite)
if (Test-Path $backupPath) {
    $existing = Get-Content -Path $backupPath -Raw | ConvertFrom-Json
    if ($existing.MicGuid -and $existing.MicGuid -ne $MicGuid) {
        throw "Existing backup belongs to $($existing.MicGuid). Run uninstall_apo.ps1 before installing on $MicGuid."
    }
} else {
    $audioProps = Get-ItemProperty -Path $audioKey -ErrorAction SilentlyContinue
    $fxProps = Get-ItemProperty -Path $fxKeyPath -ErrorAction SilentlyContinue
    $prevClsid = (Get-ItemProperty -Path $inprocKey -ErrorAction SilentlyContinue).'(default)'
    @{
        MicGuid = $MicGuid
        DisableProtectedAudioDG = $audioProps.DisableProtectedAudioDG
        PreviousClsidDll = $prevClsid
        FX_Assoc_0 = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0'
        SFX_5 = $fxProps.'{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5'
    } | ConvertTo-Json | Set-Content -Path $backupPath -Encoding UTF8
}

$startedChanges = $false
try {
    # 0. Copy DLL to protected Program Files location so unprivileged user apps cannot tamper with it.
    $protectedDir = Join-Path $env:ProgramFiles "SAFI"
    New-Item -ItemType Directory -Force -Path $protectedDir | Out-Null
    $protectedDll = Join-Path $protectedDir "safi_apo.dll"
    Copy-Item -Path $DllPath -Destination $protectedDll -Force
    $DllPath = $protectedDll

    # 1. Register COM InprocServer32
    $startedChanges = $true
    New-Item -Path $inprocKey -Force | Out-Null
    Set-ItemProperty -Path $clsidKey -Name "(Default)" -Value "SAFI Pure Rust Audio Processing Object"
    Set-ItemProperty -Path $inprocKey -Name "(Default)" -Value $DllPath
    Set-ItemProperty -Path $inprocKey -Name "ThreadingModel" -Value "Both"

    # 2. Register full official AudioEngine\AudioProcessingObjects metadata
    New-Item -Path $apoRegKey -Force | Out-Null
    Set-ItemProperty -Path $apoRegKey -Name "FriendlyName" -Value "SAFI Pure Rust Audio Processor"
    Set-ItemProperty -Path $apoRegKey -Name "Copyright" -Value "SAFI Audio (MIT OR Apache-2.0)"
    Set-ItemProperty -Path $apoRegKey -Name "MajorVersion" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MinorVersion" -Value 0 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "Flags" -Value 0x0F -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MinInputConnections" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MaxInputConnections" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MinOutputConnections" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MaxOutputConnections" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "MaxInstances" -Value 0xFFFFFFFF -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "NumAPOInterfaces" -Value 1 -Type DWord
    Set-ItemProperty -Path $apoRegKey -Name "APOInterface0" -Value $iapoIid

    # 3. Allow unsigned local test APO in Windows dev mode
    Set-ItemProperty -Path $audioKey -Name "DisableProtectedAudioDG" -Value 1 -Type DWord

    # 4. Attach PKEY_FX_Association + SFX_5 + SFX Processing Mode (Default) using SetValue right only
    $rk = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
        $subKey,
        [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
        [System.Security.AccessControl.RegistryRights]::SetValue
    )
    if ($null -eq $rk) {
        throw "Failed to open FxProperties with SetValue rights for $MicGuid"
    }
    try {
        $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0", $assocZero, [Microsoft.Win32.RegistryValueKind]::String)
        $rk.SetValue("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5", $clsid, [Microsoft.Win32.RegistryValueKind]::String)
        # PKEY_SFX_ProcessingModes_Supported_For_Streaming = {d3993a3f-99c2-4402-b5ec-a92a0367664b},5
        $rk.SetValue("{d3993a3f-99c2-4402-b5ec-a92a0367664b},5", [string[]]@($defaultProcessingMode), [Microsoft.Win32.RegistryValueKind]::MultiString)
    } finally {
        $rk.Close()
    }

    Restart-Service -Name Audiosrv -Force
    Write-Output "SAFI APO installed on $MicGuid -> $DllPath"
    Write-Output "Backup saved at: $backupPath"
} catch {
    Write-Warning "Installation failed ($($_.Exception.Message)) — rolling back..."
    if ($startedChanges) {
        & (Join-Path $PSScriptRoot "uninstall_apo.ps1") -MicGuid $MicGuid -ErrorAction SilentlyContinue
    }
    throw
}
