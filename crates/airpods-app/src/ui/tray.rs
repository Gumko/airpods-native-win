use crate::config::{AppConfig, WidgetMode, is_autostart_enabled};
use crate::i18n::tr;
use crate::ui::{
    IDM_ABOUT, IDM_AUTOSTART, IDM_CONNECT_TOGGLE, IDM_EXIT, IDM_OPEN, IDM_SET_DEFAULT_AUDIO,
    IDM_SHOW_TRAY, IDM_STUDIO, IDM_STYLE_COMPACT, IDM_STYLE_DETAILED, IDM_STYLE_MINIMAL,
    IDM_TASKBAR_WIDGET,
    TRAY_ICON_ID, WM_TRAY_ICON,
};
use airpods_protocol::{AirPodsModel, AirPodsSnapshot};
use std::mem::size_of;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, IDI_APPLICATION, LoadIconW,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW, SetForegroundWindow,
    TPM_BOTTOMALIGN, TPM_RIGHTALIGN, TrackPopupMenu, WM_NULL,
};
use windows::core::PCWSTR;

pub struct TrayController {
    hwnd: HWND,
    added: bool,
    last_tip: String,
    icon: HICON,
    temp_balloon_until: Option<Instant>,
}

impl TrayController {
    pub fn new(hwnd: HWND) -> Self {
        let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() };
        Self {
            hwnd,
            added: false,
            last_tip: String::new(),
            icon,
            temp_balloon_until: None,
        }
    }

    pub fn should_keep_temp_icon(&mut self) -> bool {
        if let Some(until) = self.temp_balloon_until {
            if Instant::now() < until {
                return true;
            }
            self.temp_balloon_until = None;
        }
        false
    }

    pub fn show_balloon(&mut self, snap: &AirPodsSnapshot, title: &str, body: &str) {
        let tip = format_tray_tooltip(snap);
        let adding_temp = !self.added;
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: if adding_temp {
                NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO
            } else {
                NIF_INFO
            },
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            dwInfoFlags: NIIF_WARNING,
            ..Default::default()
        };

        if adding_temp {
            let tip_w: Vec<u16> = tray_text(&tip, 127);
            nid.szTip[..tip_w.len()].copy_from_slice(&tip_w);
        }
        let title_w: Vec<u16> = tray_text(title, 63);
        nid.szInfoTitle[..title_w.len()].copy_from_slice(&title_w);
        let body_w: Vec<u16> = tray_text(body, 255);
        nid.szInfo[..body_w.len()].copy_from_slice(&body_w);

        unsafe {
            let cmd = if adding_temp { NIM_ADD } else { NIM_MODIFY };
            if Shell_NotifyIconW(cmd, &nid).as_bool() && adding_temp {
                self.added = true;
                self.last_tip = tip;
                self.temp_balloon_until = Some(Instant::now() + Duration::from_secs(10));
            }
        }
    }

    pub fn add_or_update(&mut self, snap: &AirPodsSnapshot) {
        let tip = format_tray_tooltip(snap);
        if self.added && self.last_tip == tip { return; }

        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: if self.added { NIF_TIP } else { NIF_MESSAGE | NIF_ICON | NIF_TIP },
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };

        let tip_w: Vec<u16> = tray_text(&tip, 127);
        nid.szTip[..tip_w.len()].copy_from_slice(&tip_w);

        unsafe {
            let cmd = if self.added { NIM_MODIFY } else { NIM_ADD };
            if Shell_NotifyIconW(cmd, &nid).as_bool() {
                self.added = true;
                self.last_tip = tip;
            }
        }
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.added = false;
        self.temp_balloon_until = None;
    }

    pub fn reset_after_explorer_restart(&mut self) {
        self.added = false;
        self.temp_balloon_until = None;
    }

    pub fn icon_rect(&self) -> Option<RECT> {
        if !self.added {
            return None;
        }
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&id).ok() }
    }

    pub fn show_context_menu(&self, snap: &AirPodsSnapshot, cfg: &AppConfig) {
        let s = tr(cfg.language);
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let append = |id: u32, label: &str, checked: bool| {
                let mut w: Vec<u16> = label.encode_utf16().collect();
                w.push(0);
                let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(w.as_ptr()));
            };

            append(IDM_OPEN, s.menu_open, false);
            append(
                IDM_CONNECT_TOGGLE,
                if snap.is_actively_linked()
                    && !snap.is_case_closed_away()
                    && snap.audio_endpoint_active
                {
                    s.disconnect
                } else {
                    s.connect
                },
                false,
            );
            append(IDM_SET_DEFAULT_AUDIO, s.set_default_audio, false);
            let studio_label = if snap.model == AirPodsModel::BeatsSolo4 {
                s.menu_open_solo4
            } else {
                s.menu_studio
            };
            append(IDM_STUDIO, studio_label, false);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            append(IDM_TASKBAR_WIDGET, s.menu_widget, cfg.taskbar_widget);
            append(IDM_SHOW_TRAY, s.menu_tray, cfg.show_tray_icon);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            append(
                IDM_STYLE_COMPACT,
                s.menu_style_compact,
                cfg.widget_mode == WidgetMode::Compact,
            );
            append(
                IDM_STYLE_MINIMAL,
                s.menu_style_minimal,
                cfg.widget_mode == WidgetMode::Minimal,
            );
            append(
                IDM_STYLE_DETAILED,
                s.menu_style_detailed,
                cfg.widget_mode == WidgetMode::Detailed,
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            append(IDM_AUTOSTART, s.menu_autostart, is_autostart_enabled());
            append(IDM_ABOUT, s.menu_about, false);
            append(IDM_EXIT, s.menu_exit, false);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.remove();
    }
}

fn tray_text(value: &str, limit: usize) -> Vec<u16> {
    let mut units: Vec<_> = value.encode_utf16().take(limit).collect();
    if matches!(units.last(), Some(0xD800..=0xDBFF)) {
        units.pop();
    }
    units
}

fn format_tray_tooltip(snap: &AirPodsSnapshot) -> String {
    if !snap.is_actively_linked() {
        return format!("{} — Off", snap.device_name);
    }
    if snap.is_case_closed_away() {
        return match snap.case_level.as_percent() {
            Some(c) if snap.case_charging => format!("{} — Closed · C {c}%⚡", snap.device_name),
            Some(c) => format!("{} — Closed · C {c}%", snap.device_name),
            None => format!("{} — Closed", snap.device_name),
        };
    }
    let lc = if snap.left.charging { "⚡" } else { "" };
    let rc = if snap.right.charging { "⚡" } else { "" };
    let cc = if snap.case_charging { "⚡" } else { "" };
    if snap.model.capabilities().is_over_ear {
        let pct = snap
            .left
            .level
            .as_percent()
            .into_iter()
            .chain(snap.right.level.as_percent())
            .max();
        return match pct {
            Some(p) => {
                let bolt = if snap.left.charging || snap.right.charging {
                    "⚡"
                } else {
                    ""
                };
                format!("{} — {}{bolt}", snap.device_name, super::headset_percent(p, snap.headset_ble_estimate))
            }
            None => snap.device_name.clone(),
        };
    }
    match (
        snap.left.level.as_percent(),
        snap.right.level.as_percent(),
        snap.case_level.as_percent(),
    ) {
        (Some(l), Some(r), Some(c)) => {
            format!("{} — L{lc} {l}% · R{rc} {r}% · C{cc} {c}%", snap.device_name)
        }
        (Some(l), Some(r), None) => format!("{} — L{lc} {l}% · R{rc} {r}%", snap.device_name),
        (Some(l), None, Some(c)) => format!("{} — L{lc} {l}% · C{cc} {c}%", snap.device_name),
        (None, Some(r), Some(c)) => format!("{} — R{rc} {r}% · C{cc} {c}%", snap.device_name),
        (None, None, Some(c)) => format!("{} — C{cc} {c}%", snap.device_name),
        (Some(l), None, None) => format!("{} — L {l}%{lc}", snap.device_name),
        (None, Some(r), None) => format!("{} — R {r}%{rc}", snap.device_name),
        _ => snap.device_name.clone(),
    }
}

#[cfg(test)]
#[test]
fn tray_title_truncation_preserves_surrogate_pairs() {
    let title = format!("{}🎧", "a".repeat(62));
    assert!(String::from_utf16(&tray_text(&title, 63)).is_ok());
    assert_eq!(String::from_utf16(&tray_text(&title, 64)).unwrap(), title);
}

#[cfg(test)]
#[test]
fn tray_shows_case_with_missing_buds() {
    use airpods_protocol::BatteryLevel;
    let mut snap = AirPodsSnapshot {
        classic_connected: true,
        case_level: BatteryLevel::Percent(37),
        case_charging: true,
        ..Default::default()
    };
    assert!(format_tray_tooltip(&snap).contains("C⚡ 37%"));
    snap.right.level = BatteryLevel::Percent(88);
    let text = format_tray_tooltip(&snap);
    assert!(text.contains("C⚡ 37%") && text.contains("88%"));
}
