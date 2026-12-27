use airpods_protocol::ble::{APPLE_COMPANY_ID, CONTINUITY_TYPE_PROXIMITY_PAIRING};

/// HCI LE Meta Event, Core Vol 4 Part E, sections 7.7.65.2 and 7.7.65.13.
/// USB interrupt data starts with the event code (no H4 packet type).
pub fn visit_proximity(event: &[u8], mut emit: impl FnMut(i16, &[u8])) {
    let [0x3e, len, sub, count, mut_reports @ ..] = event else {
        return;
    };
    if *len as usize + 2 != event.len() {
        return;
    }
    let mut reports = mut_reports;
    for _ in 0..*count {
        let (rssi, data, complete) = match *sub {
            0x02 if reports.len() >= 10 => {
                let end = 9 + reports[8] as usize;
                let Some(&rssi) = reports.get(end) else {
                    return;
                };
                let data = &reports[9..end];
                reports = &reports[end + 1..];
                (rssi, data, true)
            }
            0x0d if reports.len() >= 24 => {
                let end = 24 + reports[23] as usize;
                let Some(data) = reports.get(24..end) else {
                    return;
                };
                let rssi = reports[13];
                let complete = reports[0] & 0x60 == 0;
                reports = &reports[end..];
                (rssi, data, complete)
            }
            _ => return,
        };
        if complete && (-127..=20).contains(&(rssi as i8)) {
            visit_ad_data(data, |tlv| emit(rssi as i8 as i16, tlv));
        }
    }
}

fn visit_ad_data(mut data: &[u8], mut emit: impl FnMut(&[u8])) {
    while let Some((&len, rest)) = data.split_first() {
        if len == 0 || rest.len() < len as usize {
            break;
        }
        let (ad, next) = rest.split_at(len as usize);
        data = next;
        let [0xff, lo, hi, apple @ ..] = ad else {
            continue;
        };
        if u16::from_le_bytes([*lo, *hi]) != APPLE_COMPANY_ID {
            continue;
        }
        // Only pass a whole AirPods TLV to IPC. Other Apple records may contain
        // identifiers unrelated to the headset.
        let mut bytes = apple;
        while let [tag, size, ..] = bytes {
            let Some((tlv, rest)) = bytes.split_at_checked(*size as usize + 2) else {
                break;
            };
            if *tag == CONTINUITY_TYPE_PROXIMITY_PAIRING && *size >= 8 && tlv[2] == 1 {
                emit(tlv);
            }
            bytes = rest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TLV: &[u8] = &[7, 8, 1, 0x30, 0x20, 0x73, 0x99, 0x32, 1, 0];

    pub(super) fn event(extended: bool) -> Vec<u8> {
        let mut data = vec![2, 1, 6, 16, 0xff, 0x4c, 0, 0x10, 1, 0];
        data.extend_from_slice(TLV);
        let mut ev = vec![0x3e, 0, if extended { 13 } else { 2 }, 2];
        for rssi in [-82i8, -51] {
            if extended {
                let mut head = [0; 24];
                head[13] = rssi as u8;
                head[23] = data.len() as u8;
                ev.extend(head);
                ev.extend(&data);
            } else {
                ev.extend([0; 8]);
                ev.push(data.len() as u8);
                ev.extend(&data);
                ev.push(rssi as u8);
            }
        }
        ev[1] = (ev.len() - 2) as u8;
        ev
    }

    #[test]
    fn forwards_only_proximity_with_signed_rssi_from_each_report() {
        for extended in [false, true] {
            let mut found = Vec::new();
            visit_proximity(&event(extended), |rssi, data| {
                assert_eq!(TLV, data);
                found.push(rssi);
            });
            assert_eq!(found, [-82, -51]);
        }
    }

    #[test]
    fn case_open_reaches_fusion_once_through_json_ipc() {
        use airpods_protocol::{
            AirPodsEvent, FusionConfig, ServiceToClient, TelemetryFusion, decode_hex,
            encode_hex_compact, parse_apple_manufacturer_data, parse_proximity_pairing,
        };
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        fusion.update_pnp(None, Some(0x2030), false, true);
        let mut received = Vec::new();
        visit_proximity(&event(true), |rssi, tlv| {
            let line = serde_json::to_string(&ServiceToClient::BleProximity {
                rssi,
                hex: encode_hex_compact(tlv),
            })
            .unwrap();
            let ServiceToClient::BleProximity { rssi, hex } = serde_json::from_str(&line).unwrap()
            else {
                unreachable!()
            };
            let raw = decode_hex(&hex).unwrap();
            let pkt =
                parse_proximity_pairing(parse_apple_manufacturer_data(&raw)[0].value).unwrap();
            received.extend(
                fusion
                    .ingest_ble(&pkt, rssi, std::time::Instant::now())
                    .unwrap(),
            );
        });
        assert_eq!(received, [AirPodsEvent::CaseLidOpened { counter: 1 }]);
    }

    #[test]
    fn skips_incomplete_unavailable_and_truncated_reports() {
        let mut ev = event(true);
        ev[4] = 0x20;
        ev[4 + 24 + 20 + 13] = 0x7f;
        for len in 2..=ev.len() {
            ev[1] = (len - 2) as u8;
            visit_proximity(&ev[..len], |_, _| panic!("invalid advertisement"));
        }
    }
}

#[cfg(test)]
#[test]
fn ignores_reserved_rssi_values() {
    let mut ev = tests::event(true);
    ev[4 + 13] = 126;
    let mut seen = Vec::new();
    visit_proximity(&ev, |dbm, _| seen.push(dbm));
    assert_eq!(seen, [-51]);
}
