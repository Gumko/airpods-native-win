# AirPods Native for Windows v0.4.9

### AirPods Max UI polish
- Added a dedicated Direct2D vector over-ear headphones icon for AirPods Max in the flyout header, taskbar widget, and popup fallback.
- Updated AirPods Max wear labels to over-ear wording (`Надеты` / `Сняты` / `В чехле` in Russian; `On Head` / `Off Head` / `In Smart Case` in English), including the noise-control hint and compact taskbar widget (`Сняты` / `Off head`).
- Updated AirPods Max Auto-Pause and Mute-on-Remove labels to `При снятии` / `When Removed` instead of multi-earbud wording.

### Installation and limitations
- Without usbip-win2 (or when BLE-only is selected in setup), AirPods Native runs in BLE mode without touching the Bluetooth driver.
- On MediaTek USB 13D3:3563, setup still keeps the native driver and uses BLE battery mode due to [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Full Tier 1 support on this radio remains unresolved. Do not force WinUSB manually.
- An empty case may stop sending lid data. With both buds worn, the popup dismisses after four seconds without case telemetry.
- A steady hiss with noise cancellation enabled has been reported on Windows. The cause is still under investigation.

Exit the widget from the tray before upgrading. Bluetooth devices may briefly disconnect during installation.
