//! Passive lid diagnostics. Run with a product ID in hex and duration in seconds.
//! Other Apple messages are counted by type only, without addresses or payloads.
use airpods_protocol::ble::{
    APPLE_COMPANY_ID, parse_apple_manufacturer_data, parse_proximity_pairing,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs as Event, BluetoothLEAdvertisementWatcher as Watcher,
    BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

fn main() -> windows::core::Result<()> {
    let mut args = std::env::args().skip(1);
    let pid = args
        .next()
        .and_then(|a| u16::from_str_radix(a.trim_start_matches("0x"), 16).ok())
        .expect("expected AirPods product ID in hex");
    let seconds = args
        .next()
        .and_then(|a| a.parse::<u32>().ok())
        .unwrap_or(60);
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let result = observe(pid, seconds);
    unsafe { RoUninitialize() };
    result
}

fn observe(pid: u16, seconds: u32) -> windows::core::Result<()> {
    let watcher = Watcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Passive)?;
    watcher.SignalStrengthFilter()?.SetSamplingInterval(None)?;
    let counts = Arc::new(Mutex::new(BTreeMap::<String, u32>::new()));
    let output = Arc::clone(&counts);
    let token = watcher.Received(&TypedEventHandler::<Watcher, Event>::new(move |_, arg| {
        let Some(arg) = arg else { return Ok(()) };
        let items = arg.Advertisement()?.ManufacturerData()?;
        for i in 0..items.Size()? {
            let item = items.GetAt(i)?;
            if item.CompanyId()? != APPLE_COMPANY_ID {
                continue;
            }
            let buf = item.Data()?;
            let mut data = vec![0; buf.Length()? as usize];
            DataReader::FromBuffer(&buf)?.ReadBytes(&mut data)?;
            for tlv in parse_apple_manufacturer_data(&data) {
                let key = if tlv.msg_type == 7 {
                    let Some(pkt) = parse_proximity_pairing(tlv.value) else {
                        continue;
                    };
                    if pkt.model.product_id() != pid {
                        continue;
                    }
                    format!(
                        "pods/{:02x}/{:02x}/{:02x}",
                        pkt.status_byte, pkt.case_charging_byte, pkt.lid_byte
                    )
                } else {
                    format!("type/{:02x}/{}", tlv.msg_type, tlv.value.len())
                };
                *output.lock().unwrap().entry(key).or_default() += 1;
            }
        }
        Ok(())
    }))?;
    watcher.Start()?;
    for sec in 1..=seconds {
        std::thread::sleep(Duration::from_secs(1));
        let sample = std::mem::take(&mut *counts.lock().unwrap());
        println!("{sec} {:?} {sample:?}", watcher.Status()?);
    }
    watcher.Stop()?;
    watcher.RemoveReceived(token)
}
