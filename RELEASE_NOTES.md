# AirPods Native for Windows v0.4.8

### Installer & Windows Defender compatibility
- Replaced hidden `%TEMP%\service.ps1` (`powershell.exe -ExecutionPolicy Bypass`) setup calls with native Win32 Rust commands inside `airpods-hci-service.exe --setup <prepare|install|ble-only|remove|restore|verify>`. Zero `.ps1` scripts are embedded or executed by the installer.
- Fresh installs no longer spawn any background process during `PrepareToInstall`.
- Added an explicit **Full Tier 1 vs BLE-only** mode selection page in the installer wizard (also supports `/MODE=ble`), allowing zero-driver installs without `usbip-win2` and clean removal of `AirPodsHci` when switching back to BLE-only.
- Switched Inno Setup compression from solid LZMA2 to non-solid ZIP (`Compression=zip`, `SolidCompression=no`) and added full PE publisher/version metadata (`AppPublisher`, `VersionInfo*`) to reduce Defender Cloud ML false positives.
- Added `AirPods-Portable-BLE.zip` (standalone `airpods.exe` + `NOTICE.md`, no installer and no admin rights required) alongside `AirPods-Setup.exe`.
- Clean uninstall now removes `C:\ProgramData\AirPodsWin\last-service-error.txt` and removes `C:\ProgramData\AirPodsWin` when empty.

### Code & Docs
- Eliminated 5 `unused_imports` warnings in `studio_runner.rs` during isolated `audit-regressions.py` runs.
- Updated README security report links and manual Bluetooth recovery command (`airpods-hci-service.exe --setup restore`).

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
