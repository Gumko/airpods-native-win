# AirPods Native for Windows v0.4.17

### AirPods Max 2
- Recognize Max 2 (0x202D) as one headset. Display one battery level and expose supported H2 controls.
- Request 50 Hz head tracking on verified RTBuddy service 6. Services 14–16 retain their 100 Hz rate. Studio displays the requested rate.
- Thanks to [@SakuzyPeng](https://github.com/SakuzyPeng) for implementing and testing Max 2 support in [PR #6](https://github.com/Gumko/airpods-native-win/pull/6).

### Bluetooth and playback
- Avoid competing connection requests when opening the case and recover from expired retries after sleep.
- Improve headset wear detection, ignore incomplete battery reports and keep the last valid ANC and H2 settings when a response is malformed.
- Keep case readings separate for identically named pairs when Windows provides device identifiers. Preserve live charging indications.
- Improve hands-free endpoint detection and avoid resuming a media session when its application cannot be identified.

### Studio and diagnostics
- Fix silence when a Studio audio buffer contains exactly the requested frames. Recover head tracking after switching earbuds during a large turn.
- Improve Bluetooth adapter matching, codec diagnostics and service shutdown. Limit incomplete IPC messages and ignore invalid sensor readings.

### Upgrade and known limitations
- Exit the tray widget before upgrading. Full mode requires usbip-win2 and can temporarily disconnect Bluetooth devices. BLE-only mode keeps the native driver.
- Hardware confirmation is still needed for BARROT startup and HD Mic audio quality. MediaTek USB 13D3:3563 remains in BLE mode. The empty-case timeout and reported ANC hiss remain known limitations.
