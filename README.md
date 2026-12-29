# <img src="docs/logo.svg" width="32" height="32" align="absmiddle" alt="AirPods Native for Windows" /> AirPods Native for Windows

**English** | [Русский](README.ru.md)

[![Release](https://img.shields.io/github/v/release/Gumko/airpods-native-win?style=flat-square&color=38bdf8)](https://github.com/Gumko/airpods-native-win/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Gumko/airpods-native-win/total?style=flat-square&color=0ea5e9)](https://github.com/Gumko/airpods-native-win/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/Gumko/airpods-native-win/ci.yml?style=flat-square&label=CI)](https://github.com/Gumko/airpods-native-win/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-34d399?style=flat-square)](LICENSE)
[![Platform](https://img.shields.io/badge/Windows%2011-24H2%E2%80%9326H2-0078d4?style=flat-square)](README.md)
[![Pure Rust](https://img.shields.io/badge/Rust-100%25%20Pure%20Rust-f97316?style=flat-square)](Cargo.toml)
[![VirusTotal](https://img.shields.io/badge/VirusTotal-Scan%20Report-22c55e?style=flat-square)](https://www.virustotal.com/gui/file/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)

<p>
  <a href="#quick-start">Quick Start</a> •
  <a href="#features">Features</a> •
  <a href="#comparison">Why AirPods Native</a> •
  <a href="#models">Supported Models</a> •
  <a href="#how-it-works">How It Works</a> •
  <a href="#security">Security</a> •
  <a href="#roadmap">Roadmap</a> •
  <a href="llms.txt">llms.txt</a>
</p>

**Ultra-lightweight 100% pure-Rust native integration for Apple AirPods on Windows 11** — built with native **Win32 + Direct2D + WASAPI + WinRT** (zero Electron, zero WebView2, zero Python, zero `explorer.exe` injection).

AirPods Native brings a docked **taskbar widget left of the system tray (`^`)**, Win11 Acrylic flyout, iOS-style case popup, full bidirectional **Apple H2 AAP (`0x1001`)** control **with Secure Boot ON and no Test Mode**, and a built-in **AAC-ELD HD Microphone & Head Tracking Studio** into one fast native app.

![AirPods Native for Windows — Overview, H2 Controls & Case Popup](docs/screenshot-showcase.png)

<p align="center">
  <img src="docs/popup-preview.gif" width="360" alt="AirPods Native for Windows — Animated 3D Case Open Popup Demo" /><br/>
  <sub><i>Live Direct2D iOS-style case popup: 3D rotation on open → seamless split L/R/Case transition when removing an earbud → instant slide-out on close</i></sub>
</p>

---

<a id="quick-start"></a>
## 🚀 Quick Start (Under 60 Seconds)

### Option 1: One-Line PowerShell (Windows Installer `.exe`)
Download the latest release installer directly from GitHub and launch it (no Rust required):
```powershell
irm https://github.com/Gumko/airpods-native-win/releases/latest/download/AirPods-Setup.exe -OutFile AirPods-Setup.exe; .\AirPods-Setup.exe
```
Or download manually from [**Releases**](https://github.com/Gumko/airpods-native-win/releases/latest) (including the no-admin BLE-only portable archive `AirPods-Portable-BLE.zip`) and verify `SHA256SUMS.txt` (`Get-FileHash .\AirPods-Setup.exe -Algorithm SHA256`).

> **Prerequisites for full Tier 1 AAP (`ANC` / `H2` / `< 50 ms` ear sensors / `Studio`):**
> 1. Pair your AirPods in Windows 11 Bluetooth settings.
> 2. Install Microsoft-signed [**usbip-win2**](https://github.com/vadimgrn/usbip-win2/releases) *(keeps Secure Boot ON and needs no Test Mode)*.
> 3. *(Optional, only for Studio HD Mic / Spatial Stereo)*: install [**VB-CABLE**](https://vb-audio.com/Cable/).

**Compatibility.** Setup keeps the native driver for MediaTek `13D3:3563` and uses BLE battery mode. Full Tier 1 remains unavailable on this adapter. See [issue #1](https://github.com/Gumko/airpods-native-win/issues/1). Without usbip-win2 the widget also uses BLE mode. On compatible hardware, rerun setup after installing usbip-win2.

**Updates.** At launch the widget checks the latest stable release through the GitHub API. A moving outline around ⓘ signals an update. Open that panel and use **Check for updates** to recheck without restarting. If a newer version is available, the button changes to **Download** and opens the latest release page. Installation is manual. The widget continues working offline.

<details>
<summary><b>Option 2: Build from Source or Preview Demo UI (Rust Edition 2024)</b></summary>

```powershell
git clone https://github.com/Gumko/airpods-native-win.git
cd airpods-native-win

# Run all unit tests & strict Clippy check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings

# Build release binaries + Inno Setup installer (target\installer\AirPods-Setup.exe)
.\scripts\build-installer.ps1
```
Preview the UI and animated case popup without AirPods connected:
```powershell
.\target\next\release\airpods.exe --demo
.\target\next\release\airpods.exe --preview-popup --pid=2030 --dark --seated --sequence
```

</details>

---

<a id="features"></a>
## ✨ Features

- **Native Windows 11 Taskbar Widget & Acrylic UI:**
  - **Switch AirPods.** Click the headphone name at the top of the panel or choose **Switch AirPods** in the tray menu. Wake the pair you want, then select its row. The app reconnects its stereo endpoint if needed and makes it the Windows default output. Playback may pause briefly. Start Studio again on the new pair if desired.
  - **Docked left of the system tray (`^`):** live `L / R / Case` percentages, inline charging bolts (`L⚡ 100% · R 100%`), active Noise Control mode badge, 3 layout styles (`Compact`, `Minimal`, `Detailed`), auto-docking alongside other widgets, and automatic hide in fullscreen games.
  - **iOS/macOS Case Open Popup:** smooth layered Direct2D card with model-specific artwork, live charging rings, and instant dismissal when the lid closes.
  - **Win11 Acrylic Flyout:** 4 tabs (**Overview**, **H2**, **Studio**, **Settings**), English & Russian UI, live dark/light theme + Windows accent sync, and global hotkeys (`Ctrl+Alt+A` panel, `Ctrl+Alt+P` connect/disconnect, `Ctrl+Alt+N` cycle noise control).
- **Full Bidirectional Apple H2 Control (AAP L2CAP `0x1001`, Secure Boot ON):**
  - **`< 50 ms` Hardware Ear Detection & 1% Battery Precision** for Left, Right, and Case.
  - **Noise Control Modes:** Off, ANC, Transparency, and Adaptive Audio with live **Adaptive Noise Level (`0x2E`)** slider (`0%–100%`).
  - **H2 Smart Toggles:** One-Bud ANC (`0x1B`), Unified 1/2-Bud Mode sync, Conversation Awareness (`0x28` + automatic Windows volume ducking), Personalized Volume (`0x26`), Stem Swipe Volume (`0x25`), Hardware Mic Side (`0x01`).
  - **Stem & Sound Customization:** Press-and-Hold Listening Mode Cycle (`0x1A`), Multi-Click Speed (`0x17`), Hold Duration (`0x18`), Tone/Chime Volume (`0x1F`), Charging Case Sounds (`0x31`).
  - **Device Info & Rename:** Rename AirPods in earbud flash (`0x001A`) + in-memory Model Number & Case/L/R Serial Numbers (`0x1D`, never logged to disk).
  - **1-Click Safe / Game Mode:** cleanly closes the AAP L2CAP channel (BLE-only fallback) for strict kernel anti-cheats without dropping Bluetooth audio.
- **Built-in AirPods Studio (Pure Rust, 0% Idle Battery Overhead):**
  - **AAC-ELD HD Microphone (`0x58`):** native `fdk-aac-rs` decoder keeping stereo A2DP playback alive (no muffled 16 kHz HFP!), with 95 Hz high-pass filter, adaptive noise gate, speech AGC, live VU meter, and instant Mute (via VB-CABLE).
  - **Head Tracking & Spatial Stereo (`0x17`).** Studio requests 50 Hz on AirPods Max 2 (RTBuddy service 6) and 100 Hz on services 14–16. It sends head angles to **OpenTrack** (`UDP 127.0.0.1:4242`) or uses them for **Spatial Stereo** (ITD/ILD with live `50%–150%` stage width and Recenter).

![AirPods Studio & Settings](docs/screenshot-studio-settings.png)

- **Audio Ergonomics & Reliability:**
  - **SMTC Auto-Pause & Auto-Resume:** pauses browsers/media players on removal and resumes within 5 minutes (`All Out / One Out / Off`).
  - **Independent Mute on Ear Removal:** configurable `Off / All Out / One Out` mute toggle for games and apps without SMTC pause.
  - **Anti-HFP Guard:** prevents Windows from downgrading stereo A2DP to 16 kHz Hands-Free mono, keeping your external PC mic active.
  - **Find My Earbud (`L` / `R`):** pure-Rust WASAPI locator chime routed strictly to the AirPods stereo endpoint (never PC speakers) with gentle ramp-in and automatic block/stop if the bud is in-ear.
  - **Low-Battery Notifications:** hysteresis-guarded Windows alerts at `20%` and `10%` (works even when the tray icon is hidden).
  - **Zero-Stutter A2DP Switching:** softens aggressive Windows BLE active scanning during active audio so removing or inserting a second earbud never causes clicks or dropouts.

---

<a id="comparison"></a>
## ⚖️ Why AirPods Native?

| Capability | AirPods Native (Rust) | MagicPods | wpods | AirPodsDesktop | ntpods |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Secure Boot ON & No Test Mode** | ✅ | ⚠️ Driver caveats | ✅ | ✅ | ❌ Test Mode |
| **Docked Taskbar Widget (left of `^`)** | ✅ | ❌ Tray only | ❌ Tray only | ❌ Tray only | ❌ Tray only |
| **Full H2 AAP (`0x1001` ANC / Adaptive / Stem)** | ✅ | ✅ Paid / closed | ✅ | ❌ BLE only | ✅ |
| **Built-in AAC-ELD HD Mic + head tracking** | ✅ | ❌ | ⚠️ Mic only | ❌ | ⚠️ Mic only |
| **100% Pure Rust + Native Direct2D (Zero Electron/Qt)** | ✅ | ❌ C#/UWP | ❌ C#/.NET | ❌ C++/Qt | ❌ C++ |
| **1-Click Safe / Anti-Cheat Mode + 3-Strike Watchdog** | ✅ | ❌ | ⚠️ Basic | N/A | ❌ |
| **100% Free & Open Source** | ✅ MIT | ❌ Paid parts | ✅ | ✅ | ✅ |

---

<a id="models"></a>
## 🎧 Supported AirPods Models

| Model | Product ID | Embedded Popup Artwork | Feature Support |
| :--- | :---: | :---: | :--- |
| **AirPods 5 (Wireless Case)** | `0x2030` | ✅ | **Full H2** *(hardware-verified)* |
| **AirPods 5** | `0x2036` | ✅ | H2 *(no swipe volume / case speaker)* |
| **AirPods 4 (ANC)** | `0x201B` | ✅ | H2 *(no swipe volume)* |
| **AirPods 4** | `0x2019` | ✅ | H2 without ANC |
| **AirPods Pro 3** | `0x2027` | ✅ | Full H2 *(excluding PPG heart-rate / hearing aid)* |
| **AirPods Pro 2 (USB-C / Lightning)** | `0x2024` / `0x2014` | ✅ | Full H2 |
| **AirPods Pro (1st gen)** | `0x200E` | ✅ | Battery, Ear Detection, ANC / Transparency |
| **AirPods (1st / 2nd / 3rd gen)** | `0x2002` / `0x200F` / `0x2013` | ✅ | Battery, Ear Detection, Auto-Pause, Popup |
| **AirPods Max (USB-C / Lightning)** | `0x201F` / `0x200A` | Vector glyph | Battery, Ear Detection, ANC / Transparency |
| **AirPods Max 2** | `0x202D` | Vector glyph | Single headset battery, wear detection, ANC / Transparency, Adaptive Audio, 50 Hz head tracking |

**AirPods Max battery.** BLE reports charge in 10% steps. The widget marks coarse readings with ≈ and keeps the reported value. Once an AAP battery sample arrives, the widget shows it in 1% steps without ≈.

---

<a id="roadmap"></a>
## 🗺️ Roadmap

- [x] Tier 0 BLE Continuity `0x07` + PnP + CoreAudio Anti-HFP + SMTC Auto-Pause + Native Taskbar Widget
- [x] Tier 1 Secure-Boot-safe AAP L2CAP `0x1001` (`WinUSB` + `usbip-win2` Windows SCM service with 3-Strike Watchdog)
- [x] Full Apple H2 controls (ANC, Adaptive Noise Level, Conversation Awareness, Swipe, Stem Cycle `0x1A`, Speed `0x17`, Hold `0x18`, Tone Volume `0x1F`, Case Sounds `0x31`, Rename `0x001A`, Serials `0x1D`)
- [x] Built-in 100% Rust AirPods Studio (AAC-ELD HD Mic `fdk-aac-rs`, RTBuddy IMU at 50 or 100 Hz, OpenTrack UDP `:4242`, Spatial Stereo)
- [x] Find My Earbud (`L`/`R`) WASAPI chime, Low-Battery Windows notifications, independent Mute-on-removal, Inno Setup installer & CI
- [ ] Optional Custom Transparency / Ambient Noise Reduction DSP tuning (`Headphone Accommodations`)
- [ ] Configurable custom global hotkeys in Settings
- [ ] Dedicated AirPods Max PNG popup artwork

---

## 💡 Common Use Cases & FAQ

**Switching between paired headphones** requires a matching app and Tier 1 service when the proxy is running. Both pairs must use the same adapter. The service releases the previous AAP channel and changes targets without restarting the adapter. Studio stops. Game Mode stays as selected. With the service stopped, the picker changes local monitoring and playback only. The choice lasts for the current session.

If two pairs of the same model are detected, the app ignores anonymous BLE reports for that model for the rest of the session. Battery and wear readings then need the selected pair’s AAP link. Case lid popups from BLE stay off.

Use **Refresh** after pairing in Windows. Only pairs with a verified model, Bluetooth address and unique audio container appear. If the target is asleep or busy on a call, wake it or end the call and retry. Applications pinned to a specific audio device may need their own output changed.

<details>
<summary><b>Click to expand common use cases, gaming safety & Bluetooth recovery</b></summary>

- **Playing games with strict kernel anti-cheats (Vanguard, EAC, FACEIT, BattlEye):** Secure Boot stays ON and Test Mode is never enabled. For extra peace of mind, toggle **Safe / Game Mode** on the **H2** tab — it cleanly closes the AAP L2CAP channel (BLE-only) in 1 click without disconnecting your Bluetooth audio.
- **Using an external desktop microphone to save AirPods battery:** keep **Anti-HFP Guard** ON and leave **Studio → HD Mic** OFF. AirPods stay in high-quality stereo A2DP while Discord/games use your desk mic.
- **Xbox controllers, mice & keyboards on the same Bluetooth adapter:** `airpods-hci-service` intercepts only the paired AirPods ACL handle + private CID `0x7F01`; all other Classic and BLE devices pass through byte-for-byte untouched.
- **Emergency manual Bluetooth driver restore:** stopping `AirPodsHci` restores your OEM Bluetooth driver automatically. To force-restore manually in an Administrator PowerShell:
  ```powershell
  & 'C:\Program Files\AirPodsWin\airpods-hci-service.exe' --setup restore
  # or from repo:
  .\scripts\EMERGENCY-RESTORE-BLUETOOTH.ps1
  ```
- **For AI Agents & Crawlers:** see [llms.txt](llms.txt).

</details>

---

<a id="how-it-works"></a>
## ⚙️ How It Works

AirPods Native separates hardware HCI multiplexing from the desktop UI into two isolated Rust binaries communicating over a strict interactive-user SDDL Named Pipe (`\\.\pipe\airpods-aap-v1`).

```mermaid
flowchart LR
  BT["USB Bluetooth Adapter<br/>(inbox winusb.inf)"] <-->|"WinUSB + 3-Strike Watchdog"| SVC["airpods-hci-service<br/>(Windows SCM Service)"]
  SVC <-->|"USB/IP 127.0.0.1:3240<br/>(Microsoft-signed usbip-win2)"| WIN["Windows BT Stack<br/>(A2DP, Xbox, Mice, BLE)"]
  SVC <-->|"Multiplexed AAP L2CAP 0x1001<br/>Named Pipe IPC (SDDL)"| APP["airpods.exe<br/>(Win32 + Direct2D UI)"]
  APP --> UI["Taskbar Widget · Flyout · iOS Popup"]
  APP --> AUD["WASAPI · SMTC · Anti-HFP · Find My"]
  APP --> STU["AirPods Studio<br/>(AAC-ELD Mic · RTBuddy 50/100 Hz · Spatial)"]
```

1. **Tier 0 (`BleOnly` — zero drivers):** Works standalone using WinRT BLE Continuity `0x07`, Windows PnP, CoreAudio, and SMTC.
2. **Tier 1 (`UsbIpHci` — full AAP):** `airpods-hci-service` binds the USB BT radio to Microsoft's built-in `winusb.inf`, proxies all USB traffic locally over loopback `127.0.0.1:3240` to Microsoft-signed `usbip-win2`, and injects/extracts only the private AAP L2CAP channel (`PSM 0x1001`).
3. **3-Strike Watchdog:** If the service exits cleanly or crashes 3 times within 10 minutes, it automatically restores the backed-up OEM Bluetooth driver (`oem*.inf` / `BTHUSB`).

---

<a id="security"></a>
## 🛡️ Security & Virus Scan Report

> Full verification details: **[SECURITY.md](SECURITY.md)** — every GitHub Release automatically publishes its exact `SHA256SUMS.txt`, VirusTotal scan link, and Hybrid Analysis link on [**Releases**](https://github.com/Gumko/airpods-native-win/releases/latest).

| Audit Criterion | Status | Details |
| :--- | :--- | :--- |
| **Microsoft Defender (`MpCmdRun.exe`)** | ✅ **0 threats found** | Verified clean local scan on `AirPods-Setup.exe` (native Rust `--setup`, zero PowerShell) |
| **VirusTotal** | ✅ **[View Scan Report (`v0.4.18`)](https://www.virustotal.com/gui/file/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)** | Automated upload via `release.yml` (link published on every Release page) |
| **Hybrid Analysis** | ✅ **[View Sandbox Report (`v0.4.18`)](https://hybrid-analysis.com/sample/9730158ea29d627bac34a5d36c95734b6121a2cf8ad6e0bbc50b93ed541f041a)** | Automated Falcon Sandbox submission attached to each Release |
| **Secure Boot & Kernel Integrity** | ✅ **Secure Boot ON** | Zero unsigned kernel drivers, zero Test Signing Mode |
| **SHA-256 (`AirPods-Setup.exe`)** | ✅ **Auto-Verified** | Exact checksum in `SHA256SUMS.txt` on every [**Release**](https://github.com/Gumko/airpods-native-win/releases/latest) |
| **Privacy** | No telemetry | The widget checks GitHub for updates at launch. No audio or device identifiers are sent. |
| **Named Pipe Access Control** | ✅ **Hardened SDDL** | Interactive console user + LocalSystem/Admin only (`IU`/`SY`/`BA`); rejects remote & non-interactive clients |
| **Source Code & Tests** | ✅ **123/Passing** | 100% open Rust workspace, `cargo clippy -- -D warnings` (0 warnings) on Windows CI |

*Note:* Because `AirPods-Setup.exe` is an open-source installer without an EV commercial code-signing certificate, Windows SmartScreen may show an unknown publisher prompt. You can verify `SHA256SUMS.txt` or build directly from source (`.\scripts\build-installer.ps1`).

---

## ⭐ Star History

[![Star History Chart](https://api.star-history.com/svg?repos=Gumko/airpods-native-win&type=Date)](https://www.star-history.com/#Gumko/airpods-native-win&Date)

---

## 🤝 Contributing

Contributions, new AirPods model tests, and bug reports are welcome!
- Read [CONTRIBUTING.md](CONTRIBUTING.md) and our [Code of Conduct](CODE_OF_CONDUCT.md)
- Open a [Bug Report](https://github.com/Gumko/airpods-native-win/issues/new?template=bug_report.yml) or [Feature Request](https://github.com/Gumko/airpods-native-win/issues/new?template=feature_request.yml)

### 🐞 Found a Bug? Attach Logs
1. Open `%LOCALAPPDATA%\AirPodsWin\airpods.log` (automatically rotated at 2 MB; strips serial numbers and Bluetooth MAC addresses).
2. For service issues, also check `%ProgramData%\AirPodsWin\last-service-error.txt` and `airpods-hci-service --status`.
3. Open a [Bug Report](https://github.com/Gumko/airpods-native-win/issues/new?template=bug_report.yml) with your AirPods model, Windows 11 build, and Bluetooth adapter model.

> If **AirPods Native for Windows** made your AirPods feel native on Windows, consider giving the repository a ⭐ — it helps others discover the project!

---

## 🙏 Credits & Analyzed Open-Source Sources

<details>
<summary><b>Community projects, protocols & libraries behind AirPods Native</b></summary>

- [kavishdevar/librepods](https://github.com/kavishdevar/librepods) · [FPNDev/wpods](https://github.com/FPNDev/wpods) · [SpriteOvO/AirPodsDesktop](https://github.com/SpriteOvO/AirPodsDesktop)
- [steam3d/MagicPods-Windows](https://github.com/steam3d/MagicPods-Windows) · [arctumn/ntpods](https://github.com/arctumn/ntpods) · [renanleonel/windows-taskbar-battery](https://github.com/renanleonel/windows-taskbar-battery)
- [vadimgrn/usbip-win2](https://github.com/vadimgrn/usbip-win2) · [elementarystream/fdk-aac-rs](https://github.com/elementarystream/fdk-aac-rs)

</details>

---

## ☕ Support the Project

AirPods Native for Windows is 100% free and open-source. If it made your AirPods work seamlessly on Windows, voluntary donations are greatly appreciated:

| Coin / Network | Address |
| :--- | :--- |
| **USDT (TRC-20)** | `TATdZicvZd18KQ3L8MqtNuw2t9cLL4WmKu` |
| **TON / GRAM** | `UQApB3sRWs_IygkQLdPznIDHQcECTC6AC2oW_wUp1YZPibsx` |
| **Bitcoin (BTC)** | `bc1qa9p2t2fckj7u2ld22yk6xye5du0pg9r80c6n43` |
| **Ethereum (ETH)** | `0xCF6d5504aBb02763bc150011015baDCcfd70FBbd` |

---

## 📄 License

MIT — see [LICENSE](LICENSE). Third-party licenses (`fdk-aac-rs` Fraunhofer FDK AAC) and popup artwork attributions are documented in [`crates/airpods-app/assets/NOTICE.md`](crates/airpods-app/assets/NOTICE.md).

*Apple and AirPods are trademarks of Apple Inc. This project is an independent open-source utility and is not affiliated with Apple Inc.*
