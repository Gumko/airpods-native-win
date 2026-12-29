use crate::aap::JitterBuffer;
use serde::{Deserialize, Serialize};

/// Windows Named Pipe exposed by `airpods-hci-service` for Tier 1 AAP communication.
pub const AAP_IPC_PIPE_NAME: &str = r"\\.\pipe\airpods-aap-v1";

/// JSON-line message sent from `airpods-hci-service` -> `airpods-app`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServiceToClient {
    Status {
        #[serde(default)]
        container: Option<[u8; 16]>,
        /// Model verified against the current Classic address by the proxy.
        #[serde(default)]
        product_id: Option<u16>,
        /// Older proxies forward AAP only. Do not start active discovery for them.
        #[serde(default)]
        ble_proximity: bool,
        /// Passively observed `LE_Set_Extended_Scan_Enable` (`0x2042`) / `0x200C` state.
        /// `None` means unknown (older proxy or no scan command observed yet).
        #[serde(default)]
        le_scan_enabled: Option<bool>,
        /// Last HCI `Disconnection Complete` (`0x05`) reason byte (`0x08` timeout, `0x13` remote user, `0x16` local host).
        #[serde(default)]
        last_disconnect_reason: Option<u8>,
        /// Pause our silent render client while a Studio override or its restore needs a restart.
        #[serde(default)]
        keepalive_suspended: bool,
        aap_connected: bool,
        adapter_taken: bool,
        safe_mode: bool,
        acl_handle: Option<u16>,
        packets_rx: u64,
        packets_tx: u64,
        last_error: Option<String>,
    },
    AapFrame {
        /// Uppercase hex-encoded AAP L2CAP payload (`04 00 04 00 ...`).
        hex: String,
        /// Only set on private discovery frames after the proxy verified Max 2 service 6.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        max2_motion: bool,
    },
    BleProximity {
        /// RSSI in dBm reported directly by the Bluetooth HCI controller.
        rssi: i16,
        /// Uppercase hex-encoded Apple `0x004C` Manufacturer Specific Data payload (`07 19 01 ...`).
        hex: String,
    },
    /// Fired when the controller receives Classic ACL `HCI_Connection_Request` (`0x04`)
    /// from the paired target AirPods BD_ADDR (often 400-500 ms ahead of BLE `0x07`).
    IncomingAclRequest,
    /// Per-pipe capability and request acknowledgement. This is not a measurement
    /// or a confirmation from the earbuds. Older services omit this message.
    JitterBuffer {
        /// Zero announces the capability. Positive IDs echo one selection on this pipe.
        request_id: u64,
        requested: JitterBuffer,
        busy: bool,
    },
    /// Non-PII HCI/AVDTP audio diagnostics (A2DP codec config, SCO link state).
    Diagnostic {
        message: String,
    },
}

/// JSON-line command sent from `airpods-app` -> `airpods-hci-service`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientToService {
    /// Exclusive, pipe-scoped stream. Motion 255 requests the directory, 0 stops.
    Studio { mic: bool, motion: u8 },
    /// Optional, independent of mic and tracking. Standard releases this pipe's request.
    SetJitterBuffer {
        mode: JitterBuffer,
        #[serde(default)]
        request_id: u64,
    },
    SendAap {
        /// Hex-encoded outbound AAP payload.
        hex: String,
    },
    SetSafeMode {
        enabled: bool,
    },
    SetPcapLogging {
        enabled: bool,
    },
    Ping,
}

/// Encodes raw bytes into compact uppercase hex (no spaces) for IPC transport.
pub fn encode_hex_compact(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Decodes hex string (with or without spaces) back to raw bytes.
pub fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.len().is_multiple_of(2) || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.as_bytes().as_chunks::<2>().0 {
        let hex_str = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(hex_str, 16).ok()?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_buffer_ipc_only_accepts_named_presets() {
        let cmd = ClientToService::SetJitterBuffer { mode: JitterBuffer::LowLatency, request_id: 17 };
        let encoded = serde_json::to_string(&cmd).unwrap();
        assert_eq!(encoded, r#"{"type":"set_jitter_buffer","mode":"low_latency","request_id":17}"#);
        assert_eq!(serde_json::from_str::<ClientToService>(&encoded).unwrap(), cmd);
        for mode in ["0", "45", "null", r#""custom""#] {
            let line = encoded.replace(r#""low_latency""#, mode);
            assert!(serde_json::from_str::<ClientToService>(&line).is_err());
        }
    }

    #[test]
    fn unnumbered_buffer_replies_cannot_advertise_the_new_protocol() {
        let legacy = r#"{"type":"jitter_buffer","requested":"standard","busy":false}"#;
        assert!(serde_json::from_str::<ServiceToClient>(legacy).is_err());
        let legacy_cmd = r#"{"type":"set_jitter_buffer","mode":"standard"}"#;
        assert!(matches!(serde_json::from_str::<ClientToService>(legacy_cmd),
            Ok(ClientToService::SetJitterBuffer { request_id: 0, .. })));
    }

    #[test]
    fn older_proxy_does_not_trigger_active_ble_scanning() {
        let line = r#"{"type":"status","aap_connected":false,"adapter_taken":true,"safe_mode":false,"acl_handle":null,"packets_rx":0,"packets_tx":0,"last_error":null}"#;
        assert!(matches!(serde_json::from_str::<ServiceToClient>(line),
            Ok(ServiceToClient::Status {
                product_id: None,
                ble_proximity: false,
                keepalive_suspended: false,
                ..
            })));
    }

    #[test]
    fn old_aap_frames_do_not_authorize_max2_motion() {
        let line = r#"{"type":"aap_frame","hex":"040004001700"}"#;
        let frame: ServiceToClient = serde_json::from_str(line).unwrap();
        assert!(matches!(frame, ServiceToClient::AapFrame { max2_motion: false, .. }));
        assert_eq!(serde_json::to_string(&frame).unwrap(), line);
    }

    #[test]
    fn roundtrips_ipc_messages_and_hex() {
        let raw = [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x0D, 0x02, 0x00, 0x00, 0x00];
        let hex = encode_hex_compact(&raw);
        assert_eq!(decode_hex(&hex).as_deref(), Some(raw.as_slice()));

        let msg = ClientToService::SendAap { hex };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientToService = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, msg);
    }
}

#[cfg(test)]
#[test]
fn hex_rejects_signed_bytes() {
    assert!(decode_hex("04 +1 00").is_none());
    assert_eq!(decode_hex("04 01 00"), Some(vec![4, 1, 0]));
}
