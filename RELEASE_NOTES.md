# AirPods Native for Windows v0.4.7

### Taskbar widget & Explorer stability
- Standard non-touch desktop taskbars no longer query Windows UI Automation (`TaskbarFrame`) on every 350 ms poll, reducing cross-process UIA calls into `explorer.exe` to zero.
- Touch and tablet taskbars reuse a single cached `IUIAutomation` element and throttle `TaskbarFrame` lookups to once every 2 seconds instead of walking `Shell_TrayWnd` descendants on every tick.
- Compact taskbar widget now displays `Out of ear` (`Вне уха`) instead of `OFF` (`Выкл`) when an active earbud is out of the ear with listening mode off.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
