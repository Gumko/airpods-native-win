# AirPods Native for Windows v0.4.11

### AirPods Studio HD Mic & A2DP stereo
- Added an automatic A2DP transport reset ~800 ms after `0x58` HD Mic start (matching `librepods` PR #655) so AirPods H2 models such as AirPods 4 ANC stay in stereo A2DP while streaming the AAC-ELD microphone, instead of dropping into degraded playback until the mic stops.
- The start reset cancels cleanly if HD Mic is turned off early, never overlaps the stop reset, and pauses the 3 s mic stall watchdog while A2DP renegotiates.

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
