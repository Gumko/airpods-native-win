# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `0.4.x` (`main`) | ✅ |

## Security & Privacy Guarantees

- **Zero Telemetry / 100% Offline:** Neither `airpods.exe` nor `airpods-hci-service.exe` makes outbound internet connections. Local USB/IP traffic stays strictly on loopback (`127.0.0.1:3240`).
- **Secure Boot & No Test Mode:** Uses only Microsoft's built-in inbox `winusb.inf` and Microsoft-signed `usbip-win2`. Never disables Secure Boot, never enables Test Signing Mode, and never injects DLLs into `explorer.exe`.
- **Hardened IPC:** Named pipe `\\.\pipe\airpods-aap-v1` enforces an explicit SDDL DACL (`LocalSystem`, `Administrators`, and the active interactive console user only) and verifies `WTSGetActiveConsoleSessionId` before granting exclusive Studio mic/IMU streams.
- **No PII in Logs:** Device serial numbers (`0x1D`) and Bluetooth MAC addresses are kept strictly in RAM and excluded from `%LOCALAPPDATA%\AirPodsWin\airpods.log`.
- **3-Strike Watchdog:** Automatic fallback to the original OEM Bluetooth driver (`oem*.inf` / `BTHUSB`) on clean stop or repeated crashes, plus manual recovery via `service.ps1 -Action Restore` or `scripts/EMERGENCY-RESTORE-BLUETOOTH.ps1`.
- **Release Integrity:** Every GitHub Release built via `.github/workflows/release.yml` automatically publishes `SHA256SUMS.txt` and submits `AirPods-Setup.exe` to **VirusTotal** and **Hybrid Analysis** (when `VT_API_KEY` / `HA_API_KEY` repository secrets are configured), in addition to local Microsoft Defender (`MpCmdRun.exe`) verification.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities (such as IPC privilege escalation, pipe DACL bypasses, or driver-restore issues).

Instead, use **GitHub Private Vulnerability Reporting** in the repository's **Security → Advisories** tab so we can investigate and ship a coordinated fix promptly.
