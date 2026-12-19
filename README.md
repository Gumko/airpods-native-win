# AirPods Native for Windows 11

**English** | [Русский](README.ru.md)

Ultra-lightweight, 100% pure-Rust native integration for **Apple AirPods** (with first-class **Apple H2** support for **AirPods 5 / 4 / Pro 2 / Pro 3**) on **Windows 11 (24H2–26H2)** — featuring a docked **taskbar widget left of the system tray (`^`)**, Win11 Acrylic flyout, iOS-style case popup, full bidirectional **Apple Accessory Protocol (AAP `0x1001`)** control **without Test Mode and with Secure Boot ON**, and built-in **AAC-ELD HD Microphone & 100 Hz Head Tracking Studio**.

> Built entirely with native Win32, Direct2D, DirectWrite, DWM Acrylic, WASAPI, and WinRT — zero Electron, zero WebView2, zero Python runtime, and zero `explorer.exe` DLL injection.

---

## Key Features

### Taskbar Widget & Native Windows 11 UI
- **Docked Taskbar Widget (left of `^`):** Live Left / Right / Case battery percentages, inline charging indicators (`L⚡ 100% · R 100%`), active Noise Control label, 3 styles (`Compact`, `Minimal`, `Detailed`), auto-docking alongside other widgets, and automatic hiding in fullscreen games.
- **iOS/macOS Case Open Popup:** Smooth layered Direct2D animation triggered on lid open or auto-connect, with live charging rings and instant dismissal on lid close.
- **Native Win11 Acrylic Flyout:** 4 tabs (**Overview**, **H2**, **Studio**, **Settings**), Russian & English UI, dark/light theme & Windows accent color sync, and global hotkeys (`Ctrl+Alt+A` panel, `Ctrl+Alt+P` connect/disconnect, `Ctrl+Alt+N` cycle noise control).

### Full Bidirectional Apple H2 Control (AAP L2CAP `0x1001`, Secure Boot ON)
- **< 50 ms Hardware Ear Detection & 1% Battery Precision** for Left, Right, and Case.
- **Noise Control Modes:** Off, Active Noise Cancellation (ANC), Transparency, and Adaptive Audio with live **Adaptive Noise Level (`0x2E`)** slider (`0%–100%`).
- **H2 Smart Features:** One-Bud ANC (`0x1B`), Unified 1/2-Bud Mode sync, Conversation Awareness (`0x28` + automatic Windows volume ducking), Personalized Volume (`0x26`), Stem Swipe Volume (`0x25`), Hardware Mic Side (`0x01`).
- **Stem & Sound Customization:** Press-and-Hold Listening Mode Cycle (`0x1A`), Multi-Click Speed (`0x17`), Hold Duration (`0x18`), Tone/Chime Volume (`0x1F`), Charging Case Sounds (`0x31`).
- **Device Management:** Rename AirPods in earbud flash (`0x001A`) + in-memory Model Number & Serial Numbers viewer (`0x1D`, never written to disk or logs).
- **1-Click Safe / Game Mode:** Cleanly pauses the AAP L2CAP channel (falling back to passive BLE-only) for strict kernel anti-cheats without dropping Bluetooth audio.

### Audio, Ergonomics & Safety
- **SMTC Auto-Pause & Auto-Resume:** Pauses browsers/media players on ear removal and resumes within 5 minutes (`All Out`, `One Out`, `Off`).
- **Configurable Mute on Ear Removal:** Independent `Off / All Out / One Out` mute toggle for games and apps without SMTC playback controls.
- **Anti-HFP Guard:** Stops Windows from downgrading AirPods stereo A2DP to muffled 16 kHz Hands-Free mono.
- **Find My Earbud (`L` / `R`):** Pure-Rust WASAPI locator chime routed strictly to the AirPods stereo endpoint (never PC speakers) with hearing-safe ramp-in and automatic block/stop if the bud is in-ear.
- **Low-Battery Notifications:** Hysteresis-guarded Windows notifications at `20%` and `10%` (works even when the tray icon is hidden).
- **Zero-Stutter A2DP Handoff:** Softens aggressive Windows BLE active scanning during active playback so removing or inserting a second earbud never causes audio glitches.

### Built-in AirPods Studio (Pure Rust, 0% Idle Overhead)
- **AAC-ELD HD Microphone:** Native `fdk-aac-rs` decoder over AAP `0x58` keeping stereo A2DP playback alive (with optional 95 Hz high-pass, adaptive noise gate, speech AGC, live VU meter, and instant Mute; outputs to VB-CABLE).
- **100 Hz Head Tracking & Spatial Stereo:** Apple RTBuddy IMU (`0x17`) streaming to **OpenTrack** (`UDP 127.0.0.1:4242`) or built-in head-tracked **Spatial Stereo** (ITD/ILD with live stage width `50%–150%` and recenter).

---

## Supported AirPods Models

| Model | Product ID | Embedded Popup Artwork | Feature Support |
| :--- | :---: | :---: | :--- |
| **AirPods 5 (Wireless Case)** | `0x2030` | Yes | **Full H2** *(hardware-verified)* |
| **AirPods 5** | `0x2036` | Yes | H2 *(no swipe volume / case speaker)* |
| **AirPods 4 (ANC)** | `0x201B` | Yes | H2 *(no swipe volume)* |
| **AirPods 4** | `0x2019` | Yes | H2 without ANC |
| **AirPods Pro 3** | `0x2027` | Yes | Full H2 *(excluding PPG heart-rate / hearing aid)* |
| **AirPods Pro 2 (USB-C / Lightning)** | `0x2024` / `0x2014` | Yes | Full H2 |
| **AirPods Pro (1st gen)** | `0x200E` | Yes | Basic + ANC / Transparency |
| **AirPods (1st / 2nd / 3rd gen)** | `0x2002` / `0x200F` / `0x2013` | Yes | Battery, Ear Detection, Auto-Pause, Popup |
| **AirPods Max (USB-C / Lightning)** | `0x201F` / `0x200A` | Vector glyph | Battery, Ear Detection, ANC / Transparency |

---

## Architecture

The workspace consists of 6 pure-Rust crates:

```text
crates/
├── airpods-protocol     # BLE Continuity 0x07, AAP L2CAP 0x1001, RTBuddy IMU, telemetry fusion
├── airpods-transport    # Tier 0 WinRT BLE + PnP + Tier 1 Named Pipe IPC client
├── airpods-audio        # CoreAudio Anti-HFP, SMTC Auto-Pause, Keep-Alive, Find My chime, Studio DSP
├── airpods-app          # Win32 + Direct2D taskbar widget, Acrylic flyout, iOS popup, tray
├── airpods-hci-service  # Isolated Windows SCM service: inbox WinUSB + usbip-win2 HCI/L2CAP MITM proxy
└── airpods-probe        # Read-only CLI diagnostic tool for paired AirPods & BT adapters
```

### Two-Tier Transport (No Test Mode, Secure Boot Stays ON)
1. **Tier 0 (`BleOnly` — zero drivers):** Runs out of the box using WinRT BLE advertisements, Windows PnP, CoreAudio, and SMTC.
2. **Tier 1 (`UsbIpHci` — full AAP):** `airpods-hci-service` temporarily binds the USB Bluetooth radio to Microsoft's built-in inbox `winusb.inf`, proxies all USB traffic locally over `127.0.0.1:3240` to Microsoft-signed [`usbip-win2`](https://github.com/vadimgrn/usbip-win2), and multiplexes only the private AAP L2CAP channel (`PSM 0x1001`) for the paired AirPods. Xbox controllers, mice, keyboards, and A2DP audio pass through untouched.
3. **Safety & 3-Strike Watchdog:** Stopping the service or hitting 3 unclean exits within 10 minutes automatically restores the original OEM Bluetooth driver (`oem*.inf` / `BTHUSB`).

---

## Installation

### Requirements
- **Windows 11** (`24H2–26H2`, x64) with AirPods already paired in Windows Bluetooth settings.
- For **Tier 1 AAP** (ANC, H2 features, `< 50 ms` ear sensors, Studio): install Microsoft-signed [`usbip-win2`](https://github.com/vadimgrn/usbip-win2/releases).
- *(Optional, only for Studio HD Mic / Spatial)*: [VB-CABLE Virtual Audio Device](https://vb-audio.com/Cable/).

### Building from Source
Requirements: [Rust toolchain](https://rustup.rs/) (Edition 2024) and optionally [Inno Setup 6](https://jrsoftware.org/isinfo.php) for the installer.

```powershell
# Run all unit tests (123 tests) and Clippy
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings

# Build release binaries + Inno Setup installer (target\installer\AirPods-Setup.exe)
.\scripts\build-installer.ps1
```

### Emergency Bluetooth Restore
If you ever need to restore your native Bluetooth driver manually, run PowerShell as Administrator:

```powershell
# If installed via AirPods-Setup.exe:
& 'C:\Program Files\AirPodsWin\service.ps1' -Action Restore

# Or directly from the repository:
.\scripts\EMERGENCY-RESTORE-BLUETOOTH.ps1
```

### Diagnostics & Preview
- Logs: `%LOCALAPPDATA%\AirPodsWin\airpods.log` (automatically rotated at 2 MB; never logs MAC addresses or serial numbers) and `%ProgramData%\AirPodsWin\last-service-error.txt`.
- Popup demo preview (no hardware needed):
  ```powershell
  airpods.exe --demo
  airpods.exe --preview-popup --pid=2030 --dark --seated --sequence
  ```

---

## Credits & Licensing

- **Application & service source code:** licensed under the [MIT License](LICENSE).
- **Third-party notices & artwork rights:** see [`crates/airpods-app/assets/NOTICE.md`](crates/airpods-app/assets/NOTICE.md) for the Fraunhofer FDK AAC license (`fdk-aac-rs`) and upstream attribution for popup artwork (`LibrePods`, `AirPodsDesktop`).
- Inspired by the open-source research and engineering of [LibrePods](https://github.com/kavishdevar/librepods), [wpods](https://github.com/FPNDev/wpods), [AirPodsDesktop](https://github.com/SpriteOvO/AirPodsDesktop), [MagicPods](https://github.com/steam3d/MagicPods-Windows), and [windows-taskbar-battery](https://github.com/renanleonel/windows-taskbar-battery).
- Apple and AirPods are trademarks of Apple Inc. This project is an independent open-source utility and is not affiliated with Apple Inc.
