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
