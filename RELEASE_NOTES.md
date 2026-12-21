# AirPods Native for Windows v0.4.3

### Installation
- Setup no longer treats every Bluetooth preparation failure as a running console proxy.
- If `airpods-hci-service.exe` is still active, setup now distinguishes the `AirPodsHci` Windows service from a `--run-console` proxy and shows that specific reason.
- Preparation failures keep the actual PowerShell error in the setup dialog and log.

### Bluetooth
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
