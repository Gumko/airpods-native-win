//! Apple RemoteHID v0 over AAP (`0x17`, descriptor `0x0800`).
//!
//! Used by the Beats Solo 4 (and legacy AirPods 3 family) to expose `devmotion6` as a
//! virtual HID device. The wire format follows MousePods' `REMOTEHID-PROTOCOL.md`
//! by Matteo Gaudioso / [starman-tech/Mousepods](https://github.com/starman-tech/Mousepods)
//! (documentation licensed CC BY 4.0) and was cross-checked against captured Solo 4
//! traffic. This Rust implementation is original.

/// AAP `0x17` prefix carrying RTBuddy RemoteHID v0 frames (descriptor `0x0800`).
pub const AAP_REMOTEHID_PREFIX: [u8; 10] = [0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x08, 0x00, 0x00];

/// Sent once between the two `HostConnect` frames on Beats Solo 4.
pub const REMOTEHID_OWNS_CONNECTION: [u8; 11] = [
    0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x06, 0x01, 0x00, 0x00, 0x00,
];

/// Sentinel `motion` value for Studio IPC (`ClientToService::Studio`): the service registers the
/// Studio client as owner of `0x17` frames and sends no SensorDataWX commands; the app drives
/// RemoteHID itself via `ClientToService::StudioAap`.
pub const REMOTEHID_STUDIO_MOTION: u8 = 254;

/// HID report type byte for feature reports (`SetReport` / `GetReport`).
pub const HID_FEATURE: u8 = 2;
/// HID feature report ID 1 = `Report Interval` (microseconds, `0` stops the stream).
pub const REPORT_INTERVAL: u8 = 1;

const KIND_CONNECT: u8 = 0;
const KIND_DISCONNECT: u8 = 1;
const KIND_INPUT_REPORT: u8 = 2;
const KIND_SET_REPORT: u8 = 3;
const KIND_GET_REPORT: u8 = 4;
const KIND_CONFIRM_CONNECT: u8 = 5;

const DEVMOTION6: &[u8] = b"devmotion6";

fn subpacket(dev: u8, kind: u8, payload: &[u8]) -> Vec<u8> {
    let len = 4 + payload.len();
    let header = u32::from(dev & 0x7F)
        | (((len as u32) & 0x3FF) << 7)
        | (u32::from(kind & 7) << 17);
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&header.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn frame(generation: u8, subpackets: &[Vec<u8>]) -> Vec<u8> {
    let body_len: usize = 4 + subpackets.iter().map(Vec::len).sum::<usize>();
    let mut out = Vec::with_capacity(12 + body_len);
    out.extend_from_slice(&AAP_REMOTEHID_PREFIX);
    out.extend_from_slice(&(body_len as u16).to_le_bytes());
    out.extend_from_slice(&[0x00, generation, 0x00, 0x00]);
    for sub in subpackets {
        out.extend_from_slice(sub);
    }
    out
}

/// `HostConnect` (kind 0, device 0, empty payload). Generation should start at 1.
pub fn encode_host_connect(generation: u8) -> Vec<u8> {
    frame(generation, &[subpacket(0, KIND_CONNECT, &[])])
}

/// Generic `SetReport` (kind 3): `type` (2 = feature), `report_id`, then the little-endian u32 value.
pub fn encode_set_report_u32(
    generation: u8,
    dev: u8,
    report_type: u8,
    report_id: u8,
    value: u32,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(report_type);
    payload.push(report_id);
    payload.extend_from_slice(&value.to_le_bytes());
    frame(generation, &[subpacket(dev, KIND_SET_REPORT, &payload)])
}

/// `SetReport` feature report 1 (`Report Interval`, microseconds) on `dev`.
pub fn encode_set_report_interval(generation: u8, dev: u8, interval_us: u32) -> Vec<u8> {
    encode_set_report_u32(
        generation,
        dev,
        HID_FEATURE,
        REPORT_INTERVAL,
        interval_us,
    )
}

/// Parsed subset of RemoteHID frames needed for the motion sensor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteHidRecord {
    /// Device announcement (kind 0) from the accessory. `is_devmotion6` is true for the fused
    /// motion sensor (`AccessoryService = devmotion6`).
    DeviceConnect { dev: u8, is_devmotion6: bool },
    /// Device disconnect (kind 1).
    DeviceDisconnect { dev: u8 },
    /// InputReport (kind 2) carrying a fused-motion Q15 quaternion vector.
    InputSample { dev: u8, xyz: [i16; 3] },
    /// SetReport response (kind 3, response bit set): `type` + report bytes.
    SetReportResponse { dev: u8, payload: Vec<u8> },
    /// Any other subpacket kind; exposed so callers can diagnose protocol mismatches.
    Other { dev: u8, kind: u8, payload: Vec<u8> },
}

/// Extracts Q15 quaternion vector `(x, y, z)` from a 56- or 58-byte motion report block.
/// Returns `None` for the initial identity placeholder (zero vector) and malformed blocks.
pub fn parse_motion_block_xyz(block: &[u8]) -> Option<[i16; 3]> {
    if block.len() < 50 || block[0] != 0x01 {
        return None;
    }
    let x = i16::from_le_bytes([block[20], block[21]]);
    let y = i16::from_le_bytes([block[22], block[23]]);
    let z = i16::from_le_bytes([block[24], block[25]]);
    if x == 0 && y == 0 && z == 0 {
        return None;
    }
    Some([x, y, z])
}

/// Parses every RemoteHID subpacket in an AAP `0x17` descriptor-`0x0800` frame.
pub fn parse_remotehid_frames(packet: &[u8]) -> Vec<RemoteHidRecord> {
    if packet.len() < 16 || packet[..10] != AAP_REMOTEHID_PREFIX {
        return Vec::new();
    }
    let body_len = u16::from_le_bytes([packet[10], packet[11]]) as usize;
    if packet.len() < 12 + body_len {
        return Vec::new();
    }
    let body = &packet[12..12 + body_len];
    if body.len() < 4 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 4usize;
    while i + 4 <= body.len() {
        let header = u32::from_le_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
        let dev = (header & 0x7F) as u8;
        let len = ((header >> 7) & 0x3FF) as usize;
        let kind = ((header >> 17) & 7) as u8;
        let response = ((header >> 21) & 1) != 0;
        if len < 4 || i + len > body.len() {
            break;
        }
        let payload = &body[i + 4..i + len];
        i += len;
        let record = match kind {
            KIND_CONNECT => RemoteHidRecord::DeviceConnect {
                dev,
                is_devmotion6: payload.windows(DEVMOTION6.len()).any(|w| w == DEVMOTION6),
            },
            KIND_DISCONNECT => RemoteHidRecord::DeviceDisconnect { dev },
            KIND_INPUT_REPORT => {
                // InputReport payload: report type byte (0 = input), then the report block.
                let Some(block) = payload.get(1..) else {
                    continue;
                };
                let Some(xyz) = parse_motion_block_xyz(block) else {
                    continue;
                };
                RemoteHidRecord::InputSample { dev, xyz }
            }
            KIND_SET_REPORT if response => RemoteHidRecord::SetReportResponse {
                dev,
                payload: payload.to_vec(),
            },
            KIND_GET_REPORT if response => RemoteHidRecord::Other {
                dev,
                kind,
                payload: payload.to_vec(),
            },
            KIND_CONFIRM_CONNECT => RemoteHidRecord::Other {
                dev,
                kind,
                payload: payload.to_vec(),
            },
            _ => RemoteHidRecord::Other {
                dev,
                kind,
                payload: payload.to_vec(),
            },
        };
        out.push(record);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &str) -> Vec<u8> {
        bytes
            .split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    #[test]
    fn encodes_exact_solo4_frames() {
        assert_eq!(
            encode_host_connect(1),
            hex("04 00 04 00 17 00 00 08 00 00 08 00 00 01 00 00 00 02 00 00")
        );
        assert_eq!(
            encode_host_connect(2),
            hex("04 00 04 00 17 00 00 08 00 00 08 00 00 02 00 00 00 02 00 00")
        );
        assert_eq!(
            encode_set_report_interval(3, 1, 10_000),
            hex("04 00 04 00 17 00 00 08 00 00 0e 00 00 03 00 00 01 05 06 00 02 01 10 27 00 00")
        );
        assert_eq!(
            REMOTEHID_OWNS_CONNECTION,
            hex("04 00 04 00 09 00 06 01 00 00 00").as_slice()
        );
    }

    #[test]
    fn parses_device_connect_and_solo4_motion_sample() {
        // Real Solo 4 motion block (56 bytes): state 0x83, quaternion vector at offset 20.
        let block = hex(
            "01 90 2F 38 D7 08 00 00 00 04 04 83 4B F0 6F 0B 00 00 00 00 \
             E2 57 DB E7 F6 F5 2F 01 10 FC 40 00 76 83 76 83 76 83 EB FF \
             1F 00 24 00 E3 FF 2D FC 73 00 3D D5 51 3B D0 10",
        );
        assert_eq!(block.len(), 56);
        assert_eq!(
            parse_motion_block_xyz(&block),
            Some([0x57E2, -0x1825, -0x0A0A])
        );

        // HostConnect -> no samples; DeviceConnect with XML-ish devmotion6 marker; InputReport.
        let plist = b"<?xml?><key>AccessoryService</key><string>devmotion6</string>";
        let mut input_payload = vec![0x00];
        input_payload.extend_from_slice(&block);
        let pkt = frame(
            7,
            &[
                subpacket(1, KIND_CONNECT, plist),
                subpacket(1, KIND_INPUT_REPORT, &input_payload),
                subpacket(1, KIND_SET_REPORT, &[0x02, 0x58, 0x6A, 0x43, 0x04, 0x00, 0x00, 0x00, 0x00]),
            ],
        );
        let recs = parse_remotehid_frames(&pkt);
        assert!(matches!(
            recs.first(),
            Some(RemoteHidRecord::DeviceConnect {
                dev: 1,
                is_devmotion6: true
            })
        ));
        assert!(matches!(
            recs.get(1),
            Some(RemoteHidRecord::InputSample { dev: 1, xyz })
                if *xyz == [0x57E2, -0x1825, -0x0A0A]
        ));
    }

    #[test]
    fn ignores_identity_placeholder_and_other_opcodes() {
        let mut block = [0u8; 56];
        block[0] = 1;
        assert_eq!(parse_motion_block_xyz(&block), None);
        let rtbuddy = hex("04 00 04 00 17 00 00 00 10 00 00 00");
        assert!(parse_remotehid_frames(&rtbuddy).is_empty());
    }
}
