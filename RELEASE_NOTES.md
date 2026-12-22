# AirPods Native for Windows v0.4.4

### Taskbar
- The taskbar widget now sizes itself to the visible Windows 11 taskbar frame. On a tablet-optimized taskbar this keeps the widget fully visible when the bar collapses, even if `Shell_TrayWnd` still reports the expanded height.
- Collapsed tablet taskbars use a smaller vertical inset so the two-line battery label stays inside the bar.

### Bluetooth
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
