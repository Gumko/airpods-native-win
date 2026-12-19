use airpods_protocol::ble::{
    APPLE_COMPANY_ID, CONTINUITY_TYPE_PROXIMITY_PAIRING, format_hex, parse_apple_manufacturer_data,
    parse_proximity_pairing,
};
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStoppedEventArgs, BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;

#[derive(Debug)]
struct BleAppleEvent {
    rpa_addr: u64,
    rssi: i16,
    local_name: String,
    payload: Vec<u8>,
}

fn format_rpa(addr: u64) -> String {
    let b = addr.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    )
}

pub fn run_ble_scan(
    seconds: u64,
    all_apple: bool,
    show_raw_duplicates: bool,
) -> windows::core::Result<()> {
    println!("\n=== 6. Live BLE Apple Continuity Scan (Company 0x004C) ===");
    if seconds == 0 {
        println!("  Scanning continuously (Ctrl+C to stop)...");
    } else {
        println!(
            "  Scanning for {seconds}s (tip: open your AirPods 5 case lid or wear/remove a bud)..."
        );
    }

    match windows::Devices::Bluetooth::BluetoothAdapter::GetDefaultAsync().and_then(|op| op.get()) {
        Ok(adapter) => println!(
            "  [Adapter: LE={:?}, central={:?}, extended advertising={:?}]",
            adapter.IsLowEnergySupported(),
            adapter.IsCentralRoleSupported(),
            adapter.IsExtendedAdvertisingSupported()
        ),
        Err(e) => println!("  [Bluetooth adapter query failed: {e}]"),
    }
    let (tx, rx) = mpsc::channel::<BleAppleEvent>();
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;

    let token = watcher.Received(&TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_sender, args| {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let rpa_addr = args.BluetoothAddress().unwrap_or(0);
        let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
        let Ok(adv) = args.Advertisement() else {
            return Ok(());
        };
        let local_name = adv
            .LocalName()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let Ok(mfg_list) = adv.ManufacturerData() else {
            return Ok(());
        };
        let count = mfg_list.Size().unwrap_or(0);
        for i in 0..count {
            let Ok(item) = mfg_list.GetAt(i) else {
                continue;
            };
            if item.CompanyId().unwrap_or(0) != APPLE_COMPANY_ID {
                continue;
            }
            let Ok(buf) = item.Data() else {
                continue;
            };
            let len = buf.Length().unwrap_or(0) as usize;
            if len == 0 {
                continue;
            }
            let Ok(reader) = DataReader::FromBuffer(&buf) else {
                continue;
            };
            let mut bytes = vec![0u8; len];
            if reader.ReadBytes(&mut bytes).is_ok() {
                let _ = tx.send(BleAppleEvent {
                    rpa_addr,
                    rssi,
                    local_name: local_name.clone(),
                    payload: bytes,
                });
            }
        }
        Ok(())
    }))?;

    let stop_tok = watcher.Stopped(&TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementWatcherStoppedEventArgs,
    >::new(move |_sender, args| {
        if let Some(a) = args.as_ref() {
            println!("  [BLE watcher Stopped: error={:?}]", a.Error());
        }
        Ok(())
    }))?;

    watcher.Start()?;
    println!(
        "  [BLE watcher Status right after Start: {:?}]",
        watcher.Status()
    );

    let start = Instant::now();
    let deadline = if seconds == 0 {
        None
    } else {
        Some(start + Duration::from_secs(seconds))
    };

    // Deduplicate identical payloads per RPA unless RSSI shifted notably or --raw is enabled.
    let mut last_seen: HashMap<(u64, u8), (Vec<u8>, i16)> = HashMap::new();
    let mut total_apple = 0usize;
    let mut total_proximity = 0usize;

    loop {
        if let Some(end) = deadline
            && Instant::now() >= end
        {
            break;
        }
        let wait = deadline
            .map(|end| {
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(200))
            })
            .unwrap_or(Duration::from_millis(200));

        let ev = match rx.recv_timeout(wait) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        total_apple += 1;
        let elapsed = start.elapsed().as_secs_f32();
        let tlvs = parse_apple_manufacturer_data(&ev.payload);

        for tlv in tlvs {
            let is_prox = tlv.msg_type == CONTINUITY_TYPE_PROXIMITY_PAIRING;
            if is_prox {
                total_proximity += 1;
            }
            if !is_prox && !all_apple {
                continue;
            }

            let key = (ev.rpa_addr, tlv.msg_type);
            let changed = match last_seen.get(&key) {
                Some((prev_bytes, prev_rssi)) => {
                    show_raw_duplicates
                        || prev_bytes.as_slice() != ev.payload.as_slice()
                        || (ev.rssi - *prev_rssi).abs() >= 6
                }
                None => true,
            };

            if !changed {
                continue;
            }
            last_seen.insert(key, (ev.payload.clone(), ev.rssi));

            if is_prox {
                if let Some(pkt) = parse_proximity_pairing(tlv.value) {
                    let name_suffix = if ev.local_name.is_empty() {
                        String::new()
                    } else {
                        format!(" name=\"{}\"", ev.local_name)
                    };
                    println!(
                        "  [{elapsed:5.1}s] PROXIMITY rpa={} rssi={}dBm{} | model={} (le=0x{:04X} be=0x{:04X})",
                        format_rpa(ev.rpa_addr),
                        ev.rssi,
                        name_suffix,
                        pkt.model,
                        pkt.model_id_le,
                        pkt.model_id_be,
                    );
                    println!(
                        "          L={} (chg={} ear={}) | R={} (chg={} ear={}) | Case={} (chg={}) | lid_open={} (cnt={}) | flip={}",
                        pkt.left_battery,
                        pkt.left_charging,
                        pkt.left_in_ear,
                        pkt.right_battery,
                        pkt.right_charging,
                        pkt.right_in_ear,
                        pkt.case_battery,
                        pkt.case_charging,
                        pkt.lid_open,
                        pkt.lid_open_counter,
                        pkt.utp_flipped,
                    );
                    println!(
                        "          raw_fields: pfx=0x{:02X} st=0x{:02X} pods=0x{:02X} case=0x{:02X} lid=0x{:02X} col=0x{:02X} tail={}B",
                        pkt.prefix,
                        pkt.status_byte,
                        pkt.pods_battery_byte,
                        pkt.case_charging_byte,
                        pkt.lid_byte,
                        pkt.color_byte,
                        pkt.encrypted_tail_len,
                    );
                    println!("          hex: {}", format_hex(&ev.payload));
                } else if all_apple {
                    println!(
                        "  [{elapsed:5.1}s] Apple 0x07 (non-AirPods len={}) rpa={} rssi={}dBm hex={}",
                        tlv.value.len(),
                        format_rpa(ev.rpa_addr),
                        ev.rssi,
                        format_hex(&ev.payload)
                    );
                }
            } else {
                println!(
                    "  [{elapsed:5.1}s] Apple 0x{:02X} ({}) len={} rpa={} rssi={}dBm hex={}",
                    tlv.msg_type,
                    tlv.type_name(),
                    tlv.value.len(),
                    format_rpa(ev.rpa_addr),
                    ev.rssi,
                    format_hex(&ev.payload)
                );
            }
        }
    }

    println!("  [BLE watcher Status before Stop: {:?}]", watcher.Status());
    let _ = watcher.Stop();
    let _ = watcher.RemoveReceived(token);
    let _ = watcher.RemoveStopped(stop_tok);
    println!(
        "\n  Scan summary: apple_packets={total_apple}, proximity_pairing_0x07={total_proximity}"
    );
    Ok(())
}
