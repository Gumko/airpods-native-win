use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::fmt;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::sync::Mutex;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::Usb::{
    AUTO_SUSPEND, DEVICE_SPEED, USB_CONFIGURATION_DESCRIPTOR, USB_DEVICE_DESCRIPTOR,
    USB_INTERFACE_DESCRIPTOR, USBD_PIPE_TYPE, WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION,
    WINUSB_SETUP_PACKET, WinUsb_AbortPipe, WinUsb_ControlTransfer, WinUsb_Free,
    WinUsb_GetAssociatedInterface, WinUsb_GetDescriptor, WinUsb_Initialize,
    WinUsb_QueryDeviceInformation, WinUsb_QueryInterfaceSettings, WinUsb_QueryPipe,
    WinUsb_ReadPipe, WinUsb_ResetPipe, WinUsb_SetCurrentAlternateSetting, WinUsb_SetPowerPolicy,
    WinUsb_WritePipe,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{GUID, PCWSTR};

/// Inbox Microsoft `winusb.inf` `[VMREDIR.NT]` Device Interface GUID
/// (`92EC86E3-6F40-4BE2-9FFC-E3A0542073EC`), registered automatically with zero custom INF!
const GUID_DEVINTERFACE_WINUSB_VMREDIR: GUID =
    GUID::from_u128(0x92ec86e3_6f40_4be2_9ffc_e3a0542073ec);

/// Standard USB Device Interface Class GUID (`A5DCBF10-6530-11D2-901F-00C04FB951ED`).
const GUID_DEVINTERFACE_USB_DEVICE: GUID =
    GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed);

const USB_DESCRIPTOR_TYPE_DEVICE: u8 = 0x01;
const USB_DESCRIPTOR_TYPE_CONFIGURATION: u8 = 0x02;
const USB_DESCRIPTOR_TYPE_INTERFACE: u8 = 0x04;

/// `UsbdPipeTypeBulk` / `UsbdPipeTypeInterrupt` numeric values from Windows `usb.h`.
const USBD_PIPE_BULK: USBD_PIPE_TYPE = USBD_PIPE_TYPE(2);
const USBD_PIPE_INTERRUPT: USBD_PIPE_TYPE = USBD_PIPE_TYPE(3);

/// Classified WinUSB pipe I/O failure so the USB/IP bridge can distinguish clean shutdown
/// aborts, recoverable endpoint halts (`WinUsb_ResetPipe`), and S0ix / physical USB resets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbPipeError {
    Aborted,
    Disconnected(String),
    PipeStall(String),
}

impl fmt::Display for UsbPipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aborted => write!(f, "pipe operation aborted"),
            Self::Disconnected(msg) => write!(f, "device disconnected: {msg}"),
            Self::PipeStall(msg) => write!(f, "pipe stall: {msg}"),
        }
    }
}

pub(crate) fn classify_win32_usb_error(hresult: i32, msg: String) -> UsbPipeError {
    let raw = hresult as u32;
    if (raw & 0xFFFF_0000) == 0x8007_0000 {
        match raw & 0xFFFF {
            // ERROR_OPERATION_ABORTED (995)
            995 => return UsbPipeError::Aborted,
            // ERROR_FILE_NOT_FOUND (2), ERROR_ACCESS_DENIED (5), ERROR_INVALID_HANDLE (6),
            // ERROR_BAD_COMMAND (22), ERROR_NO_SUCH_DEVICE (433),
            // ERROR_DEVICE_NOT_CONNECTED (1167), ERROR_DEVICE_REMOVED (1617)
            2 | 5 | 6 | 22 | 433 | 1167 | 1617 => return UsbPipeError::Disconnected(msg),
            _ => {}
        }
    }
    UsbPipeError::PipeStall(msg)
}

/// Validates USB `SET_INTERFACE` (`bmRequestType=0x01, bRequest=0x0B`).
/// Returns `Ok(true)` to apply alternate setting on Interface 0, `Ok(false)` to acknowledge
/// alternate setting 0 on secondary interfaces, or `Err` to STALL (`-32`) SCO Isochronous
/// alternate settings (`Index != 0 && Value != 0`) so `bthusb.sys` never streams unsupported ISO URBs.
pub(crate) fn validate_set_interface(index: u16, alt_setting: u16) -> Result<bool, String> {
    if index == 0 {
        Ok(true)
    } else if alt_setting == 0 {
        Ok(false)
    } else {
        Err(format!(
            "Unsupported SCO/Isochronous SET_INTERFACE(iface={index}, alt={alt_setting})"
        ))
    }
}

#[derive(Debug, Clone)]
pub struct UsbInterfaceSummary {
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

#[derive(Debug, Clone)]
pub struct UsbDeviceMetadata {
    pub vendor_id: u16,
    pub product_id: u16,
    pub bcd_device: u16,
    pub usb_speed: u32,
    pub device_class: u8,
    pub device_subclass: u8,
    pub device_protocol: u8,
    pub num_configurations: u8,
    pub configuration_value: u8,
    pub interfaces: Vec<UsbInterfaceSummary>,
    pub interrupt_in_ep: u8,
    pub bulk_in_ep: u8,
    pub bulk_out_ep: u8,
}

/// Thread-safe pure-Rust WinUSB wrapper for any USB Bluetooth controller (Qualcomm, Intel, Realtek, etc.).
pub struct WinUsbHost {
    file_handle: HANDLE,
    winusb_handle: WINUSB_INTERFACE_HANDLE,
    associated: Vec<WINUSB_INTERFACE_HANDLE>,
    pipe_handles: HashMap<u8, WINUSB_INTERFACE_HANDLE>,
    pub meta: UsbDeviceMetadata,
    bulk_out_lock: Mutex<()>,
    control_lock: Mutex<()>,
}

// WinUSB interface handles support concurrent pipe I/O across threads on an OVERLAPPED file handle.
unsafe impl Send for WinUsbHost {}
unsafe impl Sync for WinUsbHost {}

impl WinUsbHost {
    /// Opens the WinUSB-bound USB Bluetooth adapter matching `target_instance_id`
    /// (e.g. `USB\VID_XXXX&PID_YYYY\...`).
    pub fn open_by_instance_id(target_instance_id: &str) -> Result<Self, String> {
        let candidate_guids = collect_candidate_interface_guids(target_instance_id);
        let mut dev_path = None;
        for guid in &candidate_guids {
            if let Some(path) = find_device_interface_path(target_instance_id, guid) {
                dev_path = Some(path);
                break;
            }
        }
        let dev_path = dev_path.ok_or_else(|| {
            format!("WinUSB device interface not found for {target_instance_id} (checked {} GUIDs)", candidate_guids.len())
        })?;

        let wide: Vec<u16> = dev_path.encode_utf16().chain(std::iter::once(0)).collect();
        let file_handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
            .map_err(|e| format!("CreateFileW({dev_path}) failed: {e}"))?
        };

        let mut winusb_handle = WINUSB_INTERFACE_HANDLE::default();
        if let Err(err) = unsafe { WinUsb_Initialize(file_handle, &mut winusb_handle) } {
            unsafe {
                let _ = CloseHandle(file_handle);
            }
            return Err(format!(
                "WinUsb_Initialize failed on {dev_path} (ensure adapter is bound to WinUSB): {err}"
            ));
        }

        // Keep the physical Bluetooth radio out of WinUSB auto-suspend so incoming AirPods
        // case-open HCI_Connection_Request (0x04) and BLE advertisements arrive without delay.
        let disable_auto_suspend: u8 = 0;
        let _ = unsafe {
            WinUsb_SetPowerPolicy(
                winusb_handle,
                AUTO_SUSPEND,
                1,
                &disable_auto_suspend as *const u8 as *const c_void,
            )
        };

        let associated = open_associated_interfaces(winusb_handle);
        let meta = match read_device_metadata(winusb_handle, &associated) {
            Ok(m) => m,
            Err(err) => {
                unsafe {
                    for handle in &associated {
                        let _ = WinUsb_Free(*handle);
                    }
                    let _ = WinUsb_Free(winusb_handle);
                    let _ = CloseHandle(file_handle);
                }
                return Err(err);
            }
        };
        let pipe_handles = collect_pipe_handles(winusb_handle, &associated);

        Ok(Self {
            file_handle,
            winusb_handle,
            associated,
            pipe_handles,
            meta,
            bulk_out_lock: Mutex::new(()),
            control_lock: Mutex::new(()),
        })
    }

    fn interface_handle(&self, interface_index: u16) -> Option<WINUSB_INTERFACE_HANDLE> {
        if interface_index == 0 {
            Some(self.winusb_handle)
        } else {
            self.associated
                .get((interface_index - 1) as usize)
                .copied()
        }
    }

    fn pipe_handle(&self, pipe_id: u8) -> WINUSB_INTERFACE_HANDLE {
        self.pipe_handles
            .get(&pipe_id)
            .copied()
            .unwrap_or(self.winusb_handle)
    }

    pub fn control_transfer(
        &self,
        setup_bytes: [u8; 8],
        buffer: &mut [u8],
    ) -> Result<usize, String> {
        let _guard = self.control_lock.lock().map_err(|_| "control lock poisoned")?;
        let pkt = WINUSB_SETUP_PACKET {
            RequestType: setup_bytes[0],
            Request: setup_bytes[1],
            Value: u16::from_le_bytes([setup_bytes[2], setup_bytes[3]]),
            Index: u16::from_le_bytes([setup_bytes[4], setup_bytes[5]]),
            Length: u16::from_le_bytes([setup_bytes[6], setup_bytes[7]]),
        };

        // WinUSB owns USB address & configuration 1 automatically; raw standard device
        // requests (SET_ADDRESS, SET_CONFIGURATION, SET/CLEAR_FEATURE on Device) are
        // rejected by winusb.sys from user-mode, so acknowledge them cleanly for usbip-win2.
        if pkt.RequestType == 0x00 && matches!(pkt.Request, 0x01 | 0x03 | 0x05 | 0x09) {
            return Ok(0);
        }

        // Intercept SET_INTERFACE (bmRequestType=0x01, bRequest=0x0B) cleanly.
        // STALL non-zero alternate settings on secondary interfaces (SCO Isochronous voice).
        if pkt.RequestType == 0x01 && pkt.Request == 0x0B {
            if validate_set_interface(pkt.Index, pkt.Value)? {
                if let Some(handle) = self.interface_handle(pkt.Index) {
                    let _ = unsafe {
                        WinUsb_SetCurrentAlternateSetting(handle, pkt.Value as u8)
                    };
                }
            } else if let Some(handle) = self.interface_handle(pkt.Index) {
                // Alternate setting 0 on a secondary interface still has to be
                // selected on the matching WinUSB handle for composite radios.
                let _ = unsafe { WinUsb_SetCurrentAlternateSetting(handle, 0) };
            }
            return Ok(0);
        }

        // Intercept CLEAR_FEATURE(ENDPOINT_HALT) (bmRequestType=0x02, bRequest=0x01, wValue=0)
        // by resetting the underlying WinUSB pipe directly.
        if pkt.RequestType == 0x02 && pkt.Request == 0x01 && pkt.Value == 0 {
            let pipe_id = pkt.Index as u8;
            if pipe_id != 0 {
                let handle = self.pipe_handle(pipe_id);
                let _ = unsafe { WinUsb_ResetPipe(handle, pipe_id) };
            }
            return Ok(0);
        }

        // Route standard GET_DESCRIPTOR (0x80/0x06) through WinUsb_GetDescriptor for maximum
        // compatibility with Windows 11 winusb.sys & usbip-win2 enumeration.
        if pkt.RequestType == 0x80 && pkt.Request == 0x06 && !buffer.is_empty() {
            let desc_type = (pkt.Value >> 8) as u8;
            let desc_index = (pkt.Value & 0xFF) as u8;
            let lang_id = pkt.Index;
            let mut transferred = 0u32;
            unsafe {
                WinUsb_GetDescriptor(
                    self.winusb_handle,
                    desc_type,
                    desc_index,
                    lang_id,
                    Some(buffer),
                    &mut transferred,
                )
                .map_err(|e| {
                    format!(
                        "WinUsb_GetDescriptor(type=0x{desc_type:02X}, idx={desc_index}, lang=0x{lang_id:04X}) failed: {e}"
                    )
                })?;
            }
            let n = (transferred as usize).min(buffer.len());
            if desc_type == USB_DESCRIPTOR_TYPE_CONFIGURATION {
                // USB/IP v1.1.1 has no hardware USB Remote Wakeup line: clear bmAttributes bit 5
                // (Remote Wakeup) so Windows bthusb.sys NEVER puts the virtual BT adapter into
                // USB Selective Suspend (which otherwise unlinks IN URBs and misses incoming
                // AirPods HCI_Connection_Request 0x04 on case open!).
                sanitize_config_descriptor_for_usbip(&mut buffer[..n]);
            }
            return Ok(n);
        }

        let mut transferred = 0u32;
        let data_opt = if buffer.is_empty() {
            None
        } else {
            Some(&mut *buffer)
        };
        unsafe {
            WinUsb_ControlTransfer(
                self.winusb_handle,
                pkt,
                data_opt,
                Some(&mut transferred),
                None,
            )
            .map_err(|e| format!("WinUsb_ControlTransfer failed: {e}"))?;
        }
        let n = (transferred as usize).min(buffer.len());
        // Keep GET_STATUS(Device) consistent with Remote Wakeup disabled (clear bit 1).
        if pkt.RequestType == 0x80 && pkt.Request == 0x00 && n >= 2 {
            buffer[0] &= !0x02;
        }
        Ok(n)
    }

    pub fn read_pipe(&self, pipe_id: u8, buf: &mut [u8]) -> Result<usize, UsbPipeError> {
        let mut transferred = 0u32;
        unsafe {
            WinUsb_ReadPipe(
                self.pipe_handle(pipe_id),
                pipe_id,
                Some(buf),
                Some(&mut transferred),
                None,
            )
            .map_err(|e| {
                classify_win32_usb_error(
                    e.code().0,
                    format!("WinUsb_ReadPipe(0x{pipe_id:02X}) failed: {e}"),
                )
            })?;
        }
        Ok(transferred as usize)
    }

    pub fn write_pipe(&self, pipe_id: u8, data: &[u8]) -> Result<usize, UsbPipeError> {
        let _guard = self
            .bulk_out_lock
            .lock()
            .map_err(|_| UsbPipeError::PipeStall("bulk_out lock poisoned".into()))?;
        let mut transferred = 0u32;
        unsafe {
            WinUsb_WritePipe(
                self.pipe_handle(pipe_id),
                pipe_id,
                data,
                Some(&mut transferred),
                None,
            )
            .map_err(|e| {
                classify_win32_usb_error(
                    e.code().0,
                    format!("WinUsb_WritePipe(0x{pipe_id:02X}) failed: {e}"),
                )
            })?;
        }
        Ok(transferred as usize)
    }

    pub fn reset_pipe(&self, pipe_id: u8) {
        unsafe {
            let _ = WinUsb_ResetPipe(self.pipe_handle(pipe_id), pipe_id);
        }
    }

    pub fn abort_all_pipes(&self) {
        unsafe {
            for (pipe_id, handle) in &self.pipe_handles {
                let _ = WinUsb_AbortPipe(*handle, *pipe_id);
                let _ = WinUsb_ResetPipe(*handle, *pipe_id);
            }
            if self.pipe_handles.is_empty() {
                let _ = WinUsb_AbortPipe(self.winusb_handle, self.meta.interrupt_in_ep);
                let _ = WinUsb_AbortPipe(self.winusb_handle, self.meta.bulk_in_ep);
                let _ = WinUsb_AbortPipe(self.winusb_handle, self.meta.bulk_out_ep);
                let _ = WinUsb_ResetPipe(self.winusb_handle, self.meta.interrupt_in_ep);
                let _ = WinUsb_ResetPipe(self.winusb_handle, self.meta.bulk_in_ep);
                let _ = WinUsb_ResetPipe(self.winusb_handle, self.meta.bulk_out_ep);
            }
        }
    }
}

impl Drop for WinUsbHost {
    fn drop(&mut self) {
        self.abort_all_pipes();
        unsafe {
            for handle in &self.associated {
                let _ = WinUsb_Free(*handle);
            }
            let _ = WinUsb_Free(self.winusb_handle);
            let _ = CloseHandle(self.file_handle);
        }
    }
}

fn open_associated_interfaces(primary: WINUSB_INTERFACE_HANDLE) -> Vec<WINUSB_INTERFACE_HANDLE> {
    let mut associated = Vec::new();
    for index in 0..8u8 {
        let mut handle = WINUSB_INTERFACE_HANDLE::default();
        if unsafe { WinUsb_GetAssociatedInterface(primary, index, &mut handle) }.is_err() {
            break;
        }
        associated.push(handle);
    }
    associated
}

fn collect_pipe_handles(
    primary: WINUSB_INTERFACE_HANDLE,
    associated: &[WINUSB_INTERFACE_HANDLE],
) -> HashMap<u8, WINUSB_INTERFACE_HANDLE> {
    let mut pipes = HashMap::new();
    for handle in std::iter::once(primary).chain(associated.iter().copied()) {
        let mut iface = USB_INTERFACE_DESCRIPTOR::default();
        if unsafe { WinUsb_QueryInterfaceSettings(handle, 0, &mut iface) }.is_err() {
            continue;
        }
        for pipe_idx in 0..iface.bNumEndpoints {
            let mut pipe = WINUSB_PIPE_INFORMATION::default();
            if unsafe { WinUsb_QueryPipe(handle, 0, pipe_idx, &mut pipe) }.is_ok() {
                pipes.insert(pipe.PipeId, handle);
            }
        }
    }
    pipes
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

fn parse_guid_str(raw: &str) -> Option<GUID> {
    let s = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    if parts[3].len() != 4 || parts[4].len() != 12 {
        return None;
    }
    let mut d4 = [0u8; 8];
    d4[0] = u8::from_str_radix(&parts[3][0..2], 16).ok()?;
    d4[1] = u8::from_str_radix(&parts[3][2..4], 16).ok()?;
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

fn read_registry_device_interface_guids(instance_id: &str) -> Vec<GUID> {
    let subkey = format!("SYSTEM\\CurrentControlSet\\Enum\\{instance_id}\\Device Parameters");
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
    };
    if !opened {
        return Vec::new();
    }

    let mut result = Vec::new();
    for val_name in ["DeviceInterfaceGUIDs", "DeviceInterfaceGUID"] {
        let val_w: Vec<u16> = val_name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = [0u8; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            )
            .is_ok()
        };
        if ok && size >= 4 {
            let count = (size as usize / 2).min(buf.len() / 2);
            let mut wide = Vec::with_capacity(count);
            for &[lo, hi] in buf[..count * 2].as_chunks::<2>().0 {
                wide.push(u16::from_le_bytes([lo, hi]));
            }
            for segment in wide.split(|&c| c == 0) {
                if segment.is_empty() {
                    continue;
                }
                let text = OsString::from_wide(segment).to_string_lossy().into_owned();
                if let Some(g) = parse_guid_str(&text)
                    && !result.contains(&g)
                {
                    result.push(g);
                }
            }
        }
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

fn collect_candidate_interface_guids(instance_id: &str) -> Vec<GUID> {
    let mut guids = read_registry_device_interface_guids(instance_id);
    if !guids.contains(&GUID_DEVINTERFACE_WINUSB_VMREDIR) {
        guids.push(GUID_DEVINTERFACE_WINUSB_VMREDIR);
    }
    if !guids.contains(&GUID_DEVINTERFACE_USB_DEVICE) {
        guids.push(GUID_DEVINTERFACE_USB_DEVICE);
    }
    guids
}

fn find_device_interface_path(target_instance_id: &str, interface_guid: &GUID) -> Option<String> {
    unsafe {
        let dev_info = SetupDiGetClassDevsW(
            Some(interface_guid),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .ok()?;

        let mut idx = 0u32;
        let mut matched_path: Option<String> = None;

        loop {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(dev_info, None, interface_guid, idx, &mut iface).is_err()
            {
                break;
            }
            idx += 1;

            let mut required = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface,
                None,
                0,
                Some(&mut required),
                None,
            );
            if required == 0 || required > 4096 {
                continue;
            }

            let mut buf = vec![0u8; required as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface,
                Some(detail),
                required,
                None,
                Some(&mut dev_data),
            )
            .is_err()
            {
                continue;
            }

            let mut id_buf = [0u16; 512];
            if SetupDiGetDeviceInstanceIdW(dev_info, &dev_data, Some(&mut id_buf), None).is_err() {
                continue;
            }
            let inst = wide_z_to_string(&id_buf);
            if inst.eq_ignore_ascii_case(target_instance_id) {
                let path_ptr = &(*detail).DevicePath as *const u16;
                let mut len = 0usize;
                while *path_ptr.add(len) != 0 && len < 1024 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(path_ptr, len);
                matched_path = Some(OsString::from_wide(slice).to_string_lossy().into_owned());
                break;
            }
        }

        let _ = SetupDiDestroyDeviceInfoList(dev_info);
        matched_path
    }
}

fn read_device_metadata(
    handle: WINUSB_INTERFACE_HANDLE,
    associated: &[WINUSB_INTERFACE_HANDLE],
) -> Result<UsbDeviceMetadata, String> {
    let mut dev_desc = USB_DEVICE_DESCRIPTOR::default();
    let mut transferred = 0u32;
    let dev_bytes = unsafe {
        std::slice::from_raw_parts_mut(
            &mut dev_desc as *mut USB_DEVICE_DESCRIPTOR as *mut u8,
            size_of::<USB_DEVICE_DESCRIPTOR>(),
        )
    };
    unsafe {
        WinUsb_GetDescriptor(
            handle,
            USB_DESCRIPTOR_TYPE_DEVICE,
            0,
            0,
            Some(dev_bytes),
            &mut transferred,
        )
        .map_err(|e| format!("WinUsb_GetDescriptor(Device) failed: {e}"))?;
    }

    // Query real USB speed from WinUSB:
    //   WinUSB DEVICE_SPEED returns 1 (LowSpeed) for BOTH Low-Speed AND Full-Speed devices,
    //   and 3 for High-Speed (480 Mbps)! Bluetooth HCI controllers have Bulk endpoints (forbidden
    //   on USB 2.0 Low-Speed), so 1 MUST map to USB_SPEED_FULL (2), never USB_SPEED_LOW (1)!
    let mut speed_byte = 1u8;
    let mut speed_len = 1u32;
    let _ = unsafe {
        WinUsb_QueryDeviceInformation(
            handle,
            DEVICE_SPEED,
            &mut speed_len,
            &mut speed_byte as *mut u8 as *mut _,
        )
    };
    let usb_speed = match speed_byte {
        3 => 3, // USB_SPEED_HIGH (480 Mbps)
        _ => 2, // USB_SPEED_FULL (12 Mbps)
    };

    // Read header of Configuration Descriptor to discover wTotalLength and all interfaces
    let mut cfg_desc = USB_CONFIGURATION_DESCRIPTOR::default();
    let cfg_bytes = unsafe {
        std::slice::from_raw_parts_mut(
            &mut cfg_desc as *mut USB_CONFIGURATION_DESCRIPTOR as *mut u8,
            size_of::<USB_CONFIGURATION_DESCRIPTOR>(),
        )
    };
    let _ = unsafe {
        WinUsb_GetDescriptor(
            handle,
            USB_DESCRIPTOR_TYPE_CONFIGURATION,
            0,
            0,
            Some(cfg_bytes),
            &mut transferred,
        )
    };

    let mut interfaces = Vec::new();
    let total_len = (cfg_desc.wTotalLength as usize).clamp(9, 1024);
    let mut full_cfg = vec![0u8; total_len];
    let mut full_len = 0u32;
    if unsafe {
        WinUsb_GetDescriptor(
            handle,
            USB_DESCRIPTOR_TYPE_CONFIGURATION,
            0,
            0,
            Some(&mut full_cfg),
            &mut full_len,
        )
    }
    .is_ok()
    {
        let mut pos = 0usize;
        let max = (full_len as usize).min(full_cfg.len());
        let mut seen_iface_nums = Vec::new();
        while pos + 2 <= max {
            let len = full_cfg[pos] as usize;
            let dtype = full_cfg[pos + 1];
            if len < 2 || pos + len > max {
                break;
            }
            if dtype == USB_DESCRIPTOR_TYPE_INTERFACE && len >= 9 {
                let iface_num = full_cfg[pos + 2];
                let alt = full_cfg[pos + 3];
                if alt == 0 && !seen_iface_nums.contains(&iface_num) {
                    seen_iface_nums.push(iface_num);
                    interfaces.push(UsbInterfaceSummary {
                        class: full_cfg[pos + 5],
                        subclass: full_cfg[pos + 6],
                        protocol: full_cfg[pos + 7],
                    });
                }
            }
            pos += len;
        }
    }

    let mut iface_desc = USB_INTERFACE_DESCRIPTOR::default();
    unsafe {
        WinUsb_QueryInterfaceSettings(handle, 0, &mut iface_desc)
            .map_err(|e| format!("WinUsb_QueryInterfaceSettings failed: {e}"))?;
    }

    if interfaces.is_empty() {
        interfaces.push(UsbInterfaceSummary {
            class: iface_desc.bInterfaceClass,
            subclass: iface_desc.bInterfaceSubClass,
            protocol: iface_desc.bInterfaceProtocol,
        });
    }

    // Standard Bluetooth HCI USB defaults (overridden dynamically from actual pipes below)
    let mut interrupt_in_ep = 0x81u8;
    let mut bulk_in_ep = 0x82u8;
    let mut bulk_out_ep = 0x02u8;

    for iface_handle in std::iter::once(handle).chain(associated.iter().copied()) {
        let mut current = USB_INTERFACE_DESCRIPTOR::default();
        if unsafe { WinUsb_QueryInterfaceSettings(iface_handle, 0, &mut current) }.is_err() {
            continue;
        }
        for pipe_idx in 0..current.bNumEndpoints {
            let mut pipe = WINUSB_PIPE_INFORMATION::default();
            if unsafe { WinUsb_QueryPipe(iface_handle, 0, pipe_idx, &mut pipe) }.is_ok() {
                let is_in = (pipe.PipeId & 0x80) != 0;
                match pipe.PipeType {
                    USBD_PIPE_INTERRUPT if is_in => interrupt_in_ep = pipe.PipeId,
                    USBD_PIPE_BULK if is_in => bulk_in_ep = pipe.PipeId,
                    USBD_PIPE_BULK => bulk_out_ep = pipe.PipeId,
                    _ => {}
                }
            }
        }
    }

    Ok(UsbDeviceMetadata {
        vendor_id: dev_desc.idVendor,
        product_id: dev_desc.idProduct,
        bcd_device: dev_desc.bcdDevice,
        usb_speed,
        device_class: dev_desc.bDeviceClass,
        device_subclass: dev_desc.bDeviceSubClass,
        device_protocol: dev_desc.bDeviceProtocol,
        num_configurations: dev_desc.bNumConfigurations.max(1),
        configuration_value: cfg_desc.bConfigurationValue.max(1),
        interfaces,
        interrupt_in_ep,
        bulk_in_ep,
        bulk_out_ep,
    })
}

/// Clears USB 2.0 Configuration Descriptor `bmAttributes` bit 5 (`Remote Wakeup = 0x20`).
/// Prevents `bthusb.sys` from suspending the virtual `usbip-win2` adapter on idle so incoming
/// AirPods case-open `HCI_Connection_Request` (`0x04`) events are accepted immediately (< 1 ms).
fn sanitize_config_descriptor_for_usbip(buf: &mut [u8]) {
    if buf.len() >= 8 && buf[0] == 9 && buf[1] == USB_DESCRIPTOR_TYPE_CONFIGURATION {
        buf[7] &= !0x20;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_remote_wakeup_bit_on_usb_config_descriptor_for_usbip() {
        let mut cfg = [0x09, 0x02, 0xDF, 0x00, 0x02, 0x01, 0x00, 0xE0, 0x32];
        sanitize_config_descriptor_for_usbip(&mut cfg);
        assert_eq!(cfg[7], 0xC0); // self-powered + reserved bit kept, Remote Wakeup (0x20) cleared!
    }

    #[test]
    fn stalls_sco_nonzero_alt_setting_on_secondary_interface() {
        assert_eq!(validate_set_interface(0, 0), Ok(true));
        assert_eq!(validate_set_interface(1, 0), Ok(false));
        assert!(validate_set_interface(1, 2).is_err());
        assert!(validate_set_interface(1, 6).is_err());
    }

    #[test]
    fn classifies_winusb_errors_into_abort_disconnect_and_stall() {
        let hresult = |w32: u32| (0x8007_0000u32 | w32) as i32;
        assert_eq!(
            classify_win32_usb_error(hresult(995), "aborted".into()),
            UsbPipeError::Aborted
        );
        assert!(matches!(
            classify_win32_usb_error(hresult(1167), "unplugged".into()),
            UsbPipeError::Disconnected(_)
        ));
        assert!(matches!(
            classify_win32_usb_error(hresult(22), "bad cmd on s0ix".into()),
            UsbPipeError::Disconnected(_)
        ));
        assert!(matches!(
            classify_win32_usb_error(hresult(31), "gen failure".into()),
            UsbPipeError::PipeStall(_)
        ));
    }
}
