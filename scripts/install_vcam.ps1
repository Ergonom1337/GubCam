<#
.SYNOPSIS
    Registers the GubCam Virtual Camera COM DLL (windows_vcam.dll) and prepares the IPC shared-memory ring.

.DESCRIPTION
    Transparent, manual helper script for GubCam Stage 4 Windows 11 Media Foundation Virtual Camera.
    - Verifies Administrator elevation before making any system change.
    - Locates windows_vcam.dll (-DllPath, or dist\windows\, build\target\release\, build\target\debug\).
    - Creates the shared IPC folder (<ProjectRoot>\.local_env\ipc\ by default, or %ProgramData%\GubCam\ipc\ with -SystemData)
      and pre-creates vcam_ring.shm (37,328,896 bytes: 4096-byte header + 3 x 12,441,600-byte 4K NV12 slots).
    - Grants Read+Execute ACL on windows_vcam.dll to NT AUTHORITY\LOCAL SERVICE (*S-1-5-19) and
      ALL APPLICATION PACKAGES (*S-1-15-2-1), and Modify ACL on the IPC folder and vcam_ring.shm
      to LOCAL SERVICE (*S-1-5-19) and INTERACTIVE (*S-1-5-4) so Session 0 Windows Camera Frame
      Server and UWP/Store apps can load the DLL and map vcam_ring.shm.
    - Writes HKLM:\SOFTWARE\GubCam\VCam (RingPath, DllPath).
    - Registers windows_vcam.dll via regsvr32.exe /s and verifies the CLSID InprocServer32 registry entry.
#>

[CmdletBinding()]
param(
    [string]$DllPath = "",
    [switch]$SystemData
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
    if ($SystemData) {
        $fwdArgs += "-SystemData"
    }
    & $sysNativePs @fwdArgs
    exit $LASTEXITCODE
}

$Clsid = "{D8B5E7A1-4C3F-4E9A-9B2D-7F1C6A8E5D01}"
$RegSubkey = "HKLM:\SOFTWARE\GubCam\VCam"
$ClsidKey = "HKLM:\SOFTWARE\Classes\CLSID\$Clsid"
$InprocKey = "$ClsidKey\InprocServer32"
$RingTotalBytes = 37328896

# Check Administrator elevation
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "[ERROR] Administrator privileges are required to register GubCam Virtual Camera." -ForegroundColor Red
    Write-Host "Please open PowerShell as Administrator and re-run: .\scripts\install_vcam.ps1" -ForegroundColor Yellow
    exit 1
}

$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path

# Locate windows_vcam.dll
if ([string]::IsNullOrWhiteSpace($DllPath)) {
    $candidates = @(
        (Join-Path $PSScriptRoot "..\windows_vcam.dll"),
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

if ([string]::IsNullOrWhiteSpace($DllPath) -or -not (Test-Path -LiteralPath $DllPath -PathType Leaf)) {
    Write-Host "[ERROR] Could not locate windows_vcam.dll." -ForegroundColor Red
    Write-Host "Checked:" -ForegroundColor Yellow
    Write-Host "  - dist\windows\windows_vcam.dll" -ForegroundColor Yellow
    Write-Host "  - build\target\release\windows_vcam.dll" -ForegroundColor Yellow
    Write-Host "  - build\target\debug\windows_vcam.dll" -ForegroundColor Yellow
    Write-Host "Build windows-vcam first or pass -DllPath <path\to\windows_vcam.dll>." -ForegroundColor Yellow
    exit 1
}

$resolvedDll = (Resolve-Path -LiteralPath $DllPath).Path
Write-Host "Using DLL: $resolvedDll" -ForegroundColor Cyan

# Warn if DLL is located inside a user profile directory where Session 0 LOCAL SERVICE may lack traverse rights
if ($env:USERPROFILE -and $resolvedDll.StartsWith($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase)) {
    Write-Host "[WARN] windows_vcam.dll resides under USERPROFILE ($env:USERPROFILE)." -ForegroundColor Yellow
    Write-Host "       Session 0 Windows Camera Frame Server (LOCAL SERVICE) may be blocked from traversing user folders." -ForegroundColor Yellow
    Write-Host "       If apps fail to open GubCam Virtual Camera, copy the DLL to a shared path (e.g. C:\Program Files\GubCam\) and re-run with -DllPath." -ForegroundColor Yellow
}

# Prepare shared IPC folder and vcam_ring.shm
$useSystemData = $SystemData -or
    (-not [string]::IsNullOrWhiteSpace($env:ProgramFiles) -and $resolvedDll.StartsWith($env:ProgramFiles, [StringComparison]::OrdinalIgnoreCase)) -or
    (-not (Test-Path -LiteralPath (Join-Path $repoRoot "Cargo.toml") -PathType Leaf))
if ($useSystemData) {
    $ipcDir = Join-Path $env:ProgramData "GubCam\ipc"
} else {
    $ipcDir = Join-Path $repoRoot ".local_env\ipc"
}

if (-not (Test-Path -LiteralPath $ipcDir -PathType Container)) {
    New-Item -Path $ipcDir -ItemType Directory -Force | Out-Null
}
$resolvedIpcDir = (Resolve-Path -LiteralPath $ipcDir).Path
$ringPath = Join-Path $resolvedIpcDir "vcam_ring.shm"

Write-Host "Preparing shared IPC ring: $ringPath ($RingTotalBytes bytes) ..." -ForegroundColor Cyan
$fs = $null
try {
    $fs = [System.IO.File]::Open($ringPath, [System.IO.FileMode]::OpenOrCreate, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::ReadWrite)
    if ($fs.Length -ne $RingTotalBytes) {
        $fs.SetLength([int64]$RingTotalBytes)
    }
} finally {
    if ($null -ne $fs) {
        $fs.Dispose()
    }
}

# Grant ACLs for Session 0 LOCAL SERVICE (*S-1-5-19), ALL APPLICATION PACKAGES (*S-1-15-2-1),
# and interactive desktop users (*S-1-5-4)
Write-Host "Granting Read+Execute ACL to LOCAL SERVICE (*S-1-5-19), ALL APPLICATION PACKAGES (*S-1-15-2-1), and Users (*S-1-5-32-545) on DLL ..." -ForegroundColor Cyan
& icacls.exe "$resolvedDll" /grant "*S-1-5-19:(RX)" "*S-1-15-2-1:(RX)" "*S-1-5-32-545:(RX)" | Out-Host
if ($LASTEXITCODE -ne 0) {
    Write-Host "[ERROR] icacls failed on $resolvedDll (exit code $LASTEXITCODE)." -ForegroundColor Red
    exit $LASTEXITCODE
}

if ($useSystemData) {
    $parentDataDir = Join-Path $env:ProgramData "GubCam"
    if (Test-Path -LiteralPath $parentDataDir -PathType Container) {
        & icacls.exe "$parentDataDir" /grant "*S-1-5-19:(RX)" "*S-1-15-2-1:(RX)" | Out-Host
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[ERROR] icacls failed on $parentDataDir (exit code $LASTEXITCODE)." -ForegroundColor Red
            exit $LASTEXITCODE
        }
    }
}

Write-Host "Granting Modify ACL to LOCAL SERVICE (*S-1-5-19), INTERACTIVE (*S-1-5-4), Users (*S-1-5-32-545), and Read to ALL APPLICATION PACKAGES (*S-1-15-2-1) on IPC folder and ring ..." -ForegroundColor Cyan
& icacls.exe "$resolvedIpcDir" /grant "*S-1-5-19:(OI)(CI)M" "*S-1-5-4:(OI)(CI)M" "*S-1-5-32-545:(OI)(CI)M" "*S-1-15-2-1:(OI)(CI)R" | Out-Host
if ($LASTEXITCODE -ne 0) {
    Write-Host "[ERROR] icacls failed on $resolvedIpcDir (exit code $LASTEXITCODE)." -ForegroundColor Red
    exit $LASTEXITCODE
}

& icacls.exe "$ringPath" /grant "*S-1-5-19:(M)" "*S-1-5-4:(M)" "*S-1-5-32-545:(M)" "*S-1-15-2-1:(R)" | Out-Host
if ($LASTEXITCODE -ne 0) {
    Write-Host "[ERROR] icacls failed on $ringPath (exit code $LASTEXITCODE)." -ForegroundColor Red
    exit $LASTEXITCODE
}

# Write HKLM:\SOFTWARE\GubCam\VCam configuration
Write-Host "Writing registry configuration at $RegSubkey ..." -ForegroundColor Cyan
if (-not (Test-Path -Path $RegSubkey)) {
    New-Item -Path $RegSubkey -Force | Out-Null
}
New-ItemProperty -Path $RegSubkey -Name "RingPath" -Value $ringPath -PropertyType String -Force | Out-Null
New-ItemProperty -Path $RegSubkey -Name "DllPath" -Value $resolvedDll -PropertyType String -Force | Out-Null

# Register COM DLL via regsvr32 synchronously (GUI binary: PowerShell & does not wait or set $LASTEXITCODE)
Write-Host "Registering COM server via regsvr32.exe /s ..." -ForegroundColor Cyan
$regProc = Start-Process -FilePath "regsvr32.exe" -ArgumentList @("/s", "`"$resolvedDll`"") -Wait -PassThru
$regExit = $regProc.ExitCode
if ($regExit -ne 0) {
    Write-Host "[ERROR] regsvr32.exe failed with exit code $regExit." -ForegroundColor Red
    exit $regExit
}

# Verify CLSID registration
if (-not (Test-Path -Path $InprocKey)) {
    Write-Host "[ERROR] Verification failed: $InprocKey was not created by regsvr32." -ForegroundColor Red
    exit 1
}

if ($useSystemData -and (Test-Path -Path "HKLM:\SOFTWARE\GubCam\Installer")) {
    New-ItemProperty -Path "HKLM:\SOFTWARE\GubCam\Installer" -Name "VCamInstalled" -Value 1 -PropertyType DWord -Force | Out-Null
}

$inprocVal = (Get-ItemProperty -Path $InprocKey)."(default)"
Write-Host ""
Write-Host "[OK] GubCam Virtual Camera registered successfully." -ForegroundColor Green
Write-Host "     CLSID:          $Clsid"
Write-Host "     InprocServer32: $inprocVal"
Write-Host "     RingPath:       $ringPath"
Write-Host "     Config Key:     $RegSubkey"
Write-Host "Launch GubCam and toggle 'Virtual Camera' ON to start streaming to Windows Camera Frame Server." -ForegroundColor Green
