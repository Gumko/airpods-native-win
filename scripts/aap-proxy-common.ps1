# Older service builds have no process guard and detach unrelated USB/IP devices.
function Get-AirPodsHciProcessKind([string]$CommandLine) {
    if ([string]::IsNullOrWhiteSpace($CommandLine)) { return 'unknown' }
    if ($CommandLine -match '(^|[\s"])--run-console([\s"]|$)') { return 'console' }
    if ($CommandLine -match '(^|[\s"])--service([\s"]|$)') { return 'service' }
    return 'unknown'
}

function Get-AirPodsHciProcesses {
    @(Get-CimInstance -ClassName Win32_Process -Filter "Name = 'airpods-hci-service.exe'" -ErrorAction SilentlyContinue)
}

function Get-AirPodsHciServicePid {
    $svc = Get-CimInstance -ClassName Win32_Service -Filter "Name = 'AirPodsHci'" -ErrorAction SilentlyContinue
    if ($svc -and $svc.ProcessId) { return [int]$svc.ProcessId }
    return 0
}

function Get-AirPodsHciStopHint {
    $procs = @(Get-AirPodsHciProcesses)
    if ($procs.Count -eq 0) {
        if (Get-Process -Name 'airpods-hci-service' -ErrorAction SilentlyContinue) {
            return 'airpods-hci-service.exe is still running. Close it, then retry.'
        }
        return $null
    }
    $servicePid = Get-AirPodsHciServicePid
    $kinds = @(
        $procs | ForEach-Object {
            if ($servicePid -and $_.ProcessId -eq $servicePid) { 'service' }
            else { Get-AirPodsHciProcessKind $_.CommandLine }
        } | Select-Object -Unique
    )
    if ($kinds -contains 'console') {
        return 'The AirPods console proxy is still running. Press Ctrl+C in that console, then retry.'
    }
    if ($kinds -contains 'service') {
        return 'The AirPods Bluetooth service is still running. Stop the AirPodsHci service, then retry.'
    }
    return 'airpods-hci-service.exe is still running. Close it, then retry.'
}

function Assert-AirPodsProxyStopped {
    $hint = Get-AirPodsHciStopHint
    if ($hint) { throw $hint }
}

function Find-AirPodsProxyBinary {
    foreach ($profileName in 'release', 'debug') {
        $exe = Join-Path $PSScriptRoot "..\target\$profileName\airpods-hci-service.exe"
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            $usage = & $exe --help
            if ($LASTEXITCODE -eq 0 -and $usage -match 'scoped USB/IP') {
                return $exe
            }
            Write-Warning "Skipping older service without scoped USB/IP cleanup at $exe."
        }
    }
}

# Used only for recovery when the service executable is missing or fails.
# Match the same adapter and URI in one usbip-win2 record, like the Rust watchdog.
function Find-AirPodsUsbipPort([string[]]$Listing, [string]$UsbId) {
    $found = $null
    $port = $null
    $idMatches = $false
    foreach ($line in $Listing) {
        $line = $line.Trim()
        if ($line.StartsWith('Port ')) {
            $idMatches = $false
            $port = $null
            if ($line -match '^Port ([0-9]{1,3}):') { $port = [int]$Matches[1] }
        } elseif ($line.StartsWith('-> usbip://')) {
            if ($idMatches -and $line -ceq '-> usbip://127.0.0.1:3240/1-1') {
                if ($port -lt 1 -or $port -gt 255 -or $null -ne $found) {
                    throw 'Invalid or ambiguous AirPods USB/IP port. Refusing to detach.'
                }
                $found = $port
            }
            $port = $null
            $idMatches = $false
        } elseif ($line.EndsWith(" ($UsbId)", [StringComparison]::OrdinalIgnoreCase)) {
            $idMatches = $true
        }
    }
    return $found
}
