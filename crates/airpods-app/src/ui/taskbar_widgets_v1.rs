//! Taskbar Widgets protocol v1 (`HKCU\Software\TaskbarWidgets\v1`) implemented directly on the
//! workspace's existing `windows = "0.58"` crate so builds stay self-contained on both
//! `x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc` without `windows-sys` / `dlltool.exe`.
//!
//! Protocol specification:
//! https://github.com/Tsprnay/taskbar-widgets-protocol/blob/main/SPEC.md

use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::mem::{size_of, zeroed};
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, FILETIME, HANDLE, HWND,
    RECT, STILL_ACTIVE, WAIT_FAILED, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFOEXW,
    MonitorFromWindow,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_MULTI_SZ,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_OPTION_NON_VOLATILE, REG_QWORD,
    REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_QWORD, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegGetValueW,
    RegNotifyChangeKeyValue, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, GetProcessTimes,
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForMultipleObjects,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
    IUIAutomationCondition, IUIAutomationElement, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GW_CHILD, GW_HWNDNEXT, GW_OWNER, GWL_EXSTYLE, GetTopWindow,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{Interface, PCWSTR, PWSTR, VARIANT, w};

pub const ROOT: &str = r"Software\TaskbarWidgets\v1";
pub const MAX_ID_LEN: usize = 64;
const MAX_WAIT: usize = 64;
const REFRESH: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(1);

pub fn is_valid_id(id: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    match id.split_once('.') {
        Some((author, name)) => id.len() <= MAX_ID_LEN && part(author) && part(name),
        None => false,
    }
}

pub fn monitor_key(path: &str) -> String {
    let path = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\\.\"))
        .unwrap_or(path);
    path.encode_utf16()
        .take(255)
        .map(|u| match u {
            0x5C => '#',
            0x20..=0x7E => (u as u8).to_ascii_lowercase() as char,
            _ => '_',
        })
        .collect()
}

pub mod layout {
    use super::is_valid_id;

    pub const GAP: u32 = 4;
    pub const MAX_WIDTH: u32 = 600;
    pub const MAX_LIVE: usize = 64;

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Input {
        pub order: Vec<String>,
        pub widgets: Vec<Entry>,
        pub spaces: Vec<(String, u32)>,
        pub reserved: Vec<(String, u32)>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Entry {
        pub id: String,
        pub alive: bool,
        pub hidden: Option<u32>,
        pub monitors: Vec<Record>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Record {
        pub monitor: String,
        pub want: Option<u32>,
        pub min: Option<u32>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Slot {
        pub id: String,
        /// Logical pixels from the tray's left edge to this widget's right edge.
        pub offset: u32,
        pub width: u32,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Layout {
        pub live: Vec<String>,
        pub leader: Option<String>,
        pub slots: Option<Vec<Slot>>,
        pub squeezed: Vec<String>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Place {
        Unknown,
        Hidden,
        At(Slot),
    }

    impl Layout {
        pub fn place(&self, id: &str) -> Place {
            if !self.live.iter().any(|l| l == id) {
                return Place::Hidden;
            }
            match &self.slots {
                None => Place::Unknown,
                Some(slots) => slots
                    .iter()
                    .find(|s| s.id == id)
                    .cloned()
                    .map_or(Place::Hidden, Place::At),
            }
        }

        pub fn is_leader(&self, id: &str) -> bool {
            self.leader.as_deref() == Some(id)
        }
    }

    #[derive(Clone, Copy)]
    struct Size<'a> {
        id: &'a str,
        want: u32,
        min: u32,
    }

    pub fn compute(input: &Input, monitor: &str) -> Layout {
        let live = collect_live(input, monitor);
        let mut layout = Layout {
            live: live.iter().map(|s| s.id.to_string()).collect(),
            leader: live.first().map(|s| s.id.to_string()),
            ..Layout::default()
        };
        let Some(space) = input
            .spaces
            .iter()
            .find(|(m, _)| m == monitor)
            .map(|s| s.1)
        else {
            return layout;
        };
        let reserved = input
            .reserved
            .iter()
            .find(|(m, _)| m == monitor)
            .map_or(0, |r| r.1);
        let free = space.saturating_sub(reserved);
        let mut n = live.len();
        let widths = loop {
            if let Some(w) = fit(&live[..n], free) {
                break w;
            }
            n -= 1;
        };
        let mut offset = reserved.saturating_add(GAP);
        let mut slots = Vec::with_capacity(n);
        for (s, width) in live.iter().zip(widths) {
            slots.push(Slot {
                id: s.id.to_string(),
                offset,
                width,
            });
            offset += width + GAP;
        }
        layout.slots = Some(slots);
        layout.squeezed = live[n..].iter().map(|s| s.id.to_string()).collect();
        layout
    }

    fn collect_live<'a>(input: &'a Input, monitor: &str) -> Vec<Size<'a>> {
        let size = |e: &'a Entry| -> Option<Size<'a>> {
            if !e.alive || e.hidden == Some(1) || !is_valid_id(&e.id) {
                return None;
            }
            let r = e.monitors.iter().find(|r| r.monitor == monitor)?;
            let want = r.want?.min(MAX_WIDTH);
            if want == 0 {
                return None;
            }
            let min = r.min.unwrap_or(want).clamp(1, want);
            Some(Size {
                id: &e.id,
                want,
                min,
            })
        };
        let entry = |id: &str| input.widgets.iter().find(|e| e.id == id);

        let mut out: Vec<Size> = Vec::new();
        for (i, id) in input.order.iter().enumerate() {
            if input.order[..i].contains(id) {
                continue;
            }
            if let Some(s) = entry(id).and_then(size) {
                out.push(s);
            }
        }
        let mut rest: Vec<Size> = input
            .widgets
            .iter()
            .filter(|e| !input.order.contains(&e.id))
            .filter_map(size)
            .collect();
        rest.sort_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
        out.extend(rest);
        out.truncate(MAX_LIVE);
        out
    }

    fn fit(widgets: &[Size<'_>], free: u32) -> Option<Vec<u32>> {
        if widgets.is_empty() {
            return Some(Vec::new());
        }
        let gaps = u64::from(GAP) * (widgets.len() as u64 + 1);
        let avail = i64::from(free) - gaps as i64;
        if avail < 0 {
            return None;
        }
        let avail = avail as u64;
        let sum_want: u64 = widgets.iter().map(|s| u64::from(s.want)).sum();
        if sum_want <= avail {
            return Some(widgets.iter().map(|s| s.want).collect());
        }
        let sum_min: u64 = widgets.iter().map(|s| u64::from(s.min)).sum();
        if sum_min > avail {
            return None;
        }
        let deficit = sum_want - avail;
        let flex = sum_want - sum_min;
        let mut cuts: Vec<u64> = widgets
            .iter()
            .map(|s| deficit * u64::from(s.want - s.min) / flex)
            .collect();
        let mut rest = deficit - cuts.iter().sum::<u64>();
        for (s, cut) in widgets.iter().zip(cuts.iter_mut()).rev() {
            if rest == 0 {
                break;
            }
            if u64::from(s.want - s.min) > *cut {
                *cut += 1;
                rest -= 1;
            }
        }
        Some(
            widgets
                .iter()
                .zip(cuts)
                .map(|(s, cut)| s.want - cut as u32)
                .collect(),
        )
    }

    pub fn to_physical(tray_left: i32, dpi: u32, slot: &Slot) -> (i32, i32) {
        let dpi = if dpi == 0 { 96 } else { dpi };
        let px = |d: u32| ((u64::from(d) * u64::from(dpi) + 48) / 96) as i64;
        let tray = i64::from(tray_left);
        let left = tray - px(slot.offset + slot.width);
        let right = tray - px(slot.offset);
        (left as i32, right as i32)
    }

    pub fn to_logical(physical: i32, dpi: u32) -> u32 {
        let dpi = if dpi == 0 { 96 } else { dpi };
        (i64::from(physical.max(0)) * 96 / i64::from(dpi)) as u32
    }
}

pub use layout::{Input, Layout, Place, Slot};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn check_err(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.0 as i32))
    }
}

struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RegKey(HKEY);

unsafe impl Send for RegKey {}

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

impl RegKey {
    fn create(parent: HKEY, path: &str) -> io::Result<Self> {
        let mut key = HKEY::default();
        let path_w = wide(path);
        check_err(unsafe {
            RegCreateKeyExW(
                parent,
                PCWSTR(path_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
        })?;
        Ok(Self(key))
    }

    fn open_read(&self, sub: &str) -> Option<Self> {
        let mut key = HKEY::default();
        let sub_w = wide(sub);
        let st = unsafe {
            RegOpenKeyExW(self.0, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut key)
        };
        (st == ERROR_SUCCESS).then_some(Self(key))
    }

    fn get_typed<T: Default>(
        &self,
        sub: &str,
        name: &str,
        flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS,
    ) -> Option<T> {
        let mut val = T::default();
        let mut size = size_of::<T>() as u32;
        let sub_w = wide(sub);
        let name_w = wide(name);
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR(sub_w.as_ptr()),
                PCWSTR(name_w.as_ptr()),
                flags,
                None,
                Some((&raw mut val).cast()),
                Some(&mut size),
            )
        };
        (st == ERROR_SUCCESS).then_some(val)
    }

    fn dword(&self, sub: &str, name: &str) -> Option<u32> {
        self.get_typed(sub, name, RRF_RT_REG_DWORD)
    }

    fn qword(&self, sub: &str, name: &str) -> Option<u64> {
        self.get_typed(sub, name, RRF_RT_REG_QWORD)
    }

    fn set_typed<T: Copy + PartialEq>(
        &self,
        sub: &str,
        name: &str,
        kind: REG_VALUE_TYPE,
        value: T,
    ) -> io::Result<()> {
        let sub_w = wide(sub);
        let name_w = wide(name);
        check_err(unsafe {
            RegSetKeyValueW(
                self.0,
                PCWSTR(sub_w.as_ptr()),
                PCWSTR(name_w.as_ptr()),
                kind.0,
                Some((&raw const value).cast()),
                size_of::<T>() as u32,
            )
        })
    }

    fn set_dword_if_changed(&self, sub: &str, name: &str, value: u32) -> io::Result<()> {
        if self.dword(sub, name) == Some(value) {
            return Ok(());
        }
        self.set_typed(sub, name, REG_DWORD, value)
    }

    fn set_qword_if_changed(&self, sub: &str, name: &str, value: u64) -> io::Result<()> {
        if self.qword(sub, name) == Some(value) {
            return Ok(());
        }
        self.set_typed(sub, name, REG_QWORD, value)
    }

    fn multi_sz(&self, name: &str) -> Vec<String> {
        let name_w = wide(name);
        let mut size = 0u32;
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(name_w.as_ptr()),
                RRF_RT_REG_MULTI_SZ,
                None,
                None,
                Some(&mut size),
            )
        };
        if st != ERROR_SUCCESS || size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; (size as usize / 2) + 1];
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(name_w.as_ptr()),
                RRF_RT_REG_MULTI_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if st != ERROR_SUCCESS {
            return Vec::new();
        }
        buf.truncate(size as usize / 2);
        let _ = REG_MULTI_SZ;
        buf.split(|c| *c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }

    fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = [0u16; 256];
        for i in 0.. {
            let mut len = buf.len() as u32;
            let st = unsafe {
                RegEnumKeyExW(
                    self.0,
                    i,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                )
            };
            if st != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    fn delete_tree(&self, sub: &str) -> io::Result<()> {
        let sub_w = wide(sub);
        let st = unsafe { RegDeleteTreeW(self.0, PCWSTR(sub_w.as_ptr())) };
        if st == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            check_err(st)
        }
    }

    fn delete_value(&self, name: &str) {
        let name_w = wide(name);
        unsafe {
            let _ = RegDeleteValueW(self.0, PCWSTR(name_w.as_ptr()));
        }
    }
}

fn process_started(process: HANDLE) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user).ok()? };
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn check_alive(pid: Option<u32>, expected_started: Option<u64>) -> (bool, Option<OwnedHandle>) {
    let (Some(pid), Some(expected)) = (pid, expected_started) else {
        return (false, None);
    };
    if pid == 0 {
        return (false, None);
    }
    let (handle, waitable) = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(h) => (OwnedHandle(h), true),
        Err(err) if err.code() == ERROR_ACCESS_DENIED.to_hresult() => {
            match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
                Ok(h) => (OwnedHandle(h), false),
                Err(e2) if e2.code() == ERROR_ACCESS_DENIED.to_hresult() => return (true, None),
                Err(_) => return (false, None),
            }
        }
        Err(_) => return (false, None),
    };
    let mut exit_code = 0u32;
    if unsafe { GetExitCodeProcess(handle.0, &mut exit_code) }.is_err()
        || exit_code != STILL_ACTIVE.0 as u32
    {
        return (false, None);
    }
    if process_started(handle.0) != Some(expected) {
        return (false, None);
    }
    (true, if waitable { Some(handle) } else { None })
}

pub struct Snapshot {
    input: Input,
    pids: Vec<u32>,
    handles: Vec<OwnedHandle>,
}

impl Snapshot {
    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn layout(&self, monitor: &str) -> Layout {
        layout::compute(&self.input, monitor)
    }
}

pub struct Widget {
    id: String,
    root: RegKey,
    own: RegKey,
    pid: u32,
    started: u64,
    event: OwnedHandle,
    last_width: Option<(String, u32, u32)>,
}

impl Widget {
    pub fn register(id: &str) -> io::Result<Self> {
        if !is_valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid widget id",
            ));
        }
        let root = RegKey::create(HKEY_CURRENT_USER, ROOT)?;
        let own = RegKey::create(root.0, &format!(r"Widgets\{id}"))?;
        let pid = unsafe { GetCurrentProcessId() };
        let started = process_started(unsafe { GetCurrentProcess() }).unwrap_or(0);
        // Write Started before Pid so readers never see a new Pid paired with an old Started.
        own.set_qword_if_changed("", "Started", started)?;
        own.set_dword_if_changed("", "Pid", pid)?;
        let ev = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        Ok(Self {
            id: id.to_string(),
            root,
            own,
            pid,
            started,
            event: OwnedHandle(ev),
            last_width: None,
        })
    }

    fn arm_notify(&self) {
        unsafe {
            let _ = RegNotifyChangeKeyValue(
                self.root.0,
                true,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                self.event.0,
                true,
            );
        }
    }

    fn ensure_own_registered(&mut self) {
        if self.own.dword("", "Pid") != Some(self.pid) {
            // If the whole `v1` key (or `Widgets\<id>`) was deleted at runtime, old HKEY
            // handles stay orphaned and writes fail with ERROR_KEY_DELETED; reopen first.
            if let Ok(root) = RegKey::create(HKEY_CURRENT_USER, ROOT)
                && let Ok(own) = RegKey::create(root.0, &format!(r"Widgets\{}", self.id))
            {
                self.root = root;
                self.own = own;
                self.arm_notify();
            }
            let _ = self.own.set_qword_if_changed("", "Started", self.started);
            let _ = self.own.set_dword_if_changed("", "Pid", self.pid);
            if let Some((ref mon, want, min)) = self.last_width {
                let sub = format!(r"Monitors\{mon}");
                let _ = self.own.set_dword_if_changed(&sub, "Min", min);
                let _ = self.own.set_dword_if_changed(&sub, "Want", want);
            }
        }
    }

    pub fn set_width(&mut self, monitor: &str, want: u32, min: u32) -> io::Result<()> {
        let sub = format!(r"Monitors\{monitor}");
        let want = want.min(layout::MAX_WIDTH);
        let min = min.clamp(1, want.max(1));
        self.own.set_dword_if_changed(&sub, "Min", min)?;
        self.own.set_dword_if_changed(&sub, "Want", want)?;
        self.last_width = Some((monitor.to_string(), want, min));
        Ok(())
    }

    pub fn remove_monitor(&mut self, monitor: &str) -> io::Result<()> {
        if self
            .last_width
            .as_ref()
            .is_some_and(|(m, _, _)| m == monitor)
        {
            self.last_width = None;
        }
        self.own.delete_tree(&format!(r"Monitors\{monitor}"))
    }

    pub fn set_space(&self, monitor: &str, space: u32, reserved: u32) -> io::Result<()> {
        let sub = format!(r"Monitors\{monitor}");
        self.root.set_dword_if_changed(&sub, "Space", space)?;
        self.root.set_dword_if_changed(&sub, "Reserved", reserved)
    }

    pub fn snapshot(&mut self) -> Snapshot {
        // Arm before reading so no change between read and wait is missed (SPEC.md §5).
        self.arm_notify();
        self.ensure_own_registered();

        let order = self.root.multi_sz("Order");
        let mut widgets = Vec::new();
        let mut pids = Vec::new();
        let mut handles = Vec::new();

        if let Some(widgets_key) = self.root.open_read("Widgets") {
            for id in widgets_key.subkeys() {
                if !is_valid_id(&id) {
                    continue;
                }
                let Some(wk) = widgets_key.open_read(&id) else {
                    continue;
                };
                let pid = wk.dword("", "Pid");
                let started = wk.qword("", "Started");
                let hidden = wk.dword("", "Hidden");
                let (alive, handle) = if id == self.id {
                    (true, None)
                } else {
                    check_alive(pid, started)
                };
                if alive {
                    if let Some(p) = pid {
                        pids.push(p);
                    }
                    if let Some(h) = handle
                        && handles.len() < MAX_WAIT - 1
                    {
                        handles.push(h);
                    }
                }
                let mut monitors = Vec::new();
                if let Some(mk) = wk.open_read("Monitors") {
                    for mon in mk.subkeys() {
                        monitors.push(layout::Record {
                            want: mk.dword(&mon, "Want"),
                            min: mk.dword(&mon, "Min"),
                            monitor: mon,
                        });
                    }
                }
                widgets.push(layout::Entry {
                    id,
                    alive,
                    hidden,
                    monitors,
                });
            }
        }

        let mut spaces = Vec::new();
        let mut reserved = Vec::new();
        if let Some(mk) = self.root.open_read("Monitors") {
            for mon in mk.subkeys() {
                if let Some(s) = mk.dword(&mon, "Space") {
                    spaces.push((mon.clone(), s));
                }
                if let Some(r) = mk.dword(&mon, "Reserved") {
                    reserved.push((mon, r));
                }
            }
        }

        Snapshot {
            input: Input {
                order,
                widgets,
                spaces,
                reserved,
            },
            pids,
            handles,
        }
    }

    pub fn wait(&self, snapshot: &Snapshot, timeout: Duration) -> bool {
        let mut wait_handles = Vec::with_capacity(1 + snapshot.handles.len());
        wait_handles.push(self.event.0);
        for h in &snapshot.handles {
            wait_handles.push(h.0);
        }
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let res = unsafe { WaitForMultipleObjects(&wait_handles, false, ms) };
        if res == WAIT_FAILED {
            std::thread::sleep(timeout.min(Duration::from_millis(500)));
            return false;
        }
        res.0 < WAIT_OBJECT_0.0 + wait_handles.len() as u32
    }
}

impl Drop for Widget {
    fn drop(&mut self) {
        if self.own.dword("", "Pid") == Some(self.pid) {
            self.own.delete_value("Pid");
            self.own.delete_value("Started");
        }
    }
}

pub fn monitor_name(monitor: HMONITOR) -> String {
    let mut info: MONITORINFOEXW = unsafe { zeroed() };
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool() {
        return String::new();
    }
    let gdi = utf16_z_to_string(&info.szDevice);
    let path = device_path(&gdi).filter(|p| !p.is_empty()).unwrap_or(gdi);
    monitor_key(&path)
}

fn device_path(gdi: &str) -> Option<String> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![zeroed::<DISPLAYCONFIG_PATH_INFO>(); np as usize];
        let mut modes = vec![zeroed::<DISPLAYCONFIG_MODE_INFO>(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        for p in paths.iter().take(np as usize) {
            let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = zeroed();
            src.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0
                || utf16_z_to_string(&src.viewGdiDeviceName) != gdi
            {
                continue;
            }
            let mut dst: DISPLAYCONFIG_TARGET_DEVICE_NAME = zeroed();
            dst.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut dst.header) == 0 {
                return Some(utf16_z_to_string(&dst.monitorDevicePath));
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct Taskbar {
    hwnd: isize,
    monitor: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measure {
    pub tray_left: i32,
    pub space: u32,
    pub reserved: u32,
}

impl Taskbar {
    pub fn all() -> Vec<Self> {
        let mut bars = Vec::new();
        unsafe {
            let Ok(main) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) else {
                return Vec::new();
            };
            if main.0.is_null() {
                return Vec::new();
            }
            bars.push(main);
            let mut prev = None;
            loop {
                let Ok(next) = FindWindowExW(
                    None,
                    prev.as_ref(),
                    w!("Shell_SecondaryTrayWnd"),
                    PCWSTR::null(),
                ) else {
                    break;
                };
                if next.0.is_null() {
                    break;
                }
                prev = Some(next);
                bars.push(next);
            }
        }
        bars.into_iter()
            .filter(|&b| unsafe { IsWindowVisible(b).as_bool() })
            .map(|b| Self {
                hwnd: b.0 as isize,
                monitor: monitor_name(unsafe { MonitorFromWindow(b, MONITOR_DEFAULTTONEAREST) }),
            })
            .collect()
    }

    pub fn main() -> Option<Self> {
        Self::all().into_iter().next()
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut c_void)
    }

    pub fn monitor(&self) -> &str {
        &self.monitor
    }

    pub fn dpi(&self) -> u32 {
        match unsafe { GetDpiForWindow(self.hwnd()) } {
            0 => 96,
            dpi => dpi,
        }
    }

    pub fn tray_left(&self) -> Option<i32> {
        let notify =
            unsafe { FindWindowExW(self.hwnd(), None, w!("TrayNotifyWnd"), PCWSTR::null()).ok()? };
        if notify.0.is_null() {
            return None;
        }
        let mut rc = RECT::default();
        unsafe { GetWindowRect(notify, &mut rc).ok()? };
        (rc.right > rc.left).then_some(rc.left)
    }

    pub fn measure(&self, snapshot: &Snapshot) -> Option<Measure> {
        let parts = uia::parts(self.hwnd())?;
        let mut bar = RECT::default();
        unsafe {
            GetWindowRect(self.hwnd(), &mut bar).ok()?;
        }
        let dpi = self.dpi();
        let tray_left = self
            .tray_left()
            .or_else(|| parts.iter().filter(|p| p.tray).map(|p| p.rect.left).min())
            .unwrap_or(bar.right - (8 * dpi as i32 + 48) / 96);
        let apps_right = parts
            .iter()
            .filter(|p| !p.tray && p.rect.left < tray_left)
            .map(|p| p.rect.right)
            .max()
            .unwrap_or(bar.left);
        Some(Measure {
            tray_left,
            space: layout::to_logical(tray_left - apps_right, dpi),
            reserved: measure_reserved(self.hwnd(), tray_left, dpi, &snapshot.pids),
        })
    }

    pub fn fingerprint(&self, snapshot: &Snapshot) -> u64 {
        let bar = self.hwnd();
        let mut b = RECT::default();
        unsafe {
            let _ = GetWindowRect(bar, &mut b);
        }
        let tray = self
            .tray_left()
            .or_else(|| uia::tray_rect(bar).map(|r| r.left));
        let mut h = mix(self.hwnd as u64);
        for v in [
            rect_bits(&b),
            u64::from(self.dpi()),
            tray.map_or(u64::MAX, |t| u64::from(t as u32)),
        ] {
            h = mix(h ^ v);
        }
        for &pid in &snapshot.pids {
            h = h.wrapping_add(mix(u64::from(pid) | (1u64 << 40)));
        }
        let explorer = hwnd_pid(bar);
        let mut each = |w: HWND, child: bool| {
            if !unsafe { IsWindowVisible(w).as_bool() } {
                return;
            }
            let ex = unsafe { GetWindowLongPtrW(w, GWL_EXSTYLE) } as u32;
            let mut one = mix(w.0 as u64 ^ (u64::from(hwnd_cloaked(w)) << 63));
            let mut counts = false;
            if child || (ex & WS_EX_TOPMOST.0) != 0 {
                let pid = hwnd_pid(w);
                let mut r = RECT::default();
                if unsafe { GetWindowRect(w, &mut r) }.is_ok() {
                    let inside = r.left >= b.left
                        && r.right <= b.right
                        && r.top >= b.top
                        && r.bottom <= b.bottom;
                    if inside && pid != explorer && !snapshot.pids.contains(&pid) {
                        one = mix(one ^ rect_bits(&r));
                        counts = true;
                    }
                }
            }
            if !child && (ex & WS_EX_TOOLWINDOW.0) == 0 {
                let has_owner = unsafe { GetWindow(w, GW_OWNER) }
                    .map(|o| !o.0.is_null())
                    .unwrap_or(false);
                if !has_owner || (ex & WS_EX_APPWINDOW.0) != 0 {
                    let monitor = unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONULL) };
                    one = mix(one ^ (monitor.0 as u64));
                    counts = true;
                }
            }
            if counts {
                h = h.wrapping_add(one);
            }
        };
        unsafe {
            let mut w = GetWindow(bar, GW_CHILD).ok();
            while let Some(cur) = w {
                if cur.0.is_null() {
                    break;
                }
                each(cur, true);
                w = GetWindow(cur, GW_HWNDNEXT).ok();
            }
            let mut w = GetTopWindow(None).ok();
            for _ in 0..10_000 {
                let Some(cur) = w else {
                    break;
                };
                if cur.0.is_null() {
                    break;
                }
                each(cur, false);
                w = GetWindow(cur, GW_HWNDNEXT).ok();
            }
        }
        h
    }
}

#[derive(Debug, Default)]
pub struct Measurer {
    last: Option<Measure>,
    fingerprint: u64,
    at: Option<Instant>,
    again: bool,
}

impl Measurer {
    pub fn update(&mut self, bar: &Taskbar, snapshot: &Snapshot) -> Option<Measure> {
        let fingerprint = bar.fingerprint(snapshot);
        let changed = fingerprint != self.fingerprint;
        let due = match self.at.map(|t| t.elapsed()) {
            None => true,
            Some(elapsed) => changed || elapsed >= REFRESH || (self.again && elapsed >= SETTLE),
        };
        if due {
            let measure = bar.measure(snapshot);
            self.fingerprint = bar.fingerprint(snapshot);
            self.again = changed || measure.is_none() || self.fingerprint != fingerprint;
            self.last = measure.or(self.last);
            self.at = Some(Instant::now());
        }
        self.last
    }
}

fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

fn rect_bits(r: &RECT) -> u64 {
    let lr = (u64::from(r.left as u32) << 32) | u64::from(r.right as u32);
    let tb = (u64::from(r.top as u32) << 32) | u64::from(r.bottom as u32);
    lr ^ mix(tb)
}

fn hwnd_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn hwnd_cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    let hr = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut v).cast(), size_of::<u32>() as u32)
    };
    hr.is_ok() && v != 0
}

fn measure_reserved(bar: HWND, tray: i32, dpi: u32, live_pids: &[u32]) -> u32 {
    let px = |d: i32| (d * dpi as i32 + 48) / 96;
    let explorer = hwnd_pid(bar);
    let mut b = RECT::default();
    if unsafe { GetWindowRect(bar, &mut b) }.is_err() {
        return 0;
    }
    let mut foreign = Vec::new();
    let mut consider = |w: HWND| {
        let pid = hwnd_pid(w);
        if pid == explorer || live_pids.contains(&pid) || !unsafe { IsWindowVisible(w).as_bool() } {
            return;
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(w, &mut r) }.is_err() {
            return;
        }
        let inside = r.left >= b.left && r.right <= b.right && r.top >= b.top && r.bottom <= b.bottom;
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        if inside
            && width >= px(8)
            && height >= px(8)
            && width <= (b.right - b.left) / 3
            && !hwnd_cloaked(w)
        {
            foreign.push(r);
        }
    };
    unsafe {
        let mut w = GetWindow(bar, GW_CHILD).ok();
        while let Some(cur) = w {
            if cur.0.is_null() {
                break;
            }
            consider(cur);
            w = GetWindow(cur, GW_HWNDNEXT).ok();
        }
        let mut w = GetTopWindow(None).ok();
        for _ in 0..1000 {
            let Some(cur) = w else {
                break;
            };
            if cur.0.is_null()
                || (GetWindowLongPtrW(cur, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0
            {
                break;
            }
            consider(cur);
            w = GetWindow(cur, GW_HWNDNEXT).ok();
        }
    }
    let mut edge = tray;
    while let Some(left) = foreign
        .iter()
        .filter(|r| r.left < edge && (r.right - edge).abs() <= px(12))
        .map(|r| r.left)
        .min()
    {
        edge = left;
    }
    layout::to_logical(tray - edge, dpi)
}

mod uia {
    use super::*;

    const TRAY_ICON: &str = "SystemTrayIcon";
    const OBSTACLES: [&str; 4] = [
        "StartButton",
        "SearchButton",
        "TaskViewButton",
        "WidgetsButton",
    ];
    const APP_BUTTON: &str = "Taskbar.TaskListButtonAutomationPeer";
    const TIMEOUT_MS: u32 = 2000;

    pub struct Part {
        pub tray: bool,
        pub rect: RECT,
    }

    struct Client {
        uia: IUIAutomation,
        cond: IUIAutomationCondition,
        cache: IUIAutomationCacheRequest,
    }

    thread_local! {
        #[allow(clippy::missing_const_for_thread_local)]
        static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
        #[allow(clippy::missing_const_for_thread_local)]
        static TRAYS: RefCell<Vec<(isize, IUIAutomationElement)>> = const { RefCell::new(Vec::new()) };
    }

    fn init_client() -> Option<Client> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            if let Ok(u2) = uia.cast::<IUIAutomation2>() {
                let _ = u2.SetConnectionTimeout(TIMEOUT_MS);
                let _ = u2.SetTransactionTimeout(TIMEOUT_MS);
            }
            let mut cond = uia
                .CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from(APP_BUTTON))
                .ok()?;
            for id in std::iter::once(TRAY_ICON).chain(OBSTACLES) {
                let one = uia
                    .CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id))
                    .ok()?;
                cond = uia.CreateOrCondition(&cond, &one).ok()?;
            }
            let cache = uia.CreateCacheRequest().ok()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
            cache.AddProperty(UIA_AutomationIdPropertyId).ok()?;
            Some(Client { uia, cond, cache })
        }
    }

    pub fn tray_rect(bar: HWND) -> Option<RECT> {
        TRAYS.with(|trays| {
            let mut trays = trays.borrow_mut();
            let idx = trays.iter().position(|(b, _)| *b == bar.0 as isize)?;
            let rc = unsafe { trays[idx].1.CurrentBoundingRectangle() };
            match rc {
                Ok(r) if r.right > r.left => Some(r),
                _ => {
                    trays.swap_remove(idx);
                    None
                }
            }
        })
    }

    pub fn parts(bar: HWND) -> Option<Vec<Part>> {
        CLIENT.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = init_client();
            }
            let client = slot.as_ref()?;
            unsafe {
                let root = client.uia.ElementFromHandle(bar).ok()?;
                let all = root
                    .FindAllBuildCache(TreeScope_Descendants, &client.cond, &client.cache)
                    .ok()?;
                let n = all.Length().ok()?;
                let mut out = Vec::new();
                let mut leftmost: Option<(i32, IUIAutomationElement)> = None;
                for i in 0..n {
                    let Ok(el) = all.GetElement(i) else {
                        continue;
                    };
                    let Ok(rect) = el.CachedBoundingRectangle() else {
                        continue;
                    };
                    if rect.right <= rect.left || rect.bottom <= rect.top {
                        continue;
                    }
                    let tray = el
                        .CachedAutomationId()
                        .map(|id| id == TRAY_ICON)
                        .unwrap_or(false);
                    if tray && leftmost.as_ref().is_none_or(|(x, _)| rect.left < *x) {
                        leftmost = Some((rect.left, el));
                    }
                    out.push(Part { tray, rect });
                }
                if let Some((_, el)) = leftmost {
                    TRAYS.with(|trays| {
                        let mut trays = trays.borrow_mut();
                        let key = bar.0 as isize;
                        if let Some(pos) = trays.iter().position(|(b, _)| *b == key) {
                            trays[pos].1 = el;
                        } else {
                            trays.push((key, el));
                        }
                    });
                }
                Some(out)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::layout::*;
    use super::*;

    fn widget(id: &str, want: u32, min: u32) -> Entry {
        Entry {
            id: id.into(),
            alive: true,
            hidden: None,
            monitors: vec![Record {
                monitor: "m".into(),
                want: Some(want),
                min: Some(min),
            }],
        }
    }

    fn widths(space: u32, sizes: &[(u32, u32)]) -> Vec<u32> {
        let widgets: Vec<Entry> = sizes
            .iter()
            .enumerate()
            .map(|(i, s)| widget(&format!("a.w{i}"), s.0, s.1))
            .collect();
        let input = Input {
            order: Vec::new(),
            widgets,
            spaces: vec![("m".into(), space)],
            reserved: Vec::new(),
        };
        compute(&input, "m")
            .slots
            .unwrap()
            .iter()
            .map(|s| s.width)
            .collect()
    }

    #[test]
    fn validates_ids_and_normalizes_monitor_keys() {
        for id in ["tsprnay.barograph", "gumko.airpods-native", "a.b"] {
            assert!(is_valid_id(id), "{id}");
        }
        for id in ["", "barograph", "Gumko.airpods", "a.b.c", "a_b.c"] {
            assert!(!is_valid_id(id), "{id}");
        }
        assert_eq!(
            monitor_key(
                r"\\?\DISPLAY#DEL41A8#5&1c0f2d4b&0&UID4357#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
            ),
            "display#del41a8#5&1c0f2d4b&0&uid4357#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
        );
        assert_eq!(monitor_key(r"\\.\DISPLAY1"), "display1");
        assert_eq!(monitor_key(&"x".repeat(300)).len(), 255);
    }

    #[test]
    fn leftover_pixels_come_from_far_end_and_min_gives_nothing() {
        assert_eq!(
            widths(16 + 85, &[(30, 10), (30, 10), (30, 10)]),
            [29, 28, 28]
        );
        assert_eq!(widths(12 + 61, &[(40, 40), (30, 20)]), [40, 21]);
    }

    #[test]
    fn order_dedup_hidden_and_reserved_match_spec() {
        let input = Input {
            order: vec![
                "b.two".into(),
                "c.hidden".into(),
                "b.two".into(),
                "a.one".into(),
            ],
            widgets: vec![
                widget("a.one", 100, 60),
                widget("b.two", 120, 50),
                Entry {
                    hidden: Some(1),
                    ..widget("c.hidden", 80, 40)
                },
            ],
            spaces: vec![("m".into(), 300)],
            reserved: vec![("m".into(), 40)],
        };
        let l = compute(&input, "m");
        assert_eq!(l.live, vec!["b.two", "a.one"]);
        assert_eq!(l.leader.as_deref(), Some("b.two"));
        assert_eq!(
            l.slots.unwrap(),
            vec![
                Slot {
                    id: "b.two".into(),
                    offset: 44,
                    width: 120,
                },
                Slot {
                    id: "a.one".into(),
                    offset: 168,
                    width: 100,
                },
            ]
        );
    }

    #[test]
    fn adjacent_physical_edges_meet_across_dpis() {
        let a = Slot {
            id: "a.a".into(),
            offset: 4,
            width: 33,
        };
        let b = Slot {
            id: "b.b".into(),
            offset: 37,
            width: 10,
        };
        for dpi in [96, 120, 144, 168, 192, 241] {
            assert_eq!(to_physical(1000, dpi, &a).0, to_physical(1000, dpi, &b).1);
        }
    }

    #[test]
    fn check_alive_returns_synchronizable_handle_for_wait() {
        let pid = unsafe { GetCurrentProcessId() };
        let started = process_started(unsafe { GetCurrentProcess() }).expect("started");
        let (alive, handle) = check_alive(Some(pid), Some(started));
        assert!(alive);
        let handle = handle.expect("waitable handle with PROCESS_SYNCHRONIZE");
        let ev = OwnedHandle(unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.unwrap());
        let res = unsafe { WaitForMultipleObjects(&[ev.0, handle.0], false, 0) };
        assert_ne!(res, WAIT_FAILED);
    }
}
