# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `0.4.x` (`main`) | ✅ |

## Security & Privacy Guarantees

- **Update check.** At launch, and again when you press **Check for updates**, the widget sends one HTTPS GET to `api.github.com/repos/Gumko/airpods-native-win/releases/latest`. GitHub sees the network address and a generic application user agent. The request contains no audio, Bluetooth identifiers, serials, or usage statistics. Version comparison is local. Downloads require a click and open GitHub in the browser. The service uses loopback for USB/IP.
- **Secure Boot & No Test Mode:** Uses only Microsoft's built-in inbox `winusb.inf` and Microsoft-signed `usbip-win2`. Never disables Secure Boot, never enables Test Signing Mode, and never injects DLLs into `explorer.exe`.
- **Hardened IPC:** Named pipe `\\.\pipe\airpods-aap-v1` enforces an explicit SDDL DACL (`LocalSystem`, `Administrators`, and the active interactive console user only) and verifies `WTSGetActiveConsoleSessionId` before granting exclusive Studio mic/IMU streams.
- **No PII in Logs:** Device serial numbers (`0x1D`) and Bluetooth MAC addresses are kept strictly in RAM and excluded from `%LOCALAPPDATA%\AirPodsWin\airpods.log`.
- **3-Strike Watchdog:** Automatic fallback to the original OEM Bluetooth driver (`oem*.inf` / `BTHUSB`) on clean stop or repeated crashes, plus manual recovery via `airpods-hci-service.exe --setup restore` or `scripts/EMERGENCY-RESTORE-BLUETOOTH.ps1`.
- **Release Integrity:** Every GitHub Release built via `.github/workflows/release.yml` automatically publishes `SHA256SUMS.txt` and submits `AirPods-Setup.exe` to **VirusTotal** and **Hybrid Analysis** (when `VT_API_KEY` / `HA_API_KEY` repository secrets are configured), in addition to local Microsoft Defender (`MpCmdRun.exe`) verification.

## Code Signing Policy

- **Build Provenance:** Official release binaries (`airpods.exe`, `airpods-hci-service.exe`, and `AirPods-Setup.exe`) are compiled and packaged exclusively on GitHub-hosted `windows-latest` runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) from verified `v*` release tags in `Gumko/airpods-native-win`.
- **Signing Scope:** Only first-party open-source executables and installers built directly from this repository's MIT-licensed source code are covered. Third-party tools or externally built binaries (such as `usbip-win2` or `VB-CABLE`) are never submitted for signing.
- **Team & Approval Roles:** Repository maintainer `Gumko` reviews commits, creates release tags, and approves release signing requests.
- **Privacy:** The application sends no telemetry, audio, Bluetooth MAC addresses, or serial numbers. The only outbound network request is the GitHub Releases update check described above.
- **SignPath Foundation:** This project is preparing to enroll in free open-source code signing through [SignPath Foundation](https://signpath.org/). Once enrolled, signed releases will display: *Free code signing provided by SignPath.io, certificate by SignPath Foundation*.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities (such as IPC privilege escalation, pipe DACL bypasses, or driver-restore issues).

Instead, use **GitHub Private Vulnerability Reporting** in the repository's **Security → Advisories** tab so we can investigate and ship a coordinated fix promptly.
