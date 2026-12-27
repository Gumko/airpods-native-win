# AirPods Native for Windows v0.4.16

### Bluetooth service and recovery
- Verify that the physical adapter can use the Windows inbox WinUSB driver before disconnecting audio. Use the same device-specific driver lookup during installation. A failure during the temporary driver switch now also triggers recovery.
- Limit removal of leftover VMREDIR permissions to the matching Windows security descriptor. Only try disabling and re-enabling a device if Windows explicitly reports that restart is unsupported. Verify the return of the native Bluetooth driver after recovery.
- Keep the service stoppable while it waits for first pairing. Allow a fresh startup timeout once pairing completes. Service status alone does not confirm an active AAP connection.
- Report radio access denials and retain the original startup error alongside recovery errors.

### AirPods Max and taskbar
- Show one battery reading for AirPods Max even in the detailed widget. Mark approximate BLE readings with ≈ and show the reported percentage when an AAP battery sample arrives. Ignore the empty side’s charging flag in single-battery packets. [#4](https://github.com/Gumko/airpods-native-win/issues/4)
- Use a single line when a collapsed tablet taskbar is too short for two rows. Fall back to the monitor work area if Windows does not expose usable tray bounds. [#2](https://github.com/Gumko/airpods-native-win/issues/2)

### Studio diagnostics
- Distinguish the HD Mic request from the first decoded AAC-ELD frame. Record audio routing around stereo resets and distinguish proposed, accepted and rejected AVDTP codec settings. [#3](https://github.com/Gumko/airpods-native-win/issues/3)

### Compatibility and installation
- The BARROT startup issue and audio quality during HD Mic still need confirmation on the affected hardware. The changes do not guarantee a fix for every adapter.
- MediaTek USB 13D3:3563 remains in BLE mode with its native driver. [#1](https://github.com/Gumko/airpods-native-win/issues/1)
- Exit the widget from the tray before upgrading. Full installation requires usbip-win2 and can temporarily disconnect Bluetooth devices. Choose BLE-only or the portable ZIP if you do not need the service.
- The empty-case timeout and the reported ANC hiss remain known limitations.
