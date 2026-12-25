# AirPods Native for Windows v0.4.6

### Audio
- Windows 11 Hands-Free is detected from the active mix format, not only from the device name. Stereo A2DP stays preferred when both endpoints are present.
- Anti-HFP no longer reconnects the headset on every audio poll.
- Turning HD Mic off, or exiting the app, restores the previous Windows recording device.
- Keep-alive and Find My stay off the Hands-Free path.

### Battery and Max
- AirPods Max keep one headset charge and one wear state after AAP ear detection.
- BLE battery nibbles `0xA` through `0xE` are treated as 100%.

### Interface
- AirPods Max no longer show in-ear Find, case popup, case sounds, one-bud ANC, or mic-mode controls.
- Rename accepts up to 60 UTF-8 bytes, so Cyrillic names are limited by length rather than character count.
- The flyout and case popup keep the taskbar anchor and DPI when the widget is hidden or a secondary taskbar is in use.
- A damaged `config.json` is moved aside instead of silently resetting every setting.

### Bluetooth
- After sleep or USB re-enumeration, Tier 1 reopens the current physical adapter and ignores the usbip-win2 virtual radio.
- A clean service stop, crash, or panic restores the native Bluetooth driver when a backup exists.
- A slow first HCI command after usbip attach is retried instead of aborting the whole service.
- If AirPods are not paired yet, the service waits for pairing instead of exiting at startup.

### Updates
- GitHub update checks retry temporary 403, 429, and gateway errors.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
