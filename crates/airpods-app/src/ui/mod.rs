mod case_history;
mod device_picker;
pub mod flyout;
pub mod popup;
pub mod rename_dialog;
pub mod renderer;
pub mod taskbar_widget;
mod taskbar_widgets_v1;
pub mod tray;

use airpods_protocol::BatteryLevel;
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1RenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, IsWindowVisible, WM_APP,
};
use windows::core::{PCWSTR, w};

pub const WM_TRAY_ICON: u32 = WM_APP + 1;
pub const WM_TELEMETRY_UPDATED: u32 = WM_APP + 2;
pub const WM_WIDGET_CLICK: u32 = WM_APP + 3;
pub const WM_WIDGET_RCLICK: u32 = WM_APP + 4;
pub const WM_WIDGET_MCLICK: u32 = WM_APP + 5;
pub const WM_AIRPODS_EVENT: u32 = WM_APP + 6;
pub const WM_CONNECT_DONE: u32 = WM_APP + 7;
pub const WM_STUDIO_UPDATED: u32 = WM_APP + 10;

pub const TRAY_ICON_ID: u32 = 1201;

// Hotkey IDs
pub const HOTKEY_TOGGLE_FLYOUT: i32 = 1;
pub const HOTKEY_TOGGLE_CONNECT: i32 = 2;
pub const HOTKEY_CYCLE_NOISE: i32 = 3;

// Context menu command IDs
pub const IDM_OPEN: u32 = 3001;
pub const IDM_CONNECT_TOGGLE: u32 = 3002;
pub const IDM_SET_DEFAULT_AUDIO: u32 = 3003;
pub const IDM_STUDIO: u32 = 3004;
pub const IDM_SWITCH_AIRPODS: u32 = 3005;
pub const IDM_TASKBAR_WIDGET: u32 = 3010;
pub const IDM_SHOW_TRAY: u32 = 3011;
pub const IDM_STYLE_COMPACT: u32 = 3020;
pub const IDM_STYLE_MINIMAL: u32 = 3021;
pub const IDM_STYLE_DETAILED: u32 = 3022;
pub const IDM_AUTOSTART: u32 = 3030;
pub const IDM_ABOUT: u32 = 3031;
pub const IDM_EXIT: u32 = 3099;

#[derive(Debug, Clone, Copy)]
pub struct Win11Theme {
    pub dark_apps: bool,
    pub dark_taskbar: bool,
    pub accent: D2D1_COLOR_F,
    pub accent_light: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub surface_tint: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_bg_hover: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub pill_bg: D2D1_COLOR_F,
    pub green: D2D1_COLOR_F,
    pub amber: D2D1_COLOR_F,
    pub red: D2D1_COLOR_F,
}

impl Win11Theme {
    pub fn detect() -> Self {
        let dark_apps = read_hkcu_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
        )
        .map(|v| v == 0)
        .unwrap_or(true);

        let dark_taskbar = read_hkcu_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
        )
        .map(|v| v == 0)
        .unwrap_or(true);

        let accent = read_hkcu_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
            .map(|abgr| {
                let r = (abgr & 0xFF) as f32 / 255.0;
                let g = ((abgr >> 8) & 0xFF) as f32 / 255.0;
                let b = ((abgr >> 16) & 0xFF) as f32 / 255.0;
                rgba(r, g, b, 1.0)
            })
            .unwrap_or_else(|| rgba_u8(96, 205, 255, 1.0));

        let accent_light = rgba(
            (accent.r + 0.16).min(1.0),
            (accent.g + 0.16).min(1.0),
            (accent.b + 0.16).min(1.0),
            1.0,
        );

        if dark_apps {
            Self {
                dark_apps,
                dark_taskbar,
                accent,
                accent_light,
                text_primary: rgba_u8(245, 245, 247, 1.0),
                text_secondary: rgba_u8(190, 194, 204, 1.0),
                text_muted: rgba_u8(136, 142, 154, 1.0),
                surface_tint: rgba_u8(26, 27, 30, 0.76),
                card_bg: rgba_u8(255, 255, 255, 0.055),
                card_bg_hover: rgba_u8(255, 255, 255, 0.095),
                card_border: rgba_u8(255, 255, 255, 0.09),
                pill_bg: rgba_u8(255, 255, 255, 0.08),
                green: rgba_u8(74, 222, 128, 1.0),
                amber: rgba_u8(251, 191, 36, 1.0),
                red: rgba_u8(248, 113, 113, 1.0),
            }
        } else {
            Self {
                dark_apps,
                dark_taskbar,
                accent,
                accent_light: accent,
                text_primary: rgba_u8(24, 24, 27, 1.0),
                text_secondary: rgba_u8(82, 86, 96, 1.0),
                text_muted: rgba_u8(120, 124, 134, 1.0),
                surface_tint: rgba_u8(243, 244, 248, 0.82),
                card_bg: rgba_u8(255, 255, 255, 0.68),
                card_bg_hover: rgba_u8(255, 255, 255, 0.88),
                card_border: rgba_u8(0, 0, 0, 0.08),
                pill_bg: rgba_u8(0, 0, 0, 0.055),
                green: rgba_u8(22, 163, 74, 1.0),
                amber: rgba_u8(217, 119, 6, 1.0),
                red: rgba_u8(220, 38, 38, 1.0),
            }
        }
    }

    pub fn battery_color(&self, level: BatteryLevel, charging: bool) -> D2D1_COLOR_F {
        if charging {
            return self.green;
        }
        match level.as_percent() {
            Some(p) if p >= 35 => self.green,
            Some(p) if p >= 20 => self.amber,
            Some(_) => self.red,
            None => self.text_muted,
        }
    }
}

pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn rgba_u8(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}

fn read_hkcu_dword(subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut val = 0u32;
        let mut size = size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok && ty == REG_DWORD {
            Some(val)
        } else {
            None
        }
    }
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// Hidden windows can keep a stale `GetDpiForWindow` value after a live scale
/// change. The destination monitor DPI is the source of truth for flyout size.
pub fn monitor_dpi_for_anchor(anchor: Option<RECT>, hwnd: HWND) -> u32 {
    let monitor = unsafe {
        if let Some(tr) = anchor {
            let pt = POINT {
                x: (tr.left + tr.right) / 2,
                y: (tr.top + tr.bottom) / 2,
            };
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        }
    };
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x != 0
    {
        dpi_x
    } else {
        window_dpi(hwnd)
    }
}

pub fn compute_flyout_rect(
    anchor: Option<RECT>,
    hwnd: HWND,
    width_px: i32,
    height_px: i32,
    margin_px: i32,
) -> (i32, i32) {
    let monitor = unsafe {
        if let Some(tr) = anchor {
            let pt = POINT {
                x: (tr.left + tr.right) / 2,
                y: (tr.top + tr.bottom) / 2,
            };
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        }
    };

    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if unsafe { GetMonitorInfoW(monitor, &mut mi).as_bool() } {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    };

    let mut x = work.right - width_px - margin_px;
    let mut y = work.bottom - height_px - margin_px;

    if let Some(tr) = anchor {
        if tr.top < work.top + 80 {
            y = work.top + margin_px;
        }
        let center_x = (tr.left + tr.right) / 2;
        if center_x > work.left && center_x < work.right {
            let centered = center_x - width_px / 2;
            x = centered.clamp(work.left + margin_px, work.right - width_px - margin_px);
        }
    }

    (x, y)
}

pub fn is_fullscreen_active(own_windows: &[HWND], tb_mon: RECT) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState()
            && (state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE)
        {
            return true;
        }

        let fg = GetForegroundWindow();
        if fg.0.is_null() || own_windows.contains(&fg) {
            return false;
        }
        if !IsWindowVisible(fg).as_bool() {
            return false;
        }

        let mut cls = [0u16; 64];
        let len = GetClassNameW(fg, &mut cls);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
                    | "TopLevelWindowForOverflowXamlIsland" | "NotifyIconOverflowWindow"
                    | "XamlExplorerHostIslandWindow"
            ) {
                return false;
            }
        }

        let mut fg_rc = RECT::default();
        if GetWindowRect(fg, &mut fg_rc).is_err() {
            return false;
        }
        fg_rc.left <= tb_mon.left
            && fg_rc.top <= tb_mon.top
            && fg_rc.right >= tb_mon.right
            && fg_rc.bottom >= tb_mon.bottom
    }
}

/// Draws a crisp vector pair of AirPods buds inside a square box `(x, y, size)`.
pub unsafe fn draw_airpods_glyph(
    rt: &ID2D1RenderTarget,
    x: f32,
    y: f32,
    size: f32,
    left_brush: &ID2D1SolidColorBrush,
    right_brush: &ID2D1SolidColorBrush,
    detail_brush: &ID2D1SolidColorBrush,
) {
    let s = size / 24.0;

    // Left bud head + angled stem
    let l_head = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: x + 7.2 * s,
            y: y + 7.5 * s,
        },
        radiusX: 4.3 * s,
        radiusY: 3.7 * s,
    };
    let l_stem = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 3.6 * s,
            top: y + 9.2 * s,
            right: x + 6.7 * s,
            bottom: y + 20.6 * s,
        },
        radiusX: 1.5 * s,
        radiusY: 1.5 * s,
    };
    unsafe {
        rt.FillRoundedRectangle(&l_stem, left_brush);
        rt.FillEllipse(&l_head, left_brush);
        let l_dot = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: x + 8.6 * s,
                y: y + 7.4 * s,
            },
            radiusX: 1.15 * s,
            radiusY: 1.55 * s,
        };
        rt.FillEllipse(&l_dot, detail_brush);
    }

    // Right bud head + stem
    let r_head = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: x + 16.8 * s,
            y: y + 7.5 * s,
        },
        radiusX: 4.3 * s,
        radiusY: 3.7 * s,
    };
    let r_stem = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 17.3 * s,
            top: y + 9.2 * s,
            right: x + 20.4 * s,
            bottom: y + 20.6 * s,
        },
        radiusX: 1.5 * s,
        radiusY: 1.5 * s,
    };
    unsafe {
        rt.FillRoundedRectangle(&r_stem, right_brush);
        rt.FillEllipse(&r_head, right_brush);
        let r_dot = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: x + 15.4 * s,
                y: y + 7.4 * s,
            },
            radiusX: 1.15 * s,
            radiusY: 1.55 * s,
        };
        rt.FillEllipse(&r_dot, detail_brush);
    }
}

/// Draws a crisp vector pair of over-ear headphones (AirPods Max) inside `(x, y, size)`.
pub unsafe fn draw_airpods_max_glyph(
    rt: &ID2D1RenderTarget,
    x: f32,
    y: f32,
    size: f32,
    brush: &ID2D1SolidColorBrush,
    detail_brush: &ID2D1SolidColorBrush,
) {
    let s = size / 24.0;
    let arch_clip = D2D_RECT_F {
        left: x,
        top: y + 1.5 * s,
        right: x + 24.0 * s,
        bottom: y + 13.5 * s,
    };
    let arch = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: x + 12.0 * s,
            y: y + 13.0 * s,
        },
        radiusX: 8.6 * s,
        radiusY: 9.0 * s,
    };
    let l_cup = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 2.2 * s,
            top: y + 11.2 * s,
            right: x + 7.4 * s,
            bottom: y + 21.0 * s,
        },
        radiusX: 2.4 * s,
        radiusY: 2.4 * s,
    };
    let l_cushion = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 6.0 * s,
            top: y + 12.8 * s,
            right: x + 7.3 * s,
            bottom: y + 19.4 * s,
        },
        radiusX: 0.7 * s,
        radiusY: 0.7 * s,
    };
    let r_cup = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 16.6 * s,
            top: y + 11.2 * s,
            right: x + 21.8 * s,
            bottom: y + 21.0 * s,
        },
        radiusX: 2.4 * s,
        radiusY: 2.4 * s,
    };
    let r_cushion = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x + 16.7 * s,
            top: y + 12.8 * s,
            right: x + 18.0 * s,
            bottom: y + 19.4 * s,
        },
        radiusX: 0.7 * s,
        radiusY: 0.7 * s,
    };

    unsafe {
        rt.PushAxisAlignedClip(&arch_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.DrawEllipse(&arch, brush, 2.2 * s, None);
        rt.PopAxisAlignedClip();
        rt.FillRoundedRectangle(&l_cup, brush);
        rt.FillRoundedRectangle(&l_cushion, detail_brush);
        rt.FillRoundedRectangle(&r_cup, brush);
        rt.FillRoundedRectangle(&r_cushion, detail_brush);
    }
}

/// Draws either over-ear headphones (AirPods Max) or earbuds inside `(x, y, size)`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_device_glyph(
    rt: &ID2D1RenderTarget,
    x: f32,
    y: f32,
    size: f32,
    is_over_ear: bool,
    left_brush: &ID2D1SolidColorBrush,
    right_brush: &ID2D1SolidColorBrush,
    detail_brush: &ID2D1SolidColorBrush,
) {
    if is_over_ear {
        unsafe { draw_airpods_max_glyph(rt, x, y, size, left_brush, detail_brush) };
    } else {
        unsafe { draw_airpods_glyph(rt, x, y, size, left_brush, right_brush, detail_brush) };
    }
}

// Keep the protocol value. A rounded BLE value must not look like a 1% AAP sample.
pub(crate) fn headset_percent(pct: u8, ble: bool) -> String {
    if ble && pct < 100 {
        format!("≈{pct}%")
    } else {
        format!("{pct}%")
    }
}
