use airpods_protocol::models::{AAP_SERVICE_UUID, APPLE_VENDOR_ID, AirPodsModel, UARPS_SERVICE_UUID};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
    BLUETOOTH_RADIO_INFO, BluetoothFindDeviceClose, BluetoothFindFirstDevice,
    BluetoothFindFirstRadio, BluetoothFindNextDevice, BluetoothFindNextRadio,
    BluetoothFindRadioClose, BluetoothGetRadioInfo,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};

#[derive(Debug, Clone)]
pub struct RadioSummary {
    pub name: String,
    pub manufacturer: u16,
    pub lmp_subversion: u16,
    pub address: u64,
}

#[derive(Debug, Clone)]
pub struct PairedDeviceSummary {
    pub name: String,
    pub address: u64,
    pub connected: bool,
    pub remembered: bool,
    pub authenticated: bool,
}

#[derive(Debug, Clone)]
pub struct ApplePnpService {
    pub service_uuid: String,
    pub service_label: &'static str,
    pub product_id: u16,
    pub friendly_name: String,
}

pub fn format_bt_addr(addr: u64, show_mac: bool) -> String {
    let b = addr.to_be_bytes();
    if show_mac {
        format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            b[2], b[3], b[4], b[5], b[6], b[7]
        )
    } else {
        format!("{:02X}:{:02X}:**:**:**:{:02X}", b[2], b[3], b[7])
    }
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

pub fn enumerate_radios() -> Vec<RadioSummary> {
    let mut radios = Vec::new();
    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };

    unsafe {
        let mut radio_handle = HANDLE::default();
        let Ok(find_handle) = BluetoothFindFirstRadio(&params, &mut radio_handle) else {
            return radios;
        };

        loop {
            let mut info = BLUETOOTH_RADIO_INFO {
                dwSize: size_of::<BLUETOOTH_RADIO_INFO>() as u32,
                ..Default::default()
            };
            if BluetoothGetRadioInfo(radio_handle, &mut info) == 0 {
                radios.push(RadioSummary {
                    name: wide_z_to_string(&info.szName),
                    manufacturer: info.manufacturer,
                    lmp_subversion: info.lmpSubversion,
                    address: info.address.Anonymous.ullLong,
                });
            }
            let _ = CloseHandle(radio_handle);

            radio_handle = HANDLE::default();
            if BluetoothFindNextRadio(find_handle, &mut radio_handle).is_err() {
                break;
            }
        }
        let _ = BluetoothFindRadioClose(find_handle);
    }

    radios
}

pub fn enumerate_paired_devices() -> Vec<PairedDeviceSummary> {
    let mut devices = Vec::new();
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnUnknown: false.into(),
        fReturnConnected: true.into(),
        fIssueInquiry: false.into(),
        cTimeoutMultiplier: 0,
        hRadio: HANDLE::default(),
    };

    unsafe {
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        let Ok(find_handle) = BluetoothFindFirstDevice(&params, &mut info) else {
            return devices;
        };

        loop {
            devices.push(PairedDeviceSummary {
                name: wide_z_to_string(&info.szName),
                address: info.Address.Anonymous.ullLong,
                connected: info.fConnected.as_bool(),
                remembered: info.fRemembered.as_bool(),
                authenticated: info.fAuthenticated.as_bool(),
            });

            info = BLUETOOTH_DEVICE_INFO {
                dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                ..Default::default()
            };
            if BluetoothFindNextDevice(find_handle, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(find_handle);
    }

    devices
}

pub fn enumerate_apple_pnp_services() -> Vec<ApplePnpService> {
    let mut services = Vec::new();
    let vid_tag = format!("VID&0001{:04X}_PID&", APPLE_VENDOR_ID);

    unsafe {
        let Ok(dev_info) =
            SetupDiGetClassDevsW(None, None, None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        else {
            return services;
        };

        let mut index = 0u32;
        loop {
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(dev_info, index, &mut dev_data).is_err() {
                break;
            }
            index += 1;

            let mut id_buf = [0u16; 512];
            if SetupDiGetDeviceInstanceIdW(dev_info, &dev_data, Some(&mut id_buf), None).is_err() {
                continue;
            }
            let instance_id = wide_z_to_string(&id_buf);
            let upper = instance_id.to_ascii_uppercase();
            if !upper.contains(&vid_tag) {
                continue;
            }

            let pid = extract_hex_after(&upper, "PID&").unwrap_or(0);
            let uuid = extract_braced_uuid(&upper).unwrap_or_default();
            let service_label = classify_service_uuid(&uuid);

            let friendly_name = get_device_reg_string(dev_info, &dev_data, SPDRP_FRIENDLYNAME)
                .unwrap_or_else(|| "(no friendly name)".to_string());

            services.push(ApplePnpService {
                service_uuid: uuid,
                service_label,
                product_id: pid,
                friendly_name,
            });
        }

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
    }

    services
}

unsafe fn get_device_reg_string(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    prop: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut raw = [0u8; 512];
    let mut required = 0u32;
    let res = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            dev_info,
            dev_data,
            prop,
            None,
            Some(&mut raw),
            Some(&mut required),
        )
    };
    if res.is_err() || required < 2 {
        return None;
    }
    let u16_count = (required as usize / 2).min(raw.len() / 2);
    let mut wide = Vec::with_capacity(u16_count);
    for &[lo, hi] in raw[..u16_count * 2].as_chunks::<2>().0 {
        wide.push(u16::from_le_bytes([lo, hi]));
    }
    Some(wide_z_to_string(&wide))
}

fn extract_hex_after(haystack: &str, marker: &str) -> Option<u16> {
    let pos = haystack.find(marker)? + marker.len();
    let hex: String = haystack[pos..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .take(4)
        .collect();
    u16::from_str_radix(&hex, 16).ok()
}

fn extract_braced_uuid(haystack: &str) -> Option<String> {
    let start = haystack.find('{')? + 1;
    let end = haystack[start..].find('}')? + start;
    Some(haystack[start..end].to_string())
}

fn classify_service_uuid(uuid_upper: &str) -> &'static str {
    if uuid_upper == AAP_SERVICE_UUID {
        "AAP Server (L2CAP 0x1001)"
    } else if uuid_upper == UARPS_SERVICE_UUID {
        "UARPS (Firmware/Restore)"
    } else if uuid_upper.starts_with("0000110B-") {
        "A2DP Audio Sink (Stereo)"
    } else if uuid_upper.starts_with("0000110C-") || uuid_upper.starts_with("0000110E-") {
        "AVRCP Transport"
    } else if uuid_upper.starts_with("0000111E-") || uuid_upper.starts_with("0000111F-") {
        "HFP Hands-Free"
    } else if uuid_upper.starts_with("00001801-") || uuid_upper.starts_with("00001800-") {
        "GATT"
    } else if uuid_upper.starts_with("00001000-") {
        "SDP Service Discovery"
    } else {
        "Other BT Service"
    }
}

pub fn print_pnp_report(show_mac: bool) {
    println!("=== 1. Bluetooth Radios ===");
    let radios = enumerate_radios();
    if radios.is_empty() {
        println!("  (no active Bluetooth radio found)");
    } else {
        for r in &radios {
            println!(
                "  - {} | addr={} | mfg=0x{:04X} | lmp_sub=0x{:04X}",
                r.name,
                format_bt_addr(r.address, show_mac),
                r.manufacturer,
                r.lmp_subversion
            );
        }
    }

    println!("\n=== 2. Paired Classic Bluetooth Devices ===");
    let paired = enumerate_paired_devices();
    if paired.is_empty() {
        println!("  (none)");
    } else {
        for d in &paired {
            println!(
                "  - {} | addr={} | connected={} | paired={}",
                d.name,
                format_bt_addr(d.address, show_mac),
                d.connected,
                d.authenticated || d.remembered
            );
        }
    }

    println!("\n=== 3. Active Apple PnP Services (VID 0x004C) ===");
    let services = enumerate_apple_pnp_services();
    if services.is_empty() {
        println!("  (no present Apple Bluetooth PnP services)");
        return;
    }

    let mut by_pid: BTreeMap<u16, Vec<&ApplePnpService>> = BTreeMap::new();
    for s in &services {
        by_pid.entry(s.product_id).or_default().push(s);
    }

    for (pid, group) in by_pid {
        let model = AirPodsModel::from_product_id(pid);
        let caps = model.capabilities();
        println!("  Model: {model}");
        println!(
            "    Capabilities: ANC={} Transparency={} Adaptive={} ConvAware={} SwipeVol={} HeadGestures={} CaseSpeaker={}",
            caps.has_anc,
            caps.has_transparency,
            caps.has_adaptive_audio,
            caps.has_conversation_awareness,
            caps.has_swipe_volume,
            caps.has_head_gestures,
            caps.has_case_speaker
        );
        for s in group {
            println!(
                "    * [{}] {} (UUID: {})",
                s.service_label, s.friendly_name, s.service_uuid
            );
        }
    }
}
