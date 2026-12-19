#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Emergency 1-click rollback to restore the native Windows/Qualcomm Bluetooth driver.
.DESCRIPTION
    Stop the proxy with Ctrl+C first. Restore only the saved physical adapter and
    detach only its matching USB/IP import. Verify BTHUSB after recovery.
#>
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot 'aap-proxy-common.ps1')

Write-Host "=== AirPods Tier 1 Emergency Bluetooth Restore ===" -ForegroundColor Cyan
Assert-AirPodsProxyStopped
$exe = Find-AirPodsProxyBinary
if ($exe) {
    & $exe --restore-bluetooth
    if ($LASTEXITCODE -eq 0) {
        Write-Host "Bluetooth successfully restored via airpods-hci-service." -ForegroundColor Green
        exit 0
    }
    Write-Warning "Service restore failed (exit code $LASTEXITCODE)."
}

Write-Host "Running direct PnPUtil fallback..." -ForegroundColor Yellow
$created = $false
$guard = [Threading.Mutex]::new($false, 'Global\AirPodsWinHciProxy', [ref]$created)
try {
    if (-not $created) { throw 'AirPods proxy or driver operation already running.' }
    Assert-AirPodsProxyStopped
    $backupPath = Join-Path $env:ProgramData "AirPodsWin\bt_driver_backup.json"
    $backup = Get-Content -LiteralPath $backupPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $id = [string]$backup.instance_id
    if ($id -notmatch '^USB\\VID_([0-9a-f]{4})&PID_([0-9a-f]{4})(?:&[a-z0-9_]+)*\\[a-z0-9_&.-]+$') {
        throw 'Invalid USB instance ID in Bluetooth backup.'
    }
    $usbId = '{0}:{1}' -f $Matches[1], $Matches[2]
    $device = Get-PnpDevice -PresentOnly -InstanceId $id -ErrorAction SilentlyContinue
    if ($device.Service -eq 'BTHUSB' -and $device.Status -eq 'OK') {
        Write-Host 'Native Bluetooth driver is already active.' -ForegroundColor Green
        return
    }
    if ($device.Service -and $device.Service -ne 'WINUSB') {
        throw "Unexpected driver $($device.Service) on the saved adapter. Leaving it unchanged."
    }

    $usbip = "C:\Program Files\USBip\usbip.exe"
    if (Test-Path -LiteralPath $usbip) {
        $listing = & $usbip port
        if ($LASTEXITCODE -eq 0) {
            $port = Find-AirPodsUsbipPort $listing $usbId
            if ($null -ne $port) {
                & $usbip detach -p $port
                if ($LASTEXITCODE -ne 0) { Write-Warning "USB/IP detach failed on port $port." }
            }
        } else {
            Write-Warning 'Cannot list USB/IP ports. Skipping detach.'
        }
    }

    $pnp = Join-Path $env:SystemRoot 'System32\pnputil.exe'
    if ($device) {
        & $pnp /remove-device $id
        if ($LASTEXITCODE -ne 0) { throw "PnP removal failed (exit code $LASTEXITCODE)." }
    }
    & $pnp /scan-devices
    if ($LASTEXITCODE -ne 0) { throw "PnP rescan failed (exit code $LASTEXITCODE)." }
    for ($i = 0; $i -lt 10; $i++) {
        Start-Sleep -Milliseconds 300
        $device = Get-PnpDevice -PresentOnly -InstanceId $id -ErrorAction SilentlyContinue
        if ($device.Service -eq 'BTHUSB' -and $device.Status -eq 'OK') {
            Write-Host 'Native Bluetooth driver restored.' -ForegroundColor Green
            return
        }
    }
    throw 'The saved adapter did not return to BTHUSB after the rescan.'
} finally {
    $guard.Dispose()
}
