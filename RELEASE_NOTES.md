# AirPods Native for Windows v0.4.12

### WinGet & Silent Installer Compatibility
- Added `skipifsilent` to the post-install `airpods.exe` launch so unattended silent installs (`/VERYSILENT`) do not start a tray process in sandboxed package-manager pipelines.
- Set a locale-independent `UninstallDisplayName=AirPods Native for Windows` so Add/Remove Programs entries stay consistent across Windows display languages and WinGet validation.
- Replaced modal `MsgBox` dialogs in `InitializeUninstall()` with `SuppressibleMsgBox` so unattended silent uninstalls never hang waiting for interactive input.

### Security & Code Signing
- Added a formal SignPath Foundation **Code Signing Policy** section to [`SECURITY.md`](SECURITY.md) covering GitHub-hosted build provenance, first-party signing scope, maintainer approval roles, and privacy guarantees.

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
