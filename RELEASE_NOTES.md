# AirPods Native for Windows v0.4.18

### Studio head tracking and IPC responsiveness
- Retry late RTBuddy directory discovery once after 2.5 seconds on the same pipe, with a fixed 5 second deadline for all models.
- On AirPods Pro 3 (services 14–16), reassert the requested motion rate after 1.25 seconds without a valid Q15 sample during the first 5 seconds; stop and link loss cancel recovery.
- Wake the owning Studio Named Pipe writer immediately after a non-blocking media enqueue (`Thread::unpark`), cutting IPC wake-up jitter while keeping Max 2 service 6 on its 50 Hz timed poll schedule.
- Thanks to [@SakuzyPeng](https://github.com/SakuzyPeng) for [PR #7](https://github.com/Gumko/airpods-native-win/pull/7).

### Spatial Stereo WASAPI latency
- On fast shared-mode endpoints (default device period <= 10 ms), target 20 ms of queued Spatial Stereo audio (capped at buffer capacity) instead of refilling the full 40 ms allocation, so head-pose changes reach the output sooner.
- Retain the original buffer allocation and silent prefill; if the queue ever drains (`padding == 0`), automatically fall back to full buffer depth for the rest of the stream. Voice mode and slower endpoints remain unchanged.
- Thanks to [@SakuzyPeng](https://github.com/SakuzyPeng) for [PR #8](https://github.com/Gumko/airpods-native-win/pull/8).

### Upgrade and known limitations
- Exit the tray widget before upgrading. Full mode requires usbip-win2 and can temporarily disconnect Bluetooth devices. BLE-only mode keeps the native driver.
- Hardware confirmation is still needed for BARROT startup and HD Mic audio quality. MediaTek USB 13D3:3563 remains in BLE mode. The empty-case timeout and reported ANC hiss remain known limitations.
