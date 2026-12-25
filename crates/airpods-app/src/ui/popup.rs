use crate::config::Language;

use super::taskbar_widget::{LayeredSurface, create_dc_render_target};
use crate::ui::rgba_u8;
use crate::ui::{Win11Theme, draw_device_glyph, window_dpi, with_alpha};
use airpods_protocol::AirPodsModel;
use airpods_protocol::{AirPodsSnapshot, BatteryLevel};
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, ID2D1Bitmap};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromWindow, PAINTSTRUCT,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GWLP_USERDATA, GetWindowLongPtrW, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_PAINT, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Interface, w};

const POPUP_W_DIP: f32 = 360.0;
const POPUP_H_DIP: f32 = 336.0;
const POPUP_ENTER_MS: f32 = 350.0;
const SLIDE_DIP: f32 = POPUP_H_DIP + 16.;
const POPUP_FAST_EXIT_MS: f32 = 210.0;
const POPUP_COOLDOWN: Duration = Duration::from_secs(2);
const EMPTY_CASE_GRACE: Duration = Duration::from_secs(4);
const CLOSED_CASE_GRACE: Duration = Duration::from_secs(3);

// A2DP can reconnect after Studio stops while the last known lid bit is still open.
// A fresh case report or an explicit lid event may still show the empty case.
fn stale_audio_reconnect(reason: PopupReason, snap: &AirPodsSnapshot, now: Instant) -> bool {
    reason == PopupReason::Connected
        && snap.both_in_ear()
        && snap
            .last_case_signal_at
            .is_none_or(|at| now.saturating_duration_since(at) >= EMPTY_CASE_GRACE)
}

// This only dismisses the card. It must not produce a physical lid event.
fn empty_case_timeout(since: &mut Option<Instant>, snap: &AirPodsSnapshot, now: Instant) -> bool {
    if !snap.both_in_ear() {
        *since = None;
        return false;
    }
    let start = since.get_or_insert(now);
    if let Some(signal) = snap.last_case_signal_at {
        *start = (*start).max(signal);
    }
    now.saturating_duration_since(*start) >= EMPTY_CASE_GRACE
}

// Defense-in-depth: if the case stops reporting open (`!lid_open`, e.g. AAP Case=Disconnected)
// and no fresh case signal arrives for 3 s, dismiss so the popup can never stay stuck on screen.
fn closed_case_timeout(since: &mut Option<Instant>, snap: &AirPodsSnapshot, now: Instant) -> bool {
    if snap.lid_open {
        *since = None;
        return false;
    }
    let start = since.get_or_insert(now);
    if let Some(signal) = snap.last_case_signal_at {
        *start = (*start).max(signal);
    }
    now.saturating_duration_since(*start) >= CLOSED_CASE_GRACE
}

fn artwork(model: AirPodsModel) -> Option<(&'static [u8], &'static [u8])> {
    macro_rules! pair {
        ($name:literal) => {
            Some((
                include_bytes!(concat!("../../assets/airpods_", $name, "_buds.png")).as_slice(),
                include_bytes!(concat!("../../assets/airpods_", $name, "_case.png")).as_slice(),
            ))
        };
    }
    use AirPodsModel::*;
    match model {
        AirPods1 => pair!("1"),
        AirPods2 => pair!("2"),
        AirPods3 => pair!("3"),
        AirPods4 => pair!("4"),
        AirPods4Anc => pair!("4_anc"),
        AirPods5 => pair!("5"),
        AirPods5Wireless => pair!("5_wireless"),
        AirPodsPro1 => pair!("pro_1"),
        AirPodsPro2Lightning | AirPodsPro2UsbC => pair!("pro_2"),
        AirPodsPro3 => pair!("pro_3"),
        _ => None,
    }
}

fn load_art(rt: &ID2D1DCRenderTarget, data: &'static [u8]) -> windows::core::Result<ID2D1Bitmap> {
    unsafe { rt.CreateBitmapFromWicBitmap(&decode(data)?, None) }
}
fn decode(data: &'static [u8]) -> windows::core::Result<IWICBitmapSource> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(data)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnLoad,
        )?;
        let frame = decoder.GetFrame(0)?;
        WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame)
    }
}

// Six one-second strips. Each strip holds 30 orthographic views in a 6x5 grid.
// Only CPU pixels cross threads. All D2D resources belong to the window thread.
struct RotationCache {
    model: AirPodsModel,
    incoming: std::sync::mpsc::Receiver<(usize, u32, u32, Vec<u8>)>,
    sheets: [Option<ID2D1Bitmap>; 6],
}
impl RotationCache {
    fn new(model: AirPodsModel) -> Self {
        let (tx, incoming) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || unsafe {
            use windows::Win32::System::Com::{
                COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
            };
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            for i in 0..6 {
                let Some(src) = rotation(model, i).and_then(|b| decode(b).ok()) else {
                    break;
                };
                let (mut w, mut h) = (0, 0);
                if src.GetSize(&mut w, &mut h).is_err() {
                    break;
                }
                let mut pixels = vec![0; (w * h * 4) as usize];
                if src
                    .CopyPixels(std::ptr::null(), w * 4, &mut pixels)
                    .is_err()
                    || tx.send((i, w, h, pixels)).is_err()
                {
                    break;
                }
            }
            CoUninitialize();
        });
        Self {
            model,
            incoming,
            sheets: Default::default(),
        }
    }
    fn upload(&mut self, rt: &ID2D1DCRenderTarget) {
        use windows::Win32::Graphics::{
            Direct2D::{Common::*, D2D1_BITMAP_PROPERTIES},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        if let Ok((i, width, height, data)) = self.incoming.try_recv() {
            self.sheets[i] = unsafe {
                rt.CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(data.as_ptr().cast()),
                    width * 4,
                    &D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.,
                        dpiY: 96.,
                    },
                )
                .ok()
            };
        }
    }
}

// Phone recording: fade out over 300 ms, fade back over the following second.
fn layout_fade(ms: f32) -> f32 {
    let t = if ms < 300. {
        ms / 300.
    } else {
        1. - (ms - 300.) / 1000.
    }
    .clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn rotation(model: AirPodsModel, second: usize) -> Option<&'static [u8]> {
    macro_rules! strip {
        ($name:literal,$part:literal) => {
            include_bytes!(concat!("../../assets/rotation/", $name, "-", $part, ".png")).as_slice()
        };
    }
    macro_rules! set {
        ($name:literal) => {
            [
                strip!($name, "1"),
                strip!($name, "2"),
                strip!($name, "3"),
                strip!($name, "4"),
                strip!($name, "5"),
                strip!($name, "6"),
            ]
            .get(second)
            .copied()
        };
    }
    use AirPodsModel::*;
    match model {
        AirPods1 => set!("1"),
        AirPods2 => set!("2"),
        AirPods3 => set!("3"),
        AirPods4 | AirPods4Anc => set!("4"),
        AirPods5 | AirPods5Wireless => set!("5"),
        AirPodsPro1 => set!("Pro"),
        AirPodsPro2Lightning | AirPodsPro2UsbC => set!("Pro_2"),
        AirPodsPro3 => set!("Pro_3"),
        _ => None,
    }
}

fn charging(pod: &airpods_protocol::PodBattery) -> bool {
    use airpods_protocol::EarState::*;
    pod.charging && matches!(pod.ear_state, InCase | Unknown)
}

fn grouped(snap: &AirPodsSnapshot) -> bool {
    use airpods_protocol::EarState::*;
    let seated = |state, charging| state == InCase || (state == Unknown && charging);
    seated(snap.left.ear_state, snap.left.charging)
        && seated(snap.right.ear_state, snap.right.charging)
}
fn pair_level(snap: &AirPodsSnapshot) -> Option<u8> {
    [snap.left.level.as_percent(), snap.right.level.as_percent()]
        .into_iter()
        .flatten()
        .min()
}

fn frame_at(start: Option<Instant>) -> usize {
    start.map_or(0, |t| (t.elapsed().as_millis() * 30 / 1000 % 180) as usize)
}

fn notification_origin(work: RECT, w: i32, h: i32, dpi: u32) -> (i32, i32) {
    let margin = (16. * dpi as f32 / 96.).round() as i32;
    (
        (work.right - w - margin).max(work.left),
        (work.bottom - h - margin).max(work.top),
    )
}

struct PopupProcState {
    connect: Arc<AtomicBool>,
    dismissed_by_click: Arc<AtomicBool>,
    dpi: Arc<std::sync::atomic::AtomicU32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupReason {
    CaseOpened,
    Connected,
}

/// Monotonic popup reason transition: `CaseOpened` may upgrade to `Connected`,
/// never downgrade `Connected` back to `CaseOpened`.
pub const fn popup_should_upgrade_reason(
    current: PopupReason,
    incoming: PopupReason,
) -> PopupReason {
    match (current, incoming) {
        (PopupReason::Connected, PopupReason::CaseOpened) => PopupReason::Connected,
        _ => incoming,
    }
}

/// Returns `(still_visible, alpha, y_offset_dip)` for a popup animation frame.
/// `y_offset_dip` is relative to `target_y` (positive shifts downward).
fn popup_animation_sample(
    elapsed_ms: f32,
    fast_exit_elapsed_ms: Option<(f32, u8, f32)>,
) -> (bool, u8, f32) {
    if let Some((fe_ms, start_alpha, start_y_off)) = fast_exit_elapsed_ms {
        if fe_ms >= POPUP_FAST_EXIT_MS {
            return (false, 0, SLIDE_DIP);
        }
        let t = (fe_ms / POPUP_FAST_EXIT_MS).clamp(0.0, 1.0);
        let ease = t * t;
        let a = ((1.0 - ease) * start_alpha as f32)
            .round()
            .clamp(0.0, 255.0) as u8;
        let dy = start_y_off + ease * (SLIDE_DIP - start_y_off);
        return (true, a, dy);
    }

    if elapsed_ms < POPUP_ENTER_MS {
        let t = (elapsed_ms / POPUP_ENTER_MS).clamp(0.0, 1.0);
        // Smooth cubic ease-out
        let ease = 1.0 - (1.0 - t).powi(3);
        let a = (ease * 255.0).round().clamp(1.0, 255.0) as u8;
        let dy = (1.0 - ease) * SLIDE_DIP;
        (true, a, dy)
    } else {
        (true, 255, 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PopupRenderKey {
    reason: PopupReason,
    device_name: String,
    model_pid: u16,
    combined: bool,
    left: (Option<u8>, bool, bool),
    right: (Option<u8>, bool, bool),
    case_bat: (Option<u8>, bool, bool),
    lang: Language,
    dark_apps: bool,
    dpi: u32,
}

impl PopupRenderKey {
    fn from(
        snap: &AirPodsSnapshot,
        reason: PopupReason,
        lang: Language,
        theme: &Win11Theme,
        dpi: u32,
    ) -> Self {
        Self {
            reason,
            device_name: snap.device_name.clone(),
            model_pid: snap.model.product_id(),
            combined: grouped(snap),
            left: (
                snap.left.level.as_percent(),
                charging(&snap.left),
                snap.left.level_cached,
            ),
            right: (
                snap.right.level.as_percent(),
                charging(&snap.right),
                snap.right.level_cached,
            ),
            case_bat: (
                snap.case_level.as_percent(),
                snap.case_charging,
                snap.case_level_cached,
            ),
            lang,
            dark_apps: theme.dark_apps,
            dpi,
        }
    }
}

/// Non-activating iOS/macOS-style animated floating popup shown smoothly when the AirPods
/// case lid opens or AirPods auto-connect.
pub struct CaseOpenPopup {
    hwnd: HWND,
    d2d: ID2D1Factory,
    strip: Option<RotationCache>,
    displayed: Option<AirPodsSnapshot>,
    transition: Option<Instant>,
    target_grouped: bool,
    cover: f32,
    rotation_start: Option<Instant>,
    drawn_frame: usize,
    art: Option<(AirPodsModel, ID2D1Bitmap, ID2D1Bitmap)>,
    rt: Option<ID2D1DCRenderTarget>,
    layer: Option<LayeredSurface>,
    fmt_title: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_val: IDWriteTextFormat,
    visible: bool,
    obscured: bool,
    connect: Arc<AtomicBool>,
    dismissed_by_click: Arc<AtomicBool>,
    shown_at: Option<Instant>,
    both_worn_since: Option<Instant>,
    lid_closed_since: Option<Instant>,
    fast_exit: Option<(Instant, u8, f32)>,
    last_trigger_at: Option<Instant>,
    reason: PopupReason,
    target_x: i32,
    target_y: i32,
    win_w: i32,
    win_h: i32,
    last_anim_y: i32,
    last_y_off_dip: f32,
    last_alpha: u8,
    last_render_key: Option<PopupRenderKey>,
    dpi: u32,
    dpi_flag: Arc<AtomicU32>,
}

impl CaseOpenPopup {
    pub fn create() -> windows::core::Result<Self> {
        let hinstance = unsafe { GetModuleHandleW(None)? };
        let cls = w!("AirPodsCasePopupClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }

        let dismissed_by_click = Arc::new(AtomicBool::new(false));
        let connect = Arc::new(AtomicBool::new(false));
        let dpi_flag = Arc::new(AtomicU32::new(96));
        let proc_state = Box::into_raw(Box::new(PopupProcState {
            connect: connect.clone(),
            dismissed_by_click: Arc::clone(&dismissed_by_click),
            dpi: Arc::clone(&dpi_flag),
        }));

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED,
                cls,
                w!("AirPodsCasePopup"),
                WS_POPUP,
                0,
                0,
                POPUP_W_DIP as i32,
                POPUP_H_DIP as i32,
                None,
                None,
                hinstance,
                None,
            )?
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, proc_state as isize);
        }

        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let font = w!("Segoe UI Variable");
        let loc = w!("");

        let fmt_title = unsafe {
            let f = dw.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                23.0,
                loc,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            apply_ellipsis_trimming(&dw, &f);
            f
        };
        let fmt_sub = unsafe {
            let f = dw.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                8.0,
                loc,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            apply_ellipsis_trimming(&dw, &f);
            f
        };
        let fmt_val = unsafe {
            let f = dw.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                15.0,
                loc,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            f
        };

        Ok(Self {
            hwnd,
            d2d,
            rt: None,
            layer: None,
            fmt_title,
            fmt_sub,
            fmt_val,
            visible: false,
            obscured: false,
            connect,
            strip: None,
            displayed: None,
            transition: None,
            target_grouped: false,
            cover: 0.,
            rotation_start: None,
            drawn_frame: 0,
            art: None,
            dismissed_by_click,
            shown_at: None,
            both_worn_since: None,
            lid_closed_since: None,
            fast_exit: None,
            last_trigger_at: None,
            reason: PopupReason::CaseOpened,
            target_x: 0,
            target_y: 0,
            win_w: POPUP_W_DIP as i32,
            win_h: POPUP_H_DIP as i32,
            last_anim_y: 0,
            last_y_off_dip: 0.0,
            last_alpha: 0,
            last_render_key: None,
            dpi: 96,
            dpi_flag,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        self.visible && !self.dismissed_by_click.load(Ordering::Acquire)
    }

    pub fn take_connect(&self) -> bool {
        self.connect.swap(false, Ordering::AcqRel) && self.reason != PopupReason::Connected
    }

    pub fn reset_cooldown(&mut self) {
        self.last_trigger_at = None;
    }

    fn sync_click_dismiss(&mut self) {
        if self.dismissed_by_click.swap(false, Ordering::AcqRel) {
            self.visible = false;
            self.layer = None;
            self.strip = None;
            self.shown_at = None;
            self.fast_exit = None;
            self.last_alpha = 0;
            self.last_y_off_dip = 0.0;
            self.last_render_key = None;
        }
    }

    /// Triggers a short fade-out when the case lid is confirmed closed while the popup
    /// is still visible. Safe no-op if already hidden or already dismissing fast.
    pub fn dismiss_fast(&mut self) {
        self.sync_click_dismiss();
        if !self.visible || self.fast_exit.is_some() {
            return;
        }
        let start_alpha = self.last_alpha.max(1);
        self.fast_exit = Some((Instant::now(), start_alpha, self.last_y_off_dip));
    }

    /// Shows the popup with a silky 60 FPS slide-up + fade-in animation, or seamlessly upgrades
    /// an already-open popup in place (e.g. `CaseOpened` -> `Connected` with fresh 1% AAP levels).
    pub fn show(
        &mut self,
        snap: &AirPodsSnapshot,
        reason: PopupReason,
        lang: Language,
        theme: &Win11Theme,
    ) {
        self.sync_click_dismiss();

        if stale_audio_reconnect(reason, snap, Instant::now()) {
            return;
        }

        if self.visible {
            let prev_reason = self.reason;
            self.reason = popup_should_upgrade_reason(prev_reason, reason);
            // Reopening during the fast fade cancels the exit.
            if self.fast_exit.take().is_some() {
                self.both_worn_since = None;
                self.lid_closed_since = None;
                self.shown_at = Some(Instant::now() - Duration::from_millis(POPUP_ENTER_MS as u64));
                self.last_alpha = 255;
                self.last_y_off_dip = 0.0;
                self.last_anim_y = self.target_y;
                self.present();
            }
            self.tick(snap, lang, theme, false);
            return;
        }
        if self
            .last_trigger_at
            .is_some_and(|t| t.elapsed() < POPUP_COOLDOWN)
        {
            return;
        }

        self.reason = reason;
        self.fast_exit = None;
        self.dismissed_by_click.store(false, Ordering::Release);

        // Anchor to the same taskbar the widget uses, including a secondary monitor bar.
        let anchor_hwnd = super::taskbar_widget::taskbar_anchor_hwnd().unwrap_or(self.hwnd);
        let dpi = window_dpi(anchor_hwnd);
        self.dpi = dpi;
        self.dpi_flag.store(dpi, Ordering::Release);
        let scale = dpi as f32 / 96.0;
        let w = (POPUP_W_DIP * scale).round() as i32;
        let h = (POPUP_H_DIP * scale).round() as i32;

        let slide_offset = (SLIDE_DIP * scale).round() as i32;

        let work = unsafe {
            let mon = MonitorFromWindow(anchor_hwnd, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                }
            }
        };

        (self.target_x, self.target_y) = notification_origin(work, w, h, dpi);
        self.win_w = w;
        self.win_h = h;
        let start_y = self.target_y + slide_offset;
        self.last_anim_y = start_y;
        self.last_y_off_dip = SLIDE_DIP;
        self.last_alpha = 1;
        self.rotation_start = Some(Instant::now());
        self.displayed = Some(snap.clone());
        self.transition = None;
        self.target_grouped = grouped(snap);
        self.cover = 0.;
        self.last_render_key = None;

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                self.target_x,
                start_y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }

        self.visible = true;
        self.obscured = false;
        let now = Instant::now();
        self.shown_at = Some(now);
        self.both_worn_since = None;
        self.lid_closed_since = None;
        self.last_trigger_at = Some(now);
        self.render(snap, lang, theme);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    // Covering the card with the controls or a full-screen window is temporary.
    // Preserve the open session until a lid event or the close button ends it.
    pub fn set_obscured(&mut self, obscured: bool) {
        if self.is_visible() && self.obscured != obscured {
            self.obscured = obscured;
            unsafe {
                let _ = ShowWindow(
                    self.hwnd,
                    if obscured { SW_HIDE } else { SW_SHOWNOACTIVATE },
                );
            }
        }
    }

    fn animate_frame(&mut self, obscured: bool) -> bool {
        self.sync_click_dismiss();
        if !self.visible {
            return false;
        }
        if (self.obscured || obscured) && self.fast_exit.is_some() {
            self.hide();
            return false;
        }
        self.set_obscured(obscured);
        if obscured {
            return false;
        }
        let Some(shown_at) = self.shown_at else {
            self.hide();
            return false;
        };

        let elapsed_ms = shown_at.elapsed().as_secs_f32() * 1000.0;
        let fe = self
            .fast_exit
            .map(|(t, a, y_off)| (t.elapsed().as_secs_f32() * 1000.0, a, y_off));
        let (still_visible, alpha, y_off_dip) = popup_animation_sample(elapsed_ms, fe);
        if !still_visible {
            self.hide();
            if let Some((ms, _, _)) = fe {
                crate::log_line(&format!("Popup hidden: exit animation {ms:.0} ms"));
            }
            return false;
        }

        let scale = self.dpi.max(96) as f32 / 96.0;
        let y = self.target_y + (y_off_dip * scale).round() as i32;
        self.last_y_off_dip = y_off_dip;

        if alpha != self.last_alpha || y != self.last_anim_y {
            self.last_alpha = alpha;
            self.last_anim_y = y;
            self.present();
        }
        true
    }

    pub fn tick(&mut self, snap: &AirPodsSnapshot, lang: Language, theme: &Win11Theme, fs: bool) {
        self.sync_click_dismiss();
        if !self.visible {
            return;
        }
        // Check the current lid level on every frame too. The UI can miss
        // the edge if close and reconnect notifications arrive together.
        let now = Instant::now();
        if snap.ble_lid_closed_confirmed {
            self.dismiss_fast();
        } else if self.fast_exit.is_none()
            && empty_case_timeout(&mut self.both_worn_since, snap, now)
        {
            crate::log_line(
                "Popup dismiss: both buds worn, no case telemetry for 4 s (lid unknown)",
            );
            self.dismiss_fast();
        } else if self.fast_exit.is_none()
            && closed_case_timeout(&mut self.lid_closed_since, snap, now)
        {
            crate::log_line("Popup dismiss: case no longer open and quiet for 3 s");
            self.dismiss_fast();
        }
        if !self.animate_frame(fs) {
            return;
        }
        let dpi = self.dpi.max(96);
        let key = PopupRenderKey::from(snap, self.reason, lang, theme, dpi);
        if self.fast_exit.is_some() {
            return;
        }
        let changed = self
            .displayed
            .as_ref()
            .is_some_and(|s| grouped(s) != key.combined);
        // Start only on an edge. At the midpoint 'displayed' still contains
        // the old layout, so comparing against it would restart the fade forever.
        if self.target_grouped != key.combined {
            self.target_grouped = key.combined;
            self.transition = Some(Instant::now());
        }
        let fading = self.transition.is_some();
        let ms = self
            .transition
            .map_or(0., |t| t.elapsed().as_secs_f32() * 1000.);
        self.cover = layout_fade(ms);
        if ms >= 1300. {
            self.transition = None
        }
        if changed && ms < 300. {
            if let Some(old) = self.displayed.take() {
                self.render(&old, lang, theme);
                self.displayed = Some(old);
            }
        } else if fading
            || (key.combined && self.drawn_frame != frame_at(self.rotation_start))
            || self.last_render_key.as_ref() != Some(&key)
        {
            if self.last_render_key.as_ref() != Some(&key) {
                self.displayed = Some(snap.clone());
            }
            self.render(snap, lang, theme);
        }
    }

    pub fn hide(&mut self) {
        self.dismissed_by_click.store(false, Ordering::Release);
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.layer = None;
            self.strip = None;
            self.shown_at = None;
            self.fast_exit = None;
            self.last_alpha = 0;
            self.last_y_off_dip = 0.0;
            self.last_render_key = None;
        }
    }

    fn present(&self) {
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: self.last_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                layer.screen_dc,
                Some(&POINT {
                    x: self.target_x,
                    y: self.last_anim_y,
                }),
                Some(&SIZE {
                    cx: self.win_w,
                    cy: self.win_h,
                }),
                layer.mem_dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn render(&mut self, snap: &AirPodsSnapshot, lang: Language, theme: &Win11Theme) {
        let dpi = self.dpi.max(96);
        if self.rt.is_none() {
            self.rt = create_dc_render_target(&self.d2d).ok();
        }
        let Some(rt) = self.rt.as_ref() else { return };
        if self.layer.is_none() {
            self.layer = unsafe { LayeredSurface::create(self.win_w, self.win_h) };
        }
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        unsafe {
            rt.SetDpi(dpi as f32, dpi as f32);
            if rt
                .BindDC(
                    layer.mem_dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: self.win_w,
                        bottom: self.win_h,
                    },
                )
                .is_err()
            {
                return;
            }
            if grouped(snap) && rotation(snap.model, 0).is_some() {
                if self.strip.as_ref().is_none_or(|c| c.model != snap.model) {
                    self.strip = Some(RotationCache::new(snap.model))
                }
                if let Some(c) = &mut self.strip {
                    c.upload(rt)
                }
            }
            rt.BeginDraw();
            let dark = theme.dark_apps;
            let surface = if dark {
                rgba_u8(29, 29, 31, 1.0)
            } else {
                rgba_u8(255, 255, 255, 1.0)
            };
            let ink = if dark {
                rgba_u8(250, 250, 252, 1.0)
            } else {
                rgba_u8(35, 35, 38, 1.0)
            };
            let muted = if dark {
                rgba_u8(172, 172, 178, 1.0)
            } else {
                rgba_u8(123, 123, 128, 1.0)
            };
            rt.Clear(Some(&rgba_u8(0, 0, 0, 0.0)));
            if let Ok(brush) = rt.CreateSolidColorBrush(&ink, None) {
                let rect = |x: f32, y: f32, w: f32, h: f32| D2D_RECT_F {
                    left: x - w * 0.5,
                    top: y - h * 0.5,
                    right: x + w * 0.5,
                    bottom: y + h * 0.5,
                };
                let label = |text: &str, fmt: &IDWriteTextFormat, x, y, width, height, color| {
                    brush.SetColor(&color);
                    rt.DrawText(
                        &text.encode_utf16().collect::<Vec<_>>(),
                        fmt,
                        &rect(x, y, width, height),
                        &brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                };
                let pill = |bounds, r, color| {
                    brush.SetColor(&color);
                    rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: bounds,
                            radiusX: r,
                            radiusY: r,
                        },
                        &brush,
                    );
                };
                use windows::Win32::Graphics::Direct2D::{Common::D2D_POINT_2F, D2D1_ELLIPSE};
                let pt = |x, y| D2D_POINT_2F { x, y };
                let circle = |x, y, r| D2D1_ELLIPSE {
                    point: pt(x, y),
                    radiusX: r,
                    radiusY: r,
                };
                pill(
                    rect(POPUP_W_DIP / 2., POPUP_H_DIP / 2., POPUP_W_DIP, POPUP_H_DIP),
                    47.,
                    surface,
                );
                let track = if dark {
                    rgba_u8(44, 44, 46, 1.)
                } else {
                    rgba_u8(232, 232, 237, 1.)
                };
                brush.SetColor(&track);
                rt.FillEllipse(&circle(324., 36., 13.), &brush);
                brush.SetColor(&ink);
                for sign in [-1f32, 1.] {
                    rt.DrawLine(
                        pt(319.5, 36. - sign * 4.5),
                        pt(328.5, 36. + sign * 4.5),
                        &brush,
                        1.8,
                        None,
                    );
                }
                label(
                    &snap.device_name,
                    &self.fmt_title,
                    180.,
                    42.,
                    252.,
                    37.,
                    ink,
                );

                let combined = grouped(snap);
                let caps = snap.model.capabilities();
                let (buds_x, case_x) = if combined { (108., 238.) } else { (123., 247.) };
                let frame = frame_at(self.rotation_start);
                self.drawn_frame = frame;
                let sheet = frame / 30;
                if combined
                    && let Some(bitmap) = self.strip.as_ref().and_then(|c| c.sheets[sheet].as_ref())
                {
                    let size = bitmap.GetSize();
                    let sw = size.width / 12.;
                    let sh = size.height / 5.;
                    let col = (frame % 6) * 2;
                    let row = (frame % 30) / 6;
                    for (i, x) in [buds_x, case_x].into_iter().enumerate() {
                        let src = rect(
                            (col + i) as f32 * sw + sw / 2.,
                            row as f32 * sh + sh / 2.,
                            sw,
                            sh,
                        );
                        let side = if matches!(
                            snap.model,
                            AirPodsModel::AirPods5 | AirPodsModel::AirPods5Wireless
                        ) {
                            120.
                        } else {
                            124.
                        };
                        rt.DrawBitmap(
                            bitmap,
                            Some(&rect(x, 156., side, side)),
                            1.,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            Some(&src),
                        );
                    }
                } else {
                    if self.art.as_ref().map(|a| a.0) != Some(snap.model) {
                        self.art = artwork(snap.model).and_then(|(buds, case)| {
                            Some((
                                snap.model,
                                load_art(rt, buds).ok()?,
                                load_art(rt, case).ok()?,
                            ))
                        });
                    }
                    if let Some((_, buds, case)) = &self.art {
                        for (bitmap, x, side) in [
                            (buds, buds_x, if combined { 76. } else { 82. }),
                            (case, case_x, 99.),
                        ] {
                            let size = bitmap.GetSize();
                            let scale = (side / size.width).min(96. / size.height);
                            if !combined && x == buds_x {
                                for (index, cx) in [92., 155.].into_iter().enumerate() {
                                    let src = rect(
                                        (0.25 + index as f32 * 0.5) * size.width,
                                        size.height * 0.5,
                                        size.width / 2.,
                                        size.height,
                                    );
                                    rt.DrawBitmap(
                                        bitmap,
                                        Some(&rect(
                                            cx,
                                            156.,
                                            size.width * scale / 2.,
                                            size.height * scale,
                                        )),
                                        1.,
                                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                        Some(&src),
                                    );
                                }
                                continue;
                            }
                            rt.DrawBitmap(
                                bitmap,
                                Some(&rect(x, 156., size.width * scale, size.height * scale)),
                                1.0,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                        }
                    } else if let (Ok(base), Ok(details)) = (
                        rt.cast::<ID2D1RenderTarget>(),
                        rt.CreateSolidColorBrush(&surface, None),
                    ) {
                        brush.SetColor(&ink);
                        draw_device_glyph(
                            &base,
                            130.,
                            106.,
                            100.,
                            snap.model.capabilities().is_over_ear,
                            &brush,
                            &brush,
                            &details,
                        );
                    }
                }

                let ring = |x: f32, pct: Option<u8>, charging: bool, cached: bool, badge: &str| {
                    let color = if pct.is_some_and(|p| p <= 20) && !charging {
                        rgba_u8(255, 67, 74, 1.)
                    } else {
                        rgba_u8(37, 194, 81, 1.)
                    };
                    let color = if cached {
                        with_alpha(color, 0.54)
                    } else {
                        color
                    };
                    let y = 235.;
                    let radius = 13.8;
                    brush.SetColor(&track);
                    rt.DrawEllipse(&circle(x, y, radius), &brush, 2.7, None);
                    brush.SetColor(&color);
                    let n = pct.unwrap_or(0).min(100);
                    if n == 100 {
                        rt.DrawEllipse(&circle(x, y, radius), &brush, 2.7, None);
                    } else if n > 0 {
                        let at = |i: u8| {
                            let a = std::f32::consts::TAU * i as f32 / 100.;
                            pt(x + radius * a.sin(), y - radius * a.cos())
                        };
                        for i in 0..n {
                            rt.DrawLine(at(i), at(i + 1), &brush, 2.7, None);
                        }
                        for i in [0, n] {
                            let p = at(i);
                            rt.FillEllipse(&circle(p.x, p.y, 1.35), &brush);
                        }
                    }
                    if charging {
                        for i in 0..6 {
                            let dy = i as f32;
                            let dx = dy * 0.68;
                            rt.DrawLine(
                                pt(x - dx, y - 5. + dy),
                                pt(x + 1.6 - dx * 0.45, y - 5. + dy),
                                &brush,
                                1.2,
                                None,
                            );
                            rt.DrawLine(
                                pt(x + dx, y + 5. - dy),
                                pt(x - 1.6 + dx * 0.45, y + 5. - dy),
                                &brush,
                                1.2,
                                None,
                            );
                        }
                    }
                    let value = pct.map_or_else(|| "—".to_string(), |p| format!("{p} %"));
                    let text_color = if cached { muted } else { ink };
                    let shift = if badge.is_empty() { 0. } else { 8.5 };
                    label(&value, &self.fmt_val, x + shift, 263., 50., 23., text_color);
                    if !badge.is_empty() {
                        let bx = x + shift - 10. - (value.chars().count() as f32 * 3.8);
                        brush.SetColor(&text_color);
                        if badge == "case" {
                            pill(rect(bx, 263., 11.5, 9.), 2.5, text_color);
                            pill(rect(bx, 262., 12., 1.), 0., surface);
                            pill(rect(bx, 264., 2., 1.), 0.5, surface);
                        } else {
                            rt.FillEllipse(&circle(bx, 263., 5.8), &brush);
                            label(badge, &self.fmt_sub, bx, 262.6, 11., 12., surface);
                        }
                    }
                };
                if !caps.has_case {
                    ring(
                        180.,
                        pair_level(snap),
                        charging(&snap.left),
                        snap.left.level_cached,
                        "",
                    );
                } else {
                    if combined {
                        ring(
                            buds_x,
                            pair_level(snap),
                            charging(&snap.left) || charging(&snap.right),
                            snap.left.level_cached && snap.right.level_cached,
                            "",
                        );
                    } else {
                        ring(
                            92.,
                            snap.left.level.as_percent(),
                            charging(&snap.left),
                            snap.left.level_cached,
                            "L",
                        );
                        ring(
                            155.,
                            snap.right.level.as_percent(),
                            charging(&snap.right),
                            snap.right.level_cached,
                            "R",
                        );
                    }
                    ring(
                        case_x,
                        snap.case_level.as_percent(),
                        snap.case_charging,
                        snap.case_level_cached,
                        if combined { "" } else { "case" },
                    );
                }
                if self.cover > 0. {
                    brush.SetColor(&with_alpha(surface, self.cover));
                    rt.FillRectangle(&rect(180., 182., 320., 214.), &brush);
                }
            }

            if rt.EndDraw(None, None).is_err() {
                self.strip = None;
                self.art = None;
                self.rt = None;
                self.last_render_key = None;
            } else {
                self.present();
                self.last_render_key =
                    Some(PopupRenderKey::from(snap, self.reason, lang, theme, dpi));
            }
        }
    }
}

pub fn preview() -> windows::core::Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    let mut popup = CaseOpenPopup::create()?;
    let mut theme = Win11Theme::detect();
    theme.dark_apps = std::env::args().any(|a| a == "--dark");
    let model = AirPodsModel::from_product_id(
        std::env::args()
            .find_map(|s| {
                s.strip_prefix("--pid=")
                    .and_then(|v| u16::from_str_radix(v, 16).ok())
            })
            .unwrap_or(0x2030),
    );
    let mut snap = AirPodsSnapshot {
        model,
        device_name: model
            .display_name()
            .split(" (")
            .next()
            .unwrap_or("AirPods")
            .into(),
        ..Default::default()
    };
    if let Some(name) = std::env::args().find_map(|s| s.strip_prefix("--name=").map(String::from)) {
        snap.device_name = name;
    }
    use airpods_protocol::EarState;
    snap.left.ear_state = EarState::InCase;
    snap.right.ear_state = if std::env::args().any(|a| a == "--seated") {
        EarState::InCase
    } else {
        EarState::OutOfEar
    };
    snap.left.charging = true;
    snap.left.level = BatteryLevel::Percent(100);
    snap.right.level = BatteryLevel::Percent(99);
    snap.right.charging = snap.right.ear_state == EarState::InCase;
    snap.case_level = BatteryLevel::Percent(8);
    popup.show(
        &snap,
        PopupReason::Connected,
        Language::detect_system(),
        &theme,
    );
    let transition = std::env::args().any(|a| a == "--remove-one");
    let sequence = std::env::args().any(|a| a == "--sequence");
    let empty = std::env::args().any(|a| a == "--empty-case");
    let started = Instant::now();
    while popup.is_visible() {
        if transition && started.elapsed() >= Duration::from_secs(2) {
            snap.right.ear_state = EarState::OutOfEar;
            snap.right.charging = false;
        }
        let sec = started.elapsed().as_secs();
        if empty && sec >= 2 {
            snap.left.ear_state = EarState::InEar;
            snap.right.ear_state = EarState::InEar;
            snap.left.charging = false;
            snap.right.charging = false;
            snap.case_level_cached = true;
        }
        if sequence {
            snap.right.charging = !(2..6).contains(&sec);
            snap.left.charging = !(4..8).contains(&sec);
            snap.right.ear_state = if snap.right.charging {
                EarState::InCase
            } else {
                EarState::InEar
            };
            snap.left.ear_state = if snap.left.charging {
                EarState::InCase
            } else {
                EarState::InEar
            };
        }
        snap.lid_open = sec < if empty { 2 } else { 10 };
        snap.ble_lid_closed_confirmed = sec >= 10;
        popup.tick(&snap, Language::detect_system(), &theme, false);
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

impl Drop for CaseOpenPopup {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn apply_ellipsis_trimming(dw: &IDWriteFactory, fmt: &IDWriteTextFormat) {
    let trimming = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    if let Ok(sign) = unsafe { dw.CreateEllipsisTrimmingSign(fmt) } {
        unsafe {
            let _ = fmt.SetTrimming(&trimming, &sign);
        }
    }
}

extern "system" fn popup_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupProcState };
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONUP => {
            if !ptr.is_null() {
                let st = unsafe { &*ptr };
                let dpi = st.dpi.load(Ordering::Acquire).max(96);
                let limit = (55 * dpi / 96) as usize;
                let x = lparam.0 as usize & 0xFFFF;
                let y = (lparam.0 as usize >> 16) & 0xFFFF;
                if x + limit < (POPUP_W_DIP * dpi as f32 / 96.) as usize || y >= limit
                {
                    st.connect.store(true, Ordering::Release);
                    return LRESULT(0);
                }
                st.connect.store(false, Ordering::Release);
                st.dismissed_by_click.store(true, Ordering::Release);
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_requested_models_have_separate_embedded_png_pairs() {
        use AirPodsModel::*;
        for model in [
            AirPods1,
            AirPods2,
            AirPods3,
            AirPods4,
            AirPods4Anc,
            AirPods5,
            AirPods5Wireless,
            AirPodsPro1,
            AirPodsPro2Lightning,
            AirPodsPro2UsbC,
            AirPodsPro3,
        ] {
            let (buds, case) = artwork(AirPodsModel::from_product_id(model.product_id())).unwrap();
            for image in [buds, case] {
                assert!(image.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
            assert_ne!(buds, case);
            for second in 0..6 {
                let bytes = rotation(model, second).unwrap();
                assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
                assert_eq!(&bytes[16..20], &1536_u32.to_be_bytes());
                assert_eq!(&bytes[20..24], &640_u32.to_be_bytes());
            }
            assert!(rotation(model, 6).is_none());
        }
        assert!(artwork(Unknown(0)).is_none());
    }

    #[test]
    fn popup_stays_in_bottom_right_of_scaled_work_area() {
        for dpi in [96, 120, 144, 168, 192] {
            let w = 360 * dpi / 96;
            let h = 336 * dpi / 96;
            let (x, y) = notification_origin(
                RECT {
                    left: -1920,
                    top: 40,
                    right: 0,
                    bottom: 1080,
                },
                w,
                h,
                dpi as u32,
            );
            assert_eq!(x + w, -16 * dpi / 96);
            assert_eq!(y + h, 1080 - 16 * dpi / 96);
        }
    }
    #[test]
    fn only_two_seated_buds_share_a_ring() {
        use airpods_protocol::EarState::*;
        let mut s = AirPodsSnapshot::default();
        s.left.ear_state = InCase;
        s.right.ear_state = InCase;
        s.left.level = BatteryLevel::Percent(100);
        s.right.level = BatteryLevel::Percent(99);
        assert!(grouped(&s));
        assert_eq!(pair_level(&s), Some(99));
        for state in [OutOfEar, InEar] {
            s.right.ear_state = state;
            assert!(!grouped(&s));
            s.left.ear_state = state;
            assert!(!grouped(&s));
            s.right.ear_state = InCase;
            assert!(!grouped(&s));
            s.left.ear_state = InCase;
        }
    }

    #[test]
    fn reason_upgrade_is_monotonic() {
        assert_eq!(
            popup_should_upgrade_reason(PopupReason::CaseOpened, PopupReason::Connected),
            PopupReason::Connected
        );
        assert_eq!(
            popup_should_upgrade_reason(PopupReason::Connected, PopupReason::CaseOpened),
            PopupReason::Connected
        );
        assert_eq!(
            popup_should_upgrade_reason(PopupReason::CaseOpened, PopupReason::CaseOpened),
            PopupReason::CaseOpened
        );
        assert_eq!(
            popup_should_upgrade_reason(PopupReason::Connected, PopupReason::Connected),
            PopupReason::Connected
        );
    }

    #[test]
    fn phone_layout_fades_without_moving_the_card() {
        assert_eq!(layout_fade(0.), 0.);
        assert_eq!(layout_fade(300.), 1.);
        assert_eq!(layout_fade(800.), 0.5);
        assert_eq!(layout_fade(1300.), 0.);
        assert_eq!(layout_fade(6000.), 0.);
    }

    #[test]
    fn phone_sequence_ignores_stale_charge_bits() {
        use airpods_protocol::EarState::*;
        let mut s = AirPodsSnapshot::default();
        s.left.charging = true;
        s.right.charging = true;
        for (left, right, pair, l, r) in [
            (InCase, InCase, true, true, true),
            (InCase, OutOfEar, false, true, false),
            (InCase, InEar, false, true, false),
            (OutOfEar, InEar, false, false, false),
            (InEar, InEar, false, false, false),
            (InEar, InCase, false, false, true),
            (InCase, InCase, true, true, true),
            (InCase, OutOfEar, false, true, false),
        ] {
            s.left.ear_state = left;
            s.right.ear_state = right;
            assert_eq!(
                (grouped(&s), charging(&s.left), charging(&s.right)),
                (pair, l, r)
            );
        }
    }

    #[test]
    fn audio_repair_cannot_reopen_stale_empty_case() {
        use airpods_protocol::EarState;
        let t = Instant::now();
        let mut s = AirPodsSnapshot {
            lid_open: true,
            ..Default::default()
        };
        s.left.ear_state = EarState::InEar;
        s.right.ear_state = EarState::InEar;
        assert!(stale_audio_reconnect(PopupReason::Connected, &s, t));
        s.last_case_signal_at = Some(t);
        assert!(!stale_audio_reconnect(PopupReason::Connected, &s, t));
        let later = t + EMPTY_CASE_GRACE;
        assert!(stale_audio_reconnect(PopupReason::Connected, &s, later));
        assert!(!stale_audio_reconnect(PopupReason::CaseOpened, &s, later));
        s.right.ear_state = EarState::InCase;
        assert!(!stale_audio_reconnect(PopupReason::Connected, &s, later));
    }

    #[test]
    fn empty_case_grace_needs_continuous_wear_and_no_live_case() {
        use airpods_protocol::EarState::*;
        let t = Instant::now();
        let mut since = None;
        let mut s = AirPodsSnapshot::default();
        s.left.ear_state = InEar;
        s.right.ear_state = OutOfEar;
        s.case_level_cached = true;
        s.last_ble_age_secs = Some(0);
        let mut expired = |ms, snap: &AirPodsSnapshot| {
            empty_case_timeout(&mut since, snap, t + Duration::from_millis(ms))
        };
        assert!(!expired(0, &s));
        s.right.ear_state = InEar;
        assert!(!expired(5000, &s));
        assert!(!expired(8999, &s));
        s.last_case_signal_at = Some(t + Duration::from_millis(9000));
        assert!(!expired(9000, &s));
        assert!(!expired(12999, &s));
        s.left.ear_state = OutOfEar;
        assert!(!expired(13000, &s));
        s.left.ear_state = InEar;
        assert!(!expired(14000, &s));
        assert!(!expired(17999, &s));
        assert!(expired(18000, &s));
    }

    #[test]
    fn animation_enter_hold_exit_bounds() {
        let (vis0, a0, y0) = popup_animation_sample(0.0, None);
        assert!(vis0);
        assert_eq!(a0, 1);
        assert!((y0 - SLIDE_DIP).abs() < 0.01);

        let (vis_hold, a_hold, y_hold) = popup_animation_sample(POPUP_ENTER_MS + 100.0, None);
        assert!(vis_hold);
        assert_eq!(a_hold, 255);
        assert!(y_hold.abs() < 0.01);

        assert_eq!(popup_animation_sample(3_600_000., None), (true, 255, 0.));
    }

    #[test]
    fn fast_dismiss_fades_out_within_configured_duration() {
        let (vis0, a0, y0) = popup_animation_sample(500.0, Some((0.0, 255, 0.0)));
        assert!(vis0);
        assert_eq!(a0, 255);
        assert!((y0 - 0.0).abs() < 0.01);

        let (vis_mid, a_mid, y_mid) = popup_animation_sample(500.0, Some((75.0, 200, 4.0)));
        assert!(vis_mid);
        assert!(a_mid > 0 && a_mid < 200);
        assert!(y_mid > 4.0 && y_mid < SLIDE_DIP);

        let (vis_end, a_end, _) =
            popup_animation_sample(500.0, Some((POPUP_FAST_EXIT_MS, 255, 0.0)));
        assert!(!vis_end);
        assert_eq!(a_end, 0);
    }

    #[test]
    fn closed_case_timeout_dismisses_when_lid_closes_without_ble_confirm() {
        let t = Instant::now();
        let mut since = None;
        let mut s = AirPodsSnapshot {
            lid_open: true,
            ..Default::default()
        };
        assert!(!closed_case_timeout(&mut since, &s, t));
        // Lid drops to closed (e.g. AAP Case=Disconnected) with last signal at t+100ms
        s.lid_open = false;
        s.last_case_signal_at = Some(t + Duration::from_millis(100));
        assert!(!closed_case_timeout(
            &mut since,
            &s,
            t + Duration::from_millis(200)
        ));
        assert!(!closed_case_timeout(
            &mut since,
            &s,
            t + Duration::from_millis(3100)
        ));
        // 3s after the transition (and >3s after last case signal), popup auto-dismisses
        assert!(closed_case_timeout(
            &mut since,
            &s,
            t + Duration::from_millis(3200)
        ));
        // If lid reopens, timer resets
        s.lid_open = true;
        assert!(!closed_case_timeout(
            &mut since,
            &s,
            t + Duration::from_millis(3300)
        ));
        assert!(since.is_none());
    }
}
