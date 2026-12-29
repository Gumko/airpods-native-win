use airpods_protocol::models::{AAP_SERVICE_UUID, APPLE_VENDOR_ID, AirPodsModel};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
};
use windows::Win32::Foundation::HANDLE;

#[derive(Debug, Clone)]
pub struct PairedAirPodsInfo {
    pub name: String,
    pub container: Option<[u8; 16]>,
    pub bt_address: u64,
    pub product_id: Option<u16>,
    /// Only true for a PID obtained from this Classic address's own PnP nodes.
    pub product_id_matches_address: bool,
    pub classic_connected: bool,
    pub aap_service_present: bool,
}

impl PairedAirPodsInfo {
    /// Anonymous PnP entries may identify a model for display, but cannot
    /// authorize device-specific commands on a Classic Bluetooth link.
    pub fn link_product_id(&self) -> Option<u16> {
        self.product_id.filter(|_| self.bt_address != 0 && self.product_id_matches_address)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ApplePnpEntry {
    bt_address: Option<u64>,
    product_id: Option<u16>,
    is_aap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassicBtDevice {
    name: String,
    bt_address: u64,
    connected: bool,
}

#[derive(Debug, Clone, Default)]
struct PnpAggregate {
    product_id: Option<u16>,
    conflicting_models: bool,
    aap_service_present: bool,
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

fn extract_hex_after(haystack: &str, marker: &str) -> Option<u16> {
    let pos = haystack.find(marker)? + marker.len();
    let hex = haystack[pos..].split(['&', '_', '\\']).next()?;
    if hex.len() != 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(hex, 16).ok()
}

fn extract_bt_addr_from_instance(upper: &str) -> Option<u64> {
    let last_seg = upper.rsplit('\\').next()?;
    for token in last_seg.split(['&', '_']) {
        if token.len() == 12 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            return u64::from_str_radix(token, 16).ok();
        }
    }
    None
}

fn parse_apple_pnp_instance_id(instance_id: &str) -> Option<ApplePnpEntry> {
    let upper = instance_id.to_ascii_uppercase();
    let vid_tag = format!("VID&0001{:04X}_PID&", APPLE_VENDOR_ID);
    if !upper.contains(&vid_tag) {
        return None;
    }
    Some(ApplePnpEntry {
        bt_address: extract_bt_addr_from_instance(&upper),
        product_id: Some(extract_hex_after(&upper, &vid_tag)?),
        is_aap: upper.contains(AAP_SERVICE_UUID),
    })
}

fn is_known_airpods_pid(pid: Option<u16>) -> bool {
    pid.is_some_and(|p| AirPodsModel::from_product_id(p).is_known())
}

fn is_airpods_candidate(info: &PairedAirPodsInfo) -> bool {
    info.aap_service_present || is_known_airpods_pid(info.product_id)
        || info.name.to_ascii_lowercase().contains("airpods")
}

fn candidate_rank(info: &PairedAirPodsInfo) -> (bool, bool, bool, bool, bool, bool) {
    let known_pid = is_known_airpods_pid(info.product_id);
    (
        info.classic_connected && (info.aap_service_present || known_pid),
        info.aap_service_present,
        info.classic_connected,
        known_pid,
        info.product_id.is_some(),
        info.bt_address != 0,
    )
}

fn select_best_airpods(
    pnp_entries: &[ApplePnpEntry],
    bt_devices: &[ClassicBtDevice],
) -> Option<PairedAirPodsInfo> {
    let mut by_addr: BTreeMap<u64, PnpAggregate> = BTreeMap::new();
    let mut anon_pnp: Vec<&ApplePnpEntry> = Vec::new();

    for entry in pnp_entries {
        if let Some(addr) = entry.bt_address.filter(|&addr| addr != 0) {
            let agg = by_addr.entry(addr).or_default();
            if is_known_airpods_pid(agg.product_id)
                && is_known_airpods_pid(entry.product_id)
                && agg.product_id != entry.product_id
            {
                agg.conflicting_models = true;
                agg.product_id = None;
            } else if !agg.conflicting_models
                && (agg.product_id.is_none() || is_known_airpods_pid(entry.product_id))
            {
                agg.product_id = entry.product_id;
            }
            agg.aap_service_present |= entry.is_aap;
        } else {
            anon_pnp.push(entry);
        }
    }

    // Keep upstream's single-model hint for ranking and filtering BLE reports.
    // Never grant access to model-specific commands based on this hint.
    let mut ids = anon_pnp.iter()
        .filter(|e| e.is_aap || is_known_airpods_pid(e.product_id))
        .filter_map(|e| e.product_id);
    let fallback_anon_pid = ids.next().filter(|pid| {
        ids.all(|other| other == *pid)
            && bt_devices.iter().filter(|d| d.name.to_ascii_lowercase().contains("airpods")).count() == 1
    });
    let fallback_anon_aap = fallback_anon_pid.is_some()
        && anon_pnp.iter().any(|e| e.is_aap && e.product_id == fallback_anon_pid);

    let mut candidates: Vec<PairedAirPodsInfo> = Vec::new();
    for dev in bt_devices {
        let name_match = dev.name.to_ascii_lowercase().contains("airpods");
        if let Some(agg) = by_addr.get(&dev.bt_address) {
            candidates.push(PairedAirPodsInfo {
                container: None,
                name: dev.name.clone(),
                bt_address: dev.bt_address,
                product_id: agg.product_id,
                product_id_matches_address: agg.product_id.is_some(),
                classic_connected: dev.connected,
                aap_service_present: agg.aap_service_present,
            });
        } else if name_match {
            candidates.push(PairedAirPodsInfo {
                container: None,
                name: dev.name.clone(),
                bt_address: dev.bt_address,
                product_id: fallback_anon_pid,
                product_id_matches_address: false,
                classic_connected: dev.connected,
                aap_service_present: fallback_anon_aap,
            });
        }
    }

    if let Some(best) = candidates.into_iter().filter(is_airpods_candidate).max_by_key(candidate_rank) {
        return Some(best);
    }

    let pnp_candidates = by_addr
        .into_iter()
        .map(|(addr, agg)| PairedAirPodsInfo {
            container: None,
            name: "AirPods".to_string(),
            bt_address: addr,
            product_id: agg.product_id,
            product_id_matches_address: agg.product_id.is_some(),
            classic_connected: false,
            aap_service_present: agg.aap_service_present,
        })
        .chain(anon_pnp.into_iter().filter_map(|e| {
            e.product_id.map(|pid| PairedAirPodsInfo {
                container: None,
                name: "AirPods".to_string(),
                bt_address: 0,
                product_id: Some(pid),
                product_id_matches_address: false,
                classic_connected: false,
                aap_service_present: e.is_aap,
            })
        }));

    pnp_candidates
        .filter(|p| p.aap_service_present || is_known_airpods_pid(p.product_id))
        .max_by_key(candidate_rank)
}

// The active selection scopes normal polling. The picker and the service's
// independent validation must enumerate beyond this container.
pub static SERVICE_CONTAINER: std::sync::Mutex<Option<[u8; 16]>> = std::sync::Mutex::new(None);

#[derive(Default)]
struct Inventory {
    containers: BTreeMap<u64, [u8; 16]>,
    pnp_entries: Vec<ApplePnpEntry>,
    bt_devices: Vec<ClassicBtDevice>,
}

impl Inventory {
    // Collect before pinning to one container. Duplicate nodes for one pair
    // must not look like a second set of earbuds.
    fn paired_models(&self) -> Vec<(u16, [u8; 16])> {
        self.pnp_entries.iter().filter_map(|node| {
            let id = self.containers.get(&node.bt_address?)?;
            Some((node.product_id?, *id))
        }).collect()
    }

    fn selectable(&self) -> Vec<PairedAirPodsInfo> {
        let mut pairs = BTreeMap::new();
        for dev in &self.bt_devices {
            let address = dev.bt_address;
            let Some(&id) = self.containers.get(&address) else { continue };
            if address == 0 || id == [0; 16]
                || self.containers.values().filter(|&&other| other == id).count() != 1
            {
                continue;
            }
            let nodes: Vec<_> = self.pnp_entries.iter()
                .filter(|e| e.bt_address == Some(address)).cloned().collect();
            let Some(mut pair) = select_best_airpods(&nodes, std::slice::from_ref(dev)) else {
                continue;
            };
            if !is_known_airpods_pid(pair.link_product_id()) {
                continue;
            }
            pair.container = Some(id);
            pairs.entry(id).or_insert(pair);
        }
        let mut pairs: Vec<_> = pairs.into_values().collect();
        pairs.sort_by_cached_key(|pair| pair.name.to_lowercase());
        pairs
    }
}

/// List paired, address-verified AirPods including offline and renamed pairs.
/// A name or anonymous model hint alone cannot authorize a switch.
pub fn paired_airpods() -> Vec<PairedAirPodsInfo> {
    scan_devices(true).selectable()
}

fn scan_devices(paired_only: bool) -> Inventory {
    let mut containers = BTreeMap::new();
    let mut pnp_entries = Vec::new();

    unsafe {
        if let Ok(dev_info) =
            SetupDiGetClassDevsW(None, None, None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        {
            let mut idx = 0u32;
            loop {
                let mut dev_data = SP_DEVINFO_DATA {
                    cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInfo(dev_info, idx, &mut dev_data).is_err() {
                    break;
                }
                idx += 1;

                let mut id_buf = [0u16; 512];
                if SetupDiGetDeviceInstanceIdW(dev_info, &dev_data, Some(&mut id_buf), None)
                    .is_err()
                {
                    continue;
                }
                let instance_id = wide_z_to_string(&id_buf);
                if let Some(entry) = parse_apple_pnp_instance_id(&instance_id) {
                    use windows::Win32::Devices::{
                        DeviceAndDriverInstallation::SetupDiGetDevicePropertyW, Properties::*,
                    };
                    let mut kind = DEVPROPTYPE::default();
                    let mut bytes = [0; 16];
                    if let Some(addr) = entry.bt_address.filter(|&addr| addr != 0)
                        && SetupDiGetDevicePropertyW(
                            dev_info,
                            &dev_data,
                            &DEVPKEY_Device_ContainerId,
                            &mut kind,
                            Some(&mut bytes),
                            None,
                            0,
                        )
                        .is_ok()
                        && kind == DEVPROP_TYPE_GUID
                        && bytes != [0; 16]
                    {
                        // Conflicting container IDs cannot safely identify an audio endpoint.
                        containers.entry(addr).and_modify(|id| {
                            if *id != bytes { *id = [0; 16]; }
                        }).or_insert(bytes);
                    }
                    pnp_entries.push(entry);
                }
            }
            let _ = SetupDiDestroyDeviceInfoList(dev_info);
        }
    }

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

    let mut bt_devices = Vec::new();
    unsafe {
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(find_handle) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                if !paired_only || info.fAuthenticated.as_bool() || info.fRemembered.as_bool() {
                    bt_devices.push(ClassicBtDevice {
                        name: wide_z_to_string(&info.szName),
                        bt_address: info.Address.Anonymous.ullLong,
                        connected: info.fConnected.as_bool(),
                    });
                }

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
    }

    containers.retain(|_, id| *id != [0; 16]);
    Inventory { containers, pnp_entries, bt_devices }
}

/// Discovers the current pair. A missing pinned device must never select another.
pub fn discover_paired_airpods() -> Option<PairedAirPodsInfo> {
    current_pair(scan_devices(false))
}

pub(crate) fn discover_for_telemetry() -> (Option<PairedAirPodsInfo>, Vec<(u16, [u8; 16])>) {
    let inventory = scan_devices(false);
    let models = inventory.paired_models();
    (current_pair(inventory), models)
}

fn current_pair(inventory: Inventory) -> Option<PairedAirPodsInfo> {
    let Inventory { containers, mut pnp_entries, mut bt_devices } = inventory;
    if let Some(target) = *SERVICE_CONTAINER.lock().ok()? {
        pnp_entries.retain(|e| {
            e.bt_address
                .is_some_and(|a| containers.get(&a) == Some(&target))
        });
        bt_devices.retain(|b| containers.get(&b.bt_address) == Some(&target));
    }
    let mut info = select_best_airpods(&pnp_entries, &bt_devices)?;
    info.container = containers.get(&info.bt_address).copied();
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_blocks_ambiguous_ble_even_before_the_first_handoff() {
        use airpods_protocol::{FusionConfig, TelemetryFusion, parse_proximity_pairing};
        let mut inventory = Inventory::default();
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        let adv = parse_proximity_pairing(&[1, 0x27, 0x20, 0x73, 0x99, 0x32, 1, 0]).unwrap();
        for addr in [1, 1, 2] {
            inventory.containers.insert(addr, [addr as u8; 16]);
            inventory.pnp_entries.push(ApplePnpEntry {
                bt_address: Some(addr), product_id: Some(0x2027), is_aap: true,
            });
            for (pid, container) in inventory.paired_models() {
                fusion.note_paired_model(pid, container);
            }
            let accepted = fusion.ingest_ble(&adv, -50, std::time::Instant::now()).is_some();
            assert_eq!(accepted, addr == 1);
        }
    }

    #[test]
    fn picker_lists_distinct_paired_devices_and_rejects_ambiguous_identities() {
        let mut inventory = Inventory::default();
        for (addr, pid) in [(1, 0x2027), (2, 0x202d), (3, 0x0269), (4, 0x2027), (5, 0x2024)] {
            inventory.bt_devices.push(ClassicBtDevice {
                name: "Headphones".into(), bt_address: addr, connected: addr == 2,
            });
            inventory.containers.insert(addr, [addr as u8; 16]);
            inventory.pnp_entries.push(ApplePnpEntry {
                bt_address: Some(addr), product_id: Some(pid), is_aap: false,
            });
        }
        inventory.bt_devices.push(inventory.bt_devices[0].clone());
        inventory.containers.insert(5, [4; 16]);
        let pairs = inventory.selectable();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].container, Some([1; 16]));
        assert_eq!(pairs[1].link_product_id(), Some(0x202d));
        assert!(!pairs[0].classic_connected && pairs[1].classic_connected);
        inventory.pnp_entries.push(ApplePnpEntry {
            bt_address: Some(1), product_id: Some(0x202d), is_aap: true,
        });
        inventory.containers.remove(&2);
        assert!(inventory.selectable().is_empty());
    }

    #[test]
    #[ignore = "Reads the local paired-device inventory without connecting"]
    fn live_picker_inventory() {
        let pairs = paired_airpods();
        for pair in &pairs {
            println!("Picker model {:?}, connected={}", pair.link_product_id().map(AirPodsModel::from_product_id), pair.classic_connected);
            assert!(pair.container.is_some() && pair.bt_address != 0);
        }
        assert!(!pairs.is_empty());
    }

    #[test]
    fn anonymous_hint_filters_neighbors_without_authorizing_studio() {
        use airpods_protocol::{FusionConfig, TelemetryFusion, parse_proximity_pairing};
        use std::time::{Duration, Instant};

        let bt = ClassicBtDevice { name: "AirPods".into(), bt_address: 1, connected: true };
        let hint = ApplePnpEntry { bt_address: None, product_id: Some(0x2027), is_aap: true };
        let pair = select_best_airpods(&[hint], &[bt]).unwrap();
        assert_eq!(pair.link_product_id(), None);
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        fusion.select_device(pair.bt_address, pair.container);
        fusion.update_pnp(Some(pair.name), pair.product_id, pair.classic_connected, pair.aap_service_present);
        let now = Instant::now();
        let packet = |lo| parse_proximity_pairing(&[1, lo, 0x20, 2, 0x80, 0, 8, 0]).unwrap();
        assert!(fusion.ingest_ble(&packet(0x19), -50, now).is_none());
        assert!(fusion.ingest_ble(&packet(0x27), -45, now + Duration::from_millis(150)).is_some());
        assert_eq!(fusion.snapshot(now + Duration::from_secs(1)).model, AirPodsModel::AirPodsPro3);
    }

    #[test]
    fn connected_pair_with_one_model_hint_beats_renamed_offline_aap() {
        let bt = [
            ClassicBtDevice { name: "AirPods".into(), bt_address: 1, connected: true },
            ClassicBtDevice { name: "Headphones".into(), bt_address: 2, connected: false },
        ];
        for address in [None, Some(0)] {
            let entries = [
                ApplePnpEntry { bt_address: address, product_id: Some(0x2027), is_aap: true },
                ApplePnpEntry { bt_address: Some(2), product_id: Some(0x202d), is_aap: true },
            ];
            let pair = select_best_airpods(&entries, &bt).unwrap();
            assert_eq!(pair.bt_address, 1);
            assert_eq!(pair.product_id, Some(0x2027));
            assert_eq!(pair.link_product_id(), None);
        }
    }

    #[test]
    fn model_specific_commands_require_an_unambiguous_address_match() {
        let entry = |bt_address, pid| ApplePnpEntry {
            bt_address,
            product_id: Some(pid),
            is_aap: true,
        };
        let bt = [
            ClassicBtDevice {
                name: "AirPods Pro 3".into(),
                bt_address: 1,
                connected: false,
            },
            ClassicBtDevice {
                name: "AirPods Pro 2".into(),
                bt_address: 2,
                connected: true,
            },
        ];
        let anonymous = [entry(None, 0x2027), entry(None, 0x2024)];
        let selected = select_best_airpods(&anonymous, &bt).unwrap();
        assert_eq!(selected.bt_address, 2);
        assert_eq!(selected.product_id, None);
        assert!(!selected.aap_service_present);
        let unlinked = select_best_airpods(&anonymous, &[]).unwrap();
        assert_eq!(unlinked.link_product_id(), None);

        let linked = |entries: &[ApplePnpEntry]| {
            select_best_airpods(entries, &bt).unwrap().link_product_id()
        };
        let matched = [entry(None, 0x2027), entry(Some(2), 0x2024)];
        assert_eq!(linked(&matched), Some(0x2024));
        assert_eq!(linked(&[entry(Some(2), 0x2027)]), Some(0x2027));
        let conflict = [entry(Some(2), 0x2027), entry(Some(2), 0x2024), entry(Some(2), 0x2027)];
        assert_eq!(linked(&conflict), None);
    }

    #[test]
    fn prefers_aap_sdp_and_connected_airpods_over_first_apple_pnp_entry() {
        let pnp = vec![
            parse_apple_pnp_instance_id(
                r"BTHENUM\{0000110B-0000-1000-8000-00805F9B34FB}_VID&0001004C_PID&2019\8&1111&0&112233445566_C00000000",
            )
            .unwrap(),
            parse_apple_pnp_instance_id(&format!(
                r"BTHENUM\{{{AAP_SERVICE_UUID}}}_VID&0001004C_PID&2030\8&2222&0&AABBCCDDEEFF_C00000000"
            ))
            .unwrap(),
        ];
        let bt = vec![
            ClassicBtDevice {
                name: "Old AirPods 4".to_string(),
                bt_address: 0x1122_3344_5566,
                connected: false,
            },
            ClassicBtDevice {
                name: "AirPods (Test)".to_string(),
                bt_address: 0xAABB_CCDD_EEFF,
                connected: true,
            },
        ];

        let chosen = select_best_airpods(&pnp, &bt).expect("AirPods selected");
        assert_eq!(chosen.bt_address, 0xAABB_CCDD_EEFF);
        assert_eq!(chosen.product_id, Some(0x2030));
        assert!(chosen.aap_service_present);
        assert!(chosen.classic_connected);
    }

    #[test]
    fn connected_non_airpods_apple_device_does_not_beat_airpods_with_aap() {
        let pnp = vec![
            parse_apple_pnp_instance_id(
                r"BTHENUM\{00001124-0000-1000-8000-00805F9B34FB}_VID&0001004C_PID&0269\8&1111&0&AABBCCDDEEFF_C00000000",
            )
            .unwrap(),
            parse_apple_pnp_instance_id(&format!(
                r"BTHENUM\{{{AAP_SERVICE_UUID}}}_VID&0001004C_PID&2030\8&2222&0&AABBCCDDEEFF_C00000000"
            ))
            .unwrap(),
        ];
        let bt = vec![
            ClassicBtDevice {
                name: "Magic Mouse".to_string(),
                bt_address: 0xAABB_CCDD_EEFF,
                connected: true,
            },
            ClassicBtDevice {
                name: "AirPods".to_string(),
                bt_address: 0xAABB_CCDD_EEFF,
                connected: false,
            },
        ];

        let chosen = select_best_airpods(&pnp, &bt).expect("AirPods selected");
        assert_eq!(chosen.bt_address, 0xAABB_CCDD_EEFF);
        assert_eq!(chosen.product_id, Some(0x2030));
        assert!(chosen.aap_service_present);
    }

    #[test]
    fn pnp_fallback_without_bt_table_prefers_aap_sdp_entry() {
        let pnp = vec![
            parse_apple_pnp_instance_id(
                r"BTHENUM\{0000110B-0000-1000-8000-00805F9B34FB}_VID&0001004C_PID&2019\8&1111&0&112233445566_C00000000",
            )
            .unwrap(),
            parse_apple_pnp_instance_id(&format!(
                r"BTHENUM\{{{AAP_SERVICE_UUID}}}_VID&0001004C_PID&2030\8&2222&0&AABBCCDDEEFF_C00000000"
            ))
            .unwrap(),
        ];

        let chosen = select_best_airpods(&pnp, &[]).expect("fallback selected");
        assert_eq!(chosen.bt_address, 0xAABB_CCDD_EEFF);
        assert_eq!(chosen.product_id, Some(0x2030));
        assert!(chosen.aap_service_present);
    }
}

#[cfg(test)]
#[test]
fn pnp_rejects_malformed_product_ids() {
    for pid in ["203", "20300", "2030Z"] {
        let id = format!("BTHENUM\\VID&0001004C_PID&{pid}\\7&123456789ABC");
        assert!(parse_apple_pnp_instance_id(&id).is_none());
    }
}

#[cfg(test)]
#[test]
fn apple_mouse_is_not_a_headset() {
    let mouse = ApplePnpEntry { bt_address: Some(1), product_id: Some(0x0269), is_aap: false };
    let bt = ClassicBtDevice { name: "Magic Mouse".into(), bt_address: 1, connected: true };
    assert!(select_best_airpods(std::slice::from_ref(&mouse), &[]).is_none());
    assert!(select_best_airpods(&[mouse], &[bt]).is_none());
    let anon_mouse = ApplePnpEntry { bt_address: None, product_id: Some(0x0269), is_aap: false };
    let pods = ClassicBtDevice { name: "AirPods".into(), bt_address: 2, connected: true };
    assert_eq!(select_best_airpods(&[anon_mouse], &[pods]).unwrap().product_id, None);
}

#[cfg(test)]
#[test]
fn connected_known_pair_beats_offline_aap() {
    let pair = |addr, aap| ApplePnpEntry {
        bt_address: Some(addr), product_id: Some(0x2030), is_aap: aap,
    };
    let bt = |addr, connected| ClassicBtDevice {
        name: "Pods".into(), bt_address: addr, connected,
    };
    let best = select_best_airpods(&[pair(1, true), pair(2, false)], &[bt(1, false), bt(2, true)]);
    assert_eq!(best.unwrap().bt_address, 2);
}

#[cfg(test)]
#[test]
fn anonymous_nodes_cannot_mix_product_and_service() {
    let anon = |pid, aap| ApplePnpEntry { bt_address: None, product_id: Some(pid), is_aap: aap };
    let bt = ClassicBtDevice { name: "AirPods".into(), bt_address: 2, connected: true };
    let info = select_best_airpods(&[anon(0x202d, false), anon(0x2030, true)], &[bt]).unwrap();
    assert_eq!(info.product_id, None);
    assert!(!info.aap_service_present);
}
