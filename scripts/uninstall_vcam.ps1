<#
.SYNOPSIS
    Unregisters the GubCam Virtual Camera COM DLL and removes its registry configuration and IPC ring file.

.DESCRIPTION
    Transparent, manual helper script for GubCam Stage 4 Windows 11 Media Foundation Virtual Camera.
    - Verifies Administrator elevation before making any system change.
    - Reads DllPath and RingPath from HKLM:\SOFTWARE\GubCam\VCam (with fallback to repo build paths).
    - Asks for confirmation unless -Force is passed.
    - Runs regsvr32.exe /u /s "<dll_path>".
    - Removes leftover CLSID and HKLM:\SOFTWARE\GubCam\VCam registry keys (and HKLM:\SOFTWARE\GubCam if empty).
    - Removes vcam_ring.shm and verifies zero leftover registry keys.
#>

[CmdletBinding()]
param(
    [string]$DllPath = "",
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# Re-launch under 64-bit PowerShell when invoked from a 32-bit host so COM/registry target 64-bit view.
if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
    $sysNativePs = Join-Path $env:WINDIR "SysNative\WindowsPowerShell\v1.0\powershell.exe"
    $fwdArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $PSCommandPath)
    if (-not [string]::IsNullOrWhiteSpace($DllPath)) {
        $fwdArgs += @("-DllPath", $DllPath)
    }
    if ($Force) {
        $fwdArgs += "-Force"
    }
    & $sysNativePs @fwdArgs
    exit $LASTEXITCODE
}

$Clsid = "{D8B5E7A1-4C3F-4E9A-9B2D-7F1C6A8E5D01}"
$RootRegKey = "HKLM:\SOFTWARE\GubCam"
$RegSubkey = "$RootRegKey\VCam"
$ClsidKey = "HKLM:\SOFTWARE\Classes\CLSID\$Clsid"

# Check Administrator elevation
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "[ERROR] Administrator privileges are required to unregister GubCam Virtual Camera." -ForegroundColor Red
    Write-Host "Please open PowerShell as Administrator and re-run: .\scripts\uninstall_vcam.ps1" -ForegroundColor Yellow
    exit 1
}

$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
$ringPath = ""

# Read existing registration metadata from HKLM:\SOFTWARE\GubCam\VCam
if (Test-Path -Path $RegSubkey) {
    $props = Get-ItemProperty -Path $RegSubkey -ErrorAction SilentlyContinue
    if ($null -ne $props) {
        if ([string]::IsNullOrWhiteSpace($DllPath) -and ($props.PSObject.Properties.Name -contains "DllPath")) {
            $DllPath = [string]$props.DllPath
        }
        if ($props.PSObject.Properties.Name -contains "RingPath") {
            $ringPath = [string]$props.RingPath
        }
    }
}

# Fallback DLL lookup if registry entry was missing or empty
if ([string]::IsNullOrWhiteSpace($DllPath)) {
    $candidates = @(
        (Join-Path $PSScriptRoot "..\windows_vcam.dll"),
        (Join-Path $repoRoot "windows_vcam.dll"),
        (Join-Path $repoRoot "dist\windows\windows_vcam.dll"),
        (Join-Path $repoRoot "build\target\release\windows_vcam.dll"),
        (Join-Path $repoRoot "build\target\debug\windows_vcam.dll")
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $DllPath = $candidate
            break
        }
    }
}

if ([string]::IsNullOrWhiteSpace($ringPath)) {
    $sysRing = Join-Path $env:ProgramData "GubCam\ipc\vcam_ring.shm"
    if (Test-Path -LiteralPath $sysRing -PathType Leaf) {
        $ringPath = $sysRing
    } else {
        $ringPath = Join-Path $repoRoot ".local_env\ipc\vcam_ring.shm"
    }
}

if (-not $Force) {
    $reply = Read-Host "Unregister GubCam Virtual Camera ($Clsid) and remove '$ringPath'? [y/N]"
    if ($reply -notmatch '^(?i)y(es)?$') {
        Write-Host "Aborted by user." -ForegroundColor Yellow
        exit 0
    }
}

# Unregister COM DLL via regsvr32 synchronously (GUI binary: PowerShell & does not wait or set $LASTEXITCODE)
if (-not [string]::IsNullOrWhiteSpace($DllPath) -and (Test-Path -LiteralPath $DllPath -PathType Leaf)) {
    Write-Host "Unregistering COM server via regsvr32.exe /u /s: $DllPath" -ForegroundColor Cyan
    $regProc = Start-Process -FilePath "regsvr32.exe" -ArgumentList @("/u", "/s", "`"$DllPath`"") -Wait -PassThru
    $regExit = $regProc.ExitCode
    if ($regExit -ne 0) {
        Write-Host "[WARN] regsvr32.exe /u exited with code $regExit; continuing registry cleanup." -ForegroundColor Yellow
    }
} else {
    Write-Host "[WARN] windows_vcam.dll not found on disk; proceeding with registry and ring cleanup." -ForegroundColor Yellow
}

# Remove leftover CLSID key
if (Test-Path -Path $ClsidKey) {
    Write-Host "Removing registry key: $ClsidKey" -ForegroundColor Cyan
    Remove-Item -Path $ClsidKey -Recurse -Force
}

# Remove HKLM:\SOFTWARE\GubCam\VCam
if (Test-Path -Path $RegSubkey) {
    Write-Host "Removing registry key: $RegSubkey" -ForegroundColor Cyan
    Remove-Item -Path $RegSubkey -Recurse -Force
}

# Update installer metadata if present so re-install/status stays accurate
$InstallerKey = "$RootRegKey\Installer"
if (Test-Path -Path $InstallerKey) {
    New-ItemProperty -Path $InstallerKey -Name "VCamInstalled" -Value 0 -PropertyType DWord -Force | Out-Null
}

# Remove HKLM:\SOFTWARE\GubCam if empty
if (Test-Path -Path $RootRegKey) {
    try {
        $childKeys = @(Get-ChildItem -Path $RootRegKey -ErrorAction SilentlyContinue)
        $rootItem = Get-Item -Path $RootRegKey -ErrorAction Stop
        if ($childKeys.Count -eq 0 -and $rootItem.ValueCount -eq 0) {
            Write-Host "Removing empty registry key: $RootRegKey" -ForegroundColor Cyan
            Remove-Item -Path $RootRegKey -Force -ErrorAction SilentlyContinue
        }
    } catch {
        Write-Host "[WARN] Could not prune ${RootRegKey}: $_" -ForegroundColor Yellow
    }
}

# Remove shared-memory ring file (non-fatal if another app or FrameServer still holds it open)
if (-not [string]::IsNullOrWhiteSpace($ringPath) -and (Test-Path -LiteralPath $ringPath -PathType Leaf)) {
    Write-Host "Removing shared-memory ring file: $ringPath" -ForegroundColor Cyan
    try {
        Remove-Item -LiteralPath $ringPath -Force -ErrorAction Stop
    } catch {
        Write-Host "[WARN] Could not remove ${ringPath} (still in use): $_" -ForegroundColor Yellow
    }
}

# Verify zero leftover registry keys
$leftoverClsid = Test-Path -Path $ClsidKey
$leftoverSubkey = Test-Path -Path $RegSubkey
if ($leftoverClsid -or $leftoverSubkey) {
    Write-Host "[ERROR] Leftover registry entries remain (CLSID=$leftoverClsid, VCam=$leftoverSubkey)." -ForegroundColor Red
    exit 1
}

Write-Host ""
Write-Host "[OK] GubCam Virtual Camera unregistered and cleaned up successfully (zero leftover registry keys)." -ForegroundColor Green
exit 0
