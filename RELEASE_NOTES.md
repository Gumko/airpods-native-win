# AirPods Native for Windows v0.4.15

### Full Tier 1 Installer & Intel Bluetooth Recovery (Issue #4)
- **Fixed `ChangeServiceConfigW failed (0x80070006)`:** `run_install_or_verify` now borrows `&ScHandleGuard` across all SCM calls instead of dropping the guard on `.expect(...).0`, clears stale `last-service-error.txt` before startup, and logs rollback errors to stderr instead of swallowing them ([issue #4](https://github.com/Gumko/airpods-native-win/issues/4)).
- **Fixed inbox `winusb.inf` enumeration on Intel `8087:0029`:** `bind_adapter_to_inbox_winusb` now runs a read-only preflight before clearing the Bluetooth class and enumerates `winusb.inf` at the device-info-set level (`None`, matching `--probe-winusb-inf`) so `Class_E0` adapters without MS OS compatible IDs expose `USB\MS_COMP_VMREDIR`.
- **Cleared `VMREDIR` admin-only `Security` DACL on restore:** `restore_original_bluetooth_driver` now removes lingering `SPDRP_SECURITY` / `SPDRP_SECURITY_SDS` properties left by `winusb.inf` (`D:P(A;;GA;;;BA)(A;;GA;;;SY)`), recreates the devnode when needed so standard users regain Bluetooth access, and logs `ensure_bluetooth_radio_on()` failures instead of ignoring them.
- **Win11 26H2 adapter restart fallback:** `finish_driver_install` falls back to `pnputil /disable-device` + `/enable-device` when `/restart-device` returns exit code `50` (`ERROR_NOT_SUPPORTED`).

### Audio Diagnostics (Issue #3)
- Track AVDTP signaling channel disconnects (`L2CAP_DISCONN_REQ` / `L2CAP_DISCONN_RSP`) so post-reset `AVDTP SET_CONFIGURATION` codec re-negotiations are logged under `HCI diag:` as well ([issue #3](https://github.com/Gumko/airpods-native-win/issues/3)).

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
