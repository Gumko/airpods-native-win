# Pure fixture tests. No devices or service executables are accessed.
Describe 'AirPods USB/IP emergency cleanup' {
    BeforeEach {
        . (Join-Path $PSScriptRoot 'aap-proxy-common.ps1')
        $proxyRecord = @(
            'Port 24: device in use at Full Speed(12Mbps)'
            '         Vendor : unknown product (2c7c:0130)'
            '           -> usbip://127.0.0.1:3240/1-1'
            '           -> remote bus/dev: 001/001'
        )
    }
    It 'matches the exact remote endpoint and physical adapter' {
        $unrelated = $proxyRecord -replace '24:', '01:' -replace '/1-1$', '/1-10'
        if ((Find-AirPodsUsbipPort ($unrelated + $proxyRecord) '2C7C:0130') -ne 24) { throw 'Wrong port' }
        if ($null -ne (Find-AirPodsUsbipPort $unrelated '2C7C:0130')) { throw 'Matched wrong bus' }
        if ($null -ne (Find-AirPodsUsbipPort $proxyRecord '2C7C:0131')) { throw 'Matched wrong device' }
    }
    It 'classifies the Windows service separately from a console proxy' {
        if ((Get-AirPodsHciProcessKind '"C:\Program Files\AirPodsWin\airpods-hci-service.exe" --service') -ne 'service') {
            throw 'Service command line was not classified as service'
        }
        if ((Get-AirPodsHciProcessKind 'airpods-hci-service.exe --run-console --auto-takeover') -ne 'console') {
            throw 'Console command line was not classified as console'
        }
        if ((Get-AirPodsHciProcessKind 'airpods-hci-service.exe --restore-bluetooth') -ne 'unknown') {
            throw 'Restore command line was classified too narrowly'
        }
        if ((Get-AirPodsHciProcessKind '') -ne 'unknown') { throw 'Empty command line was classified' }
        $hint = Get-AirPodsHciStopHint
        if ($hint -and $hint -like '*console proxy*' -and (Get-AirPodsHciServicePid) -and -not (@(Get-AirPodsHciProcesses) | Where-Object { (Get-AirPodsHciProcessKind $_.CommandLine) -eq 'console' })) {
            throw 'Running AirPodsHci service was reported as a console proxy'
        }
    }
    It 'never detaches an invalid or ambiguous port' {
        foreach ($bad in @(( $proxyRecord + $proxyRecord ), ( $proxyRecord -replace '24:', '00:' ))) {
            try { Find-AirPodsUsbipPort $bad '2C7C:0130' }
            catch {
                if ($_.Exception.Message -like 'Invalid or ambiguous*') { continue }
                throw
            }
            throw 'Unexpected success'
        }
    }
}
