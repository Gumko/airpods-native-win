# AirPods Native for Windows 11 — v0.4.0

Initial public release of 100% pure-Rust native **Apple AirPods** (first-class **Apple H2 / AirPods 5 / 4 / Pro 2 / Pro 3**) integration for **Windows 11 (24H2–26H2)**.

## Highlights
- **Docked Taskbar Widget (left of system tray `^`)** — live L/R/Case battery, inline charging bolts (`L⚡ 100% · R 100%`), active Noise Control mode, 3 styles, auto-hide in fullscreen games.
- **Native Win11 Acrylic Flyout & iOS Case Popup** — 4 tabs (**Overview**, **H2**, **Studio**, **Settings**), English & Russian UI, dark/light theme & Windows accent sync.
- **Full Bidirectional Apple H2 AAP (`0x1001`) with Secure Boot ON & No Test Mode** — `< 50 ms` ear detection, 1% battery precision, ANC / Transparency / Adaptive Audio + live Adaptive Noise Level (`0x2E`), One-Bud ANC (`0x1B`), Unified 1/2-Bud Mode, Conversation Awareness (`0x28` + auto-ducking), Personalized Volume (`0x26`), Stem Swipe Volume (`0x25`), Stem Cycle (`0x1A`), Click Speed (`0x17`), Hold Duration (`0x18`), Tone Volume (`0x1F`), Case Sounds (`0x31`), Rename (`0x001A`), and in-memory Serials viewer (`0x1D`).
- **1-Click Safe / Game Mode** — pauses AAP L2CAP for strict kernel anti-cheats without dropping Bluetooth audio.
- **Audio & Quality of Life** — SMTC Auto-Pause, independent Mute-on-removal (`Off / All Out / One Out`), Anti-HFP Guard, Find My Earbud (`L` / `R`) WASAPI chime, Low-Battery Windows notifications (`20% / 10%`), and zero-stutter A2DP earbud switching.
- **Built-in AirPods Studio (100% Rust, 0% idle overhead)** — native AAC-ELD HD Microphone (`fdk-aac-rs`) + 100 Hz Apple RTBuddy Head Tracking (OpenTrack UDP `:4242` & Spatial Stereo).

## Requirements
- Windows 11 x64 (`24H2–26H2`) with AirPods paired in Windows Bluetooth settings.
- For Tier 1 AAP (ANC / H2 / `< 50 ms` sensors / Studio): Microsoft-signed [usbip-win2](https://github.com/vadimgrn/usbip-win2/releases).
- Optional (Studio HD Mic / Spatial only): [VB-CABLE](https://vb-audio.com/Cable/).
