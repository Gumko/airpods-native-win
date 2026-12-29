#Requires -RunAsAdministrator
param([Parameter(Mandatory)][ValidateSet('Prepare','Install','Remove','Restore','Verify','BleOnly')][string]$Action)
$ErrorActionPreference = 'Stop'
$name = 'AirPodsHci'
$root = Join-Path $env:ProgramFiles 'AirPodsWin'
$exe = Join-Path $root 'airpods-hci-service.exe'
$sc = Join-Path $env:SystemRoot 'System32\sc.exe'
$state = Join-Path $env:ProgramData 'AirPodsWin'
$service = Get-Service -Name $name -ErrorAction SilentlyContinue
if ($service) {
    $bin = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$name").ImagePath
    if ($bin -ne ('"' + $exe + '" --service')) { throw 'Another service owns AirPodsHci.' }
}
function Invoke-ScChecked {
    & $sc @args
    if ($LASTEXITCODE) {throw "sc.exe $args failed ($LASTEXITCODE)"}
}
$common = Join-Path $PSScriptRoot 'aap-proxy-common.ps1'
if (!(Test-Path -LiteralPath $common -PathType Leaf)) { throw 'Missing aap-proxy-common.ps1 next to service.ps1.' }
. $common
function Wait-ProxyExit {
    for ($i=0; $i -lt 150; $i++) {
        if (!(Get-AirPodsHciStopHint)) { return }
        Start-Sleep -Milliseconds 100
    }
    $hint = Get-AirPodsHciStopHint
    if ($hint) { throw $hint }
}
function Restore-NativeBluetooth([switch]$ForCleanup) {
    if ($ForCleanup) {
        # Match the installer's handling of a user-disabled native adapter.
        & $exe --setup prepare
    } else {
        & $exe --restore-bluetooth
    }
    if ($LASTEXITCODE) {throw 'Could not verify native Bluetooth. Recovery files have been retained.'}
}
if ($Action -notin @('Install','Verify')) {
    if ($service -and $service.Status -ne 'Stopped') {
        $service.Stop()
        $service.WaitForStatus('Stopped',[TimeSpan]::FromSeconds(60))
    }
    Wait-ProxyExit
    if ($service -or $Action -eq 'Restore') { Restore-NativeBluetooth -ForCleanup:($Action -ne 'Restore') }
    if ($Action -in @('Remove','BleOnly') -and $service) { Invoke-ScChecked delete $name }
    if ($Action -eq 'Remove') {
        $lastErr = Join-Path $state 'last-service-error.txt'
        if (Test-Path -LiteralPath $lastErr -PathType Leaf) {
            Remove-Item -LiteralPath $lastErr -Force -ErrorAction SilentlyContinue
        }
        if ((Test-Path -LiteralPath $state -PathType Container) -and -not (Get-ChildItem -LiteralPath $state -Force -ErrorAction SilentlyContinue)) {
            Remove-Item -LiteralPath $state -Force -ErrorAction SilentlyContinue
        }
    }
    exit 0
}

Wait-ProxyExit
if ($PSScriptRoot -ne $root -or !(Test-Path $exe -PathType Leaf)) {throw 'Unexpected application directory.'}
# Keep native Bluetooth and the BLE widget usable when Tier 1 is unavailable.
& $exe --check-adapter
$check = $LASTEXITCODE
if ($check -notin @(0,20,22)) { throw "Adapter preflight failed ($check)." }
if ($check -ne 0 -or !(Test-Path "$env:ProgramFiles\USBip\usbip.exe" -PathType Leaf)) {
    if ($service) { Invoke-ScChecked config $name start= demand }
    if ($check -ne 0) { exit $check }
    exit 21
}
# A privileged service must never write through a user-owned backup or junction.
if (!(Test-Path -LiteralPath $state)) { New-Item -ItemType Directory -Path $state | Out-Null }
foreach ($path in @($root,$state,"$state\bt_driver_backup.json","$state\last-service-error.txt")) {
    if (!(Test-Path -LiteralPath $path)) {continue}
    $item = Get-Item -LiteralPath $path -Force
    $owner = (Get-Acl -LiteralPath $path).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $owner -notin @('S-1-5-18','S-1-5-32-544')) {
        throw "Untrusted service path: $path"
    }
}
$acl = Get-Acl -LiteralPath $state
$acl.SetSecurityDescriptorSddlForm('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)',[System.Security.AccessControl.AccessControlSections]::Access)
Set-Acl -LiteralPath $state -AclObject $acl
if (!$service) {
    New-Service -Name $name -BinaryPathName ('"' + $exe + '" --service') -DisplayName 'AirPods Bluetooth' -StartupType Manual | Out-Null
}
$service = Get-Service -Name $name
try {
    # Delayed start leaves the widget in BLE mode and interrupts audio after login.
    Invoke-ScChecked config $name start= auto
    Invoke-ScChecked failure $name reset= 600 actions= restart/4000/restart/12000/run/4000 command= ('\"' + $exe + '\" --restore-bluetooth')
    Invoke-ScChecked failureflag $name 0
    Start-Service -Name $name -ErrorAction Stop
    Start-Sleep -Seconds 2
    $service.Refresh()
    if ($service.Status -ne 'Running') { throw 'Proxy stopped during startup.' }
    if ($Action -eq 'Verify') {
        $service.Stop()
        $service.WaitForStatus('Stopped',[TimeSpan]::FromSeconds(60))
        Wait-ProxyExit
        Restore-NativeBluetooth
        Start-Service -Name $name -ErrorAction Stop
        Write-Output 'Verified SCM start, stop, native driver and restart'
    }
} catch {
    $failure = $_
    Invoke-ScChecked config $name start= demand
    Wait-ProxyExit
    Restore-NativeBluetooth
    $report = Join-Path $state 'last-service-error.txt'
    if (Test-Path -LiteralPath $report -PathType Leaf) {
        Write-Output (Get-Content -LiteralPath $report -First 1)
    }
    throw $failure
}
