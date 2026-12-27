use crate::models::{APPLE_VENDOR_ID, AirPodsModel};
use crate::state::BatteryLevel;

pub const APPLE_COMPANY_ID: u16 = APPLE_VENDOR_ID;

/// Continuity TLV message types inside Apple Manufacturer Specific Data (`0x004C`).
pub const CONTINUITY_TYPE_PROXIMITY_PAIRING: u8 = 0x07;
pub const CONTINUITY_TYPE_AIRDROP: u8 = 0x05;
pub const CONTINUITY_TYPE_AIRPLAY_TARGET: u8 = 0x09;
pub const CONTINUITY_TYPE_HANDOFF: u8 = 0x0C;
pub const CONTINUITY_TYPE_NEARBY_ACTION: u8 = 0x0F;
pub const CONTINUITY_TYPE_NEARBY_INFO: u8 = 0x10;
pub const CONTINUITY_TYPE_FINDMY: u8 = 0x12;

/// A single TLV record inside an Apple `0x004C` BLE manufacturer payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuityTlv<'a> {
    pub msg_type: u8,
    pub value: &'a [u8],
}

impl ContinuityTlv<'_> {
    pub const fn type_name(&self) -> &'static str {
        match self.msg_type {
            CONTINUITY_TYPE_AIRDROP => "AirDrop",
            CONTINUITY_TYPE_PROXIMITY_PAIRING => "ProximityPairing",
            CONTINUITY_TYPE_AIRPLAY_TARGET => "AirPlayTarget",
            CONTINUITY_TYPE_HANDOFF => "Handoff",
            CONTINUITY_TYPE_NEARBY_ACTION => "NearbyAction",
            CONTINUITY_TYPE_NEARBY_INFO => "NearbyInfo",
            CONTINUITY_TYPE_FINDMY => "FindMy",
            _ => "Other",
        }
    }
}

/// Decoded Apple Proximity Pairing (`0x07`) BLE advertisement packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProximityPairingPacket {
    pub prefix: u8,
    pub model_id_le: u16,
    pub model_id_be: u16,
    pub model: AirPodsModel,
    pub status_byte: u8,
    pub pods_battery_byte: u8,
    pub case_charging_byte: u8,
    pub lid_byte: u8,
    pub color_byte: u8,
    pub utp_flipped: bool,
    pub left_battery: BatteryLevel,
    pub right_battery: BatteryLevel,
    pub case_battery: BatteryLevel,
    pub left_charging: bool,
    pub right_charging: bool,
    pub case_charging: bool,
    pub left_in_ear: bool,
    pub right_in_ear: bool,
    pub left_in_case: bool,
    pub right_in_case: bool,
    pub lid_open: bool,
    pub lid_open_counter: u8,
    pub encrypted_tail_len: usize,
}

/// Splits an Apple `0x004C` manufacturer data buffer into Continuity TLV records.
pub fn parse_apple_manufacturer_data(raw: &[u8]) -> Vec<ContinuityTlv<'_>> {
    let mut out = Vec::new();
    let mut idx = 0;

    while idx + 2 <= raw.len() {
        let msg_type = raw[idx];
        let len = raw[idx + 1] as usize;
        let value_start = idx + 2;
        let value_end = value_start.saturating_add(len);

        if value_end <= raw.len() {
            out.push(ContinuityTlv {
                msg_type,
                value: &raw[value_start..value_end],
            });
            idx = value_end;
        } else {
            // Keep earlier records but never publish a partial proximity update.
            break;
        }
    }

    out
}

/// Parses an Apple Continuity `0x07` AirPods Proximity Pairing TLV value (`len >= 8`, `prefix == 0x01`).
///
/// Layout verified on real AirPods 5 Wireless (`0x2030`) and AirPods 4 (`0x2019`):
/// - `v[0]`: prefix (`0x01` for AirPods; non-AirPods Apple beacons use e.g. `0x06`)
/// - `v[1..3]`: 16-bit model ID (little-endian: `[0x30, 0x20]` -> `0x2030`)
/// - `v[3]`: status flags:
///   - bit 1 (`0x02`): primary pod in ear
///   - bit 2 (`0x04`): primary pod in case
///   - bit 3 (`0x08`): secondary pod in ear
///   - bit 4 (`0x10`): secondary pod in case
///   - bit 5 (`0x20`): side orientation (`1` => primary is Left, `0` => primary is Right / flipped)
///   - bit 6 (`0x40`): both/case flag
/// - `v[4]`: pods battery nibbles (**low nibble = primary**, **high nibble = secondary**)
/// - `v[5]`: charging flags (high nibble: bit0=primary, bit1=secondary, bit2=case) + case battery (low nibble)
/// - `v[6]`: lid open state (open when case telemetry active and bit 3 == 0) + rolling counter (low 3 bits)
/// - `v[7]`: color ID
/// - `v[8..]`: encrypted Continuity status tail (17 bytes on H1/H2)
pub fn parse_proximity_pairing(value: &[u8]) -> Option<ProximityPairingPacket> {
    if value.len() < 8 || value[0] != 0x01 {
        return None;
    }

    let prefix = value[0];
    let model_id_le = u16::from_le_bytes([value[1], value[2]]);
    let model_id_be = u16::from_be_bytes([value[1], value[2]]);

    let model_le = AirPodsModel::from_product_id(model_id_le);
    let model = if model_le.is_known() {
        model_le
    } else {
        let model_be = AirPodsModel::from_product_id(model_id_be);
        if model_be.is_known() {
            model_be
        } else {
            model_le
        }
    };

    let status_byte = value[3];
    let pods_battery_byte = value[4];
    let case_charging_byte = value[5];
    let lid_byte = value[6];
    let color_byte = value[7];

    // Bit 5 (0x20): 1 => Primary is Left (normal), 0 => Primary is Right (flipped) for battery & charging.
    let utp_flipped = (status_byte & 0x20) == 0;
    // Empirically proven from live AirPods 5 (0x2030) open-case dual-transmitter captures:
    //   Right in ear broadcasts st=0x13 (bit5=0, bit6=0) -> bit1=Right in ear, bit4=Left in case.
    //   Left in case broadcasts st=0x73 (bit5=1, bit6=1) -> bit1=Right in ear, bit4=Left in case!
    // Bit 6 (0x40) XORs with bit 5 (0x20) for the in_ear/in_case bit positions.
    let status_flipped = utp_flipped ^ ((status_byte & 0x40) != 0);

    // Empirically verified on AirPods 5 (0x2030) and AirPods 4 (0x2019):
    // low nibble = PRIMARY (broadcasting) pod, high nibble = SECONDARY pod.
    let primary_batt = BatteryLevel::from_ble_nibble(pods_battery_byte & 0x0F);
    let secondary_batt = BatteryLevel::from_ble_nibble(pods_battery_byte >> 4);

    let (left_battery, right_battery) = if utp_flipped {
        (secondary_batt, primary_batt)
    } else {
        (primary_batt, secondary_batt)
    };

    let mut case_battery = BatteryLevel::from_ble_nibble(case_charging_byte & 0x0F);

    let charge_nibble = case_charging_byte >> 4;
    let primary_charging = (charge_nibble & 0x01) != 0;
    let secondary_charging = (charge_nibble & 0x02) != 0;
    let mut case_charging = (charge_nibble & 0x04) != 0;

    let (mut left_charging, mut right_charging) = if utp_flipped {
        (secondary_charging, primary_charging)
    } else {
        (primary_charging, secondary_charging)
    };
    let (mut left_battery, mut right_battery) = (left_battery, right_battery);

    let raw_p_in_ear = (status_byte & 0x02) != 0;
    let raw_p_in_case = (status_byte & 0x04) != 0;
    let raw_s_in_ear = (status_byte & 0x08) != 0;
    let raw_s_in_case = (status_byte & 0x10) != 0;

    let (left_in_case_flag, right_in_case_flag) = if status_flipped {
        (raw_s_in_case, raw_p_in_case)
    } else {
        (raw_p_in_case, raw_s_in_case)
    };
    let (left_in_ear_flag, right_in_ear_flag) = if status_flipped {
        (raw_s_in_ear, raw_p_in_ear)
    } else {
        (raw_p_in_ear, raw_s_in_ear)
    };

    // Physical invariant: a bud actively charging or seated in the case cannot be in an ear.
    let mut left_in_case = left_in_case_flag || left_charging;
    let mut right_in_case = right_in_case_flag || right_charging;
    let mut left_in_ear = left_in_ear_flag && !left_in_case;
    let mut right_in_ear = right_in_ear_flag && !right_in_case;

    let mut lid_open = case_battery != BatteryLevel::Unknown && (lid_byte & 0x08) == 0;
    let lid_open_counter = lid_byte & 0x07;

    // AirPods Max is one headset. The unused nibble is 0xF or 0, which otherwise
    // shows up as a missing ear at 0% while the real charge sits on the other side.
    if model.capabilities().is_over_ear {
        let headset = headset_battery(left_battery, right_battery);
        // For the single-component layout, ignore the unused zero side's
        // charge flag. Keep the existing 0xF layout for older firmware.
        let charging = match (pods_battery_byte & 15, pods_battery_byte >> 4) {
            (1..=10, 0) => primary_charging,
            (0, 1..=10) => secondary_charging,
            _ => left_charging || right_charging,
        };
        left_battery = headset;
        right_battery = headset;
        left_charging = charging;
        right_charging = charging;
        left_in_case = false;
        right_in_case = false;
        let worn = left_in_ear_flag || right_in_ear_flag;
        left_in_ear = worn;
        right_in_ear = worn;
        case_battery = BatteryLevel::Unknown;
        case_charging = false;
        lid_open = false;
    }

    Some(ProximityPairingPacket {
        prefix,
        model_id_le,
        model_id_be,
        model,
        status_byte,
        pods_battery_byte,
        case_charging_byte,
        lid_byte,
        color_byte,
        utp_flipped,
        left_battery,
        right_battery,
        case_battery,
        left_charging,
        right_charging,
        case_charging,
        left_in_ear,
        right_in_ear,
        left_in_case,
        right_in_case,
        lid_open,
        lid_open_counter,
        encrypted_tail_len: value.len().saturating_sub(8),
    })
}

fn headset_battery(left: BatteryLevel, right: BatteryLevel) -> BatteryLevel {
    match (left.as_percent(), right.as_percent()) {
        // A missing component and an unused zero slot are not a live 0% reading.
        (Some(0), None) | (None, Some(0)) => BatteryLevel::Unknown,
        (Some(a), Some(b)) => BatteryLevel::Percent(a.max(b)),
        (Some(a), None) => BatteryLevel::Percent(a),
        (None, Some(b)) => BatteryLevel::Percent(b),
        (None, None) => BatteryLevel::Unknown,
    }
}

/// Formats bytes as uppercase spaced hex (for CLI diagnostics and logs).
pub fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_airpods_5_wireless_capture() {
        let raw: [u8; 27] = [
            0x07, 0x19, 0x01, 0x30, 0x20, 0x02, 0xF8, 0x8F, 0x11, 0x00, 0x05, 0x23, 0xB0, 0x22,
            0xA5, 0xC0, 0xDD, 0xFC, 0xED, 0x96, 0xE9, 0x29, 0x6E, 0xB3, 0xE8, 0xA4, 0x36,
        ];

        let tlvs = parse_apple_manufacturer_data(&raw);
        assert_eq!(tlvs.len(), 1);
        assert_eq!(tlvs[0].msg_type, CONTINUITY_TYPE_PROXIMITY_PAIRING);

        let pkt = parse_proximity_pairing(tlvs[0].value).expect("valid AirPods 5 packet");
        assert_eq!(pkt.model, AirPodsModel::AirPods5Wireless);
        assert_eq!(pkt.model.product_id(), 0x2030);
        assert!(pkt.utp_flipped);
        assert_eq!(pkt.right_battery, BatteryLevel::Percent(80));
        assert!(pkt.right_in_ear);
        assert!(!pkt.right_in_case);
        assert_eq!(pkt.left_battery, BatteryLevel::Unknown);
        assert!(!pkt.left_in_ear);
        assert_eq!(pkt.case_battery, BatteryLevel::Unknown);
        assert!(!pkt.lid_open);
        assert_eq!(pkt.lid_open_counter, 1);
        assert_eq!(pkt.encrypted_tail_len, 17);
    }

    #[test]
    fn parses_real_airpods_4_capture_not_flipped() {
        let raw: [u8; 27] = [
            0x07, 0x19, 0x01, 0x19, 0x20, 0x22, 0xF8, 0x8F, 0x10, 0x00, 0x05, 0x88, 0xA9, 0x82,
            0xCB, 0xE6, 0x54, 0xA0, 0xE7, 0x9B, 0xD2, 0x4D, 0xAF, 0xB0, 0x16, 0x57, 0x4D,
        ];
        let tlvs = parse_apple_manufacturer_data(&raw);
        let pkt = parse_proximity_pairing(tlvs[0].value).expect("valid AirPods 4 packet");
        assert_eq!(pkt.model, AirPodsModel::AirPods4);
        assert!(!pkt.utp_flipped);
        assert_eq!(pkt.left_battery, BatteryLevel::Percent(80));
        assert!(pkt.left_in_ear);
        assert_eq!(pkt.right_battery, BatteryLevel::Unknown);
        assert!(!pkt.right_in_ear);
        assert!(!pkt.lid_open);
    }

    #[test]
    fn real_airpods_5_open_case_0x73_and_0x13_agree_100_percent() {
        // Exact real bytes captured from airpods.log lines 35 & 38 while Right (70%) was in ear
        // and Left (90%) was charging in the open case (20%):
        //   Transmitter A (Right in ear): st=0x13, pods=0x97, case=0xA2, lid=0x11
        //   Transmitter B (Left in case): st=0x73, pods=0x79, case=0x92, lid=0x31
        let mut pkt_a_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x13, 0x97, 0xA2, 0x11, 0x00];
        pkt_a_raw.resize(27, 0);
        let mut pkt_b_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x73, 0x79, 0x92, 0x31, 0x00];
        pkt_b_raw.resize(27, 0);

        let a = parse_proximity_pairing(parse_apple_manufacturer_data(&pkt_a_raw)[0].value).unwrap();
        let b = parse_proximity_pairing(parse_apple_manufacturer_data(&pkt_b_raw)[0].value).unwrap();

        for pkt in [&a, &b] {
            assert_eq!(pkt.left_battery, BatteryLevel::Percent(90));
            assert!(pkt.left_charging);
            assert!(pkt.left_in_case);
            assert!(!pkt.left_in_ear);

            assert_eq!(pkt.right_battery, BatteryLevel::Percent(70));
            assert!(!pkt.right_charging);
            assert!(!pkt.right_in_case);
            assert!(pkt.right_in_ear);

            assert_eq!(pkt.case_battery, BatteryLevel::Percent(20));
            assert!(pkt.lid_open);
        }
    }

    #[test]
    fn charging_pod_is_never_marked_in_ear() {
        // Even if status bit 0x02 is set on a charging bud (observed on open case broadcast),
        // charging physically guarantees the bud is InCase, never InEar.
        let mut raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x22, 0x89, 0x12, 0x01, 0x00];
        raw.resize(27, 0);
        let pkt = parse_proximity_pairing(parse_apple_manufacturer_data(&raw)[0].value).unwrap();
        assert!(pkt.left_charging);
        assert!(pkt.left_in_case);
        assert!(!pkt.left_in_ear);
    }

    #[test]
    fn rejects_non_airpods_apple_proximity_beacon() {
        let raw = [
            0x07, 0x11, 0x06, 0x49, 0x76, 0x28, 0xFC, 0x4C, 0x02, 0xC6, 0x91, 0x77, 0x4C, 0xD9,
            0x8F, 0xC8, 0xFA, 0xAE, 0x06,
        ];
        let tlvs = parse_apple_manufacturer_data(&raw);
        assert_eq!(tlvs.len(), 1);
        assert!(parse_proximity_pairing(tlvs[0].value).is_none());
    }

    #[test]
    fn parses_open_case_with_both_buds_and_charging() {
        // status = 0x32 (bit5=1 Left primary, bit1=1 Left in ear, bit4=1 Right in case)
        // pods = 0x89 (low=9 -> Left 90%, high=8 -> Right 80%)
        // case = 0x67 (bit1=Right charging, bit2=Case charging, case=70%)
        // lid = 0x03 (lid open, counter=3)
        let mut raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x32, 0x89, 0x67, 0x03, 0x00];
        raw.resize(27, 0xAA);

        let tlvs = parse_apple_manufacturer_data(&raw);
        let pkt = parse_proximity_pairing(tlvs[0].value).expect("valid open-case packet");
        assert_eq!(pkt.left_battery, BatteryLevel::Percent(90));
        assert_eq!(pkt.right_battery, BatteryLevel::Percent(80));
        assert_eq!(pkt.case_battery, BatteryLevel::Percent(70));
        assert!(!pkt.left_charging);
        assert!(pkt.right_charging);
        assert!(pkt.case_charging);
        assert!(pkt.left_in_ear);
        assert!(!pkt.right_in_ear);
        assert!(pkt.right_in_case);
        assert!(pkt.lid_open);
        assert_eq!(pkt.lid_open_counter, 3);
    }

    #[test]
    fn max_2_is_one_headset_with_h2_controls_and_a_digital_crown() {
        // Synthetic advertisement: PID 0x202D, live battery at 80%, unused side zero.
        let pkt = parse_proximity_pairing(&[1, 0x2d, 0x20, 0x02, 0x80, 0, 8, 0]).unwrap();
        assert_eq!(pkt.model, AirPodsModel::AirPodsMax2);
        assert_eq!(pkt.model.product_id(), 0x202d);
        assert_eq!(pkt.model.display_name(), "AirPods Max 2");
        let caps = pkt.model.capabilities();
        assert!(caps.is_over_ear && !caps.has_case && !caps.has_case_speaker);
        assert!(caps.has_anc && caps.has_transparency && caps.has_adaptive_audio);
        assert!(caps.has_conversation_awareness && caps.has_personalized_volume);
        assert!(caps.has_head_gestures && !caps.has_swipe_volume);
        assert_eq!(pkt.left_battery, BatteryLevel::Percent(80));
        assert_eq!(pkt.right_battery, pkt.left_battery);
        assert_eq!(pkt.case_battery, BatteryLevel::Unknown);
        for pid in [0x200a, 0x201f] {
            let max = AirPodsModel::from_product_id(pid);
            assert_eq!(max.product_id(), pid);
            assert!(max.capabilities().is_over_ear);
            assert!(!max.capabilities().has_adaptive_audio);
        }
    }

    #[test]
    fn max_zero_side_cannot_override_the_active_charge_flag() {
        for (battery, active, empty) in [(0x09, 0x10, 0x20), (0x90, 0x20, 0x10)] {
            for (flags, charging) in [(active, true), (empty, false)] {
                let p = parse_proximity_pairing(&[1, 0x1F, 0x20, 0x22, battery, flags, 0, 0]).unwrap();
                assert_eq!(p.left_battery, BatteryLevel::Percent(90));
                assert_eq!(p.left_charging, charging);
                assert_eq!(p.right_charging, charging);
            }
        }
    }

    #[test]
    fn airpods_max_uses_the_live_headset_nibble_instead_of_zero() {
        // Lightning Max 0x200A: live side 100% (0xA), unused side 0.
        let zero_side = parse_proximity_pairing(&[1, 0x0A, 0x20, 0x02, 0xA0, 0x00, 0x08, 0])
            .expect("AirPods Max packet with a silent 0 nibble");
        assert_eq!(zero_side.model, AirPodsModel::AirPodsMaxLightning);
        assert_eq!(zero_side.left_battery, BatteryLevel::Percent(100));
        assert_eq!(zero_side.right_battery, BatteryLevel::Percent(100));
        assert!(!zero_side.left_in_case && !zero_side.right_in_case);
        assert_eq!(zero_side.case_battery, BatteryLevel::Unknown);

        // Common Max layout: live side 80%, unused side unknown 0xF.
        let unknown_side = parse_proximity_pairing(&[1, 0x0A, 0x20, 0x22, 0x8F, 0x10, 0x08, 0])
            .expect("AirPods Max packet with an unknown nibble");
        assert_eq!(unknown_side.left_battery, BatteryLevel::Percent(80));
        assert_eq!(unknown_side.right_battery, BatteryLevel::Percent(80));
        assert!(unknown_side.left_charging && unknown_side.right_charging);
    }

    #[test]
    fn ble_nibble_b_through_e_means_full_charge() {
        assert_eq!(BatteryLevel::from_ble_nibble(0x0A), BatteryLevel::Percent(100));
        assert_eq!(BatteryLevel::from_ble_nibble(0x0B), BatteryLevel::Percent(100));
        assert_eq!(BatteryLevel::from_ble_nibble(0x0E), BatteryLevel::Percent(100));
        assert_eq!(BatteryLevel::from_ble_nibble(0x0F), BatteryLevel::Unknown);
    }

    #[test]
    fn splits_multiple_continuity_tlvs() {
        let raw = [
            0x10, 0x05, 0x01, 0x02, 0x03, 0x04, 0x05,
            0x07, 0x08, 0x01, 0x36, 0x20, 0x20, 0xAA, 0x0A, 0x00, 0x00,
        ];
        let tlvs = parse_apple_manufacturer_data(&raw);
        assert_eq!(tlvs.len(), 2);
        assert_eq!(tlvs[0].msg_type, CONTINUITY_TYPE_NEARBY_INFO);
        assert_eq!(tlvs[1].msg_type, CONTINUITY_TYPE_PROXIMITY_PAIRING);

        let pkt = parse_proximity_pairing(tlvs[1].value).expect("parsed second tlv");
        assert_eq!(pkt.model, AirPodsModel::AirPods5);
        assert_eq!(pkt.left_battery, BatteryLevel::Percent(100));
        assert_eq!(pkt.right_battery, BatteryLevel::Percent(100));
        assert_eq!(pkt.case_battery, BatteryLevel::Percent(100));
    }

    #[test]
    fn airpods_5_wireless_capabilities_match_spec() {
        let caps = AirPodsModel::AirPods5Wireless.capabilities();
        assert!(caps.has_anc);
        assert!(caps.has_adaptive_audio);
        assert!(caps.has_conversation_awareness);
        assert!(caps.has_swipe_volume);
        assert!(caps.has_head_gestures);
        assert!(caps.has_case_speaker);
        assert!(!caps.is_over_ear);
    }
}

#[cfg(test)]
#[test]
fn max_missing_and_padding_are_not_zero_percent() {
    for value in [0xF0, 0x0F] {
        let pkt = parse_proximity_pairing(&[1, 0x0A, 0x20, 2, value, 0, 8, 0]).unwrap();
        assert_eq!(pkt.left_battery, BatteryLevel::Unknown);
        assert_eq!(pkt.right_battery, BatteryLevel::Unknown);
    }
}

#[cfg(test)]
#[test]
fn drops_partial_continuity_tail() {
    let raw = [0x10, 1, 0, 7, 25, 1, 0x30, 0x20, 0x73, 0x99, 0x32, 1, 0];
    let records = parse_apple_manufacturer_data(&raw);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].msg_type, 0x10);
}
