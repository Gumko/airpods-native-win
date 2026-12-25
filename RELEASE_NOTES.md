# AirPods Native for Windows v0.4.14

### Taskbar Widgets Protocol & CPU Fix
- Fixed ~94% single-core CPU spin in the `taskbar-widgets-v1` thread when running alongside Barograph (`OpenProcess` now requests `PROCESS_SYNCHRONIZE` for waitable handles, falls back without waiting when access is denied, and sleeps on `WAIT_FAILED`) ([issue #5](https://github.com/Gumko/airpods-native-win/issues/5)).
- Reopens `HKCU\Software\TaskbarWidgets\v1` handles and re-publishes `Started`, `Pid`, and last monitor widths if the registry key is deleted while running.

### WinGet Unattended Installer Fix
- Guarded post-install BLE-mode/error and uninstall dialogs with `WizardSilent()` / `UninstallSilent()` so `/SILENT` installs (such as WinGet `silentWithProgress` on Bluetooth-less sandboxes) never hang on a modal box.

### Audio Diagnostics (Issue #3)
- Added non-PII `HCI diag:` logging in `airpods.log` for negotiated A2DP codecs (`AVDTP SET_CONFIGURATION`: AAC bitrate/VBR or SBC bitpool) and `HCI SCO 0x2C` events to diagnose persistent low-bitrate playback reports on AirPods 4 ANC ([issue #3](https://github.com/Gumko/airpods-native-win/issues/3)).

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
