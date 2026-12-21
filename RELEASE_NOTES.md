# AirPods Native for Windows v0.4.1

### Updates
The widget checks GitHub Releases once at launch. When a newer stable version is available, a moving outline highlights the information button. Open it to see the version and follow the download link. Installation stays manual. The widget still works offline.

### Audio and Studio
- The Bluetooth service now starts automatically at boot to avoid a long BLE-only period and a late audio interruption after sign-in.
- Keeping the earbuds in your ears during a local disconnect or a switch to game mode no longer counts as inserting them again.
- Mute now clears queued voice samples and stays in sync when HD Mic is switched off and back on.
- Motion sensor discovery no longer consumes microphone packets. Stereo recovery runs outside the tracking loop.
- Temporary audio failures trigger a later retry. The app uses the Windows device container to match renamed AirPods when available.
- Find Earbud requires a recent out-of-ear reading and stops if that reading expires.

### Case and settings
- The taskbar widget waits for the tray to finish loading after an Explorer restart before positioning itself.
- The popup uses separate rings when a bud is out and no longer reopens on stereo repair with both buds worn and stale case data.
- Switching pairs clears the previous pair’s telemetry. Cached charge levels no longer rearm low-battery warnings.
- Name entry checks the 60-byte UTF-8 limit before closing. Settings are replaced atomically.

### Installation and limitations
- The service waits for a successful Bluetooth controller command before reporting startup. A stalled controller triggers driver recovery.
- On MediaTek USB 13D3:3563, setup keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
