# AirPods Native for Windows v0.4.13

### Taskbar Widgets Protocol & Coexistence
- Added full **Taskbar Widgets protocol v1** (`HKCU\Software\TaskbarWidgets\v1`) support under widget ID `gumko.airpods-native` (`Min = 66`, `Want = 66..156`), including adaptive layout shrinking (`Detailed` → `Compact` → `Minimal`) and `Hidden` support, plus repository manifest `taskbar-widget.json` ([issue #5](https://github.com/Gumko/airpods-native-win/issues/5)).
- Zero UIA overhead when running solo (leader measurement only runs on a background thread when another live protocol widget is present on the same monitor).
- Upgraded the non-protocol fallback scanner (`find_leftmost_sibling_widget_left`) to detect non-Explorer, non-cloaked `GW_CHILD` taskbar widgets (such as Barograph and BatteryHub) up to one-third of the taskbar width.

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
