#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Safe elevated launcher for Tier 1 AirPods AAP L2CAP 0x1001 proxy (WinUSB + usbip-win2).
.DESCRIPTION
    1. Verifies hardware & usbip-win2 (Microsoft-signed, Secure Boot stays ON).
    2. Saves original Bluetooth adapter INF backup & arms 3-strike Watchdog.
    3. Temporarily binds ONLY the USB Bluetooth adapter to Windows inbox winusb.inf
       (100% Microsoft-signed, no Zadig, no custom INF, no Test Mode).
    4. Runs airpods-hci-service with optional Wireshark PCAPNG capture.
    5. Verifies that the native Bluetooth driver was restored on Ctrl+C or exit.
.EXAMPLE
    .\scripts\run-aap-proxy.ps1
    .\scripts\run-aap-proxy.ps1 -Pcap
#>
param(
    [switch]$Pcap,
    [switch]$NoPcap,
    [switch]$InstallUsbip
)

$ErrorActionPreference = "Stop"

Write-Host "=== AirPods Tier 1 AAP Proxy Launcher (Secure-Boot-Safe) ===" -ForegroundColor Cyan

. (Join-Path $PSScriptRoot 'aap-proxy-common.ps1')
Assert-AirPodsProxyStopped
$exe = Find-AirPodsProxyBinary
if (-not $exe) {
    throw "Updated proxy not found. Run cargo build --release -p airpods-hci-service"
}

Write-Host "`n[1/3] Checking system status..." -ForegroundColor Yellow
& $exe --status
if ($LASTEXITCODE -ne 0) { throw "Status check failed (exit code $LASTEXITCODE)." }

$usbip = "C:\Program Files\USBip\usbip.exe"
if (-not (Test-Path $usbip)) {
    $cmd = Get-Command usbip.exe -ErrorAction SilentlyContinue
    if ($cmd) { $usbip = $cmd.Source }
}

if (-not (Test-Path $usbip)) {
    Write-Host "`n[!] Microsoft-signed usbip-win2 is not installed yet." -ForegroundColor Yellow
    if (-not $InstallUsbip) {
        $ans = Read-Host "Install vadimgrn.usbip-win2 via winget now? [Y/N]"
        if ($ans -notmatch '^[YyДд]') {
            Write-Host "Aborted. Install manually: winget install --id vadimgrn.usbip-win2" -ForegroundColor Red
            exit 1
        }
    }
    Write-Host "Installing vadimgrn.usbip-win2 via winget..." -ForegroundColor Cyan
    & winget install --id vadimgrn.usbip-win2 --exact --accept-source-agreements --accept-package-agreements
    if ($LASTEXITCODE -ne 0) {
        Write-Error "winget install vadimgrn.usbip-win2 failed (exit code $LASTEXITCODE)."
        exit 1
    }
}

$argsList = @("--run-console", "--auto-takeover")
if ($Pcap -and -not $NoPcap) {
    $pcapDir = Join-Path $env:LOCALAPPDATA "AirPodsWin\pcap"
    New-Item -ItemType Directory -Force -Path $pcapDir | Out-Null
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $pcapFile = Join-Path $pcapDir "aap-$stamp.pcapng"
    $argsList += @("--pcap", $pcapFile)
    Write-Host "`n[2/3] PCAPNG capture enabled: $pcapFile" -ForegroundColor Green
    Write-Warning 'This diagnostic capture can include Bluetooth audio and device identifiers.'
} else {
    Write-Host "`n[2/3] Packet capture off. Use -Pcap for diagnostics."
}

Write-Host "`n[3/3] Starting Tier 1 AAP proxy..." -ForegroundColor Cyan
Write-Host "      Keep this window open while using ANC/Adaptive/<50ms ear sensor." -ForegroundColor Green
Write-Host "      Press Ctrl+C to stop and automatically restore native Bluetooth." -ForegroundColor Yellow
Write-Host "      Emergency manual restore if needed: .\scripts\EMERGENCY-RESTORE-BLUETOOTH.ps1`n" -ForegroundColor DarkGray

$exitCode = 1
Assert-AirPodsProxyStopped
try {
    & $exe @argsList
    $exitCode = $LASTEXITCODE
} finally {
    # Also covers a race with a second launcher while we were checking prerequisites.
    Assert-AirPodsProxyStopped
    Write-Host "`n[watchdog] Checking native Bluetooth driver..." -ForegroundColor Yellow
    & $exe --restore-bluetooth
    if ($LASTEXITCODE -ne 0) {
        throw "Bluetooth restore failed (exit code $LASTEXITCODE). Run .\scripts\EMERGENCY-RESTORE-BLUETOOTH.ps1"
    }
}
if ($exitCode -ne 0) {
    Write-Warning "airpods-hci-service exited with code $exitCode."
    exit $exitCode
}
