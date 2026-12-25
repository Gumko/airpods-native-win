use crate::config::Language;
use crate::ui::window_dpi;
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, FF_DONTCARE,
    FW_NORMAL, HBRUSH, HFONT, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, COLOR_WINDOW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDOK,
    IDCANCEL, IsDialogMessageW, LoadCursorW, MSG, RegisterClassExW, SW_SHOW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TranslateMessage, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const ID_EDIT: usize = 101;
const ID_OK: usize = IDOK.0 as usize;
const ID_CANCEL: usize = IDCANCEL.0 as usize;
const MAX_RENAME_UTF8_BYTES: usize = 60;

fn clamp_rename_utf8(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if out.len() + ch.len_utf8() > MAX_RENAME_UTF8_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

struct DialogState {
    lang: Language,
    edit_hwnd: HWND,
    done: bool,
    result_text: Option<String>,
}

/// Shows a clean native modal Win32 dialog to rename AirPods.
/// Returns `Some(trimmed_name)` if confirmed with a valid non-empty name (<= 60 UTF-8 bytes).
pub fn show_rename_dialog(
    parent: HWND,
    current_name: &str,
    lang: Language,
    dark: bool,
) -> Option<String> {
    let hinstance = unsafe { GetModuleHandleW(None).ok()? };
    let class_name = w!("AirPodsRenameDialogClass");

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(rename_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut c_void),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let dpi = window_dpi(parent);
    let scale = |dip: f32| -> i32 { (dip * dpi as f32 / 96.0).round() as i32 };
    let win_w = scale(348.0);
    let win_h = scale(152.0);

    let mut prc = RECT::default();
    let (x, y) = if unsafe { GetWindowRect(parent, &mut prc) }.is_ok() {
        (
            prc.left + (prc.right - prc.left - win_w) / 2,
            prc.top + (prc.bottom - prc.top - win_h) / 2,
        )
    } else {
        (400, 300)
    };

    let (title_s, prompt_s, save_s, cancel_s) = match lang {
        Language::Ru => (
            "Переименовать AirPods",
            "Новое имя наушников (до 60 байт UTF-8):",
            "Сохранить",
            "Отмена",
        ),
        Language::En => (
            "Rename AirPods",
            "New AirPods name (up to 60 UTF-8 bytes):",
            "Save",
            "Cancel",
        ),
    };
    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let title_w = to_wide(title_s);
    let prompt_w = to_wide(prompt_s);
    let current_w = to_wide(current_name);
    let save_w = to_wide(save_s);
    let cancel_w = to_wide(cancel_s);

    let dlg = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            class_name,
            PCWSTR(title_w.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            win_w,
            win_h,
            parent,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    unsafe {
        let dark_val = BOOL(if dark { 1 } else { 0 });
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const BOOL as *const c_void,
            size_of::<BOOL>() as u32,
        );
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }

    let font: HFONT = unsafe {
        CreateFontW(
            -scale(13.0),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        )
    };

    let pad = scale(14.0);
    let inner_w = win_w - scale(16.0) - pad * 2;

    let label_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(prompt_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            scale(12.0),
            inner_w,
            scale(20.0),
            dlg,
            None,
            hinstance,
            None,
        )
        .ok()
    };

    let edit_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(current_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            pad,
            scale(36.0),
            inner_w,
            scale(26.0),
            dlg,
            HMENU(ID_EDIT as *mut c_void),
            hinstance,
            None,
        )
        .ok()?
    };

    let btn_w = scale(92.0);
    let btn_h = scale(28.0);
    let btn_y = scale(74.0);
    let ok_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(save_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            pad + inner_w - btn_w * 2 - scale(8.0),
            btn_y,
            btn_w,
            btn_h,
            dlg,
            HMENU(ID_OK as *mut c_void),
            hinstance,
            None,
        )
        .ok()
    };

    let cancel_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(cancel_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad + inner_w - btn_w,
            btn_y,
            btn_w,
            btn_h,
            dlg,
            HMENU(ID_CANCEL as *mut c_void),
            hinstance,
            None,
        )
        .ok()
    };

    unsafe {
        if !font.is_invalid() {
            for h in [label_hwnd, Some(edit_hwnd), ok_hwnd, cancel_hwnd]
                .into_iter()
                .flatten()
            {
                let _ = SendMessageW(h, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            }
        }
        let _ = SendMessageW(edit_hwnd, EM_SETLIMITTEXT, WPARAM(60), LPARAM(0));
        let _ = SendMessageW(edit_hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
    }

    let mut state = Box::new(DialogState {
        lang,
        edit_hwnd,
        done: false,
        result_text: None,
    });
    let state_ptr: *mut DialogState = &mut *state;

    unsafe {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, state_ptr as isize);
        let _ = EnableWindow(parent, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(edit_hwnd);

        let mut msg = MSG::default();
        while !state.done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let _ = EnableWindow(parent, true);
        let _ = SetForegroundWindow(parent);
        let _ = DestroyWindow(dlg);
        if !font.is_invalid() {
            let _ = DeleteObject(font);
        }
    }

    state.result_text
}

extern "system" fn rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_EDIT && code == EN_CHANGE {
                unsafe {
                    let len = GetWindowTextLengthW(state.edit_hwnd);
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let got = GetWindowTextW(state.edit_hwnd, &mut buf);
                    let text = String::from_utf16_lossy(&buf[..got as usize]);
                    let clamped = clamp_rename_utf8(&text);
                    if clamped != text {
                        let wide: Vec<u16> = clamped.encode_utf16().chain([0]).collect();
                        let _ = SetWindowTextW(state.edit_hwnd, PCWSTR(wide.as_ptr()));
                        let _ = SendMessageW(
                            state.edit_hwnd,
                            EM_SETSEL,
                            WPARAM(clamped.encode_utf16().count()),
                            LPARAM(clamped.encode_utf16().count() as isize),
                        );
                    }
                }
                return LRESULT(0);
            }
            if id == ID_OK {
                unsafe {
                    let len = GetWindowTextLengthW(state.edit_hwnd);
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let got = GetWindowTextW(state.edit_hwnd, &mut buf);
                    let text = String::from_utf16_lossy(&buf[..got as usize]);
                    let name = text.trim();
                    if name.is_empty() || name.len() > 60 || name.chars().any(char::is_control) {
                        use windows::Win32::UI::WindowsAndMessaging::{
                            MB_ICONWARNING, MessageBoxW,
                        };
                        let message = match state.lang {
                            Language::Ru => format!(
                                "Введите имя без управляющих символов. Допустимо от 1 до 60 байт UTF-8. Сейчас {}.",
                                name.len()
                            ),
                            Language::En => format!(
                                "Enter a name without control characters. Use 1 to 60 UTF-8 bytes. Current length is {}.",
                                name.len()
                            ),
                        };
                        let edit = state.edit_hwnd;
                        let _ = MessageBoxW(
                            hwnd,
                            &windows::core::HSTRING::from(message),
                            w!("AirPods"),
                            MB_ICONWARNING,
                        );
                        let _ = SetFocus(edit);
                        return LRESULT(0);
                    }
                    state.result_text = Some(name.to_string());
                }
                state.done = true;
                return LRESULT(0);
            } else if id == ID_CANCEL {
                state.done = true;
                return LRESULT(0);
            }
        }
        WM_CLOSE | WM_DESTROY => {
            state.done = true;
            return LRESULT(0);
        }
        _ => {}
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_limit_counts_utf8_bytes_not_wchar_units() {
        assert_eq!(clamp_rename_utf8("AirPods"), "AirPods");
        let cyrillic = "Наушники Руслана для рабочего компьютера";
        let clamped = clamp_rename_utf8(cyrillic);
        assert!(clamped.len() <= 60);
        assert!(cyrillic.starts_with(&clamped));
        assert_ne!(clamped, cyrillic);
    }
}
