# AirPods Native for Windows v0.4.10

### Audio & HD Mic routing
- Fixed HD Mic capture routing when Windows `Console`, `Multimedia`, and `Communications` capture roles disagree (e.g., `CABLE Output` on one role while the AirPods mic remains active on another).
- Capture is now switched away from AirPods Hands-Free before touching stereo playback or Bluetooth reconnect.
- Stopped repeated `SetDefaultEndpoint` calls on a unified Windows 11 HFP endpoint and added non-PII audio mix/role diagnostics (`HD Mic route` / `Anti-HFP route`, `Studio HD Mic started/stopped`) to `airpods.log`.

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
