use crate::config::{AppConfig, Language, WidgetMode};
use crate::i18n::{listening_mode_short_label, tr};
use crate::ui::{
    WM_WIDGET_CLICK, WM_WIDGET_MCLICK, WM_WIDGET_RCLICK, Win11Theme, draw_device_glyph,
    is_fullscreen_active, rgba_u8, window_dpi, with_alpha,
};
use airpods_protocol::{AirPodsSnapshot, BatteryLevel, EarState, ListeningMode};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use super::taskbar_widgets_v1::{
    self, Layout as ProtocolLayout, Measurer, Place, Slot, Taskbar, Widget,
};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, HBITMAP, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ReleaseDC, SelectObject,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    TreeScope_Descendants, UIA_AutomationIdPropertyId,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows,
    FindWindowExW, FindWindowW, GW_CHILD, GW_HWNDNEXT, GW_HWNDPREV, GWL_EXSTYLE, GWLP_USERDATA,
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOP, HWND_TOPMOST, IDC_HAND, IsWindow, IsWindowVisible, LoadCursorW, MA_NOACTIVATE,
    PostMessageW, RegisterClassExW, SM_MAXIMUMTOUCHES, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA,
    UpdateLayeredWindow, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY,
    WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOPARENTNOTIFY, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Interface, PCWSTR, VARIANT, w};

const WIDGET_GAP_DIP: f32 = 4.0;
const WIDGET_DETAILED_WIDTH_DIP: f32 = 136.0;
const WIDGET_MIN_WIDTH_DIP: u32 = 66;
const WIDGET_DETAILED_MIN_DIP: f32 = 116.0;
const WIDGET_COMPACT_MIN_DIP: f32 = 86.0;
// Two clipped text rows need room for the 11 DIP and 9.5 DIP fonts plus padding.
const WIDGET_TWO_ROWS_MIN_DIP: f32 = 26.0;
const PROTOCOL_WIDGET_ID: &str = "gumko.airpods-native";
const TABLET_FRAME_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProtocolDecision {
    Fallback,
    Hidden,
    At(Slot),
}

struct ProtocolShared {
    enabled: bool,
    tray_hwnd: isize,
    want_dip: u32,
    decision: ProtocolDecision,
    decision_tray_hwnd: isize,
}

impl Default for ProtocolShared {
    fn default() -> Self {
        Self {
            enabled: false,
            tray_hwnd: 0,
            want_dip: 120,
            decision: ProtocolDecision::Fallback,
            decision_tray_hwnd: 0,
        }
    }
}

struct ProtocolWorker {
    shared: Arc<Mutex<ProtocolShared>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ProtocolWorker {
    fn start(host_hwnd: HWND) -> Self {
        let shared = Arc::new(Mutex::new(ProtocolShared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let shared_bg = Arc::clone(&shared);
        let stop_bg = Arc::clone(&stop);
        let host_raw = host_hwnd.0 as isize;
        let join = std::thread::Builder::new()
            .name("taskbar-widgets-v1".into())
            .spawn(move || run_protocol_worker(host_raw, shared_bg, stop_bg))
            .ok();
        Self { shared, stop, join }
    }

    fn update_and_read(&self, enabled: bool, tray_hwnd: HWND, want_dip: u32) -> ProtocolDecision {
        let tray_raw = tray_hwnd.0 as isize;
        let Ok(mut st) = self.shared.lock() else {
            return ProtocolDecision::Fallback;
        };
        st.enabled = enabled;
        st.tray_hwnd = tray_raw;
        st.want_dip = want_dip;
        if enabled && st.decision_tray_hwnd == tray_raw {
            st.decision.clone()
        } else {
            ProtocolDecision::Fallback
        }
    }
}

impl Drop for ProtocolWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn device_widget_mode(mode: WidgetMode, state: &AirPodsSnapshot) -> WidgetMode {
    if mode == WidgetMode::Detailed && state.model.capabilities().is_over_ear {
        WidgetMode::Compact
    } else {
        mode
    }
}

fn effective_widget_mode(configured: WidgetMode, width_dip: f32, height_dip: f32) -> WidgetMode {
    match configured {
        WidgetMode::Detailed => {
            if width_dip >= WIDGET_DETAILED_MIN_DIP && height_dip >= WIDGET_TWO_ROWS_MIN_DIP {
                WidgetMode::Detailed
            } else if width_dip >= WIDGET_COMPACT_MIN_DIP {
                WidgetMode::Compact
            } else {
                WidgetMode::Minimal
            }
        }
        WidgetMode::Compact => {
            if width_dip >= WIDGET_COMPACT_MIN_DIP {
                WidgetMode::Compact
            } else {
                WidgetMode::Minimal
            }
        }
        WidgetMode::Minimal => WidgetMode::Minimal,
    }
}

fn decide_protocol_placement(layout: &ProtocolLayout, hidden_by_user: bool) -> ProtocolDecision {
    if hidden_by_user {
        return ProtocolDecision::Hidden;
    }
    let has_other_live = layout.live.iter().any(|id| id != PROTOCOL_WIDGET_ID);
    if !has_other_live {
        return ProtocolDecision::Fallback;
    }
    match layout.place(PROTOCOL_WIDGET_ID) {
        Place::At(slot) => ProtocolDecision::At(slot),
        Place::Hidden => ProtocolDecision::Hidden,
        Place::Unknown => ProtocolDecision::Fallback,
    }
}

fn run_protocol_worker(host_raw: isize, shared: Arc<Mutex<ProtocolShared>>, stop: Arc<AtomicBool>) {
    let mut widget = match Widget::register(PROTOCOL_WIDGET_ID) {
        Ok(w) => w,
        Err(err) => {
            crate::log_line(&format!(
                "taskbar-widgets protocol registration skipped: {err}"
            ));
            return;
        }
    };
    let mut measurer = Measurer::default();
    let mut last_published: Option<(String, u32)> = None;

    while !stop.load(Ordering::Relaxed) {
        let (enabled, tray_raw, want_dip) = match shared.lock() {
            Ok(st) => (st.enabled, st.tray_hwnd, st.want_dip),
            Err(_) => break,
        };

        let target_bar = Taskbar::all()
            .into_iter()
            .find(|b| b.hwnd().0 as isize == tray_raw)
            .or_else(Taskbar::main);

        if !enabled {
            if let Some((old_mon, _)) = last_published.take() {
                let _ = widget.remove_monitor(&old_mon);
            }
            if let Ok(mut st) = shared.lock()
                && st.decision != ProtocolDecision::Fallback
            {
                st.decision = ProtocolDecision::Fallback;
                st.decision_tray_hwnd = tray_raw;
            }
            let snap = widget.snapshot();
            widget.wait(&snap, Duration::from_millis(500));
            continue;
        }

        let Some(bar) = target_bar else {
            let snap = widget.snapshot();
            widget.wait(&snap, Duration::from_millis(500));
            continue;
        };

        let monitor = bar.monitor().to_string();
        let want = want_dip.clamp(WIDGET_MIN_WIDTH_DIP, 156);
        if let Some((ref old_mon, _)) = last_published
            && old_mon != &monitor
        {
            let _ = widget.remove_monitor(old_mon);
            last_published = None;
        }
        if last_published.as_ref().map(|(m, w)| (m.as_str(), *w)) != Some((monitor.as_str(), want))
            && widget
                .set_width(&monitor, want, WIDGET_MIN_WIDTH_DIP)
                .is_ok()
        {
            last_published = Some((monitor.clone(), want));
        }

        let mut snapshot = widget.snapshot();
        let mut layout = snapshot.layout(&monitor);
        let has_other_live = layout.live.iter().any(|id| id != PROTOCOL_WIDGET_ID);
        // Only run cross-process UIA leader measurement when another live protocol widget shares
        // this monitor; solo users keep the zero-UIA Win32 fallback path.
        if has_other_live
            && layout.is_leader(PROTOCOL_WIDGET_ID)
            && let Some(m) = measurer.update(&bar, &snapshot)
            && widget.set_space(&monitor, m.space, m.reserved).is_ok()
        {
            snapshot = widget.snapshot();
            layout = snapshot.layout(&monitor);
        }

        let hidden_by_user = snapshot
            .input()
            .widgets
            .iter()
            .any(|w| w.id == PROTOCOL_WIDGET_ID && w.hidden == Some(1));
        let new_decision = decide_protocol_placement(&layout, hidden_by_user);

        let notify_ui = if let Ok(mut st) = shared.lock() {
            let changed = st.decision != new_decision || st.decision_tray_hwnd != tray_raw;
            st.decision = new_decision;
            st.decision_tray_hwnd = tray_raw;
            changed
        } else {
            false
        };
        if notify_ui {
            unsafe {
                let _ = PostMessageW(
                    HWND(host_raw as *mut c_void),
                    crate::ui::WM_TELEMETRY_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }

        widget.wait(&snapshot, Duration::from_millis(500));
    }

    if let Some((old_mon, _)) = last_published {
        let _ = widget.remove_monitor(&old_mon);
    }
}

#[derive(Default)]
struct TaskbarFrameCache {
    automation: Option<IUIAutomation>,
    condition: Option<IUIAutomationCondition>,
    cached_tray: Option<HWND>,
    cached_element: Option<IUIAutomationElement>,
    cached_window: RECT,
    cached_work: RECT,
    cached_frame: Option<RECT>,
    last_queried: Option<Instant>,
}

impl TaskbarFrameCache {
    fn reset_tray(&mut self) {
        self.cached_tray = None;
        self.cached_element = None;
        self.cached_window = RECT::default();
        self.cached_work = RECT::default();
        self.cached_frame = None;
        self.last_queried = None;
    }

    fn visible_rect(
        &mut self,
        shell_tray: HWND,
        window_rc: RECT,
        work_rc: RECT,
        mon_rc: RECT,
    ) -> RECT {
        let max_touches = unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) };
        if !should_query_tablet_taskbar_frame(window_rc, work_rc, mon_rc, max_touches) {
            if self.cached_tray.is_some() {
                self.reset_tray();
            }
            return window_rc;
        }

        if self.cached_tray == Some(shell_tray)
            && self.cached_window == window_rc
            && self.cached_work == work_rc
            && self
                .last_queried
                .is_some_and(|t| t.elapsed() < TABLET_FRAME_POLL_INTERVAL)
        {
            return visible_taskbar_rect(window_rc, work_rc, mon_rc, self.cached_frame);
        }

        if self.cached_tray != Some(shell_tray) {
            self.cached_element = None;
        }

        let mut frame = self
            .read_cached_element_rect()
            .filter(|&f| clip_visible_taskbar_rect(window_rc, f, mon_rc).is_some());
        if frame.is_none() {
            frame = self.find_and_read_frame_rect(shell_tray);
        }

        self.cached_tray = Some(shell_tray);
        self.cached_window = window_rc;
        self.cached_work = work_rc;
        self.cached_frame = frame;
        self.last_queried = Some(Instant::now());

        visible_taskbar_rect(window_rc, work_rc, mon_rc, frame)
    }

    fn read_cached_element_rect(&self) -> Option<RECT> {
        let el = self.cached_element.as_ref()?;
        let rc = unsafe { el.CurrentBoundingRectangle().ok()? };
        (rc.right > rc.left && rc.bottom > rc.top).then_some(rc)
    }

    fn find_and_read_frame_rect(&mut self, shell_tray: HWND) -> Option<RECT> {
        unsafe {
            if self.automation.is_none() {
                self.automation =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            }
            let automation = self.automation.as_ref()?;
            if self.condition.is_none() {
                self.condition = automation
                    .CreatePropertyCondition(
                        UIA_AutomationIdPropertyId,
                        &VARIANT::from("TaskbarFrame"),
                    )
                    .ok();
            }
            let condition = self.condition.as_ref()?;
            let root = automation.ElementFromHandle(shell_tray).ok()?;
            let frame = root.FindFirst(TreeScope_Descendants, condition).ok()?;
            let rc = frame.CurrentBoundingRectangle().ok()?;
            self.cached_element = Some(frame);
            (rc.right > rc.left && rc.bottom > rc.top).then_some(rc)
        }
    }
}

struct WidgetProcState {
    host_hwnd: HWND,
    hovered: Arc<AtomicBool>,
    tracking: bool,
}

/// RAII wrapper for offscreen GDI surface used with `UpdateLayeredWindow` — guarantees 0 GDI leaks.
pub(super) struct LayeredSurface {
    pub(super) screen_dc: HDC,
    pub(super) mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: windows::Win32::Graphics::Gdi::HGDIOBJ,
}

impl LayeredSurface {
    pub(super) unsafe fn create(w: i32, h: i32) -> Option<Self> {
        let screen_dc = unsafe { GetDC(None) };
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
        if mem_dc.is_invalid() {
            unsafe { ReleaseDC(None, screen_dc) };
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) =
            (unsafe { CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
        else {
            unsafe {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
            }
            return None;
        };

        let old_obj = unsafe { SelectObject(mem_dc, bitmap) };
        Some(Self {
            screen_dc,
            mem_dc,
            bitmap,
            old_obj,
        })
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WidgetVisualState {
    Off,
    ClosedAway,
    InCaseOpen,
    Active,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WidgetRenderKey {
    w: i32,
    h: i32,
    dpi: u32,
    hovered: bool,
    flyout_open: bool,
    dark_taskbar: bool,
    accent_bits: [u32; 3],
    widget_mode: WidgetMode,
    lang: Language,
    visual: WidgetVisualState,
    left: (Option<u8>, bool, EarState),
    right: (Option<u8>, bool, EarState),
    case_bat: (Option<u8>, bool),
    listening_mode: ListeningMode,
    aap_connected: bool,
    classic_connected: bool,
    is_over_ear: bool,
    headset_ble_estimate: bool,
    rssi_dbm: Option<i16>,
}

impl WidgetRenderKey {
    #[allow(clippy::too_many_arguments)]
    fn from(
        w: i32,
        h: i32,
        dpi: u32,
        hovered: bool,
        flyout_open: bool,
        theme: &Win11Theme,
        effective_mode: WidgetMode,
        lang: Language,
        state: &AirPodsSnapshot,
    ) -> Self {
        Self {
            w,
            h,
            dpi,
            hovered,
            flyout_open,
            dark_taskbar: theme.dark_taskbar,
            accent_bits: [
                theme.accent_light.r.to_bits(),
                theme.accent_light.g.to_bits(),
                theme.accent_light.b.to_bits(),
            ],
            widget_mode: effective_mode,
            lang,
            visual: widget_visual_state(state),
            left: (
                state.left.level.as_percent(),
                state.left.charging,
                state.left.ear_state,
            ),
            right: (
                state.right.level.as_percent(),
                state.right.charging,
                state.right.ear_state,
            ),
            case_bat: (state.case_level.as_percent(), state.case_charging),
            listening_mode: state.listening_mode,
            aap_connected: state.aap_connected,
            classic_connected: state.classic_connected,
            is_over_ear: state.model.capabilities().is_over_ear,
            headset_ble_estimate: state.headset_ble_estimate,
            rssi_dbm: state.rssi_dbm,
        }
    }
}

pub struct TaskbarWidget {
    host: HWND,
    parent: Option<HWND>,
    attempted_tray: Option<HWND>,
    hwnd: HWND,
    d2d_factory: ID2D1Factory,
    dc_rt: Option<ID2D1DCRenderTarget>,
    dwrite_factory: IDWriteFactory,
    fmt_top: IDWriteTextFormat,
    fmt_bottom: IDWriteTextFormat,
    fmt_tiny: IDWriteTextFormat,
    desired_width_dip: f32,
    last_rect: Option<RECT>,
    last_render_key: Option<WidgetRenderKey>,
    frame_cache: TaskbarFrameCache,
    visible: bool,
    docked: bool,
    hovered: Arc<AtomicBool>,
    protocol: Option<ProtocolWorker>,
}

impl TaskbarWidget {
    pub fn create(host_hwnd: HWND) -> windows::core::Result<Self> {
        Self::create_with_protocol(host_hwnd, None)
    }

    fn create_with_protocol(
        host_hwnd: HWND,
        protocol: Option<ProtocolWorker>,
    ) -> windows::core::Result<Self> {
        let hinstance = unsafe { GetModuleHandleW(None)? };
        let class_name = w!("AirPodsTaskbarWidgetClass");

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(widget_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_HAND)? },
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }

        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dc_rt = create_dc_render_target(&d2d_factory).ok();

        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let font = w!("Segoe UI Variable");
        let locale = w!("");

        let fmt_top = unsafe {
            let f = dwrite_factory.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.0,
                locale,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            apply_ellipsis_trimming(&dwrite_factory, &f);
            f
        };
        let fmt_bottom = unsafe {
            let f = dwrite_factory.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                9.5,
                locale,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            apply_ellipsis_trimming(&dwrite_factory, &f);
            f
        };
        let fmt_tiny = unsafe {
            let f = dwrite_factory.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                8.5,
                locale,
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            apply_ellipsis_trimming(&dwrite_factory, &f);
            f
        };

        let hovered = Arc::new(AtomicBool::new(false));
        let proc_state = Box::new(WidgetProcState {
            host_hwnd,
            hovered: Arc::clone(&hovered),
            tracking: false,
        });

        // Explorer moves its taskbar into a higher window band while Start is
        // open. A top-level overlay cannot follow it, even with HWND_TOPMOST.
        let attempted_tray = locate_taskbar_raw().map(|bar| bar.hwnd);
        let mut parent = attempted_tray;
        let create_window = |parent: Option<HWND>| unsafe {
            let child = parent.is_some();
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | if child {
                        WS_EX_NOPARENTNOTIFY
                    } else {
                        WS_EX_TOOLWINDOW | WS_EX_TOPMOST
                    },
                class_name,
                w!("AirPodsWidget"),
                if child { WS_CHILD } else { WS_POPUP },
                0,
                0,
                124,
                40,
                parent.unwrap_or_default(),
                None,
                hinstance,
                None,
            )
        };
        let hwnd = create_window(parent).or_else(|err| {
            if parent.take().is_none() {
                return Err(err);
            }
            crate::log_line(&format!("Taskbar child unavailable, using overlay: {err}"));
            create_window(None)
        })?;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(proc_state) as isize);
        }

        Ok(Self {
            host: host_hwnd,
            attempted_tray,
            parent,
            hwnd,
            d2d_factory,
            dc_rt,
            dwrite_factory,
            fmt_top,
            fmt_bottom,
            fmt_tiny,
            desired_width_dip: 120.0,
            last_rect: None,
            last_render_key: None,
            frame_cache: TaskbarFrameCache::default(),
            visible: false,
            docked: false,
            hovered,
            protocol: Some(protocol.unwrap_or_else(|| ProtocolWorker::start(host_hwnd))),
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_docked(&self) -> bool {
        self.docked
    }

    /// Last docked slot, including while the widget is hidden for fullscreen or a collapsed bar.
    pub fn anchor_rect(&self) -> Option<RECT> {
        if self.docked { self.last_rect } else { None }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.last_render_key = None;
        }
    }

    /// Recomputes placement immediately to the left of `TrayNotifyWnd` (`^`) — automatically
    /// shifting left of `AirPulseTaskbarWidgetClass` or any other sibling taskbar overlay widget!
    pub fn sync_position(
        &mut self,
        enabled: bool,
        slot_offset_dip: i32,
        own_windows: &[HWND],
    ) -> (bool, bool) {
        let located = locate_taskbar_raw();
        let fs_active = if let Some(bar) = located.as_ref() {
            is_fullscreen_active(own_windows, bar.monitor)
        } else {
            false
        };

        if !enabled {
            if let Some(proto) = self.protocol.as_ref() {
                let _ = proto.update_and_read(
                    false,
                    HWND::default(),
                    self.desired_width_dip.round().clamp(66.0, 156.0) as u32,
                );
            }
            let was_vis = self.visible;
            self.docked = false;
            self.hide();
            return (was_vis, fs_active);
        }

        let Some(bar) = located else {
            let was_vis = self.visible;
            self.docked = false;
            self.hide();
            return (was_vis, fs_active);
        };
        let shell_tray = bar.hwnd;
        let notify_rc = bar.notify;
        let window_rc = bar.window;
        let mon_rc = bar.monitor;

        // Recreate once for each new Explorer instance, including login
        // when the app can start before Shell_TrayWnd exists.
        if self.attempted_tray != Some(shell_tray) || !unsafe { IsWindow(self.hwnd).as_bool() } {
            let protocol = self.protocol.take();
            let Ok(mut replacement) = Self::create_with_protocol(self.host, protocol) else {
                self.docked = false;
                self.hide();
                return (true, fs_active);
            };
            replacement.desired_width_dip = self.desired_width_dip;
            *self = replacement;
        }
        self.docked = true;

        let tb_rc = self
            .frame_cache
            .visible_rect(shell_tray, window_rc, bar.work, mon_rc);

        let tb_hidden = !unsafe { IsWindowVisible(shell_tray).as_bool() }
            || tb_rc.top >= mon_rc.bottom - 4
            || tb_rc.bottom <= mon_rc.top + 4;
        if tb_hidden || fs_active {
            if let Some(proto) = self.protocol.as_ref() {
                let _ = proto.update_and_read(
                    false,
                    shell_tray,
                    self.desired_width_dip.round().clamp(66.0, 156.0) as u32,
                );
            }
            let was_vis = self.visible;
            self.hide();
            return (was_vis, fs_active);
        }

        let dpi = window_dpi(shell_tray);
        let scale = dpi as f32 / 96.0;
        let mut w_px = (self.desired_width_dip * scale).round() as i32;
        let tb_h = (tb_rc.bottom - tb_rc.top).max(16);
        // Collapsed tablet taskbars are about half the desktop height, so the
        // usual 8 DIP inset would leave too little room for the two-line label.
        let pad_v = if tb_h <= (36.0 * scale).round() as i32 {
            (2.0 * scale).round() as i32
        } else {
            (8.0 * scale).round() as i32
        };
        let h_px = (tb_h - pad_v).clamp(16, tb_h);
        let gap_px = (WIDGET_GAP_DIP * scale).round() as i32;
        let manual_offset_px = (slot_offset_dip as f32 * scale).round() as i32;
        let min_x = tb_rc.left + (4.0 * scale).round() as i32;

        let want_dip = self.desired_width_dip.round().clamp(66.0, 156.0) as u32;
        let decision = self
            .protocol
            .as_ref()
            .map(|proto| proto.update_and_read(true, shell_tray, want_dip))
            .unwrap_or(ProtocolDecision::Fallback);

        let x = match decision {
            ProtocolDecision::Hidden => {
                let was_vis = self.visible;
                self.hide();
                return (was_vis, fs_active);
            }
            ProtocolDecision::At(slot) => {
                let (slot_left, slot_right) =
                    taskbar_widgets_v1::layout::to_physical(notify_rc.left, dpi, &slot);
                w_px = (slot_right - slot_left).max(16);
                (slot_left - manual_offset_px).max(min_x)
            }
            ProtocolDecision::Fallback => {
                // Smart docking: avoid AirPulseTaskbarWidgetClass and other sibling taskbar widgets.
                let mut right_anchor = notify_rc.left;
                if let Some(sibling_left) =
                    find_leftmost_sibling_widget_left(shell_tray, own_windows, tb_rc, notify_rc)
                {
                    right_anchor = right_anchor.min(sibling_left);
                }
                (right_anchor - w_px - gap_px - manual_offset_px).max(min_x)
            }
        };
        let y = tb_rc.top + (tb_h - h_px) / 2;

        let target_rc = RECT {
            left: x,
            top: y,
            right: x + w_px,
            bottom: y + h_px,
        };

        let rect_changed = self.last_rect != Some(target_rc);
        let was_hidden = !self.visible;

        if rect_changed {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    if self.parent.is_some() {
                        HWND_TOP
                    } else {
                        insertion_point(self.hwnd, shell_tray)
                    },
                    if self.parent.is_some() {
                        x - window_rc.left
                    } else {
                        x
                    },
                    if self.parent.is_some() {
                        y - window_rc.top
                    } else {
                        y
                    },
                    w_px,
                    h_px,
                    SWP_NOACTIVATE,
                );
            }
            self.last_rect = Some(target_rc);
            self.last_render_key = None;
        } else if self.parent.is_none() {
            self.ensure_above(shell_tray);
        }

        if was_hidden {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.visible = true;
        }

        (was_hidden || rect_changed, fs_active)
    }

    // Explorer raises the taskbar again ~60 ms after Show Desktop. WM_TIMER
    // can miss an entire compositor frame. Sleep between short checks and
    // only wake the UI thread when the relative order actually changes.
    pub fn watch_shell_order(&self, host: HWND, message: u32) -> std::sync::mpsc::SyncSender<()> {
        use std::sync::mpsc::{TryRecvError, sync_channel};
        let (tx, rx) = sync_channel(1);
        if self.parent.is_some() {
            return tx;
        }
        let widget = self.hwnd.0 as usize;
        let host = host.0 as usize;
        std::thread::spawn(move || {
            let widget = HWND(widget as _);
            while rx.recv().is_ok() {
                let Some(tray) = locate_taskbar_raw().map(|bar| bar.hwnd) else {
                    continue;
                };
                let mut end = Instant::now() + Duration::from_millis(220);
                let mut displaced = false;
                while Instant::now() < end {
                    match rx.try_recv() {
                        Ok(()) => end = Instant::now() + Duration::from_millis(220),
                        Err(TryRecvError::Disconnected) => return,
                        Err(TryRecvError::Empty) => {}
                    }
                    if !unsafe { IsWindowVisible(widget).as_bool() } {
                        break;
                    }
                    let below = !is_above_window(widget, tray);
                    if below && !displaced {
                        unsafe {
                            let _ = PostMessageW(HWND(host as _), message, WPARAM(0), LPARAM(0));
                        }
                    }
                    displaced = below;
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });
        tx
    }

    // Show Desktop can raise Explorer a second time after the foreground
    // notification. Only repair the Z order, never show a hidden widget.
    pub fn recheck_taskbar_order(&self) {
        if self.visible
            && self.parent.is_none()
            && let Some(tray) = locate_taskbar_raw().map(|bar| bar.hwnd)
        {
            self.ensure_above(tray);
        }
    }

    fn ensure_above(&self, tray: HWND) {
        if !is_above_window(self.hwnd, tray) {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    insertion_point(self.hwnd, tray),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn update_target_width(&mut self, state: &AirPodsSnapshot, cfg: &AppConfig) -> bool {
        let new_w = match device_widget_mode(cfg.widget_mode, state) {
            WidgetMode::Detailed => WIDGET_DETAILED_WIDTH_DIP,
            WidgetMode::Compact => {
                let (l1, l2) = format_compact_lines_for_lang(state, cfg.language);
                let w1 = self.measure_text_width(&l1, &self.fmt_top);
                let w2 = self.measure_text_width(&l2, &self.fmt_bottom);
                (34.0 + w1.max(w2).ceil() + 10.0).clamp(88.0, 156.0)
            }
            WidgetMode::Minimal => {
                let txt = format_minimal_text(state);
                let w1 = self.measure_text_width(&txt, &self.fmt_top);
                (34.0 + w1.ceil() + 10.0).clamp(66.0, 96.0)
            }
        };

        if (new_w - self.desired_width_dip).abs() >= 3.0 {
            self.desired_width_dip = new_w;
            true
        } else {
            false
        }
    }

    fn measure_text_width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self
                .dwrite_factory
                .CreateTextLayout(&wide, fmt, 320.0, 32.0)
            else {
                return 60.0;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.widthIncludingTrailingWhitespace
            } else {
                60.0
            }
        }
    }

    pub fn render(
        &mut self,
        state: &AirPodsSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        flyout_open: bool,
    ) {
        if !self.visible {
            return;
        }
        let Some(rc) = self.last_rect else {
            return;
        };
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            return;
        }

        let dpi = window_dpi(self.hwnd);
        let scale = dpi as f32 / 96.0;
        let w_dip = w as f32 / scale;
        let h_dip = h as f32 / scale;
        let effective_mode = effective_widget_mode(device_widget_mode(cfg.widget_mode, state), w_dip, h_dip);
        let hovered = self.hovered.load(Ordering::Relaxed);
        let key = WidgetRenderKey::from(
            w,
            h,
            dpi,
            hovered,
            flyout_open,
            theme,
            effective_mode,
            cfg.language,
            state,
        );
        if self.dc_rt.is_some() && self.last_render_key.as_ref() == Some(&key) {
            return;
        }

        if self.dc_rt.is_none() {
            let Ok(rt) = create_dc_render_target(&self.d2d_factory) else {
                return;
            };
            self.dc_rt = Some(rt);
        }
        let Some(dc_rt) = self.dc_rt.as_ref() else {
            return;
        };

        let Some(surface) = (unsafe { LayeredSurface::create(w, h) }) else {
            return;
        };

        unsafe {
            dc_rt.SetDpi(dpi as f32, dpi as f32);
            let bind_rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            if dc_rt.BindDC(surface.mem_dc, &bind_rc).is_err() {
                self.dc_rt = None;
                self.last_render_key = None;
                return;
            }

            dc_rt.BeginDraw();
            dc_rt.Clear(Some(&rgba_u8(0, 0, 0, 0.0)));

            let dark_tb = theme.dark_taskbar;

            // Subtle Win11 pill background on hover / open flyout
            let bg_color = if flyout_open {
                if dark_tb {
                    rgba_u8(255, 255, 255, 0.14)
                } else {
                    rgba_u8(0, 0, 0, 0.10)
                }
            } else if hovered {
                if dark_tb {
                    rgba_u8(255, 255, 255, 0.085)
                } else {
                    rgba_u8(0, 0, 0, 0.06)
                }
            } else if dark_tb {
                rgba_u8(255, 255, 255, 0.03)
            } else {
                rgba_u8(255, 255, 255, 0.25)
            };

            let border_color = if flyout_open {
                with_alpha(theme.accent_light, 0.55)
            } else if hovered {
                if dark_tb {
                    rgba_u8(255, 255, 255, 0.12)
                } else {
                    rgba_u8(0, 0, 0, 0.10)
                }
            } else {
                rgba_u8(0, 0, 0, 0.0)
            };

            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w_dip - 0.5,
                    bottom: h_dip - 0.5,
                },
                radiusX: 6.0,
                radiusY: 6.0,
            };
            if let Ok(bg_br) = dc_rt.CreateSolidColorBrush(&bg_color, None) {
                dc_rt.FillRoundedRectangle(&pill, &bg_br);
            }
            if border_color.a > 0.01
                && let Ok(bd_br) = dc_rt.CreateSolidColorBrush(&border_color, None)
            {
                dc_rt.DrawRoundedRectangle(&pill, &bd_br, 1.0, None);
            }

            let fg_primary = if dark_tb {
                rgba_u8(245, 246, 250, 1.0)
            } else {
                rgba_u8(24, 24, 28, 1.0)
            };
            let fg_secondary = if dark_tb {
                rgba_u8(182, 188, 200, 0.92)
            } else {
                rgba_u8(78, 84, 96, 0.92)
            };
            let fg_dim = if dark_tb {
                rgba_u8(150, 156, 168, 0.45)
            } else {
                rgba_u8(90, 96, 108, 0.42)
            };
            let detail_bg = if dark_tb {
                rgba_u8(26, 28, 34, 0.95)
            } else {
                rgba_u8(240, 242, 248, 0.95)
            };

            let visual = key.visual;
            let dimmed = matches!(
                visual,
                WidgetVisualState::Off | WidgetVisualState::ClosedAway
            );

            // Vector AirPods / Max glyph (dims disconnected / closed side subtly!)
            let is_over_ear = state.model.capabilities().is_over_ear;
            let (left_col, right_col) = if is_over_ear {
                let col = if dimmed
                    || (state.left.level == BatteryLevel::Unknown
                        && state.right.level == BatteryLevel::Unknown)
                {
                    fg_dim
                } else if state.any_in_ear() {
                    fg_primary
                } else {
                    fg_secondary
                };
                (col, col)
            } else {
                let l = if dimmed || state.left.level == BatteryLevel::Unknown {
                    fg_dim
                } else if state.left.ear_state == EarState::InEar {
                    fg_primary
                } else {
                    fg_secondary
                };
                let r = if dimmed || state.right.level == BatteryLevel::Unknown {
                    fg_dim
                } else if state.right.ear_state == EarState::InEar {
                    fg_primary
                } else {
                    fg_secondary
                };
                (l, r)
            };

            if let (Ok(lb), Ok(rb), Ok(db), Ok(rt_base)) = (
                dc_rt.CreateSolidColorBrush(&left_col, None),
                dc_rt.CreateSolidColorBrush(&right_col, None),
                dc_rt.CreateSolidColorBrush(&detail_bg, None),
                dc_rt.cast::<ID2D1RenderTarget>(),
            ) {
                let icon_sz = (h_dip - 10.0).clamp(16.0, 22.0).min(h_dip);
                let icon_y = (h_dip - icon_sz) * 0.5;
                draw_device_glyph(&rt_base, 7.0, icon_y, icon_sz, is_over_ear, &lb, &rb, &db);
            }

            let text_x = 32.0;
            let text_right = (w_dip - 6.0).max(text_x + 12.0);

            match effective_mode {
                WidgetMode::Compact if h_dip < WIDGET_TWO_ROWS_MIN_DIP => {
                    // A 40 px tablet strip at 200% leaves only 18 DIP after padding.
                    // Keep the battery line and restore both rows when the bar expands.
                    let (top, bot) = format_compact_lines_for_lang(state, cfg.language);
                    draw_text(
                        dc_rt,
                        &self.fmt_top,
                        if dimmed { &bot } else { &top },
                        D2D_RECT_F {
                            left: text_x,
                            top: 0.0,
                            right: text_right,
                            bottom: h_dip,
                        },
                        if dimmed { fg_secondary } else { fg_primary },
                    );
                }
                WidgetMode::Compact => {
                    let (top, bot) = format_compact_lines_for_lang(state, cfg.language);
                    let top_col = if dimmed { fg_secondary } else { fg_primary };
                    let bot_col = match visual {
                        WidgetVisualState::Off => fg_dim,
                        WidgetVisualState::ClosedAway | WidgetVisualState::InCaseOpen => {
                            fg_secondary
                        }
                        WidgetVisualState::Active => {
                            if let Some(min_p) = state.min_pod_percent() {
                                if min_p < 20 {
                                    theme.red
                                } else if state.listening_mode == ListeningMode::NoiseCancellation
                                    || state.listening_mode == ListeningMode::Adaptive
                                {
                                    theme.accent_light
                                } else {
                                    fg_secondary
                                }
                            } else {
                                fg_secondary
                            }
                        }
                    };
                    let mid_y = h_dip * 0.50;
                    draw_text(
                        dc_rt,
                        &self.fmt_top,
                        &top,
                        D2D_RECT_F {
                            left: text_x,
                            top: 1.0,
                            right: text_right,
                            bottom: mid_y,
                        },
                        top_col,
                    );
                    draw_text(
                        dc_rt,
                        &self.fmt_bottom,
                        &bot,
                        D2D_RECT_F {
                            left: text_x,
                            top: mid_y,
                            right: text_right,
                            bottom: h_dip - 1.0,
                        },
                        bot_col,
                    );
                }
                WidgetMode::Minimal => {
                    let txt = format_minimal_text(state);
                    let col = match visual {
                        WidgetVisualState::Off | WidgetVisualState::ClosedAway => fg_dim,
                        WidgetVisualState::InCaseOpen => fg_secondary,
                        WidgetVisualState::Active => {
                            if let Some(min_p) = state.min_pod_percent() {
                                if min_p < 20 {
                                    theme.red
                                } else if min_p < 35 {
                                    theme.amber
                                } else {
                                    fg_primary
                                }
                            } else {
                                fg_secondary
                            }
                        }
                    };
                    draw_text(
                        dc_rt,
                        &self.fmt_top,
                        &txt,
                        D2D_RECT_F {
                            left: text_x,
                            top: 1.0,
                            right: text_right,
                            bottom: h_dip - 1.0,
                        },
                        col,
                    );
                }
                WidgetMode::Detailed => {
                    let items = [
                        ("L", state.left.level, state.left.charging),
                        ("R", state.right.level, state.right.charging),
                        ("C", state.case_level, state.case_charging),
                    ];
                    let col_w = (text_right - text_x) / 3.0;
                    let label_bottom = h_dip * 0.40;
                    for (i, (label, level, chg)) in items.iter().enumerate() {
                        let cx = text_x + i as f32 * col_w;
                        let show_charge = !dimmed && *chg;
                        let val_txt = match level.as_percent() {
                            Some(p) if !dimmed || i == 2 => format!("{p}"),
                            _ => "--".to_string(),
                        };
                        let bar_col = if dimmed {
                            fg_dim
                        } else {
                            theme.battery_color(*level, *chg)
                        };
                        let label_txt = if show_charge {
                            format!("{label}⚡")
                        } else {
                            (*label).to_string()
                        };
                        draw_text(
                            dc_rt,
                            &self.fmt_tiny,
                            &label_txt,
                            D2D_RECT_F {
                                left: cx,
                                top: 1.0,
                                right: cx + col_w,
                                bottom: label_bottom,
                            },
                            if dimmed { fg_dim } else { fg_secondary },
                        );
                        draw_text(
                            dc_rt,
                            &self.fmt_tiny,
                            &val_txt,
                            D2D_RECT_F {
                                left: cx,
                                top: label_bottom,
                                right: cx + col_w,
                                bottom: h_dip - 6.0,
                            },
                            if dimmed { fg_secondary } else { fg_primary },
                        );

                        // Mini battery track under each slot
                        let track_rc = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx + 4.0,
                                top: h_dip - 5.0,
                                right: cx + col_w - 4.0,
                                bottom: h_dip - 2.5,
                            },
                            radiusX: 1.2,
                            radiusY: 1.2,
                        };
                        if let Ok(tr_br) = dc_rt.CreateSolidColorBrush(&fg_dim, None) {
                            dc_rt.FillRoundedRectangle(&track_rc, &tr_br);
                        }
                        if let Some(p) = level.as_percent() {
                            let frac = (p as f32 / 100.0).clamp(0.08, 1.0);
                            let fill_w = (track_rc.rect.right - track_rc.rect.left) * frac;
                            let fill_rc = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: track_rc.rect.left,
                                    top: track_rc.rect.top,
                                    right: track_rc.rect.left + fill_w,
                                    bottom: track_rc.rect.bottom,
                                },
                                radiusX: 1.2,
                                radiusY: 1.2,
                            };
                            if let Ok(fl_br) = dc_rt.CreateSolidColorBrush(&bar_col, None) {
                                dc_rt.FillRoundedRectangle(&fill_rc, &fl_br);
                            }
                        }
                    }
                }
            }

            if dc_rt.EndDraw(None, None).is_err() {
                self.dc_rt = None;
                self.last_render_key = None;
                return;
            }
            self.last_render_key = Some(key);

            let dst_pt = POINT {
                x: rc.left,
                y: rc.top,
            };
            let size = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                surface.screen_dc,
                // SetWindowPos already positioned the child in taskbar coordinates.
                if self.parent.is_some() {
                    None
                } else {
                    Some(&dst_pt)
                },
                Some(&size),
                surface.mem_dc,
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for TaskbarWidget {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn draw_text(
    rt: &ID2D1DCRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let Ok(brush) = (unsafe { rt.CreateSolidColorBrush(&color, None) }) else {
        return;
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        rt.DrawText(
            &wide,
            fmt,
            &rect,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub(super) fn create_dc_render_target(
    factory: &ID2D1Factory,
) -> windows::core::Result<ID2D1DCRenderTarget> {
    let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let dc_rt = unsafe { factory.CreateDCRenderTarget(&rt_props)? };
    unsafe {
        dc_rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    }
    Ok(dc_rt)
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

fn both_in_case_charging(state: &AirPodsSnapshot) -> bool {
    state.left.ear_state == EarState::InCase
        && state.right.ear_state == EarState::InCase
        && state.left.charging
        && state.right.charging
}

fn widget_visual_state(state: &AirPodsSnapshot) -> WidgetVisualState {
    if !state.is_actively_linked() {
        WidgetVisualState::Off
    } else if state.is_case_closed_away() {
        WidgetVisualState::ClosedAway
    } else if both_in_case_charging(state) {
        WidgetVisualState::InCaseOpen
    } else {
        WidgetVisualState::Active
    }
}

fn active_pods_out_of_ear(state: &AirPodsSnapshot) -> bool {
    state.aap_connected
        && !state.any_in_ear()
        && (state.left.ear_state == EarState::OutOfEar
            || state.right.ear_state == EarState::OutOfEar)
}

fn format_compact_lines_for_lang(state: &AirPodsSnapshot, lang: Language) -> (String, String) {
    let s = tr(lang);
    let ru = lang == Language::Ru;
    let off_txt = if ru { "Откл." } else { "Off" };
    let brand = if state.model.capabilities().is_over_ear {
        state.model.display_name()
    } else {
        "AirPods"
    };
    match widget_visual_state(state) {
        WidgetVisualState::Off => {
            return (brand.to_string(), off_txt.to_string());
        }
        WidgetVisualState::ClosedAway => {
            let bot = match state.case_level.as_percent() {
                Some(case_p) => {
                    let cc = if state.case_charging { "⚡" } else { "" };
                    format!("{} · {case_p}%{cc}", s.case_closed)
                }
                None => off_txt.to_string(),
            };
            return (brand.to_string(), bot);
        }
        WidgetVisualState::InCaseOpen | WidgetVisualState::Active => {}
    }

    let l = state.left.level.as_percent();
    let r = state.right.level.as_percent();
    let out_of_ear_off = active_pods_out_of_ear(state)
        && matches!(
            state.listening_mode,
            ListeningMode::Off | ListeningMode::Unknown
        );
    if state.model.capabilities().is_over_ear {
        let pct = l.into_iter().chain(r).max();
        let charging = state.left.charging || state.right.charging;
        let top = match pct {
            Some(p) => {
                let bolt = if charging { "⚡" } else { "" };
                format!("{}{bolt}", super::headset_percent(p, state.headset_ble_estimate))
            }
            None if state.classic_connected => brand.to_string(),
            None => format!("{brand} — --"),
        };
        let bot = if out_of_ear_off {
            if ru {
                "Сняты".to_string()
            } else {
                "Off head".to_string()
            }
        } else if state.model.capabilities().has_anc
            && state.listening_mode != ListeningMode::Unknown
        {
            listening_mode_short_label(lang, state.listening_mode).to_string()
        } else if state.classic_connected {
            if state.aap_connected {
                "AAP".to_string()
            } else if ru {
                "Подкл.".to_string()
            } else {
                "Connected".to_string()
            }
        } else {
            "--".to_string()
        };
        return (top, bot);
    }
    let top = match (l, r) {
        (Some(lv), Some(rv)) => {
            let lc = if state.left.charging { "⚡" } else { "" };
            let rc = if state.right.charging { "⚡" } else { "" };
            format!("L{lc} {lv}% · R{rc} {rv}%")
        }
        (Some(lv), None) => {
            let lc = if state.left.charging { "⚡" } else { "" };
            format!("L{lc} {lv}%")
        }
        (None, Some(rv)) => {
            let rc = if state.right.charging { "⚡" } else { "" };
            format!("R{rc} {rv}%")
        }
        (None, None) => {
            if state.classic_connected {
                "AirPods".to_string()
            } else {
                "AirPods · --".to_string()
            }
        }
    };

    let bot = if both_in_case_charging(state) {
        if let Some(case_p) = state.case_level.as_percent() {
            let cc = if state.case_charging { "⚡" } else { "" };
            if ru {
                format!("В кейсе · {case_p}%{cc}")
            } else {
                format!("In Case · {case_p}%{cc}")
            }
        } else if ru {
            "В кейсе".to_string()
        } else {
            "In Case".to_string()
        }
    } else if out_of_ear_off {
        if let Some(case_p) = state.case_level.as_percent() {
            let cc = if state.case_charging { "⚡" } else { "" };
            format!(
                "{} · {} {case_p}%{cc}",
                if ru { "Вне уха" } else { "Out" },
                s.case_label
            )
        } else if ru {
            "Вне уха".to_string()
        } else {
            "Out of ear".to_string()
        }
    } else if let Some(case_p) = state.case_level.as_percent() {
        let cc = if state.case_charging { "⚡" } else { "" };
        if state.listening_mode != ListeningMode::Unknown {
            format!(
                "{} · {} {case_p}%{cc}",
                listening_mode_short_label(lang, state.listening_mode),
                s.case_label
            )
        } else {
            format!("{} {case_p}%{cc}", s.case_label)
        }
    } else if state.listening_mode != ListeningMode::Unknown {
        listening_mode_short_label(lang, state.listening_mode).to_string()
    } else if state.classic_connected {
        if state.aap_connected {
            "AAP".to_string()
        } else if let Some(rssi) = state.rssi_dbm {
            format!("BLE · {rssi} dBm")
        } else if ru {
            "Подкл.".to_string()
        } else {
            "Connected".to_string()
        }
    } else if let Some(rssi) = state.rssi_dbm {
        format!("BLE · {rssi} dBm")
    } else {
        "--".to_string()
    };

    (top, bot)
}

fn format_minimal_text(state: &AirPodsSnapshot) -> String {
    if !matches!(widget_visual_state(state), WidgetVisualState::Active) {
        return "--".to_string();
    }
    match state.min_pod_percent() {
        Some(p) => super::headset_percent(p, state.headset_ble_estimate),
        None => "ON".to_string(),
    }
}

extern "system" fn widget_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetProcState };
    if !ptr.is_null() {
        let st = unsafe { &mut *ptr };
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                if let Ok(cur) = unsafe { LoadCursorW(None, IDC_HAND) } {
                    unsafe { SetCursor(cur) };
                }
                return LRESULT(1);
            }
            WM_MOUSEMOVE => {
                if !st.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    st.tracking = true;
                }
                if !st.hovered.swap(true, Ordering::Relaxed) {
                    unsafe {
                        let _ = PostMessageW(
                            st.host_hwnd,
                            crate::ui::WM_TELEMETRY_UPDATED,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                st.tracking = false;
                if st.hovered.swap(false, Ordering::Relaxed) {
                    unsafe {
                        let _ = PostMessageW(
                            st.host_hwnd,
                            crate::ui::WM_TELEMETRY_UPDATED,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                unsafe {
                    let _ = PostMessageW(st.host_hwnd, WM_WIDGET_CLICK, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                unsafe {
                    let _ = PostMessageW(st.host_hwnd, WM_WIDGET_RCLICK, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                unsafe {
                    let _ = PostMessageW(st.host_hwnd, WM_WIDGET_MCLICK, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            WM_NCDESTROY => unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            },
            _ => {}
        }
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// Explorer creates TrayNotifyWnd before assigning its final bounds. During that
// interval docking against its left edge would flash the widget at x = 4.
fn tray_bounds_ready(bar: RECT, tray: RECT) -> bool {
    tray.left > bar.left
        && tray.left < bar.right
        && tray.right > tray.left
        && tray.bottom > tray.top
        && tray.top < bar.bottom
        && tray.bottom > bar.top
}

#[derive(Clone, Copy)]
struct TaskbarLocation {
    hwnd: HWND,
    notify: RECT,
    window: RECT,
    work: RECT,
    monitor: RECT,
}

fn locate_tray_window(shell_tray: HWND) -> Option<TaskbarLocation> {
    unsafe {
        if shell_tray.0.is_null() {
            return None;
        }
        let notify = FindWindowExW(shell_tray, None, w!("TrayNotifyWnd"), PCWSTR::null()).ok()?;

        let mut window_rc = RECT::default();
        let mut notify_rc = RECT::default();
        GetWindowRect(shell_tray, &mut window_rc).ok()?;
        GetWindowRect(notify, &mut notify_rc).ok()?;
        if !tray_bounds_ready(window_rc, notify_rc) {
            return None;
        }

        let mon = MonitorFromWindow(shell_tray, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }

        Some(TaskbarLocation {
            hwnd: shell_tray,
            notify: notify_rc,
            window: window_rc,
            work: mi.rcWork,
            monitor: mi.rcMonitor,
        })
    }
}

fn tray_is_usable(bar: &TaskbarLocation) -> bool {
    let visible = unsafe { IsWindowVisible(bar.hwnd).as_bool() };
    visible && bar.window.bottom > bar.window.top && bar.window.right > bar.window.left
}

fn locate_taskbar_raw() -> Option<TaskbarLocation> {
    unsafe {
        let mut trays = Vec::new();
        if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            && let Some(bar) = locate_tray_window(primary)
        {
            trays.push(bar);
        }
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
            if let Some(bar) = locate_tray_window(next) {
                trays.push(bar);
            }
        }
        trays
            .iter()
            .copied()
            .find(tray_is_usable)
            .or_else(|| trays.first().copied())
    }
}

pub(super) fn taskbar_notify_rect() -> Option<RECT> {
    locate_taskbar_raw().map(|bar| bar.notify)
}

pub(super) fn taskbar_anchor_hwnd() -> Option<HWND> {
    locate_taskbar_raw().map(|bar| bar.hwnd)
}

/// Only query UIA `TaskbarFrame` on touch devices or when `rcWork` partially
/// overlaps `Shell_TrayWnd` (Windows 11 tablet-optimized collapsed taskbar).
/// On normal non-touch desktops this avoids cross-process UIA calls into Explorer.
fn should_query_tablet_taskbar_frame(
    window_rc: RECT,
    work_rc: RECT,
    mon_rc: RECT,
    max_touches: i32,
) -> bool {
    if max_touches > 0 {
        return true;
    }
    let bottom_overlap = work_rc.bottom > window_rc.top + 2 && work_rc.bottom < mon_rc.bottom - 2;
    let top_overlap = work_rc.top < window_rc.bottom - 2 && work_rc.top > mon_rc.top + 2;
    bottom_overlap || top_overlap
}

fn visible_taskbar_rect(window: RECT, work: RECT, mon: RECT, frame: Option<RECT>) -> RECT {
    if let Some(visible) = frame.and_then(|f| clip_visible_taskbar_rect(window, f, mon)) {
        return visible;
    }
    // Explorer can temporarily lose its UIA element during a tablet transition.
    // Only use a reserved work-area strip on the edge occupied by the taskbar.
    let strip = if window.bottom >= mon.bottom && work.bottom > window.top + 2 {
        RECT {
            top: work.bottom,
            ..mon
        }
    } else if window.top <= mon.top && work.top < window.bottom - 2 {
        RECT {
            bottom: work.top,
            ..mon
        }
    } else {
        return window;
    };
    clip_visible_taskbar_rect(window, strip, mon).unwrap_or(window)
}

fn clip_visible_taskbar_rect(window_rc: RECT, frame: RECT, mon_rc: RECT) -> Option<RECT> {
    let clipped = RECT {
        left: frame.left.max(window_rc.left).max(mon_rc.left),
        top: frame.top.max(window_rc.top).max(mon_rc.top),
        right: frame.right.min(window_rc.right).min(mon_rc.right),
        bottom: frame.bottom.min(window_rc.bottom).min(mon_rc.bottom),
    };
    let width = clipped.right - clipped.left;
    let height = clipped.bottom - clipped.top;
    if width >= 80 && height >= 16 {
        Some(clipped)
    } else {
        None
    }
}

struct SiblingScanCtx<'a> {
    own_windows: &'a [HWND],
    own_pid: u32,
    tb_rc: RECT,
    notify_left: i32,
    tb_mid_x: i32,
    max_width: i32,
    leftmost_left: Option<i32>,
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// Finds the left edge of `AirPulseTaskbarWidgetClass` or any other visible taskbar child or
/// layered overlay widget sitting between the center of the taskbar and `TrayNotifyWnd` (`^`).
fn find_leftmost_sibling_widget_left(
    shell_tray: HWND,
    own_windows: &[HWND],
    tb_rc: RECT,
    notify_rc: RECT,
) -> Option<i32> {
    let mut ctx = SiblingScanCtx {
        own_windows,
        own_pid: std::process::id(),
        tb_rc,
        notify_left: notify_rc.left,
        tb_mid_x: tb_rc.left + (tb_rc.right - tb_rc.left) / 2,
        max_width: ((tb_rc.right - tb_rc.left) / 3).max(260),
        leftmost_left: None,
    };

    // Fast path: explicit check for AirPulse widget first
    unsafe {
        let ap_hwnd = FindWindowW(w!("AirPulseTaskbarWidgetClass"), PCWSTR::null())
            .ok()
            .filter(|hwnd| !hwnd.0.is_null())
            .or_else(|| {
                FindWindowExW(
                    shell_tray,
                    None,
                    w!("AirPulseTaskbarWidgetClass"),
                    PCWSTR::null(),
                )
                .ok()
                .filter(|hwnd| !hwnd.0.is_null())
            });
        if let Some(ap_hwnd) = ap_hwnd
            && IsWindowVisible(ap_hwnd).as_bool()
            && !is_window_cloaked(ap_hwnd)
        {
            let mut rc = RECT::default();
            if GetWindowRect(ap_hwnd, &mut rc).is_ok() && is_sibling_taskbar_rect(&rc, &ctx) {
                ctx.leftmost_left = Some(rc.left);
            }
        }

        // Scan non-Explorer direct child widgets docked inside Shell_TrayWnd (e.g. Barograph, BatteryHub).
        let explorer_pid = window_pid(shell_tray);
        let mut child = GetWindow(shell_tray, GW_CHILD).ok();
        while let Some(hwnd) = child {
            if !hwnd.0.is_null()
                && !ctx.own_windows.contains(&hwnd)
                && IsWindowVisible(hwnd).as_bool()
                && !is_window_cloaked(hwnd)
            {
                let pid = window_pid(hwnd);
                if pid != explorer_pid && pid != ctx.own_pid {
                    let mut rc = RECT::default();
                    if GetWindowRect(hwnd, &mut rc).is_ok() && is_sibling_taskbar_rect(&rc, &ctx) {
                        ctx.leftmost_left = Some(match ctx.leftmost_left {
                            Some(prev) => prev.min(rc.left),
                            None => rc.left,
                        });
                    }
                }
            }
            child = GetWindow(hwnd, GW_HWNDNEXT).ok().filter(|w| !w.0.is_null());
        }

        let _ = EnumWindows(
            Some(enum_sibling_widgets_proc),
            LPARAM(&mut ctx as *mut SiblingScanCtx<'_> as isize),
        );
    }

    ctx.leftmost_left
}

fn is_sibling_taskbar_rect(rc: &RECT, ctx: &SiblingScanCtx<'_>) -> bool {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let tb_h = (ctx.tb_rc.bottom - ctx.tb_rc.top).max(24);

    // Must be a taskbar-sized widget strictly inside the right half of the taskbar,
    // immediately left of TrayNotifyWnd (`^`).
    (28..=ctx.max_width).contains(&w)
        && (18..=tb_h + 6).contains(&h)
        && rc.top >= ctx.tb_rc.top - 4
        && rc.bottom <= ctx.tb_rc.bottom + 4
        && rc.left >= ctx.tb_mid_x
        && rc.right <= ctx.notify_left + 8
}

extern "system" fn enum_sibling_widgets_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut SiblingScanCtx<'_>) };
    if ctx.own_windows.contains(&hwnd) {
        return BOOL(1);
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || is_window_cloaked(hwnd)
            || window_pid(hwnd) == ctx.own_pid
        {
            return BOOL(1);
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let is_overlay_widget = (ex & WS_EX_TOOLWINDOW.0) != 0
            && (ex & WS_EX_TOPMOST.0) != 0
            && (ex & WS_EX_LAYERED.0) != 0;
        if !is_overlay_widget {
            return BOOL(1);
        }

        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() && is_sibling_taskbar_rect(&rc, ctx) {
            ctx.leftmost_left = Some(match ctx.leftmost_left {
                Some(prev) => prev.min(rc.left),
                None => rc.left,
            });
        }
    }
    BOOL(1)
}

// Stay directly above the taskbar without covering its overflow panel.
fn insertion_point(widget: HWND, tray: HWND) -> HWND {
    unsafe {
        GetWindow(tray, GW_HWNDPREV)
            .ok()
            .filter(|&w| {
                w != widget && GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
            })
            .unwrap_or(HWND_TOPMOST)
    }
}

fn is_above_window(target: HWND, below: HWND) -> bool {
    unsafe {
        let mut cur = below;
        for _ in 0..64 {
            let Ok(prev) = GetWindow(cur, GW_HWNDPREV) else {
                break;
            };
            if prev == target {
                return true;
            }
            cur = prev;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use airpods_protocol::PodBattery;

    #[test]
    fn explorer_restart_waits_for_notification_area_layout() {
        let bar = RECT { left: 0, top: 1392, right: 2560, bottom: 1440 };
        let tray = RECT { left: 2270, ..bar };
        assert!(!tray_bounds_ready(bar, RECT::default()));
        assert!(!tray_bounds_ready(bar, bar));
        assert!(!tray_bounds_ready(bar, RECT { left: 2560, ..bar }));
        assert!(!tray_bounds_ready(bar, RECT { top: 0, bottom: 48, ..tray }));
        assert!(tray_bounds_ready(bar, tray));
        let secondary = RECT { left: -2560, right: 0, ..bar };
        assert!(tray_bounds_ready(secondary, RECT { left: -300, ..secondary }));
    }

    #[test]
    fn collapsed_tablet_taskbar_uses_visible_frame_inside_stale_window() {
        let window = RECT {
            left: 0,
            top: 1344,
            right: 2560,
            bottom: 1440,
        };
        let frame = RECT {
            left: 0,
            top: 1400,
            right: 2560,
            bottom: 1440,
        };
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        let visible = clip_visible_taskbar_rect(window, frame, monitor).expect("visible frame");
        assert_eq!(visible.top, 1400);
        assert_eq!(visible.bottom, 1440);
        assert_eq!(visible.bottom - visible.top, 40);
        assert!(clip_visible_taskbar_rect(window, RECT::default(), monitor).is_none());
        let work = RECT {
            bottom: 1400,
            ..monitor
        };
        assert_eq!(visible_taskbar_rect(window, work, monitor, None), frame);
        assert_eq!(
            visible_taskbar_rect(window, work, monitor, Some(RECT::default())),
            frame
        );
        // A live UIA frame wins even when the work area is still collapsed.
        assert_eq!(
            visible_taskbar_rect(window, work, monitor, Some(window)),
            window
        );
        // Auto-hide reserves no strip at all.
        assert_eq!(visible_taskbar_rect(window, monitor, monitor, None), window);
    }

    #[test]
    fn collapsed_tablet_widget_fits_one_line_and_restores_layout_on_expansion() {
        let collapsed = 40.0 / 2.0 - 2.0;
        let expanded = 96.0 / 2.0 - 8.0;
        for configured in [WidgetMode::Detailed, WidgetMode::Compact] {
            assert_eq!(
                effective_widget_mode(configured, 136.0, collapsed),
                WidgetMode::Compact
            );
            assert_eq!(effective_widget_mode(configured, 136.0, expanded), configured);
            assert_eq!(
                effective_widget_mode(configured, 70.0, collapsed),
                WidgetMode::Minimal
            );
        }
    }

    fn linked_in_case_snap() -> AirPodsSnapshot {
        AirPodsSnapshot {
            classic_connected: true,
            aap_connected: true,
            left: PodBattery {
                level: BatteryLevel::Percent(100),
                charging: true,
                level_cached: false,
                ear_state: EarState::InCase,
            },
            right: PodBattery {
                level: BatteryLevel::Percent(95),
                charging: true,
                level_cached: false,
                ear_state: EarState::InCase,
            },
            case_level: BatteryLevel::Percent(40),
            ..Default::default()
        }
    }

    #[test]
    fn closed_away_shows_closed_case_immediately_ru_en() {
        let mut s = AirPodsSnapshot {
            lid_open: false,
            ble_lid_closed_confirmed: true,
            ..linked_in_case_snap()
        };

        assert_eq!(widget_visual_state(&s), WidgetVisualState::ClosedAway);
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("AirPods".to_string(), "Закрыт · 40%".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            ("AirPods".to_string(), "Closed · 40%".to_string())
        );
        assert_eq!(format_minimal_text(&s), "--");

        s.case_level = BatteryLevel::Unknown;
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("AirPods".to_string(), "Откл.".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            ("AirPods".to_string(), "Off".to_string())
        );
    }

    #[test]
    fn unconfirmed_lid_close_stays_in_case_open() {
        // AAP Case=255->11% seating bounce sets lid_open=false without ble_lid_closed_confirmed
        let s = AirPodsSnapshot {
            lid_open: false,
            ble_lid_closed_confirmed: false,
            ..linked_in_case_snap()
        };

        assert_eq!(widget_visual_state(&s), WidgetVisualState::InCaseOpen);
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            (
                "L⚡ 100% · R⚡ 95%".to_string(),
                "В кейсе · 40%".to_string()
            )
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            (
                "L⚡ 100% · R⚡ 95%".to_string(),
                "In Case · 40%".to_string()
            )
        );
        assert_eq!(format_minimal_text(&s), "--");
    }

    #[test]
    fn single_charging_pod_places_bolt_after_side_letter() {
        let mut s = linked_in_case_snap();
        s.right.ear_state = EarState::InEar;
        s.right.charging = false;
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru).0,
            "L⚡ 100% · R 95%"
        );
        s.left.charging = false;
        s.right.charging = true;
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru).0,
            "L 100% · R⚡ 95%"
        );
    }

    #[test]
    fn authoritative_acl_drop_shows_off_despite_stale_audio() {
        let s = AirPodsSnapshot {
            acl_connected_authoritative: true,
            classic_connected: false,
            aap_connected: false,
            audio_endpoint_active: true,
            ble_lid_closed_confirmed: true,
            ..linked_in_case_snap()
        };

        assert_eq!(widget_visual_state(&s), WidgetVisualState::Off);
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("AirPods".to_string(), "Откл.".to_string())
        );
        assert_eq!(format_minimal_text(&s), "--");
    }

    #[test]
    fn active_mode_uses_localized_short_listening_label() {
        let mut s = AirPodsSnapshot {
            classic_connected: true,
            aap_connected: true,
            left: PodBattery {
                level: BatteryLevel::Percent(82),
                charging: false,
                level_cached: false,
                ear_state: EarState::InEar,
            },
            right: PodBattery {
                level: BatteryLevel::Percent(79),
                charging: false,
                level_cached: false,
                ear_state: EarState::InEar,
            },
            case_level: BatteryLevel::Percent(55),
            listening_mode: ListeningMode::NoiseCancellation,
            ..Default::default()
        };

        assert_eq!(widget_visual_state(&s), WidgetVisualState::Active);
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("L 82% · R 79%".to_string(), "Шум · Кейс 55%".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            ("L 82% · R 79%".to_string(), "ANC · Case 55%".to_string())
        );
        assert_eq!(format_minimal_text(&s), "79%");

        s.listening_mode = ListeningMode::Unknown;
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru).1,
            "Кейс 55%"
        );
    }

    #[test]
    fn desktop_taskbar_skips_tablet_uia_query_while_touch_or_overlap_enables_it() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        let desktop_bar = RECT {
            left: 0,
            top: 1392,
            right: 2560,
            bottom: 1440,
        };
        let desktop_work = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1392,
        };
        assert!(!should_query_tablet_taskbar_frame(
            desktop_bar,
            desktop_work,
            mon,
            0
        ));
        assert!(!should_query_tablet_taskbar_frame(desktop_bar, mon, mon, 0));
        assert!(should_query_tablet_taskbar_frame(
            desktop_bar,
            desktop_work,
            mon,
            10
        ));
        let tablet_bar = RECT {
            left: 0,
            top: 1344,
            right: 2560,
            bottom: 1440,
        };
        let tablet_work = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1400,
        };
        assert!(should_query_tablet_taskbar_frame(
            tablet_bar,
            tablet_work,
            mon,
            0
        ));
    }

    #[test]
    fn out_of_ear_single_bud_shows_out_of_ear_instead_of_off() {
        let mut s = AirPodsSnapshot {
            classic_connected: true,
            aap_connected: true,
            left: PodBattery {
                level: BatteryLevel::Unknown,
                charging: false,
                level_cached: false,
                ear_state: EarState::InCase,
            },
            right: PodBattery {
                level: BatteryLevel::Percent(63),
                charging: false,
                level_cached: false,
                ear_state: EarState::OutOfEar,
            },
            case_level: BatteryLevel::Unknown,
            listening_mode: ListeningMode::Off,
            ..Default::default()
        };

        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("R 63%".to_string(), "Вне уха".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            ("R 63%".to_string(), "Out of ear".to_string())
        );

        s.case_level = BatteryLevel::Percent(50);
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru).1,
            "Вне уха · Кейс 50%"
        );
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En).1,
            "Out · Case 50%"
        );

        s.case_level = BatteryLevel::Unknown;
        s.right.ear_state = EarState::InEar;
        assert_eq!(format_compact_lines_for_lang(&s, Language::Ru).1, "Выкл");
        assert_eq!(format_compact_lines_for_lang(&s, Language::En).1, "OFF");
    }

    #[test]
    fn airpods_max_widget_shows_one_headset_charge() {
        let s = AirPodsSnapshot {
            model: airpods_protocol::AirPodsModel::AirPodsMaxLightning,
            classic_connected: true,
            aap_connected: false,
            left: PodBattery {
                level: BatteryLevel::Percent(100),
                charging: true,
                level_cached: false,
                ear_state: EarState::OutOfEar,
            },
            right: PodBattery {
                level: BatteryLevel::Percent(100),
                charging: true,
                level_cached: false,
                ear_state: EarState::OutOfEar,
            },
            listening_mode: ListeningMode::Unknown,
            ..Default::default()
        };
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::Ru),
            ("100%⚡".to_string(), "Подкл.".to_string())
        );
        assert_eq!(format_minimal_text(&s), "100%");

        let mut s_off = s;
        s_off.aap_connected = true;
        s_off.left.charging = false;
        s_off.right.charging = false;
        s_off.listening_mode = ListeningMode::Off;
        assert_eq!(
            format_compact_lines_for_lang(&s_off, Language::Ru),
            ("100%".to_string(), "Сняты".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&s_off, Language::En),
            ("100%".to_string(), "Off head".to_string())
        );
    }

    #[test]
    fn max_shows_one_estimate_in_every_mode_and_preserves_aap_precision() {
        let mut s = AirPodsSnapshot {
            model: airpods_protocol::AirPodsModel::AirPodsMaxLightning,
            classic_connected: true,
            headset_ble_estimate: true,
            ..Default::default()
        };
        s.left.level = airpods_protocol::BatteryLevel::Percent(90);
        s.right.level = s.left.level;
        assert_eq!(device_widget_mode(WidgetMode::Detailed, &s), WidgetMode::Compact);
        assert_eq!(format_compact_lines_for_lang(&s, Language::Ru).0, "≈90%");
        assert_eq!(format_minimal_text(&s), "≈90%");
        s.headset_ble_estimate = false;
        assert_eq!(format_minimal_text(&s), "90%");
        assert_eq!(super::super::headset_percent(100, true), "100%");
    }

    #[test]
    fn effective_widget_mode_shrinks_gracefully_with_available_width() {
        assert_eq!(
            effective_widget_mode(WidgetMode::Detailed, 136.0, 40.0),
            WidgetMode::Detailed
        );
        assert_eq!(
            effective_widget_mode(WidgetMode::Detailed, 100.0, 40.0),
            WidgetMode::Compact
        );
        assert_eq!(
            effective_widget_mode(WidgetMode::Detailed, 70.0, 40.0),
            WidgetMode::Minimal
        );
        assert_eq!(
            effective_widget_mode(WidgetMode::Compact, 96.0, 40.0),
            WidgetMode::Compact
        );
        assert_eq!(
            effective_widget_mode(WidgetMode::Compact, 70.0, 40.0),
            WidgetMode::Minimal
        );
        assert_eq!(
            effective_widget_mode(WidgetMode::Minimal, 136.0, 40.0),
            WidgetMode::Minimal
        );
    }

    #[test]
    fn protocol_decision_falls_back_when_solo_and_uses_slot_with_peers() {
        use super::taskbar_widgets_v1::layout::{Entry, Input, Record, compute};

        let make_entry = |id: &str, want: u32, min: u32, hidden: Option<u32>| Entry {
            id: id.into(),
            alive: true,
            hidden,
            monitors: vec![Record {
                monitor: "m".into(),
                want: Some(want),
                min: Some(min),
            }],
        };

        let solo = Input {
            order: vec![],
            widgets: vec![make_entry(PROTOCOL_WIDGET_ID, 120, 66, None)],
            spaces: vec![],
            reserved: vec![],
        };
        assert_eq!(
            decide_protocol_placement(&compute(&solo, "m"), false),
            ProtocolDecision::Fallback
        );
        assert_eq!(
            decide_protocol_placement(&compute(&solo, "m"), true),
            ProtocolDecision::Hidden
        );

        let shared = Input {
            order: vec!["tsprnay.barograph".into(), PROTOCOL_WIDGET_ID.into()],
            widgets: vec![
                make_entry("tsprnay.barograph", 160, 48, None),
                make_entry(PROTOCOL_WIDGET_ID, 120, 66, None),
            ],
            spaces: vec![("m".into(), 400)],
            reserved: vec![],
        };
        assert_eq!(
            decide_protocol_placement(&compute(&shared, "m"), false),
            ProtocolDecision::At(Slot {
                id: PROTOCOL_WIDGET_ID.into(),
                offset: 168,
                width: 120,
            })
        );

        let squeezed = Input {
            spaces: vec![("m".into(), 100)],
            ..shared
        };
        assert_eq!(
            decide_protocol_placement(&compute(&squeezed, "m"), false),
            ProtocolDecision::Hidden
        );
    }

    #[test]
    fn sibling_rect_accepts_wider_barograph_up_to_one_third_taskbar() {
        let tb_rc = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let ctx = SiblingScanCtx {
            own_windows: &[],
            own_pid: 99999,
            tb_rc,
            notify_left: 1700,
            tb_mid_x: 960,
            max_width: ((tb_rc.right - tb_rc.left) / 3).max(260),
            leftmost_left: None,
        };
        let wide_ok = RECT {
            left: 1350,
            top: 1036,
            right: 1690,
            bottom: 1076,
        };
        let too_wide = RECT {
            left: 990,
            top: 1036,
            right: 1690,
            bottom: 1076,
        };
        assert!(is_sibling_taskbar_rect(&wide_ok, &ctx));
        assert!(!is_sibling_taskbar_rect(&too_wide, &ctx));
    }
    #[test]
    fn beats_solo4_compact_widget_uses_device_brand_and_skips_listening_mode() {
        let mut s = AirPodsSnapshot {
            model: airpods_protocol::AirPodsModel::BeatsSolo4,
            classic_connected: true,
            aap_connected: true,
            listening_mode: ListeningMode::Unknown,
            ..Default::default()
        };
        s.left.level = airpods_protocol::BatteryLevel::Percent(66);
        s.right.level = s.left.level;
        assert_eq!(
            format_compact_lines_for_lang(&s, Language::En),
            ("66%".to_string(), "AAP".to_string())
        );
        let off = AirPodsSnapshot {
            model: airpods_protocol::AirPodsModel::BeatsSolo4,
            ..Default::default()
        };
        assert_eq!(
            format_compact_lines_for_lang(&off, Language::En),
            ("Beats Solo 4".to_string(), "Off".to_string())
        );
        assert_eq!(
            format_compact_lines_for_lang(&off, Language::Ru),
            ("Beats Solo 4".to_string(), "Откл.".to_string())
        );
    }

}
