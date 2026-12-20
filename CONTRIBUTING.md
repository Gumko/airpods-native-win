# Contributing to AirPods Native for Windows 11

Thank you for your interest in improving AirPods Native!

## Development Setup

1. Install [Rust](https://rustup.rs/) (Edition 2024) on Windows 11.
2. Clone the repository:
   ```powershell
   git clone https://github.com/Gumko/airpods-native-win.git
   cd airpods-native-win
   ```
3. Run the verification suite before opening a PR:
   ```powershell
   cargo test --workspace --locked
   cargo clippy --workspace --all-targets --locked -- -D warnings
   .\scripts\aap-proxy-common.Tests.ps1
   ```

## Guidelines

- **Pure Rust & Zero Heavy Runtimes:** Keep the app native (Win32 / Direct2D / WASAPI / WinRT) — no Electron, WebView2, or Python dependencies.
- **Secure Boot First:** Do not introduce unsigned kernel drivers or features that require Test Signing Mode.
- **Privacy:** Never commit real Bluetooth MAC addresses, serial numbers, or personal usernames in tests, logs, or screenshots.
- **Scope:** Keep pull requests focused and include unit tests for any new AAP opcodes, state transitions, or DSP changes.
