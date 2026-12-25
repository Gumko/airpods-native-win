# AirPods Native for Windows v0.4.5

### Battery
- AirPods Max now show one headset charge. The unused BLE nibble is no longer displayed as a second ear at 0%.

### Studio
- HD Mic keeps stereo A2DP and routes the Windows default capture device to VB-CABLE `CABLE Output`, so apps do not open the AirPods Hands-Free microphone.

### Bluetooth
- After a failed Tier 1 start or a driver restore, the service turns the Bluetooth radio back on if Windows left it off.
- Driver switches for WinUSB and the native Bluetooth stack run quietly and restart the adapter instead of leaving a reboot prompt after boot.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.

### Installation and limitations
- Without usbip-win2, setup uses BLE mode. Install usbip-win2 and run setup again for Tier 1 on compatible hardware.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
