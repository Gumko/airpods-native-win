use crate::usbip_server::{USBIP_BUSID, USBIP_PORT};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DI_ENUMSINGLEINF, DI_FLAGSEX_ALLOWEXCLUDEDDRVS, DI_QUIETINSTALL, DIGCF_ALLCLASSES, DIGCF_PRESENT,
    DIIDFLAG_INSTALLNULLDRIVER, DIINSTALLDEVICE_FLAGS, DiInstallDevice, SP_DEVINFO_DATA,
    SP_DEVINSTALL_PARAMS_W, SP_DRVINFO_DATA_V2_W, SP_DRVINFO_DETAIL_DATA_W, SPDIT_CLASSDRIVER,
    SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SPDRP_HARDWAREID, SPDRP_SECURITY, SPDRP_SECURITY_SDS,
    SPDRP_SERVICE, SetupDiBuildDriverInfoList, SetupDiCreateDeviceInfoList,
    SetupDiDestroyDeviceInfoList, SetupDiDestroyDriverInfoList, SetupDiEnumDeviceInfo,
    SetupDiEnumDriverInfoW, SetupDiGetClassDevsW, SetupDiGetDeviceInstallParamsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW, SetupDiGetDeviceRegistryPropertyW,
    SetupDiGetDriverInfoDetailW, SetupDiOpenDeviceInfoW, SetupDiSetDeviceInstallParamsW,
    SetupDiSetDeviceRegistryPropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_DriverInfPath, DEVPKEY_Device_DriverProvider, DEVPKEY_Device_Parent, DEVPROPTYPE,
};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_READ, KEY_SET_VALUE, REG_DWORD,
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::{Owned, PCWSTR, w};

const MAX_STRIKES_IN_WINDOW: usize = 3;
const STRIKE_WINDOW_SECS: u64 = 10 * 60;

/// Keep the handle alive throughout any command that can rebind the physical radio.
/// A second launcher (including its finally block) must never restore over a live proxy.
pub fn acquire_proxy_guard() -> Result<impl Drop, String> {
    acquire_guard(w!("Global\\AirPodsWinHciProxy"))
}

fn acquire_guard(name: PCWSTR) -> Result<impl Drop, String> {
    unsafe {
        let handle = CreateMutexW(None, false, name)
            .map_err(|e| format!("Failed to lock the Bluetooth adapter: {e}"))?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let guard = Owned::new(handle);
        if exists {
            return Err("AirPods proxy or driver operation already running. Stop it first.".into());
        }
        Ok(guard)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BtAdapterBackup {
    pub instance_id: String,
    pub hardware_id: String,
    pub friendly_name: String,
    pub original_inf: String,
    pub original_provider: String,
    pub crash_timestamps: Vec<u64>,
}

#[derive(Debug, Clone)]
pub struct DetectedUsbBtAdapter {
    pub instance_id: String,
    pub hardware_id: String,
    pub friendly_name: String,
    pub current_service: String,
    pub current_inf: String,
    pub current_provider: String,
}

pub fn backup_file_path() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("AirPodsWin").join("bt_driver_backup.json")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

fn looks_like_usbip_node(instance_id: &str, friendly_name: &str) -> bool {
    let id = instance_id.to_ascii_uppercase();
    let name = friendly_name.to_ascii_lowercase();
    id.contains("USBIP")
        || name.contains("usbip")
        || name.contains("usb/ip")
        || name.contains("emulated host controller")
}

fn same_usb_vid_pid(left: &str, right: &str) -> bool {
    match (adapter_usb_id(left), adapter_usb_id(right)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn candidate_rank(adapter: &DetectedUsbBtAdapter, saved: Option<&BtAdapterBackup>) -> (u8, u8, u8) {
    let exact = saved.is_some_and(|b| b.instance_id.eq_ignore_ascii_case(&adapter.instance_id));
    let same_chip = saved.is_some_and(|b| {
        same_usb_vid_pid(&b.instance_id, &adapter.instance_id)
            || same_usb_vid_pid(&b.hardware_id, &adapter.hardware_id)
    });
    let service = adapter.current_service.to_ascii_uppercase();
    let service_rank = match service.as_str() {
        "WINUSB" => 2,
        "BTHUSB" => 1,
        _ => 0,
    };
    (u8::from(exact), u8::from(same_chip), service_rank)
}

/// Picks the physical USB Bluetooth adapter and ignores the usbip-win2 virtual radio.
fn select_physical_adapter(
    candidates: &[DetectedUsbBtAdapter],
    saved: Option<&BtAdapterBackup>,
) -> Option<DetectedUsbBtAdapter> {
    candidates
        .iter()
        .filter(|adapter| {
            let service = adapter.current_service.to_ascii_uppercase();
            if let Some(backup) = saved {
                let exact = backup
                    .instance_id
                    .eq_ignore_ascii_case(&adapter.instance_id);
                let same_chip = same_usb_vid_pid(&backup.instance_id, &adapter.instance_id)
                    || same_usb_vid_pid(&backup.hardware_id, &adapter.hardware_id);
                (exact || same_chip) && (service == "BTHUSB" || service == "WINUSB" || service.is_empty())
            } else {
                service == "BTHUSB"
            }
        })
        .max_by_key(|adapter| candidate_rank(adapter, saved))
        .cloned()
}

unsafe fn device_is_usbip_virtual(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    instance_id: &str,
    friendly_name: &str,
) -> bool {
    if looks_like_usbip_node(instance_id, friendly_name) {
        return true;
    }
    let mut current = *dev_data;
    for _ in 0..8 {
        let Some(parent_id) = (unsafe { read_dev_prop_string(dev_info, &current, &DEVPKEY_Device_Parent) })
        else {
            break;
        };
        if parent_id.is_empty() {
            break;
        }
        let parent_wide: Vec<u16> = parent_id.encode_utf16().chain([0]).collect();
        let mut parent_data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe {
            SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(parent_wide.as_ptr()),
                None,
                0,
                Some(&mut parent_data),
            )
        }
        .is_err()
        {
            return looks_like_usbip_node(&parent_id, "");
        }
        let parent_name = unsafe {
            read_reg_string(dev_info, &parent_data, SPDRP_FRIENDLYNAME)
                .or_else(|| read_reg_string(dev_info, &parent_data, SPDRP_DEVICEDESC))
                .unwrap_or_default()
        };
        if looks_like_usbip_node(&parent_id, &parent_name) {
            return true;
        }
        current = parent_data;
    }
    false
}

/// Discovers a USB Bluetooth radio adapter (`USB\VID_...&PID_...` with service `BTHUSB`
/// or previously captured `WinUSB` matching a saved backup). Works across Intel, Qualcomm,
/// Realtek, MediaTek, Broadcom, and USB dongles.
pub fn discover_usb_bt_adapter() -> Option<DetectedUsbBtAdapter> {
    let saved = load_backup().ok();

    unsafe {
        let dev_info =
            SetupDiGetClassDevsW(None, None, None, DIGCF_ALLCLASSES | DIGCF_PRESENT).ok()?;
        let mut idx = 0u32;
        let mut candidates = Vec::new();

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
            if SetupDiGetDeviceInstanceIdW(dev_info, &dev_data, Some(&mut id_buf), None).is_err() {
                continue;
            }
            let instance_id = wide_z_to_string(&id_buf);
            let upper = instance_id.to_ascii_uppercase();
            if !upper.starts_with("USB\\VID_") {
                continue;
            }

            let service = read_reg_string(dev_info, &dev_data, SPDRP_SERVICE).unwrap_or_default();
            let service_upper = service.to_ascii_uppercase();
            if service_upper != "BTHUSB" && service_upper != "WINUSB" && !service_upper.is_empty() {
                continue;
            }

            let hardware_id = read_reg_string(dev_info, &dev_data, SPDRP_HARDWAREID)
                .unwrap_or_else(|| instance_id.clone());
            let friendly_name = read_reg_string(dev_info, &dev_data, SPDRP_FRIENDLYNAME)
                .filter(|s| !s.is_empty())
                .or_else(|| read_reg_string(dev_info, &dev_data, SPDRP_DEVICEDESC))
                .unwrap_or_else(|| "USB Bluetooth Adapter".to_string());
            if device_is_usbip_virtual(dev_info, &dev_data, &instance_id, &friendly_name) {
                continue;
            }
            let current_inf =
                read_dev_prop_string(dev_info, &dev_data, &DEVPKEY_Device_DriverInfPath)
                    .unwrap_or_default();
            let current_provider =
                read_dev_prop_string(dev_info, &dev_data, &DEVPKEY_Device_DriverProvider)
                    .unwrap_or_default();

            candidates.push(DetectedUsbBtAdapter {
                instance_id,
                hardware_id,
                friendly_name,
                current_service: service,
                current_inf,
                current_provider,
            });
        }

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        select_physical_adapter(&candidates, saved.as_ref())
    }
}

fn backup_matches_adapter(backup: &BtAdapterBackup, adapter: &DetectedUsbBtAdapter) -> bool {
    backup
        .instance_id
        .eq_ignore_ascii_case(&adapter.instance_id)
        || same_usb_vid_pid(&backup.instance_id, &adapter.instance_id)
        || same_usb_vid_pid(&backup.hardware_id, &adapter.hardware_id)
}

unsafe fn read_reg_string(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    prop: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut raw = [0u8; 512];
    let mut required = 0u32;
    unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            dev_info,
            dev_data,
            prop,
            None,
            Some(&mut raw),
            Some(&mut required),
        )
        .ok()?;
    }
    let count = (required as usize / 2).min(raw.len() / 2);
    let mut wide = Vec::with_capacity(count);
    for &[lo, hi] in raw[..count * 2].as_chunks::<2>().0 {
        wide.push(u16::from_le_bytes([lo, hi]));
    }
    Some(wide_z_to_string(&wide))
}

unsafe fn read_dev_prop_string(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &windows::Win32::Devices::Properties::DEVPROPKEY,
) -> Option<String> {
    let mut raw = [0u8; 512];
    let mut prop_type = DEVPROPTYPE::default();
    let mut required = 0u32;
    unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(&mut raw),
            Some(&mut required),
            0,
        )
        .ok()?;
    }
    let count = (required as usize / 2).min(raw.len() / 2);
    let mut wide = Vec::with_capacity(count);
    for &[lo, hi] in raw[..count * 2].as_chunks::<2>().0 {
        wide.push(u16::from_le_bytes([lo, hi]));
    }
    Some(wide_z_to_string(&wide))
}

pub fn load_backup() -> Result<BtAdapterBackup, String> {
    let path = backup_file_path();
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("Invalid backup JSON: {e}"))
}

pub fn save_backup(backup: &BtAdapterBackup) -> Result<(), String> {
    let path = backup_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let json =
        serde_json::to_string_pretty(backup).map_err(|e| format!("serialize failed: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("write {} failed: {e}", path.display()))
}

/// Records an arming strike before taking over the USB adapter.
/// If 3 strikes happened in the last 10 minutes, triggers automatic rollback and refuses takeover!
pub fn record_watchdog_strike_or_trip(
    adapter: &DetectedUsbBtAdapter,
) -> Result<BtAdapterBackup, String> {
    let now = now_epoch_secs();
    let mut backup = match load_backup() {
        Ok(mut b) if backup_matches_adapter(&b, adapter) => {
            b.instance_id = adapter.instance_id.clone();
            b
        }
        _ => {
            if adapter.current_service.eq_ignore_ascii_case("WINUSB") {
                return Err(
                    "Adapter is already on WinUSB without a saved original INF backup; run --restore-bluetooth first"
                        .to_string(),
                );
            }
            BtAdapterBackup {
                instance_id: adapter.instance_id.clone(),
                hardware_id: adapter.hardware_id.clone(),
                friendly_name: adapter.friendly_name.clone(),
                original_inf: adapter.current_inf.clone(),
                original_provider: adapter.current_provider.clone(),
                crash_timestamps: Vec::new(),
            }
        }
    };

    backup
        .crash_timestamps
        .retain(|&ts| now.saturating_sub(ts) <= STRIKE_WINDOW_SECS);
    if backup.crash_timestamps.len() >= MAX_STRIKES_IN_WINDOW {
        restore_original_bluetooth_driver()
            .map_err(|e| format!("3-strike Watchdog tripped, rollback failed: {e}"))?;
        return Err(format!(
            "3-strike Watchdog tripped ({} failures in 10 min): restored native Bluetooth driver ({})",
            backup.crash_timestamps.len(),
            backup.original_inf
        ));
    }

    backup.crash_timestamps.push(now);
    save_backup(&backup)?;
    Ok(backup)
}

/// Clears the active strike upon clean graceful shutdown.
pub fn clear_watchdog_strikes() {
    if let Ok(mut b) = load_backup()
        && !b.crash_timestamps.is_empty()
    {
        b.crash_timestamps.clear();
        if let Err(e) = save_backup(&b) {
            eprintln!("[watchdog] Failed to clear crash timestamps: {e}");
        }
    }
}

/// Locates `usbip.exe` from the Microsoft-signed `vadimgrn.usbip-win2` installation.
pub fn find_usbip_exe() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\USBip\usbip.exe",
        r"C:\Program Files (x86)\USBip\usbip.exe",
    ];
    for c in candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    Command::new("where.exe")
        .arg("usbip.exe")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(str::trim).map(PathBuf::from))
        .filter(|p| p.exists())
}

fn quiet_device_install(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: Option<&SP_DEVINFO_DATA>,
) -> Result<(), String> {
    unsafe {
        let mut params = SP_DEVINSTALL_PARAMS_W {
            cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
            ..Default::default()
        };
        let dev_ptr = dev_data.map(|d| d as *const SP_DEVINFO_DATA);
        SetupDiGetDeviceInstallParamsW(dev_info, dev_ptr, &mut params)
            .map_err(|e| format!("SetupDiGetDeviceInstallParamsW failed: {e}"))?;
        params.Flags |= DI_QUIETINSTALL;
        SetupDiSetDeviceInstallParamsW(dev_info, dev_ptr, &params)
            .map_err(|e| format!("SetupDiSetDeviceInstallParamsW(quiet) failed: {e}"))?;
    }
    Ok(())
}

fn finish_driver_install(instance_id: &str, need_reboot: bool) -> Result<bool, String> {
    if !need_reboot {
        return Ok(false);
    }
    // Restart the adapter ourselves so Windows does not keep a reboot prompt
    // after every boot-time WinUSB / USB hub driver switch. On Windows 11 26H2
    // `pnputil /restart-device` can return exit code 50 (ERROR_NOT_SUPPORTED),
    // so fall back to disable + enable.
    let pnputil = Path::new("pnputil.exe");
    if let Err(err) = checked_output(pnputil, &["/restart-device", instance_id]) {
        eprintln!("[watchdog] pnputil /restart-device failed ({err}), trying disable/enable");
        checked_output(pnputil, &["/disable-device", instance_id])?;
        std::thread::sleep(std::time::Duration::from_millis(400));
        checked_output(pnputil, &["/enable-device", instance_id])?;
    }
    Ok(true)
}

/// Removes any restrictive `Security` DACL left behind by inbox `winusb.inf`'s
/// `[VMREDIR.HW.AddReg]` (`D:P(A;;GA;;;BA)(A;;GA;;;SY)`), which otherwise locks
/// non-admin users out of Bluetooth (`ERROR_ACCESS_DENIED` / `Radio.State=Disabled`
/// / `0x8007006E`) even after switching back to `BTHUSB`.
fn clear_device_security_property(instance_id: &str) -> bool {
    unsafe {
        let Ok(dev_info) = SetupDiCreateDeviceInfoList(None, None) else {
            return false;
        };
        let cleared = (|| -> bool {
            let inst_w: Vec<u16> = instance_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(inst_w.as_ptr()),
                None,
                0,
                Some(&mut dev_data),
            )
            .is_err()
            {
                return false;
            }
            let mut had_security = false;
            for prop in [SPDRP_SECURITY, SPDRP_SECURITY_SDS] {
                let mut reg_type = 0u32;
                let mut required = 0u32;
                let _ = SetupDiGetDeviceRegistryPropertyW(
                    dev_info,
                    &dev_data,
                    prop,
                    Some(&mut reg_type),
                    None,
                    Some(&mut required),
                );
                if required > 0 {
                    had_security = true;
                    if let Err(e) =
                        SetupDiSetDeviceRegistryPropertyW(dev_info, &mut dev_data, prop, None)
                    {
                        eprintln!(
                            "[watchdog] Failed to clear device security property {:?}: {e}",
                            prop.0
                        );
                    }
                }
            }
            had_security
        })();
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        cleared
    }
}

/// Turns the Bluetooth radio back on after a failed takeover or driver restore.
/// Windows can leave `BluetoothRadioState = 0` even when the adapter is healthy.
pub fn ensure_bluetooth_radio_on() -> Result<(), String> {
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    let radios = Radio::GetRadiosAsync()
        .and_then(|op| op.get())
        .map_err(|e| format!("Radio::GetRadiosAsync failed: {e}"))?;
    for radio in radios {
        let kind = radio
            .Kind()
            .map_err(|e| format!("Radio.Kind failed: {e}"))?;
        if kind != RadioKind::Bluetooth {
            continue;
        }
        let state = radio
            .State()
            .map_err(|e| format!("Radio.State failed: {e}"))?;
        if state != RadioState::On {
            radio
                .SetStateAsync(RadioState::On)
                .and_then(|op| op.get())
                .map_err(|e| format!("Radio.SetStateAsync(On) failed: {e}"))?;
        }
    }
    Ok(())
}

/// Issue #1: taking this composite MediaTek function away from the vendor
/// stack can leave the physical radio in Code 43, even after rollback.
pub fn check_takeover(instance_id: &str) -> Result<(), String> {
    if adapter_usb_id(instance_id).as_deref() == Some("(13D3:3563)") {
        return Err("MediaTek 13D3:3563 requires its native Bluetooth driver. Tier 1 disabled (GitHub #1). BLE battery monitoring remains available.".into());
    }
    Ok(())
}

fn adapter_usb_id(instance_id: &str) -> Option<String> {
    let id = instance_id.to_ascii_uppercase();
    let (vid, rest) = id.strip_prefix("USB\\VID_")?.split_once("&PID_")?;
    let pid = rest.split(['&', '\\']).next()?;
    if [vid, pid]
        .iter()
        .all(|s| s.len() == 4 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        Some(format!("({vid}:{pid})"))
    } else {
        None
    }
}

/// usbip-win2 assigns hub ports dynamically (1..=255). Match both the exact
/// exported bus and the original radio's VID:PID in the same 'usbip port' record.
fn proxy_port(listing: &str, instance_id: &str) -> Result<Option<u8>, String> {
    let id = adapter_usb_id(instance_id).ok_or("Invalid Bluetooth USB instance ID in backup")?;
    let endpoint = format!("-> usbip://127.0.0.1:{USBIP_PORT}/{USBIP_BUSID}");
    let mut port = None;
    let mut matches_id = false;
    let mut found = None;
    for line in listing.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix("Port ") {
            matches_id = false;
            port = header
                .split_once(':')
                .and_then(|(number, _)| number.parse::<u8>().ok())
                .filter(|&p| p != 0);
        } else if line.starts_with("-> usbip://") {
            if line == endpoint && matches_id {
                let p = port.ok_or("Invalid USB/IP proxy port number")?;
                if found.replace(p).is_some() {
                    return Err("Ambiguous USB/IP proxy ports, refusing to detach".into());
                }
            }
            port = None;
            matches_id = false;
        } else if line
            .split_whitespace()
            .last()
            .is_some_and(|s| s.eq_ignore_ascii_case(&id))
        {
            matches_id = true;
        }
    }
    Ok(found)
}

pub fn bounded_output(command: &mut Command, limit: std::time::Duration) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    use std::io::Read;
    // Drain both streams while waiting. A full pipe must not block driver recovery.
    fn drain(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stream.read_to_end(&mut data);
            data
        })
    }
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(std::process::Output {
                status,
                stdout: stdout.join().unwrap_or_default(),
                stderr: stderr.join().unwrap_or_default(),
            });
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "driver utility timed out"));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn checked_output(exe: &Path, args: &[&str]) -> Result<String, String> {
    let limit = if args[0].starts_with('/') {30} else {4};
    let out = bounded_output(Command::new(exe).args(args), std::time::Duration::from_secs(limit))
        .map_err(|e| format!("{} {} failed: {e}", exe.display(), args[0]))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return Err(format!(
            "{} {} returned {}: {} {}",
            exe.display(),
            args[0],
            out.status,
            stdout.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(stdout.into_owned())
}

fn detach_proxy_port() -> Result<(), String> {
    let backup = load_backup()?;
    let exe = find_usbip_exe().ok_or("usbip.exe not found")?;
    let listing = checked_output(&exe, &["port"])?;
    if let Some(port) = proxy_port(&listing, &backup.instance_id)? {
        checked_output(&exe, &["detach", "-p", &port.to_string()])?;
    }
    Ok(())
}

/// Detach only our own virtual adapter. A USB/IP error must not block driver recovery.
pub fn detach_usbip_all() {
    if let Err(e) = detach_proxy_port() {
        eprintln!("[watchdog] USB/IP detach warning: {e}");
    }
}

/// Installs the Windows NULL driver (`DIIDFLAG_INSTALLNULLDRIVER`) onto `instance_id` to clear
/// its current Device Setup Class (`Bluetooth` or `USBDevice`) so a cross-class driver
/// (`winusb.inf` or stock `oem66.inf` `BTHUSB`) can be cleanly bound via `DiInstallDevice`.
fn set_null_driver(instance_id: &str) -> Result<bool, String> {
    unsafe {
        let dev_info = SetupDiCreateDeviceInfoList(None, None)
            .map_err(|e| format!("SetupDiCreateDeviceInfoList failed: {e}"))?;
        let res = (|| -> Result<bool, String> {
            let inst_w: Vec<u16> = instance_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(inst_w.as_ptr()),
                None,
                0,
                Some(&mut dev_data),
            )
            .map_err(|e| format!("SetupDiOpenDeviceInfoW({instance_id}) failed: {e}"))?;
            quiet_device_install(dev_info, Some(&dev_data))?;

            let mut need_reboot = windows::Win32::Foundation::BOOL(0);
            DiInstallDevice(
                None,
                dev_info,
                &dev_data,
                None,
                DIIDFLAG_INSTALLNULLDRIVER,
                Some(&mut need_reboot),
            )
            .map_err(|e| format!("DiInstallDevice(NULL driver) failed: {e}"))?;
            finish_driver_install(instance_id, need_reboot.as_bool())
        })();
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        res
    }
}

/// Asks Windows PnP (`DiInstallDevice(..., NULL, 0)`) to automatically rank and bind the best
/// signed DriverStore package (e.g. Qualcomm `oem66.inf` / `BTHUSB`) onto `instance_id`.
fn install_best_pnp_driver(instance_id: &str) -> Result<bool, String> {
    unsafe {
        let dev_info = SetupDiCreateDeviceInfoList(None, None)
            .map_err(|e| format!("SetupDiCreateDeviceInfoList failed: {e}"))?;
        let res = (|| -> Result<bool, String> {
            let inst_w: Vec<u16> = instance_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(inst_w.as_ptr()),
                None,
                0,
                Some(&mut dev_data),
            )
            .map_err(|e| format!("SetupDiOpenDeviceInfoW({instance_id}) failed: {e}"))?;
            quiet_device_install(dev_info, Some(&dev_data))?;

            let mut need_reboot = windows::Win32::Foundation::BOOL(0);
            DiInstallDevice(
                None,
                dev_info,
                &dev_data,
                None,
                DIINSTALLDEVICE_FLAGS(0),
                Some(&mut need_reboot),
            )
            .map_err(|e| format!("DiInstallDevice(default PnP driver) failed: {e}"))?;
            finish_driver_install(instance_id, need_reboot.as_bool())
        })();
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        res
    }
}

/// Restore only the saved physical adapter. A successful PnP rescan alone does not
/// prove the radio is back on its native service.
pub fn restore_original_bluetooth_driver() -> Result<String, String> {
    let current = discover_usb_bt_adapter().ok_or("No USB Bluetooth adapter found to restore")?;
    if !backup_file_path().exists() && current.current_service.eq_ignore_ascii_case("BTHUSB") {
        return Ok("Bluetooth is already on native driver; no backup to restore".into());
    }
    let mut backup = load_backup()?;
    if !backup_matches_adapter(&backup, &current) {
        return Err("Saved Bluetooth adapter is absent. Other adapters left unchanged.".into());
    }
    if !backup
        .instance_id
        .eq_ignore_ascii_case(&current.instance_id)
    {
        backup.instance_id = current.instance_id.clone();
        save_backup(&backup)?;
    }
    if current.current_service.eq_ignore_ascii_case("BTHUSB") {
        clear_watchdog_strikes();
        if clear_device_security_property(&current.instance_id) {
            eprintln!(
                "[watchdog] Cleared lingering VMREDIR Security DACL on {}; recreating devnode",
                current.instance_id
            );
            let pnputil = Path::new("pnputil.exe");
            let _ = checked_output(pnputil, &["/remove-device", &current.instance_id]);
            let _ = checked_output(pnputil, &["/scan-devices"]);
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        if let Err(e) = ensure_bluetooth_radio_on() {
            eprintln!("[watchdog] Radio restore warning: {e}");
        }
        return Ok(format!(
            "Bluetooth adapter is already on native driver ({} / {}); no PnP change needed",
            current.friendly_name, current.current_inf
        ));
    }

    detach_usbip_all();
    let instance_id = &backup.instance_id;
    let cleared_dacl = clear_device_security_property(instance_id);
    if !current.current_service.is_empty() {
        if let Err(e) = set_null_driver(instance_id) {
            eprintln!("[watchdog] Failed to clear WinUSB class: {e}");
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let cleared_dacl = clear_device_security_property(instance_id) || cleared_dacl;

    if cleared_dacl {
        // Recreate the live kernel DEVICE_OBJECT so it drops VMREDIR's BA/SY-only DACL.
        let pnputil = Path::new("pnputil.exe");
        let _ = checked_output(pnputil, &["/remove-device", instance_id]);
        let _ = checked_output(pnputil, &["/scan-devices"]);
    } else {
        match install_best_pnp_driver(instance_id) {
            Ok(_) => {}
            Err(e) => {
                eprintln!("[watchdog] {e}, trying PnPUtil.");
                let pnputil = Path::new("pnputil.exe");
                checked_output(pnputil, &["/remove-device", instance_id])?;
                checked_output(pnputil, &["/scan-devices"])?;
            }
        }
    }

    for _ in 0..10 {
        if let Some(adapter) = discover_usb_bt_adapter()
            && backup_matches_adapter(&backup, &adapter)
            && adapter.current_service.eq_ignore_ascii_case("BTHUSB")
        {
            clear_watchdog_strikes();
            if let Err(e) = ensure_bluetooth_radio_on() {
                eprintln!("[watchdog] Radio restore warning: {e}");
            }
            return Ok(format!(
                "Restored native Bluetooth driver for {} ({})",
                adapter.friendly_name, adapter.current_inf
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    Err("Could not verify BTHUSB on the saved adapter after driver restore".into())
}

// The variable-length HardwareID list shares the allocation with an aligned
// SP_DRVINFO_DETAIL_DATA_W header. A plain byte array does not guarantee that alignment.
#[repr(align(8))]
struct DriverDetail([u16; 1024]);

impl DriverDetail {
    const ID_OFFSET: usize = std::mem::offset_of!(SP_DRVINFO_DETAIL_DATA_W, HardwareID) / 2;

    fn hardware_id(&self) -> Option<String> {
        let ids = &self.0[Self::ID_OFFSET..];
        let end = ids.iter().position(|&c| c == 0)?;
        (end != 0).then(|| wide_z_to_string(&ids[..end]))
    }
}

unsafe fn driver_hardware_id(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    device: Option<*const SP_DEVINFO_DATA>,
    driver: &SP_DRVINFO_DATA_V2_W,
) -> Option<String> {
    const {
        assert!(align_of::<DriverDetail>() >= align_of::<SP_DRVINFO_DETAIL_DATA_W>());
        assert!(size_of::<DriverDetail>() >= size_of::<SP_DRVINFO_DETAIL_DATA_W>());
    }
    let mut buffer = DriverDetail([0; 1024]);
    let detail = buffer.0.as_mut_ptr().cast::<SP_DRVINFO_DETAIL_DATA_W>();
    // SAFETY: the caller owns the valid device set and enumerated driver. The
    // fixed header size and the allocation size are distinct SetupAPI arguments.
    unsafe {
        (*detail).cbSize = size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
        SetupDiGetDriverInfoDetailW(
            dev_info,
            device,
            driver,
            Some(detail),
            size_of::<DriverDetail>() as u32,
            None,
        )
        .ok()?;
    }
    buffer.hardware_id()
}

/// Read-only SetupAPI verification: confirms we can open the existing Bluetooth USB device and
/// enumerate the Microsoft-signed inbox `C:\Windows\INF\winusb.inf` (`USB\MS_COMP_VMREDIR`)
/// driver node without mutating any driver or registry state.
pub fn probe_inbox_winusb_driver_nodes(
    adapter: &DetectedUsbBtAdapter,
) -> Result<Vec<String>, String> {
    unsafe {
        let dev_info = SetupDiCreateDeviceInfoList(None, None)
            .map_err(|e| format!("SetupDiCreateDeviceInfoList(None) failed: {e}"))?;

        let res = (|| -> Result<Vec<String>, String> {
            let inst_w: Vec<u16> = adapter
                .instance_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(inst_w.as_ptr()),
                None,
                0,
                Some(&mut dev_data),
            )
            .map_err(|e| {
                format!(
                    "SetupDiOpenDeviceInfoW({}) failed: {e}",
                    adapter.instance_id
                )
            })?;

            let mut params = SP_DEVINSTALL_PARAMS_W {
                cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
                ..Default::default()
            };
            SetupDiGetDeviceInstallParamsW(dev_info, None, &mut params)
                .map_err(|e| format!("SetupDiGetDeviceInstallParamsW(set) failed: {e}"))?;

            params.Flags |= DI_ENUMSINGLEINF | DI_QUIETINSTALL;
            params.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
            let inf_path = r"C:\Windows\INF\winusb.inf";
            let inf_w: Vec<u16> = inf_path.encode_utf16().collect();
            params.DriverPath.fill(0);
            let copy_len = inf_w.len().min(params.DriverPath.len() - 1);
            params.DriverPath[..copy_len].copy_from_slice(&inf_w[..copy_len]);

            SetupDiSetDeviceInstallParamsW(dev_info, None, &params)
                .map_err(|e| format!("SetupDiSetDeviceInstallParamsW(set) failed: {e}"))?;

            SetupDiBuildDriverInfoList(dev_info, None, SPDIT_CLASSDRIVER)
                .map_err(|e| format!("SetupDiBuildDriverInfoList(set, winusb.inf) failed: {e}"))?;

            let mut entries = Vec::new();
            let mut drv_idx = 0u32;
            loop {
                let mut drv_data = SP_DRVINFO_DATA_V2_W {
                    cbSize: size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDriverInfoW(dev_info, None, SPDIT_CLASSDRIVER, drv_idx, &mut drv_data)
                    .is_err()
                {
                    break;
                }
                drv_idx += 1;

                let Some(hwid) = driver_hardware_id(dev_info, None, &drv_data) else {
                    continue;
                };
                let desc = wide_z_to_string(&drv_data.Description);
                entries.push(format!("{hwid} -> {desc}"));
            }

            let _ = SetupDiDestroyDriverInfoList(dev_info, None, SPDIT_CLASSDRIVER);
            Ok(entries)
        })();

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        res
    }
}

/// Switches ONLY the discovered USB Bluetooth adapter to Windows' 100% Microsoft-signed inbox
/// `C:\Windows\INF\winusb.inf` (`USB\MS_COMP_VMREDIR` section, which loads `winusb.sys` and
/// registers `DeviceInterfaceGUIDs = {92EC86E3-6F40-4BE2-9FFC-E3A0542073EC}` automatically!).
///
/// Uses the proven two-step cross-class SetupAPI sequence:
/// 1. Disconnects active AirPods A2DP cleanly (`KSPROPSETID_BtAudio`) so `AudioSrv` releases handles.
/// 2. Installs the NULL driver (`DIIDFLAG_INSTALLNULLDRIVER`) to clear the `Bluetooth` Setup Class.
/// 3. Builds `dev_data`'s OWN `SPDIT_CLASSDRIVER` list from `C:\Windows\INF\winusb.inf` and calls
///    `DiInstallDevice` on `USB\MS_COMP_VMREDIR` (rolling back to `BTHUSB` immediately on any error!).
pub fn bind_adapter_to_inbox_winusb(adapter: &DetectedUsbBtAdapter) -> Result<String, String> {
    check_takeover(&adapter.instance_id)?;
    if adapter.current_service.eq_ignore_ascii_case("WINUSB") {
        return Ok(format!(
            "Adapter {} is already bound to WinUSB",
            adapter.instance_id
        ));
    }

    // 0. Preflight BEFORE clearing the Bluetooth class so we never touch a working adapter
    //    when inbox `winusb.inf` does not expose `USB\MS_COMP_VMREDIR` / `WINUSB`.
    let nodes = probe_inbox_winusb_driver_nodes(adapter)?;
    let has_target = nodes.iter().any(|entry| {
        let up = entry.to_ascii_uppercase();
        up.starts_with("USB\\MS_COMP_VMREDIR ") || up.starts_with("USB\\MS_COMP_WINUSB ")
    });
    if !has_target {
        return Err(
            "Inbox C:\\Windows\\INF\\winusb.inf did not expose USB\\MS_COMP_VMREDIR or WINUSB"
                .into(),
        );
    }

    // 1. Gracefully disconnect AirPods A2DP audio so AudioSrv / Keep-Alive release BTHENUM handles
    //    before switching BTHUSB -> WinUSB (prevents PNP_VetoOutstandingOpen / reboot prompt!).
    let _ = airpods_audio::connect_or_disconnect_airpods_audio(false);
    std::thread::sleep(std::time::Duration::from_millis(700));

    // 2. Persist original INF backup & arm 3-strike watchdog BEFORE touching the driver!
    let _backup = record_watchdog_strike_or_trip(adapter)?;

    // 3. Clear the existing Bluetooth Device Setup Class via NULL driver (standard usbipd-win pattern).
    let null_reboot = set_null_driver(&adapter.instance_id)?;
    if null_reboot {
        eprintln!("[watchdog] NULL driver clear asked for a reboot; restarted the adapter quietly");
    }
    std::thread::sleep(std::time::Duration::from_millis(500));

    // 4. After the NULL driver cleared the Bluetooth class, build the list for this
    // device. DiInstallDevice can reject nodes from the global preflight list with
    // ERROR_INVALID_PARAMETER even when the same INF and hardware ID are available.
    let install_result = unsafe {
        let dev_info = SetupDiCreateDeviceInfoList(None, None)
            .map_err(|e| format!("SetupDiCreateDeviceInfoList(None) failed: {e}"))?;

        let res = (|| -> Result<String, String> {
            let inst_w: Vec<u16> = adapter
                .instance_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            SetupDiOpenDeviceInfoW(
                dev_info,
                PCWSTR(inst_w.as_ptr()),
                None,
                0,
                Some(&mut dev_data),
            )
            .map_err(|e| {
                format!(
                    "SetupDiOpenDeviceInfoW({}) failed: {e}",
                    adapter.instance_id
                )
            })?;

            let mut params = SP_DEVINSTALL_PARAMS_W {
                cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
                ..Default::default()
            };
            SetupDiGetDeviceInstallParamsW(dev_info, Some(&dev_data), &mut params)
                .map_err(|e| format!("SetupDiGetDeviceInstallParamsW(device) failed: {e}"))?;
            params.Flags |= DI_ENUMSINGLEINF | DI_QUIETINSTALL;
            params.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
            let inf_path = r"C:\Windows\INF\winusb.inf";
            let inf_w: Vec<u16> = inf_path.encode_utf16().collect();
            params.DriverPath.fill(0);
            let copy_len = inf_w.len().min(params.DriverPath.len() - 1);
            params.DriverPath[..copy_len].copy_from_slice(&inf_w[..copy_len]);

            SetupDiSetDeviceInstallParamsW(dev_info, Some(&dev_data), &params)
                .map_err(|e| format!("SetupDiSetDeviceInstallParamsW(device) failed: {e}"))?;

            SetupDiBuildDriverInfoList(dev_info, Some(&mut dev_data), SPDIT_CLASSDRIVER)
                .map_err(|e| format!("SetupDiBuildDriverInfoList(device, winusb.inf) failed: {e}"))?;

            let mut selected: Option<SP_DRVINFO_DATA_V2_W> = None;
            let mut fallback: Option<SP_DRVINFO_DATA_V2_W> = None;
            let mut drv_idx = 0u32;

            loop {
                let mut drv_data = SP_DRVINFO_DATA_V2_W {
                    cbSize: size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDriverInfoW(
                    dev_info,
                    Some(&dev_data),
                    SPDIT_CLASSDRIVER,
                    drv_idx,
                    &mut drv_data,
                )
                .is_err()
                {
                    break;
                }
                drv_idx += 1;

                let Some(hwid) = driver_hardware_id(dev_info, Some(&dev_data), &drv_data) else {
                    continue;
                };
                let hwid = hwid.to_ascii_uppercase();

                if hwid == "USB\\MS_COMP_VMREDIR" {
                    selected = Some(drv_data);
                    break;
                }
                if hwid == "USB\\MS_COMP_WINUSB" && fallback.is_none() {
                    fallback = Some(drv_data);
                }
            }

            let chosen = selected.or(fallback).ok_or_else(|| {
                "Inbox C:\\Windows\\INF\\winusb.inf did not expose USB\\MS_COMP_VMREDIR or WINUSB"
                    .to_string()
            })?;

            let mut need_reboot = windows::Win32::Foundation::BOOL(0);
            let install_res = DiInstallDevice(
                None,
                dev_info,
                &dev_data,
                Some(&chosen),
                DIINSTALLDEVICE_FLAGS(0),
                Some(&mut need_reboot),
            );
            let _ = SetupDiDestroyDriverInfoList(dev_info, Some(&dev_data), SPDIT_CLASSDRIVER);

            install_res.map_err(|e| {
                format!("DiInstallDevice(inbox winusb.inf) failed (run as Administrator): {e}")
            })?;

            if finish_driver_install(&adapter.instance_id, need_reboot.as_bool())? {
                eprintln!(
                    "[watchdog] WinUSB bind asked for a reboot; restarted the adapter quietly"
                );
            }

            Ok(format!(
                "Bound {} to Microsoft inbox winusb.inf (live switch, no reboot needed)",
                adapter.instance_id
            ))
        })();

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        res
    };

    if install_result.is_err() {
        // Immediate fail-safe: clear any VMREDIR Security DACL and never leave the adapter on NULL driver!
        let _ = clear_device_security_property(&adapter.instance_id);
        let _ = install_best_pnp_driver(&adapter.instance_id);
    }
    install_result
}

/// Clears cached Windows USB Selective Suspend registry flags (`DeviceSelectiveSuspended`,
/// `SelectiveSuspendEnabled`, `EnhancedPowerManagementEnabled`) on any virtual `usbip-win2`
/// instance of the adapter (`HKLM\SYSTEM\CurrentControlSet\Enum\USB\VID_xxxx&PID_yyyy\<child>`)
/// while leaving the physical adapter instance completely untouched.
pub fn disable_virtual_bt_selective_suspend(vid: u16, pid: u16, physical_instance_id: &str) {
    let parent_subkey =
        format!("SYSTEM\\CurrentControlSet\\Enum\\USB\\VID_{vid:04X}&PID_{pid:04X}");
    let parent_w: Vec<u16> = parent_subkey
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let phys_tail = physical_instance_id
        .rsplit('\\')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();

    unsafe {
        let mut h_parent = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(parent_w.as_ptr()),
            0,
            KEY_ENUMERATE_SUB_KEYS | KEY_READ,
            &mut h_parent,
        )
        .is_err()
        {
            return;
        }

        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                h_parent,
                idx,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            idx += 1;
            let child = OsString::from_wide(&name_buf[..name_len as usize])
                .to_string_lossy()
                .into_owned();
            if child.eq_ignore_ascii_case(&phys_tail) {
                continue;
            }

            let params_path = format!("{parent_subkey}\\{child}\\Device Parameters");
            let params_w: Vec<u16> = params_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut h_params = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(params_w.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut h_params,
            )
            .is_ok()
            {
                let zero = 0u32.to_le_bytes();
                for val in [
                    "DeviceSelectiveSuspended",
                    "SelectiveSuspendEnabled",
                    "EnhancedPowerManagementEnabled",
                    "AllowIdleIrpInD3",
                ] {
                    let vw: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ =
                        RegSetValueExW(h_params, PCWSTR(vw.as_ptr()), 0, REG_DWORD, Some(&zero));
                }
                let _ = RegCloseKey(h_params);
            }
        }

        let _ = RegCloseKey(h_parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_detail_reads_only_the_first_terminated_id() {
        let mut buffer = DriverDetail([0; 1024]);
        assert_eq!(buffer.hardware_id(), None);
        let ids = &mut buffer.0[DriverDetail::ID_OFFSET..];
        ids.fill(1);
        assert_eq!(buffer.hardware_id(), None);
        let list = "USB\\MS_COMP_WINUSB\0other\0\0".encode_utf16().collect::<Vec<_>>();
        buffer.0[DriverDetail::ID_OFFSET..][..list.len()].copy_from_slice(&list);
        assert_eq!(buffer.hardware_id().as_deref(), Some(r"USB\MS_COMP_WINUSB"));
    }

    fn sample_adapter(instance_id: &str, service: &str) -> DetectedUsbBtAdapter {
        DetectedUsbBtAdapter {
            instance_id: instance_id.into(),
            hardware_id: instance_id.into(),
            friendly_name: "USB Bluetooth Adapter".into(),
            current_service: service.into(),
            current_inf: String::new(),
            current_provider: String::new(),
        }
    }

    #[test]
    fn physical_adapter_beats_missing_saved_id_and_ignores_other_chips() {
        let saved = BtAdapterBackup {
            instance_id: r"USB\VID_2C7C&PID_0130\OLD".into(),
            hardware_id: r"USB\VID_2C7C&PID_0130&REV_0001".into(),
            friendly_name: "USB Bluetooth Adapter".into(),
            original_inf: "oem66.inf".into(),
            original_provider: "Qualcomm".into(),
            crash_timestamps: Vec::new(),
        };
        let physical = sample_adapter(r"USB\VID_2C7C&PID_0130\NEW", "WINUSB");
        let other = sample_adapter(r"USB\VID_0BDA&PID_D922\DONGLE", "BTHUSB");
        let picked = select_physical_adapter(&[other, physical.clone()], Some(&saved)).unwrap();
        assert_eq!(picked.instance_id, physical.instance_id);
        assert!(looks_like_usbip_node(
            r"ROOT\USB\0000",
            "USBip 3.X Emulated Host Controller"
        ));
        assert!(!looks_like_usbip_node(
            r"USB\VID_2C7C&PID_0130\6&2ADBAFCD&0&13",
            "USB Device for VM Redirection"
        ));
    }

    #[test]
    fn affected_mediatek_radio_never_enters_takeover() {
        for id in [r"USB\VID_13D3&PID_3563&MI_00\7&1D754FA2&0&0000", r"usb\vid_13d3&pid_3563&rev_0100&mi_00", r"USB\VID_13D3&PID_3563\radio"] {
            assert!(check_takeover(id).is_err());
        }
        assert!(check_takeover(RADIO).is_ok());
        assert!(check_takeover(r"USB\VID_13D3&PID_3564&MI_00\radio").is_ok());
    }

    const RADIO: &str = r"USB\VID_2C7C&PID_0130\example";
    const RECORD: &str = "Port 08: device in use at Full Speed(12Mbps)\r\n\
             Quectel Wireless Solutions Co., Ltd. : unknown product (2c7c:0130)\r\n\
               -> usbip://127.0.0.1:3240/1-1\r\n\
               -> remote bus/dev: 001/001\r\n";

    #[test]
    fn stalled_utility_does_not_block_driver_recovery() {
        let err = bounded_output(
            Command::new("ping.exe").args(["-n", "6", "127.0.0.1"]),
            std::time::Duration::from_millis(100),
        ).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn detach_targets_only_the_matching_usbip_record() {
        let unrelated = [
            RECORD.replace("127.0.0.1", "127.0.0.10"),
            RECORD.replace("3240", "3241"),
            RECORD.replace("1-1", "1-10"),
            RECORD.replace("0130", "0131"),
        ]
        .concat()
        .replace("08:", "01:");
        assert_eq!(proxy_port(&unrelated, RADIO), Ok(None));
        assert_eq!(proxy_port(&(unrelated + RECORD), RADIO), Ok(Some(8)));
        assert_eq!(proxy_port("Imported USB devices\r\n", RADIO), Ok(None));
    }

    #[test]
    fn detach_refuses_untrusted_or_ambiguous_ports() {
        for bad in ["0", "256", "malformed"] {
            assert!(proxy_port(&RECORD.replace("08:", &format!("{bad}:")), RADIO).is_err());
        }
        assert!(proxy_port(&RECORD.repeat(2), RADIO).is_err());
        assert!(proxy_port(RECORD, "not a USB ID").is_err());
    }

    #[test]
    fn second_process_guard_refused_until_drop() {
        let name = w!("Local\\AirPodsWinHciProxyGuardTest");
        let guard = acquire_guard(name).unwrap();
        assert!(acquire_guard(name).is_err());
        drop(guard);
        assert!(acquire_guard(name).is_ok());
    }
}
