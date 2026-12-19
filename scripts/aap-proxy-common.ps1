# Older service builds have no process guard and detach unrelated USB/IP devices.
function Assert-AirPodsProxyStopped {
    if (Get-Process -Name 'airpods-hci-service' -ErrorAction SilentlyContinue) {
        throw 'AirPods proxy is already running. Stop it with Ctrl+C in its own console first.'
    }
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
