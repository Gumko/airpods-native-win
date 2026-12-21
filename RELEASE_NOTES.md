# AirPods Native for Windows v0.4.2

### Updates
- The About panel now has a **Check for updates** button in place of Releases. You can recheck GitHub without restarting the widget.
- When a newer stable version is available, the button changes to **Download** and opens the latest GitHub release. Installation stays manual.

### Display
- After a live Windows scale change, the first flyout open uses the current monitor DPI. The panel no longer keeps the previous size until a second open.

### Audio
- After a Bluetooth reconnect, the silent WASAPI probe waits longer for the render endpoint to become ready.
- If the advertised mix format is not ready yet, the probe retries and can fall back to shared PCM with the Windows converter.

### Bluetooth
- The WinUSB host now opens associated interfaces on composite radios and routes pipes to the owning handle.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
