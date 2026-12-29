use crate::audio_recovery::{Action, AudioRecovery};
use crate::config::{
    AppConfig, AutoPauseMode, Language, WidgetMode, is_autostart_enabled, set_autostart_enabled,
};
use crate::low_battery::LowBatteryNotifier;
use crate::studio_runner::StudioController;
use crate::ui::device_picker::{self, Selected};
use crate::ui::popup::{CaseOpenPopup, PopupReason};
use crate::ui::rename_dialog::show_rename_dialog;
use crate::ui::renderer::{
    DONATION_WALLETS, FLYOUT_HEIGHT_DIP, FLYOUT_WIDTH_DIP, FlyoutRenderer, FlyoutTab, UiAction,
    UiState,
};
use crate::ui::taskbar_widget::TaskbarWidget;
use crate::ui::tray::TrayController;
use crate::ui::{
    HOTKEY_CYCLE_NOISE, HOTKEY_TOGGLE_CONNECT, HOTKEY_TOGGLE_FLYOUT, IDM_ABOUT, IDM_AUTOSTART,
    IDM_CONNECT_TOGGLE, IDM_EXIT, IDM_OPEN, IDM_SET_DEFAULT_AUDIO, IDM_SHOW_TRAY, IDM_STUDIO,
    IDM_SWITCH_AIRPODS,
    IDM_STYLE_COMPACT, IDM_STYLE_DETAILED, IDM_STYLE_MINIMAL, IDM_TASKBAR_WIDGET, WM_AIRPODS_EVENT,
    WM_CONNECT_DONE, WM_STUDIO_UPDATED, WM_TELEMETRY_UPDATED, WM_TRAY_ICON, WM_WIDGET_CLICK,
    WM_WIDGET_MCLICK, WM_WIDGET_RCLICK, Win11Theme, compute_flyout_rect, monitor_dpi_for_anchor,
    window_dpi,
};
use airpods_audio::coreaudio::{enforce_anti_hfp_for, enforce_hd_mic_route};
use airpods_audio::keepalive::{RenderFailure, probe_render};
use airpods_audio::{
    AudioStatusSnapshot, ChimeSide, ConversationDucker, FindBudChime, KeepAliveStream,
    SmtcAutoPause, WearMuteGuard, connect_or_disconnect_airpods_audio, query_audio_status,
    restore_default_capture, set_airpods_default_render,
};
use airpods_protocol::{
    AirPodsEvent, AirPodsSnapshot, ClickSpeed, EarState, FusionConfig, HoldDuration, ListeningMode,
    MicMode,
};
use airpods_protocol::ipc::SwitchOutcome;
use airpods_transport::ble_watcher::BleWatcherTransport;
use airpods_transport::pnp::{PairedAirPodsInfo, SERVICE_CONTAINER, paired_airpods};
use airpods_transport::mock::MockTransport;
use airpods_transport::{AapCommand, DeviceTransport};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_TRANSIENTWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, RegisterHotKey, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    UnregisterHotKey, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    IsWindowVisible, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SW_HIDE, SW_SHOW, SWP_FRAMECHANGED, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    WA_INACTIVE, WM_ACTIVATE, WM_COMMAND, WM_DESTROY, WM_DPICHANGED,
    WM_DWMCOLORIZATIONCOLORCHANGED, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_THICKFRAME,
};
use windows::core::w;

// Out-of-context events run on the installing thread. Post rather than
// borrowing the host reentrantly while Explorer changes band ordering.
thread_local! {
    static TRAY_HOST: std::cell::Cell<HWND> = const { std::cell::Cell::new(HWND(std::ptr::null_mut())) };
}

unsafe extern "system" fn foreground_changed(
    _: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _: u32, foreground: HWND, _: i32, _: i32, _: u32, _: u32,
) {
    let host = TRAY_HOST.get();
    if !host.0.is_null() {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
            let mut class = [0u16; 64];
            let n = GetClassNameW(foreground, &mut class) as usize;
            let shell = matches!(
                String::from_utf16_lossy(&class[..n]).as_str(),
                "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
            );
            let _ = PostMessageW(host, WM_FOREGROUND_SYNC, WPARAM(shell as usize), LPARAM(0));
        }
    }
}

const TIMER_TASKBAR_SYNC: usize = 1;
const TIMER_AUDIO_SYNC: usize = 2;
const TIMER_POPUP_ANIM: usize = 3;
const TIMER_UPDATE_RING: usize = 4;
const WM_RECHECK_ORDER: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 9;
const WM_FOREGROUND_SYNC: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 8;
const RESUME_GRACE_WINDOW: Duration = Duration::from_secs(5 * 60);

enum AudioResult {
    Devices(Vec<PairedAirPodsInfo>),
    Selection(Result<Selected, SwitchOutcome>),
    Request {
        auto: bool,
        result: Result<(), String>,
    },
    Probe(u64, Result<(), RenderFailure>),
}

struct AppHost {
    hwnd: HWND,
    wm_taskbar_created: u32,
    config: AppConfig,
    theme: Win11Theme,
    tray: TrayController,
    widget: TaskbarWidget,
    popup: CaseOpenPopup,
    renderer: FlyoutRenderer,
    ui: UiState,
    transport: Box<dyn DeviceTransport>,
    demo_mode: bool,
    connect_result: Arc<Mutex<Option<AudioResult>>>,
    event_queue: Arc<Mutex<VecDeque<AirPodsEvent>>>,
    audio_status: AudioStatusSnapshot,
    hfp_blocked_count: u32,
    smtc: SmtcAutoPause,
    wear_mute: WearMuteGuard,
    ducker: ConversationDucker,
    keepalive: KeepAliveStream,
    chime: FindBudChime,
    low_battery: LowBatteryNotifier,
    studio: StudioController,
    saved_hd_mic_capture: Option<String>,
    hd_mic_route_active: bool,
    flyout_dpi: u32,
    modal_open: bool,
    last_hide: Instant,
    recovery: AudioRecovery,
    fast_audio_poll: bool,
    pending_resume: bool,
    paused_container: Option<[u8; 16]>,
    preferred_listening_mode: Option<ListeningMode>,
    pending_unified_mode: Option<(Instant, ListeningMode)>,
    last_both_in_case_at: Option<Instant>,
    was_lid_closed: bool,
    case_popup_shown: bool,
    popup_anim_active: bool,
    desktop_watch: std::sync::mpsc::SyncSender<()>,
    tracking_mouse: bool,
    fullscreen_active: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ModeReply {
    Waiting,
    Confirmed,
    Disconnected,
    Timeout,
}

fn needs_mode_command(current: ListeningMode, pending: Option<ListeningMode>, requested: ListeningMode) -> bool {
    // Re-selecting a mode does not elicit a fresh 0x0D. A different pending
    // request still needs to be superseded, even if current already matches.
    pending.unwrap_or(current) != requested
}

fn mode_reply(snap: &AirPodsSnapshot, requested: ListeningMode, sent: Instant, elapsed: Duration) -> ModeReply {
    if !snap.aap_connected || snap.safe_mode {
        return ModeReply::Disconnected;
    }
    if snap.listening_mode == requested && snap.listening_mode_at.is_some_and(|at| at >= sent) {
        return ModeReply::Confirmed;
    }
    // A cold connection can deliver the first H2 settings burst ~30 s after AAP opens.
    let limit = if snap.listening_mode == ListeningMode::Unknown { 35 } else { 4 };
    if elapsed >= Duration::from_secs(limit) { ModeReply::Timeout } else { ModeReply::Waiting }
}

impl AppHost {
    fn snapshot(&self) -> AirPodsSnapshot {
        let mut snap = self
            .transport
            .shared_state()
            .read()
            .map(|s| s.clone())
            .unwrap_or_default();
        if !self.demo_mode {
            snap.audio_endpoint_active = self.audio_status.airpods_render_id.is_some();
        }
        snap.hfp_guard_blocked_count = self.hfp_blocked_count;
        if let Some((pending, _)) = self.ui.pending_listening_mode
            && snap.aap_connected
        {
            snap.listening_mode = pending;
        }
        snap
    }

    fn own_windows(&self) -> [HWND; 3] {
        [self.hwnd, self.widget.hwnd(), self.popup.hwnd()]
    }

    fn apply_dwm(&self) {
        unsafe {
            let dark = BOOL(if self.theme.dark_apps { 1 } else { 0 });
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const BOOL as *const c_void,
                size_of::<BOOL>() as u32,
            );
            let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            );
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(self.hwnd, &margins);
        }
    }

    fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    fn toggle_flyout(&mut self) {
        if self.is_visible() {
            self.hide_flyout();
        } else if self.last_hide.elapsed() > Duration::from_millis(200) {
            self.show_flyout();
        }
    }

    fn show_flyout(&mut self) {
        self.popup.set_obscured(true);
        self.theme = Win11Theme::detect();
        self.sync_audio();
        self.apply_dwm();

        let anchor = if self.config.taskbar_widget {
            self.widget
                .anchor_rect()
                .or_else(|| self.tray.icon_rect())
                .or_else(super::taskbar_widget::taskbar_notify_rect)
        } else {
            self.tray
                .icon_rect()
                .or_else(super::taskbar_widget::taskbar_notify_rect)
        };
        let dpi = monitor_dpi_for_anchor(anchor, self.hwnd);
        self.flyout_dpi = dpi;
        self.renderer.invalidate_target();
        let scale = dpi as f32 / 96.0;
        let width_px = (FLYOUT_WIDTH_DIP * scale).round() as i32;
        let height_px = (FLYOUT_HEIGHT_DIP * scale).round() as i32;
        let margin_px = (12.0 * scale).round() as i32;
        let (x, y) = compute_flyout_rect(anchor, self.hwnd, width_px, height_px, margin_px);

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                width_px,
                height_px,
                SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
        let snap = self.snapshot();
        self.widget.render(&snap, &self.config, &self.theme, true);
    }

    fn sync_update_ring(&mut self) {
        let result = crate::updates::result();
        if result.is_some() && !self.ui.update_ready {
            self.ui.update_ready = true;
            self.repaint();
        }
        let animate = self.is_visible() && matches!(result, Some(crate::updates::Check::Available(_)));
        if animate && self.ui.update_animation.is_none() {
            self.ui.update_animation = Some(Instant::now());
            unsafe { let _ = SetTimer(self.hwnd, TIMER_UPDATE_RING, 33, None); }
        } else if !animate && self.ui.update_animation.take().is_some() {
            unsafe { let _ = KillTimer(self.hwnd, TIMER_UPDATE_RING); }
        }
    }

    fn hide_flyout(&mut self) {
        if self.is_visible() {
            self.last_hide = Instant::now();
            self.ui.hovered_index = None;
            self.ui.status_toast = None;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.sync_update_ring();
            let snap = self.snapshot();
            self.widget.render(&snap, &self.config, &self.theme, false);
        }
    }

    fn repaint(&self) {
        if self.is_visible() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    fn reconcile_pending_mode(&mut self) -> bool {
        if self.ui.pending_listening_mode.is_none() && self.ui.mode_timeout.is_none() {
            return false;
        }
        let shared = self.transport.shared_state();
        let Ok(snap) = shared.read() else { return false };
        if let Some(timeout) = self.ui.mode_timeout {
            if !snap.aap_connected || snap.listening_mode_at.is_some_and(|at| at >= timeout) {
                self.ui.mode_timeout = None;
                return true;
            }
            return false;
        }
        let Some((pending, sent_at)) = self.ui.pending_listening_mode else {
            return false;
        };
        let elapsed = sent_at.elapsed();
        match mode_reply(&snap, pending, sent_at, elapsed) {
            ModeReply::Waiting => return false,
            ModeReply::Confirmed => crate::log_line(&format!(
                "AAP RX confirmed {pending:?} in {} ms", elapsed.as_millis()
            )),
            ModeReply::Disconnected => {}
            ModeReply::Timeout => {
                crate::log_line(&format!("AAP listening mode {pending:?} echo timed out after {} ms", elapsed.as_millis()));
                self.ui.mode_timeout = Some(Instant::now());
            }
        }
        self.ui.pending_listening_mode = None;
        true
    }

    fn show_animated_popup(&mut self, snap: &AirPodsSnapshot, reason: PopupReason) {
        if !snap.lid_open || snap.ble_lid_closed_confirmed || (self.case_popup_shown && !self.popup.is_visible()) {
            return;
        }
        if !self.config.case_popup || self.fullscreen_active || self.is_visible() {
            return;
        }
        let was_visible = self.popup.is_visible();
        let display = self.ui.case_history.popup_snapshot(snap, std::time::SystemTime::now());
        self.popup
            .show(&display, reason, self.config.language, &self.theme);
        if self.popup.is_visible() && !was_visible {
            self.case_popup_shown = true;
            crate::log_line(&format!("Popup shown: {reason:?}"));
            if !self.popup_anim_active {
                unsafe {
                    let _ = SetTimer(self.hwnd, TIMER_POPUP_ANIM, 10, None);
                }
                self.popup_anim_active = true;
            }
        }
    }

    fn tick_popup_animation(&mut self) {
        if self.popup.take_connect() && !self.recovery.ready() && !self.snapshot().ble_lid_closed_confirmed {
            self.trigger_bt_connect(true, false);
        }
        let snap = self.snapshot();
        let display = self.ui.case_history.popup_snapshot(&snap, std::time::SystemTime::now());
        self.popup.tick(&display, self.config.language, &self.theme,
            self.fullscreen_active || self.is_visible());
        if !self.popup.is_visible() && self.popup_anim_active {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_POPUP_ANIM);
            }
            self.popup_anim_active = false;
        }
    }

    fn sync_taskbar_and_tray(&mut self) {
        if self.ui.picker.selecting.is_some() {
            return;
        }
        self.sync_update_ring();
        if self.reconcile_pending_mode() {
            self.repaint();
        }
        if let Some((_, ts)) = self.ui.copied_wallet
            && ts.elapsed() >= Duration::from_millis(2500)
        {
            self.ui.copied_wallet = None;
            self.repaint();
        }
        let snap = self.snapshot();
        if !self.demo_mode {
            self.ui.case_history.observe(&snap);
        }
        update_last_both_in_case(&mut self.last_both_in_case_at, &snap, Instant::now());
        // OutOfEar precedes InEar and does not itself emit WearStateChanged.
        if snap.ble_lid_closed_confirmed {
            self.recovery.case_closed();
        } else if (matches!(snap.left.ear_state, EarState::OutOfEar | EarState::InEar)
            || matches!(snap.right.ear_state, EarState::OutOfEar | EarState::InEar))
            && self.recovery.bud_removed(Instant::now())
        {
            crate::log_line("First bud out of case, checking playback");
            self.sync_audio();
        }
        if snap.ble_lid_closed_confirmed && !self.was_lid_closed {
            self.case_popup_shown = false;
            crate::log_line(&format!(
                "Lid closed: dismiss popup visible={} panel={} away={}",
                self.popup.is_visible(),
                self.is_visible(),
                snap.is_case_closed_away()
            ));
            self.popup.dismiss_fast();
            self.popup.reset_cooldown();
            self.repaint();
        }
        self.was_lid_closed = snap.ble_lid_closed_confirmed;
        // Apply deferred Unified 1/2-Bud Noise Mode re-sync ~850 ms after 1<->2 bud transition
        if let Some((due_at, target)) = self.pending_unified_mode
            && Instant::now() >= due_at
        {
            self.pending_unified_mode = None;
            if self.config.unified_noise_mode
                && snap.aap_connected
                && snap.any_in_ear()
                && snap.listening_mode != target
            {
                let sent_at = Instant::now();
                self.ui.mode_timeout = None;
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetListeningMode(target))
                {
                    self.ui.status_toast = Some(err);
                } else {
                    self.ui.pending_listening_mode = Some((target, sent_at));
                }
            }
        }

        self.update_keepalive();

        // Safety auto-stop for Find My Earbud chime if that bud enters an ear or audio drops
        if let Some(side) = self.chime.active_side()
            && !can_chime(&snap, side, Instant::now())
        {
            self.chime.stop();
        }
        if let Some(err) = self.chime.take_error() {
            self.ui.status_toast = Some(err);
            self.repaint();
        }
        let next_chime = self.chime.active_side();
        if self.ui.active_chime != next_chime {
            self.ui.active_chime = next_chime;
            self.repaint();
        }

        // Low-battery Windows balloon notification (hysteresis-guarded, never spams)
        if !self.demo_mode
            && self.config.low_battery_notify
            && let Some((title, body)) = self.low_battery.evaluate(&snap, self.config.language)
        {
            crate::log_line(&format!("Low battery notification: {body}"));
            self.tray.show_balloon(&snap, &title, &body);
        }

        let _ = self.widget.update_target_width(&snap, &self.config);
        let own = self.own_windows();
        let (_, fs) = self.widget.sync_position(
            self.config.taskbar_widget,
            self.config.slot_offset_dip,
            &own,
        );
        self.fullscreen_active = fs;
        self.widget
            .render(&snap, &self.config, &self.theme, self.is_visible());

        let display = self.ui.case_history.popup_snapshot(&snap, std::time::SystemTime::now());
        self.popup
            .tick(&display, self.config.language, &self.theme, fs || self.is_visible());
        if !self.popup.is_visible() && self.popup_anim_active {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_POPUP_ANIM);
            }
            self.popup_anim_active = false;
        }

        if self.config.show_tray_icon || !self.config.taskbar_widget || !self.widget.is_docked() {
            self.tray.add_or_update(&snap);
        } else if !self.tray.should_keep_temp_icon() {
            self.tray.remove();
        }
    }

    fn save_config(&mut self) {
        if let Err(e) = self.config.save() {
            crate::log_line(&format!("config save failed: {e}"));
            self.ui.status_toast = Some(
                match self.config.language {
                    crate::config::Language::Ru => "Не удалось сохранить настройки",
                    crate::config::Language::En => "Could not save settings",
                }
                .to_string(),
            );
        }
    }

    fn refresh_audio(&mut self) {
        self.wear_mute.retry_restore();
        airpods_audio::coreaudio::set_airpods_container(self.snapshot().container);
        let next = query_audio_status();
        let lost_render = self.recovery.ready() && next.airpods_render_id.is_none();
        if self.audio_status.airpods_render_id != next.airpods_render_id {
            crate::log_line(&format!(
                "Audio endpoint active={} default={}",
                next.airpods_render_id.is_some(),
                next.airpods_is_default_render
            ));
        }
        self.recovery
            .observe(Instant::now(), next.airpods_render_id.as_deref());
        if lost_render && self.config.auto_switch_audio {
            let snap = self.snapshot();
            if snap.classic_connected && snap.any_in_ear() && !snap.safe_mode {
                self.recovery.wake(Instant::now(), false);
            }
        }
        if self.audio_status != next {
            self.audio_status = next;
            self.repaint();
        }
    }

    fn sync_audio(&mut self) {
        if self.ui.picker.selecting.is_some() {
            self.advance_picker();
            return;
        }
        if self.demo_mode {
            return;
        }
        self.refresh_audio();
        let hd_mic = self.studio.snapshot().active_mic;
        if hd_mic && !self.hd_mic_route_active {
            if let Some(id) = self.audio_status.default_capture_id.clone()
                && self.audio_status.cable_capture_id.as_deref() != Some(id.as_str())
            {
                self.saved_hd_mic_capture = Some(id);
            }
            self.hd_mic_route_active = true;
        } else if !hd_mic && self.hd_mic_route_active {
            if let Some(id) = self.saved_hd_mic_capture.take() {
                let _ = restore_default_capture(&id);
            }
            self.hd_mic_route_active = false;
            self.refresh_audio();
        }
        let rerouted = if hd_mic {
            enforce_hd_mic_route(&self.audio_status)
        } else {
            self.config.anti_hfp_guard && enforce_anti_hfp_for(&self.audio_status)
        };
        if rerouted {
            self.hfp_blocked_count = self.hfp_blocked_count.saturating_add(1);
            crate::log_line(&format!(
                "{}: hfp_render={} hfp_capture={} distinct_stereo={} mix={:?} cable_found={} cable_all_roles={}",
                if hd_mic { "HD Mic route" } else { "Anti-HFP route" },
                self.audio_status.airpods_hfp_render_default,
                self.audio_status.airpods_hfp_capture_default,
                self.audio_status.airpods_has_distinct_stereo,
                self.audio_status.airpods_render_mix,
                self.audio_status.cable_capture_id.is_some(),
                self.audio_status.cable_is_default_capture_all_roles,
            ));
            self.refresh_audio();
        }
        let snap = self.snapshot();
        if !self.ui.connect_busy {
            let allow_reset = snap.any_in_ear()
                && snap.classic_connected
                && !snap.safe_mode
                && (self.audio_status.airpods_is_default_render || self.config.auto_switch_audio);
            match self.recovery.next(Instant::now(), allow_reset) {
                Some(Action::Connect) => self.trigger_bt_connect(true, true),
                Some(Action::DisconnectForRepair) => {
                    crate::log_line(
                        "WASAPI repeatedly failed on worn AirPods, rebuilding the audio connection once",
                    );
                    self.trigger_bt_connect(false, true);
                }
                Some(Action::Probe(id, generation)) => {
                    if !self.start_audio_job(move || {
                        let result = probe_render(&id);
                        crate::log_line(&format!("WASAPI render probe: {result:?}"));
                        AudioResult::Probe(generation, result)
                    }) {
                        self.recovery.probed(Instant::now(), generation, Err(false));
                    }
                }
                None => {}
            }
        }
        let fast = self.recovery.fast_poll()
            || hd_mic
            || (!snap.classic_connected && self.audio_status.airpods_render_id.is_some());
        if fast != self.fast_audio_poll {
            self.fast_audio_poll = fast;
            unsafe {
                let _ = SetTimer(
                    self.hwnd,
                    TIMER_AUDIO_SYNC,
                    if fast { 350 } else { 1500 },
                    None,
                );
            }
        }
        self.update_keepalive();
    }

    fn update_keepalive(&self) {
        self.keepalive.set_device_ready(
            !self.demo_mode
                && self.recovery.ready()
                && self.audio_status.airpods_is_default_render
                && self.snapshot().any_in_ear(),
        );
    }

    fn start_audio_job(&mut self, work: impl FnOnce() -> AudioResult + Send + 'static) -> bool {
        self.ui.connect_busy = true;
        let slot = Arc::clone(&self.connect_result);
        let hwnd = self.hwnd.0 as isize;
        if let Err(e) = std::thread::Builder::new()
            .name("airpods-audio".to_string())
            .spawn(move || {
                let result = work();
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(result);
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd as *mut c_void),
                        WM_CONNECT_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            })
        {
            self.ui.connect_busy = false;
            self.ui.status_toast = Some(e.to_string());
            crate::log_line(&format!("Audio thread failed: {e}"));
        }
        self.repaint();
        self.ui.connect_busy
    }

    fn forget_pause(&mut self) {
        self.pending_resume = false;
        self.paused_container = None;
        self.smtc.clear_pending_resume();
    }

    fn resume_media(&mut self) {
        let snap = self.snapshot();
        if snap.safe_mode
            || self.config.auto_pause == AutoPauseMode::Off
            || self
                .paused_container
                .is_some_and(|id| Some(id) != snap.container)
        {
            self.forget_pause();
            return;
        }
        self.paused_container = None;
        self.smtc.on_inserted_in_ear(RESUME_GRACE_WINDOW);
    }

    fn trigger_bt_connect(&mut self, target: bool, auto: bool) {
        if self.ui.connect_busy {
            return;
        }
        if self.demo_mode {
            if let Err(err) = self.transport.set_classic_audio_connected(target) {
                self.ui.status_toast = Some(err);
            }
            return;
        }
        if !auto {
            if !target {
                self.forget_pause();
            }
            self.recovery.manual(Instant::now(), target);
        }
        if !target {
            self.keepalive.set_device_ready(false);
        }
        self.start_audio_job(move || {
            let result = connect_or_disconnect_airpods_audio(target);
            crate::log_line(&format!(
                "KSPROPSETID_BtAudio connect={target} auto={auto} -> {result:?}"
            ));
            AudioResult::Request { auto, result }
        });
    }

    fn open_picker(&mut self) {
        if self.demo_mode || self.ui.picker.selecting.is_some() {
            return;
        }
        self.ui.tab = FlyoutTab::Devices;
        self.ui.hovered_index = None;
        self.ui.status_toast = None;
        self.ui.picker.page = 0;
        self.ui.picker.loading = true;
        self.advance_picker();
        self.repaint();
    }

    fn choose_device(&mut self, id: [u8; 16]) {
        if self.demo_mode || self.ui.picker.loading
            || !self.ui.picker.devices.iter().any(|pair| pair.container == Some(id))
        {
            return;
        }
        self.ui.hovered_index = None;
        if self.snapshot().container == Some(id)
            && self.audio_status.airpods_is_default_render_all_roles
        {
            self.ui.tab = FlyoutTab::Home;
            return;
        }
        if self.ui.connect_busy || !self.transport.can_switch_device() {
            let s = crate::i18n::tr(self.config.language);
            self.ui.status_toast = Some(if self.ui.connect_busy { s.picker_retry } else { s.picker_unsupported }.into());
            return;
        }
        self.ui.picker.selecting = Some(id);
        self.keepalive.set_device_ready(false);
        self.chime.stop();
        self.wear_mute.restore();
        self.ducker.set_speaking(false);
        self.forget_pause();
        self.pending_unified_mode = None;
        self.ui.pending_listening_mode = None;
        self.ui.mode_timeout = None;
        self.popup.dismiss_fast();
        if self.studio.is_active() {
            // Pipe close cancels polls. Wait for the
            // old mic repair worker to finish before choosing a new endpoint.
            self.studio.request_stop();
        }
        self.advance_picker();
    }

    fn advance_picker(&mut self) {
        if self.ui.connect_busy {
            return;
        }
        if self.ui.picker.loading {
            if !self.start_audio_job(|| AudioResult::Devices(paired_airpods())) {
                self.ui.picker.loading = false;
            }
            return;
        }
        let Some(id) = self.ui.picker.selecting else { return };
        if self.studio.is_active() {
            return;
        }
        if let Some(saved) = self.saved_hd_mic_capture.take() {
            let _ = restore_default_capture(&saved);
        }
        self.hd_mic_route_active = false;
        let previous = *SERVICE_CONTAINER.lock().unwrap();
        let expect_service = self.transport.is_aap_service_online();
        if !self.start_audio_job(move || AudioResult::Selection(
            device_picker::select(id, previous, expect_service)
        )) {
            self.ui.picker.selecting = None;
        }
    }

    fn finish_selection(&mut self, result: Result<Selected, SwitchOutcome>) {
        self.ui.picker.selecting = None;
        self.ui.hovered_index = None;
        let s = crate::i18n::tr(self.config.language);
        let message = match result {
            Ok(selected) if self.transport.adopt_device(&selected.pair, selected.via_proxy) => {
                self.preferred_listening_mode = None;
                self.recovery = AudioRecovery::default();
                self.audio_status = AudioStatusSnapshot::default();
                self.last_both_in_case_at = None;
                self.was_lid_closed = false;
                self.case_popup_shown = false;
                self.popup.reset_cooldown();
                self.low_battery.reset();
                self.ui.tab = FlyoutTab::Home;
                if selected.routed { s.picker_done } else { s.picker_audio_failed }
            }
            Ok(_) | Err(SwitchOutcome::TimedOut) => s.picker_timeout,
            Err(SwitchOutcome::Busy) => s.picker_in_use,
            Err(SwitchOutcome::Unsupported) => s.picker_unsupported,
            Err(SwitchOutcome::RestoreFailed) => s.picker_restore_failed,
            Err(SwitchOutcome::Unavailable | SwitchOutcome::Selected) => s.picker_offline,
        };
        self.ui.status_toast = Some(message.into());
        // Ignore events that belonged to the old selection. The new snapshot
        // is already current and the normal polling cycle resumes below.
        if let Ok(mut events) = self.event_queue.lock() {
            events.clear();
        }
    }

    fn finish_audio_job(&mut self) {
        self.ui.connect_busy = false;
        let job = self
            .connect_result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        match job {
            Some(AudioResult::Devices(devices)) => {
                self.ui.picker.loading = false;
                self.ui.picker.devices = devices;
                self.ui.picker.page = 0;
                self.ui.hovered_index = None;
            }
            Some(AudioResult::Selection(result)) => self.finish_selection(result),
            Some(AudioResult::Request {
                auto: false,
                result,
            }) => self.ui.status_toast = result.err(),
            Some(AudioResult::Probe(generation, result)) => {
                self.refresh_audio();
                if self.recovery.probed(
                    Instant::now(),
                    generation,
                    result.as_ref().map_err(|e| e.reconnectable).copied(),
                ) {
                    if self.config.auto_switch_audio
                        && !self.audio_status.airpods_is_default_render
                        && let Err(err) = set_airpods_default_render()
                    {
                        crate::log_line(&format!("Default playback switch failed: {err}"));
                        self.ui.status_toast = Some(err);
                    }
                    self.refresh_audio();
                    if self.recovery.ready() {
                        self.show_animated_popup(&self.snapshot(), PopupReason::Connected);
                        if self.pending_resume
                            && self.snapshot().any_in_ear()
                            && self.audio_status.airpods_is_default_render
                        {
                            self.resume_media();
                        }
                        if self.snapshot().any_in_ear() && self.wear_mute.is_muted_by_us() {
                            self.wear_mute.on_inserted();
                        }
                        self.pending_resume = false;
                    }
                }
            }
            _ => {}
        }
        self.advance_picker();
        self.sync_audio();
        self.sync_taskbar_and_tray();
        self.repaint();
    }

    fn drain_airpods_events(&mut self) {
        let pending: Vec<AirPodsEvent> = {
            let Ok(mut q) = self.event_queue.lock() else {
                return;
            };
            q.drain(..).collect()
        };

        if self.ui.picker.selecting.is_some() {
            return;
        }
        for ev in pending {
            match ev {
                AirPodsEvent::IncomingAclRequest => {
                    self.last_both_in_case_at = None;
                    crate::log_line(
                        "Incoming Classic ACL request from AirPods, arming fast audio sync",
                    );
                    self.recovery.on_incoming_acl(Instant::now());
                    self.sync_audio();
                }
                AirPodsEvent::CaseLidClosed => {
                    self.recovery.case_closed();
                    self.case_popup_shown = false;
                    self.popup.dismiss_fast();
                    self.popup.reset_cooldown();
                }
                AirPodsEvent::CaseLidOpened { .. } => {
                    self.last_both_in_case_at = None;
                    let snap = self.snapshot();
                    if snap.ble_lid_closed_confirmed {
                        continue;
                    }
                    self.case_popup_shown = false;
                    self.popup.reset_cooldown();
                    let defer = !snap.classic_connected
                        && snap.left.ear_state == EarState::InCase
                        && snap.right.ear_state == EarState::InCase;
                    crate::log_line(if defer {
                        "Case open, waiting for first bud removal before audio connect"
                    } else {
                        "Case open, checking playback"
                    });
                    self.recovery.case_opened(Instant::now(), defer);
                    self.show_animated_popup(&snap, PopupReason::CaseOpened);
                    self.sync_audio();
                }
                AirPodsEvent::AapReady { case_visible } => {
                    let snap = self.snapshot();
                    self.recovery.wake(Instant::now(), false);
                    if case_visible && !self.case_popup_shown {
                        self.show_animated_popup(&snap, PopupReason::CaseOpened);
                    }
                    self.sync_audio();
                }
                AirPodsEvent::WearStateChanged {
                    prev_any_in_ear,
                    now_any_in_ear,
                    prev_both_in_ear,
                    now_both_in_ear,
                } => {
                    let snap = self.snapshot();
                    if self
                        .chime
                        .active_side()
                        .is_some_and(|side| !can_chime(&snap, side, Instant::now()))
                    {
                        self.chime.stop();
                    }
                    if !prev_any_in_ear && now_any_in_ear {
                        self.recovery.wake(Instant::now(), true);
                        self.sync_audio();
                    }
                    let active_on_pc =
                        self.recovery.ready() && self.audio_status.airpods_is_default_render;
                    crate::log_line(&format!(
                        "WearStateChanged: any {prev_any_in_ear}->{now_any_in_ear}, both {prev_both_in_ear}->{now_both_in_ear}, active_on_pc={active_on_pc}, mode={:?}",
                        self.config.auto_pause
                    ));
                    // Optional Unified 1/2-Bud Noise Mode: keep user's last manual mode across
                    // 1-bud <-> 2-bud transitions instead of reverting to Apple's other H2 slot!
                    if self.config.unified_noise_mode
                        && snap.aap_connected
                        && now_any_in_ear
                        && prev_both_in_ear != now_both_in_ear
                        && let Some(pref) = self.preferred_listening_mode
                    {
                        self.pending_unified_mode =
                            Some((Instant::now() + Duration::from_millis(850), pref));
                    }
                    if !active_on_pc {
                        self.pending_resume = now_any_in_ear
                            && (self.pending_resume
                                || !prev_any_in_ear
                                || (self.config.auto_pause == AutoPauseMode::OneRemoved
                                    && !prev_both_in_ear
                                    && now_both_in_ear))
                            && self.config.auto_pause != AutoPauseMode::Off;
                        continue;
                    }
                    self.pending_resume = false;
                    match self.config.mute_on_remove {
                        AutoPauseMode::Off => {}
                        AutoPauseMode::AllRemoved => {
                            if prev_any_in_ear && !now_any_in_ear {
                                self.wear_mute.on_removed();
                            } else if !prev_any_in_ear && now_any_in_ear {
                                self.wear_mute.on_inserted();
                            }
                        }
                        AutoPauseMode::OneRemoved => {
                            let removed = (prev_both_in_ear && !now_both_in_ear)
                                || (prev_any_in_ear && !now_any_in_ear);
                            let inserted = (!prev_any_in_ear && now_any_in_ear)
                                || (!prev_both_in_ear && now_both_in_ear);
                            if removed {
                                self.wear_mute.on_removed();
                            } else if inserted {
                                self.wear_mute.on_inserted();
                            }
                        }
                    }

                    match self.config.auto_pause {
                        AutoPauseMode::Off => {}
                        AutoPauseMode::AllRemoved => {
                            if prev_any_in_ear && !now_any_in_ear {
                                self.paused_container = snap.container;
                                self.smtc.on_removed_from_ear();
                            } else if !prev_any_in_ear && now_any_in_ear {
                                self.resume_media();
                            }
                        }
                        AutoPauseMode::OneRemoved => {
                            let removed = (prev_both_in_ear && !now_both_in_ear)
                                || (prev_any_in_ear && !now_any_in_ear);
                            let inserted = (!prev_any_in_ear && now_any_in_ear)
                                || (!prev_both_in_ear && now_both_in_ear);
                            if removed {
                                self.paused_container = snap.container;
                                self.smtc.on_removed_from_ear();
                            } else if inserted {
                                self.resume_media();
                            }
                        }
                    }
                }
                AirPodsEvent::ConnectionChanged { connected } => {
                    if connected {
                        self.last_both_in_case_at = None;
                        self.recovery.wake(Instant::now(), false);
                    } else {
                        let snap = self.snapshot();
                        let put_away_in_case = self
                            .last_both_in_case_at
                            .take()
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(15));
                        let no_beacon = should_schedule_no_beacon_recovery(
                            self.config.auto_switch_audio,
                            snap.safe_mode,
                            put_away_in_case,
                            self.transport.is_aap_service_online(),
                            snap.last_ble_age_secs,
                            snap.last_disconnect_reason,
                        );
                        crate::log_line(&format!(
                            "Bluetooth link down, no recent beacon={no_beacon} put_away_in_case={put_away_in_case} reason={:?}",
                            snap.last_disconnect_reason
                        ));
                        self.recovery.lost(Instant::now(), no_beacon);
                        self.pending_resume = false;
                        self.ui.pending_listening_mode = None;
                        self.ui.mode_timeout = None;
                        // A dropped audio link is not a lid event.
                        if snap.ble_lid_closed_confirmed {
                            self.case_popup_shown = false;
                            self.popup.dismiss_fast();
                            self.popup.reset_cooldown();
                        }
                        // Keep the worker's original pause timestamp, never extend the grace window.
                        if !keep_case_pause(
                            put_away_in_case,
                            snap.last_disconnect_reason,
                            snap.safe_mode,
                            self.config.auto_pause,
                            self.paused_container,
                        ) {
                            self.forget_pause();
                        }
                        self.wear_mute.restore();
                        self.ducker.set_speaking(false);
                        self.pending_unified_mode = None;
                    }
                    self.sync_audio();
                }
                AirPodsEvent::ConversationSpeech { speaking } => {
                    crate::log_line(&format!("AAP Conversation Awareness speech={speaking}"));
                    self.ducker.set_speaking(speaking);
                }
            }
        }
    }

    fn handle_action(&mut self, action: UiAction) {
        if self.ui.picker.selecting.is_some() {
            return;
        }
        self.ui.status_toast = None;
        match action {
            UiAction::ToggleDevicePicker if self.ui.tab == FlyoutTab::Devices => {
                self.ui.tab = FlyoutTab::Home;
                self.ui.hovered_index = None;
            }
            UiAction::ToggleDevicePicker | UiAction::RefreshDevices => self.open_picker(),
            UiAction::SelectDevice(id) => self.choose_device(id),
            UiAction::DevicePage(page) => {
                self.ui.picker.page = page.min(self.ui.picker.pages() - 1);
                self.ui.hovered_index = None;
            }
            UiAction::SelectTab(tab) => {
                self.ui.tab = tab;
                self.ui.hovered_index = None;
            }
            UiAction::ToggleConnect => {
                if !self.demo_mode {
                    self.refresh_audio();
                }
                self.trigger_bt_connect(!self.snapshot().audio_endpoint_active, false);
            }
            UiAction::SetListeningMode(mode) => {
                self.preferred_listening_mode = Some(mode);
                self.pending_unified_mode = None;
                let pending = self.ui.pending_listening_mode.map(|(mode, _)| mode);
                let current = self
                    .transport
                    .shared_state()
                    .read()
                    .map(|s| s.listening_mode)
                    .unwrap_or(ListeningMode::Unknown);
                if !needs_mode_command(current, pending, mode) {
                    self.ui.mode_timeout = None;
                    self.repaint();
                    return;
                }
                crate::log_line(&format!("AAP TX: SetListeningMode({mode:?})"));
                let sent_at = Instant::now();
                self.ui.mode_timeout = None;
                match self
                    .transport
                    .send_aap_command(AapCommand::SetListeningMode(mode))
                {
                    Ok(()) => {
                        self.ui.pending_listening_mode = Some((mode, sent_at));
                        self.sync_taskbar_and_tray();
                    }
                    Err(err) => {
                        self.ui.pending_listening_mode = None;
                        self.ui.status_toast = Some(err);
                    }
                }
            }
            UiAction::SetAdaptiveNoiseLevel(level) => {
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetAdaptiveNoiseLevel(level))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::ToggleOneBudAnc => {
                if self.snapshot().model.capabilities().is_over_ear {
                    return;
                }
                let next = !self.snapshot().one_bud_anc.unwrap_or(false);
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetOneBudAnc(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::ToggleUnifiedNoiseMode => {
                if self.snapshot().model.capabilities().is_over_ear {
                    return;
                }
                self.config.unified_noise_mode = !self.config.unified_noise_mode;
                if self.config.unified_noise_mode {
                    let cur = self.snapshot().listening_mode;
                    if cur != ListeningMode::Unknown {
                        self.preferred_listening_mode = Some(cur);
                    }
                } else {
                    self.pending_unified_mode = None;
                }
                self.save_config();
            }
            UiAction::ToggleConversationAwareness => {
                let next = !self.snapshot().conversation_awareness.unwrap_or(false);
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetConversationAwareness(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::TogglePersonalizedVolume => {
                let next = !self.snapshot().personalized_volume.unwrap_or(false);
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetPersonalizedVolume(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::ToggleSwipeVolume => {
                let next = !self.snapshot().swipe_volume.unwrap_or(true);
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetSwipeVolume(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::CycleMicMode => {
                if self.snapshot().model.capabilities().is_over_ear {
                    return;
                }
                let next = match self.snapshot().mic_mode {
                    Some(MicMode::Auto) | None => MicMode::AlwaysLeft,
                    Some(MicMode::AlwaysLeft) => MicMode::AlwaysRight,
                    Some(MicMode::AlwaysRight) => MicMode::Auto,
                };
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetMicMode(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::ToggleSafeMode => {
                let next = !self.snapshot().safe_mode;
                if let Err(err) = self.transport.set_safe_mode(next) {
                    self.ui.status_toast = Some(err);
                } else if next {
                    self.forget_pause();
                }
            }
            UiAction::SetDefaultAudio if self.demo_mode => {}
            UiAction::SetDefaultAudio => {
                if let Err(err) = set_airpods_default_render() {
                    self.ui.status_toast = Some(err);
                } else {
                    self.audio_status = query_audio_status();
                }
            }
            UiAction::CycleAutoPause => {
                self.config.auto_pause = match self.config.auto_pause {
                    AutoPauseMode::AllRemoved => AutoPauseMode::OneRemoved,
                    AutoPauseMode::OneRemoved => AutoPauseMode::Off,
                    AutoPauseMode::Off => AutoPauseMode::AllRemoved,
                };
                if self.config.auto_pause == AutoPauseMode::Off {
                    self.forget_pause();
                }
                self.save_config();
            }
            UiAction::ToggleAntiHfp => {
                self.config.anti_hfp_guard = !self.config.anti_hfp_guard;
                self.save_config();
                if self.config.anti_hfp_guard {
                    self.sync_audio();
                }
            }
            UiAction::ToggleCasePopup => {
                if !self.snapshot().model.capabilities().has_case {
                    return;
                }
                self.config.case_popup = !self.config.case_popup;
                self.save_config();
            }
            UiAction::ToggleKeepAlive => {
                self.config.keep_alive = !self.config.keep_alive;
                self.keepalive.set_enabled(self.config.keep_alive);
                self.save_config();
            }
            UiAction::ToggleFindBud(side) => {
                if self.snapshot().model.capabilities().is_over_ear {
                    return;
                }
                if self.chime.active_side() == Some(side) {
                    self.chime.stop();
                } else {
                    let snap = self.snapshot();
                    if !can_chime(&snap, side, Instant::now()) {
                        self.ui.status_toast = Some(
                            match self.config.language {
                                Language::Ru => {
                                    "Поиск доступен только для снятого наушника со свежими данными"
                                }
                                Language::En => {
                                    "Search needs a recent out-of-ear reading and active audio"
                                }
                            }
                            .to_string(),
                        );
                    } else if self.demo_mode {
                        self.ui.status_toast = Some("Demo mode: chime skipped".to_string());
                    } else if let Err(err) = self.chime.start(
                        side,
                        snap.last_wear_signal_at.unwrap_or_else(Instant::now) + CHIME_FRESHNESS,
                    ) {
                        self.ui.status_toast = Some(err);
                    }
                }
                self.ui.active_chime = self.chime.active_side();
            }
            UiAction::ToggleCycleModeBit(bit) => {
                let cur = self
                    .snapshot()
                    .listening_mode_cycle
                    .filter(|&m| m.count_ones() >= 2)
                    .unwrap_or(0x0E);
                let next = cur ^ bit;
                if next.count_ones() < 2 {
                    self.ui.status_toast = Some(
                        match self.config.language {
                            Language::Ru => "В цикле на ножке должно быть минимум 2 режима",
                            Language::En => "Stem cycle requires at least 2 active modes",
                        }
                        .to_string(),
                    );
                } else if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetListeningModeCycle(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::CycleClickSpeed => {
                let next = self
                    .snapshot()
                    .click_speed
                    .unwrap_or(ClickSpeed::Default)
                    .next();
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetClickSpeed(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::CycleHoldDuration => {
                let next = self
                    .snapshot()
                    .hold_duration
                    .unwrap_or(HoldDuration::Default)
                    .next();
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetHoldDuration(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::SetToneVolume(pct) => {
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetToneVolume(pct))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::ToggleCaseSounds => {
                if !self.snapshot().model.capabilities().has_case {
                    return;
                }
                let next = !self.snapshot().case_sounds.unwrap_or(true);
                if let Err(err) = self
                    .transport
                    .send_aap_command(AapCommand::SetCaseSounds(next))
                {
                    self.ui.status_toast = Some(err);
                }
            }
            UiAction::SetWidgetMode(mode) => {
                self.config.widget_mode = mode;
                self.save_config();
                self.sync_taskbar_and_tray();
            }
            UiAction::ToggleMuteOnRemove => {
                self.config.mute_on_remove = match self.config.mute_on_remove {
                    AutoPauseMode::Off => AutoPauseMode::AllRemoved,
                    AutoPauseMode::AllRemoved => AutoPauseMode::OneRemoved,
                    AutoPauseMode::OneRemoved => AutoPauseMode::Off,
                };
                if self.config.mute_on_remove == AutoPauseMode::Off {
                    self.wear_mute.restore();
                }
                self.save_config();
            }
            UiAction::ToggleLowBatteryNotify => {
                self.config.low_battery_notify = !self.config.low_battery_notify;
                if !self.config.low_battery_notify {
                    self.low_battery.reset();
                }
                self.save_config();
            }
            UiAction::RenameDevice => {
                let snap = self.snapshot();
                if !snap.aap_connected {
                    self.ui.status_toast = Some(
                        match self.config.language {
                            Language::Ru => "Для переименования требуется активный AAP 0x1001",
                            Language::En => "Active AAP 0x1001 session required to rename",
                        }
                        .to_string(),
                    );
                } else {
                    self.modal_open = true;
                    let entered = show_rename_dialog(
                        self.hwnd,
                        &snap.device_name,
                        self.config.language,
                        self.theme.dark_apps,
                    );
                    self.modal_open = false;
                    if let Some(new_name) = entered
                        && new_name != snap.device_name
                    {
                        match self
                            .transport
                            .send_aap_command(AapCommand::RenameDevice(new_name))
                        {
                            Ok(()) => {
                                self.ui.status_toast = Some(
                                    match self.config.language {
                                        Language::Ru => "Новое имя отправлено в AirPods",
                                        Language::En => "New name sent to AirPods",
                                    }
                                    .to_string(),
                                );
                                self.sync_taskbar_and_tray();
                            }
                            Err(err) => {
                                self.ui.status_toast = Some(err);
                            }
                        }
                    }
                }
            }
            UiAction::ToggleTrayIcon => {
                self.config.show_tray_icon = !self.config.show_tray_icon;
                self.save_config();
                self.sync_taskbar_and_tray();
            }
            UiAction::ToggleAutostart => {
                let want = !is_autostart_enabled();
                if !set_autostart_enabled(want) || is_autostart_enabled() != want {
                    self.ui.status_toast = Some(
                        match self.config.language {
                            Language::Ru => "Не удалось изменить автозапуск",
                            Language::En => "Could not change launch at startup",
                        }
                        .to_string(),
                    );
                }
            }
            UiAction::ToggleLanguage => {
                self.config.language = match self.config.language {
                    Language::Ru => Language::En,
                    Language::En => Language::Ru,
                };
                self.save_config();
                self.sync_taskbar_and_tray();
            }
            UiAction::ToggleAbout => {
                self.ui.tab = if self.ui.tab == FlyoutTab::About {
                    FlyoutTab::Home
                } else {
                    FlyoutTab::About
                };
                self.ui.hovered_index = None;
            }
            UiAction::CheckUpdates => {
                if matches!(
                    crate::updates::result(),
                    Some(crate::updates::Check::Available(_))
                ) {
                    open_url_in_browser(self.hwnd, crate::ui::renderer::RELEASES_URL);
                } else {
                    crate::updates::recheck();
                    self.ui.update_ready = false;
                }
            }
            UiAction::OpenUrl(url) => {
                open_url_in_browser(self.hwnd, url);
            }
            UiAction::CopyWallet(idx) => {
                if let Some((coin, addr)) = DONATION_WALLETS.get(idx) {
                    if copy_text_to_clipboard(self.hwnd, addr) {
                        self.ui.copied_wallet = Some((idx, Instant::now()));
                        self.ui.status_toast = Some(match self.config.language {
                            Language::Ru => format!("Адрес {coin} скопирован в буфер обмена"),
                            Language::En => format!("{coin} address copied to clipboard"),
                        });
                    } else {
                        self.ui.status_toast = Some(
                            match self.config.language {
                                Language::Ru => "Не удалось скопировать адрес в буфер обмена",
                                Language::En => "Failed to copy address to clipboard",
                            }
                            .to_string(),
                        );
                    }
                }
            }
            UiAction::OpenStudio => {
                self.ui.tab = FlyoutTab::Studio;
                self.ui.hovered_index = None;
                self.show_flyout();
            }
            UiAction::StudioToggleMic => {
                if self.studio.is_running() {
                    self.studio.update_desired(|d| {
                        d.mic = !d.mic;
                        if d.mic {
                            d.spatial = false;
                        }
                    });
                    self.sync_audio();
                }
            }
            UiAction::StudioToggleClean => {
                if self.studio.is_running() {
                    self.config.studio_clean = !self.config.studio_clean;
                    let clean = self.config.studio_clean;
                    self.studio.update_desired(|d| d.clean = clean);
                    self.save_config();
                }
            }
            UiAction::StudioToggleMute => {
                self.studio.toggle_mute();
            }
            UiAction::StudioLevelMeter | UiAction::StudioLockedInfo => {}
            UiAction::StudioToggleTrack => {
                if self.studio.is_running() {
                    self.studio.update_desired(|d| {
                        d.tracking = !d.tracking;
                        if !d.tracking {
                            d.opentrack = false;
                            d.spatial = false;
                        }
                    });
                }
            }
            UiAction::StudioToggleOpenTrack => {
                if self.studio.is_running() {
                    self.studio.update_desired(|d| {
                        d.opentrack = !d.opentrack;
                        if d.opentrack {
                            d.tracking = true;
                        }
                    });
                }
            }
            UiAction::StudioToggleSpatial => {
                if self.studio.is_running() {
                    self.studio.update_desired(|d| {
                        d.spatial = !d.spatial;
                        if d.spatial {
                            d.tracking = true;
                            d.mic = false;
                        }
                    });
                }
            }
            UiAction::StudioSetSpatialWidth(pct) => {
                if self.studio.is_running() {
                    self.config.studio_spatial_width_pct = pct.clamp(50, 150);
                    self.studio
                        .set_spatial_width_pct(self.config.studio_spatial_width_pct);
                    self.save_config();
                }
            }
            UiAction::StudioRecenter => {
                self.studio.request_recenter();
            }
            UiAction::StudioToggleRun => {
                if self.studio.is_active() {
                    self.studio.request_stop();
                } else {
                    self.studio.start(
                        self.config.studio_clean,
                        self.config.studio_spatial_width_pct,
                    );
                }
            }
        }
        self.repaint();
    }

    fn handle_menu_cmd(&mut self, id: u32) {
        match id {
            IDM_OPEN => self.show_flyout(),
            IDM_SWITCH_AIRPODS => {
                self.show_flyout();
                self.open_picker();
            }
            IDM_CONNECT_TOGGLE => self.handle_action(UiAction::ToggleConnect),
            IDM_SET_DEFAULT_AUDIO => self.handle_action(UiAction::SetDefaultAudio),
            IDM_STUDIO => self.handle_action(UiAction::OpenStudio),
            IDM_TASKBAR_WIDGET => {
                self.config.taskbar_widget = !self.config.taskbar_widget;
                if !self.config.taskbar_widget {
                    self.config.show_tray_icon = true;
                }
                self.save_config();
                self.sync_taskbar_and_tray();
            }
            IDM_SHOW_TRAY => self.handle_action(UiAction::ToggleTrayIcon),
            IDM_STYLE_COMPACT => self.handle_action(UiAction::SetWidgetMode(WidgetMode::Compact)),
            IDM_STYLE_MINIMAL => self.handle_action(UiAction::SetWidgetMode(WidgetMode::Minimal)),
            IDM_STYLE_DETAILED => self.handle_action(UiAction::SetWidgetMode(WidgetMode::Detailed)),
            IDM_AUTOSTART => self.handle_action(UiAction::ToggleAutostart),
            IDM_ABOUT => {
                self.ui.tab = FlyoutTab::About;
                self.ui.hovered_index = None;
                self.show_flyout();
            }
            IDM_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }
}

pub fn run(demo_mode: bool) -> windows::core::Result<()> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if std::env::args().any(|a| a == "--preview-popup") {
        return super::popup::preview();
    }
    crate::updates::start();
    let hinstance = unsafe { GetModuleHandleW(None)? };
    let class_name = w!("AirPodsFlyoutHostClass");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(host_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("AirPods"),
            WS_POPUP | WS_THICKFRAME,
            0,
            0,
            FLYOUT_WIDTH_DIP as i32,
            FLYOUT_HEIGHT_DIP as i32,
            None,
            None,
            hinstance,
            None,
        )?
    };

    let config = AppConfig::load();
    let theme = Win11Theme::detect();
    let widget = TaskbarWidget::create(hwnd)?;
    let popup = CaseOpenPopup::create()?;
    let renderer = FlyoutRenderer::new()?;
    let tray = TrayController::new(hwnd);
    let event_queue = Arc::new(Mutex::new(VecDeque::new()));

    let hwnd_raw = hwnd.0 as isize;
    let on_update = Arc::new(move || unsafe {
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut c_void),
            WM_TELEMETRY_UPDATED,
            WPARAM(0),
            LPARAM(0),
        );
    });
    let eq_cb = Arc::clone(&event_queue);
    let on_event = Arc::new(move |ev: AirPodsEvent| {
        if let Ok(mut q) = eq_cb.lock() {
            q.push_back(ev);
        }
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut c_void),
                WM_AIRPODS_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });

    let log_cb: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|msg: String| crate::log_line(&msg));
    let transport: Box<dyn DeviceTransport> = if demo_mode {
        Box::new(MockTransport::demo_airpods_5())
    } else {
        let fcfg = FusionConfig {
            min_rssi_dbm: config.min_rssi_dbm,
            ..Default::default()
        };
        Box::new(BleWatcherTransport::start(
            fcfg,
            on_update,
            on_event,
            Some(Arc::clone(&log_cb)),
        ))
    };

    let keepalive = KeepAliveStream::new(config.keep_alive);
    let on_studio_update = Arc::new(move || unsafe {
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut c_void),
            WM_STUDIO_UPDATED,
            WPARAM(0),
            LPARAM(0),
        );
    });
    let studio = StudioController::new(on_studio_update);
    let audio_status = query_audio_status();
    let wm_taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

    let host = Box::into_raw(Box::new(AppHost {
        hwnd,
        wm_taskbar_created,
        config,
        theme,
        tray,
        desktop_watch: widget.watch_shell_order(hwnd, WM_RECHECK_ORDER),
        widget,
        popup,
        renderer,
        ui: UiState {
            picker: device_picker::Picker { enabled: !demo_mode, ..Default::default() },
            case_history: if demo_mode { Default::default() } else { super::case_history::CaseHistory::load() },
            ..Default::default()
        },
        transport,
        demo_mode,
        connect_result: Arc::new(Mutex::new(None)),
        event_queue,
        audio_status,
        hfp_blocked_count: 0,
        smtc: SmtcAutoPause::new(Some(log_cb)),
        wear_mute: WearMuteGuard::new(),
        ducker: ConversationDucker::new(),
        keepalive,
        chime: FindBudChime::new(),
        low_battery: LowBatteryNotifier::new(),
        studio,
        saved_hd_mic_capture: None,
        hd_mic_route_active: false,
        flyout_dpi: 96,
        modal_open: false,
        last_hide: Instant::now() - Duration::from_secs(5),
        recovery: AudioRecovery::default(),
        fast_audio_poll: false,
        pending_resume: false,
        paused_container: None,
        preferred_listening_mode: None,
        pending_unified_mode: None,
        last_both_in_case_at: None,
        was_lid_closed: false,
        case_popup_shown: false,
        popup_anim_active: false,

        tracking_mouse: false,
        fullscreen_active: false,
    }));

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, host as isize);
        (*host).apply_dwm();
        (*host).sync_taskbar_and_tray();

        // Register global hotkeys. Another app may already own the same chord.
        for (id, vk, name) in [
            (HOTKEY_TOGGLE_FLYOUT, b'A' as u32, "Ctrl+Alt+A"),
            (HOTKEY_TOGGLE_CONNECT, b'P' as u32, "Ctrl+Alt+P"),
            (HOTKEY_CYCLE_NOISE, b'N' as u32, "Ctrl+Alt+N"),
        ] {
            if RegisterHotKey(hwnd, id, MOD_CONTROL | MOD_ALT, vk).is_err() {
                crate::log_line(&format!("Hotkey {name} is already in use"));
            }
        }

        let _ = SetTimer(hwnd, TIMER_TASKBAR_SYNC, 350, None);
        let _ = SetTimer(hwnd, TIMER_AUDIO_SYNC, 1500, None);

        if demo_mode {
            #[cfg(debug_assertions)]
            if std::env::args().any(|a| a == "--preview-update") { (*host).ui.tab = FlyoutTab::About; }
            (*host).show_flyout();
        }
    }

    let mut msg = MSG::default();
    unsafe {
        use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
        use windows::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT};
        TRAY_HOST.set(hwnd);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None,
            Some(foreground_changed), 0, 0, WINEVENT_OUTOFCONTEXT,
        );
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        TRAY_HOST.set(HWND::default());
        if !hook.is_invalid() { let _ = UnhookWinEvent(hook); }
        if com.is_ok() {
            CoUninitialize();
        }
    }

    Ok(())
}

extern "system" fn host_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppHost };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let host = unsafe { &mut *ptr };

    if host.wm_taskbar_created != 0 && msg == host.wm_taskbar_created {
        host.tray.reset_after_explorer_restart();
        host.sync_taskbar_and_tray();
        return LRESULT(0);
    }

    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                return LRESULT(0);
            }
        }
        WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            let dpi = if host.flyout_dpi == 0 {
                window_dpi(hwnd)
            } else {
                host.flyout_dpi
            };
            let snap = host.snapshot();
            let studio_snap = host.studio.snapshot();
            host.renderer.render(
                hwnd,
                dpi,
                &snap,
                &host.audio_status,
                &studio_snap,
                &host.config,
                &host.theme,
                &mut host.ui,
            );
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        WM_RECHECK_ORDER => {
            host.widget.recheck_taskbar_order();
            return LRESULT(0);
        }
        WM_FOREGROUND_SYNC => {
            if wparam.0 != 0 && host.config.taskbar_widget {
                let _ = host.desktop_watch.try_send(());
            }
            host.sync_taskbar_and_tray();
            return LRESULT(0);
        }
        WM_TELEMETRY_UPDATED => {
            host.sync_taskbar_and_tray();
            host.repaint();
            return LRESULT(0);
        }
        WM_AIRPODS_EVENT => {
            host.drain_airpods_events();
            host.sync_taskbar_and_tray();
            host.repaint();
            return LRESULT(0);
        }
        WM_CONNECT_DONE => {
            host.finish_audio_job();
            return LRESULT(0);
        }
        WM_STUDIO_UPDATED => {
            host.advance_picker();
            host.repaint();
            return LRESULT(0);
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_TASKBAR_SYNC => host.sync_taskbar_and_tray(),
                TIMER_AUDIO_SYNC => host.sync_audio(),
                TIMER_POPUP_ANIM => host.tick_popup_animation(),
                TIMER_UPDATE_RING => host.repaint(),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_WIDGET_CLICK => {
            host.toggle_flyout();
            return LRESULT(0);
        }
        WM_WIDGET_RCLICK => {
            let snap = host.snapshot();
            host.tray.show_context_menu(&snap, &host.config, host.ui.picker.enabled);
            return LRESULT(0);
        }
        WM_WIDGET_MCLICK => {
            host.handle_action(UiAction::ToggleConnect);
            return LRESULT(0);
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            match ev {
                WM_LBUTTONUP => host.toggle_flyout(),
                WM_RBUTTONUP => {
                    let snap = host.snapshot();
                    host.tray.show_context_menu(&snap, &host.config, host.ui.picker.enabled);
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HOTKEY_TOGGLE_FLYOUT => host.toggle_flyout(),
                HOTKEY_TOGGLE_CONNECT => host.handle_action(UiAction::ToggleConnect),
                HOTKEY_CYCLE_NOISE => {
                    let snap=host.snapshot();
                    let caps=snap.model.capabilities();
                    if !caps.has_anc {return LRESULT(0);}
                    let next = match snap.listening_mode {
                        ListeningMode::NoiseCancellation => ListeningMode::Transparency,
                        ListeningMode::Transparency if caps.has_adaptive_audio => ListeningMode::Adaptive,
                        ListeningMode::Transparency => ListeningMode::Off,
                        ListeningMode::Adaptive => ListeningMode::Off,
                        _ => ListeningMode::NoiseCancellation,
                    };
                    host.handle_action(UiAction::SetListeningMode(next));
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u32;
            host.handle_menu_cmd(id);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && !host.modal_open {
                host.hide_flyout();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if host.ui.tab == FlyoutTab::Devices && host.ui.picker.selecting.is_none() {
                    host.handle_action(UiAction::ToggleDevicePicker);
                } else {
                    host.hide_flyout();
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if !host.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                host.tracking_mouse = true;
            }
            let (x_dip, y_dip) = lparam_to_dip(host.flyout_dpi, hwnd, lparam);
            let new_hover = host.ui.hit_test(x_dip, y_dip).map(|(i, _)| i);
            if new_hover != host.ui.hovered_index {
                host.ui.hovered_index = new_hover;
                host.repaint();
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            host.tracking_mouse = false;
            if host.ui.hovered_index.take().is_some() {
                host.repaint();
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let is_clickable = host
                .ui
                .hovered_index
                .and_then(|i| host.ui.hit_regions.get(i))
                .is_some_and(|hr| {
                    !matches!(
                        hr.action,
                        UiAction::StudioLevelMeter | UiAction::StudioLockedInfo
                    )
                });
            let cur_id = if is_clickable {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = unsafe { LoadCursorW(None, cur_id) } {
                unsafe { SetCursor(cur) };
            }
            return LRESULT(1);
        }
        WM_LBUTTONUP => {
            let (x_dip, y_dip) = lparam_to_dip(host.flyout_dpi, hwnd, lparam);
            if let Some((_, action)) = host.ui.hit_test(x_dip, y_dip) {
                host.handle_action(action);
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            host.renderer.invalidate_target();
            if lparam.0 != 0 {
                let suggested = unsafe { &*(lparam.0 as *const windows::Win32::Foundation::RECT) };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                }
            }
            if host.is_visible() {
                host.show_flyout();
            }
            host.sync_taskbar_and_tray();
            host.repaint();
            return LRESULT(0);
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            host.theme = Win11Theme::detect();
            host.apply_dwm();
            host.sync_taskbar_and_tray();
            host.repaint();
            return LRESULT(0);
        }
        WM_POWERBROADCAST => {
            // Recover after Modern Standby / sleep resume. Suspend broadcasts must
            // not start Bluetooth paging while the machine is going to sleep.
            const PBT_APMRESUMECRITICAL: usize = 0x0006;
            const PBT_APMRESUMESUSPEND: usize = 0x0007;
            const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
            if matches!(
                wparam.0,
                PBT_APMRESUMECRITICAL | PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC
            ) {
                host.sync_audio();
                host.sync_taskbar_and_tray();
            }
            return LRESULT(1);
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_UPDATE_RING);
                let _ = KillTimer(hwnd, TIMER_TASKBAR_SYNC);
                let _ = KillTimer(hwnd, TIMER_AUDIO_SYNC);
                let _ = KillTimer(hwnd, TIMER_POPUP_ANIM);
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_FLYOUT);
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_CONNECT);
                let _ = UnregisterHotKey(hwnd, HOTKEY_CYCLE_NOISE);
            }
            host.chime.stop();
            host.wear_mute.restore();
            host.tray.remove();
            host.ducker.set_speaking(false);
            if let Some(id) = host.saved_hd_mic_capture.take() {
                let _ = restore_default_capture(&id);
            }
            host.hd_mic_route_active = false;
            host.studio.stop_blocking();
            host.transport.stop();
            host.keepalive.stop();
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

const CHIME_FRESHNESS: Duration = Duration::from_secs(5);

fn can_chime(s: &AirPodsSnapshot, side: ChimeSide, now: Instant) -> bool {
    let bud = match side {
        ChimeSide::Left => &s.left,
        ChimeSide::Right => &s.right,
    };
    s.audio_endpoint_active
        && s.is_actively_linked()
        && bud.ear_state == EarState::OutOfEar
        && !bud.charging
        && s.last_wear_signal_at
            .is_some_and(|at| now.saturating_duration_since(at) < CHIME_FRESHNESS)
}

fn update_last_both_in_case(
    slot: &mut Option<Instant>,
    snap: &AirPodsSnapshot,
    now: Instant,
) {
    if snap.aap_connected
        && snap.left.ear_state == EarState::InCase
        && snap.right.ear_state == EarState::InCase
    {
        *slot = Some(now);
    } else if matches!(snap.left.ear_state, EarState::InEar | EarState::OutOfEar)
        || matches!(snap.right.ear_state, EarState::InEar | EarState::OutOfEar)
    {
        *slot = None;
    }
}

fn keep_case_pause(
    seated: bool,
    reason: Option<u8>,
    safe: bool,
    mode: AutoPauseMode,
    device: Option<[u8; 16]>,
) -> bool {
    seated && reason == Some(0x13) && !safe && mode != AutoPauseMode::Off && device.is_some()
}

#[test]
fn only_keep_pause_for_known_case_disconnect() {
    use AutoPauseMode::*;
    let id = Some([1; 16]);
    assert!(keep_case_pause(true, Some(19), false, AllRemoved, id));
    assert!(keep_case_pause(true, Some(19), false, OneRemoved, id));
    for reason in [None, Some(8), Some(0x16)] {
        assert!(!keep_case_pause(true, reason, false, AllRemoved, id));
    }
    assert!(!keep_case_pause(false, Some(19), false, AllRemoved, id));
    assert!(!keep_case_pause(true, Some(19), true, AllRemoved, id));
    assert!(!keep_case_pause(true, Some(19), false, Off, id));
    assert!(!keep_case_pause(true, Some(19), false, AllRemoved, None));
}

fn should_schedule_no_beacon_recovery(
    auto_switch_audio: bool,
    safe_mode: bool,
    put_away_in_case: bool,
    service_online: bool,
    last_ble_age_secs: Option<u64>,
    last_disconnect_reason: Option<u8>,
) -> bool {
    if !auto_switch_audio || safe_mode || put_away_in_case || !service_online {
        return false;
    }
    let rf_timeout = last_disconnect_reason == Some(0x08);
    let remote_user_handoff = last_disconnect_reason == Some(0x13);
    rf_timeout || (!remote_user_handoff && last_ble_age_secs.is_none_or(|age| age > 10))
}

fn lparam_to_dip(flyout_dpi: u32, hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
    let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let dpi = if flyout_dpi == 0 {
        window_dpi(hwnd)
    } else {
        flyout_dpi
    };
    let scale = dpi as f32 / 96.0;
    (x_px / scale, y_px / scale)
}

fn open_url_in_browser(hwnd: HWND, url: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            hwnd,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_ok();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "Requires paired AirPods with an active stereo output"]
    fn live_container_matches_render() {
        let info = airpods_transport::pnp::discover_paired_airpods().unwrap();
        assert!(info.container.is_some());
        airpods_audio::coreaudio::set_airpods_container(info.container);
        assert!(
            airpods_audio::query_audio_status()
                .airpods_render_id
                .is_some()
        );
    }

    use super::*;

    #[test]
    fn chime_requires_recent_positive_removal() {
        let t = Instant::now();
        let mut s = AirPodsSnapshot {
            aap_connected: true,
            classic_connected: true,
            audio_endpoint_active: true,
            last_wear_signal_at: Some(t),
            ..Default::default()
        };
        for state in [EarState::Unknown, EarState::InEar, EarState::InCase] {
            s.left.ear_state = state;
            assert!(!can_chime(&s, ChimeSide::Left, t));
        }
        s.left.ear_state = EarState::OutOfEar;
        assert!(can_chime(&s, ChimeSide::Left, t));
        assert!(!can_chime(&s, ChimeSide::Left, t + CHIME_FRESHNESS));
    }

    #[test]
    fn last_both_in_case_handles_zero_percent_case_and_clears_on_out_of_ear() {
        let t0 = Instant::now();
        let mut slot = None;
        let mut snap = AirPodsSnapshot {
            aap_connected: true,
            ..Default::default()
        };
        snap.left.ear_state = EarState::InCase;
        snap.right.ear_state = EarState::InCase;
        // Case at 0% (not charging) still counts as both in case when AAP wear is live.
        update_last_both_in_case(&mut slot, &snap, t0);
        assert_eq!(slot, Some(t0));

        // Taking one bud out of the case (OutOfEar, not yet InEar) clears the timestamp!
        snap.right.ear_state = EarState::OutOfEar;
        update_last_both_in_case(&mut slot, &snap, t0 + Duration::from_secs(1));
        assert_eq!(slot, None);
    }

    #[test]
    fn disconnect_reason_recovers_rf_timeout_without_stealing_remote_handoff() {
        // RF timeout (0x08) recovers even if BLE was seen 3s ago.
        assert!(should_schedule_no_beacon_recovery(
            true,
            false,
            false,
            true,
            Some(3),
            Some(0x08),
        ));
        // Remote user handoff (0x13) does not steal AirPods back from iPhone.
        assert!(!should_schedule_no_beacon_recovery(
            true,
            false,
            false,
            true,
            Some(30),
            Some(0x13),
        ));
        // Put away in case suppresses even RF timeout.
        assert!(!should_schedule_no_beacon_recovery(
            true,
            false,
            true,
            true,
            Some(30),
            Some(0x08),
        ));
        // Unknown reason (older proxy) preserves >10s BLE staleness rule.
        assert!(should_schedule_no_beacon_recovery(
            true,
            false,
            false,
            true,
            Some(15),
            None,
        ));
        assert!(!should_schedule_no_beacon_recovery(
            true,
            false,
            false,
            true,
            Some(5),
            None,
        ));
    }

    #[test]
    fn donation_wallets_present_and_non_empty() {
        assert_eq!(DONATION_WALLETS.len(), 4);
        assert_eq!(DONATION_WALLETS[0].1, "TATdZicvZd18KQ3L8MqtNuw2t9cLL4WmKu");
        assert_eq!(
            DONATION_WALLETS[1].1,
            "UQApB3sRWs_IygkQLdPznIDHQcECTC6AC2oW_wUp1YZPibsx"
        );
        assert_eq!(
            DONATION_WALLETS[2].1,
            "bc1qa9p2t2fckj7u2ld22yk6xye5du0pg9r80c6n43"
        );
        assert_eq!(
            DONATION_WALLETS[3].1,
            "0xCF6d5504aBb02763bc150011015baDCcfd70FBbd"
        );
    }
}

#[cfg(test)]
#[test]
fn cold_anc_waits_for_real_report_then_resumes_normal_timeout() {
    let mut f = airpods_protocol::TelemetryFusion::new(FusionConfig::default());
    let sent = Instant::now();
    f.set_ipc_status(true, true, true, false, None, sent);
    let off = ListeningMode::Off;
    let check = |f: &airpods_protocol::TelemetryFusion, at, seconds| {
        mode_reply(&f.snapshot(at), off, at, Duration::from_secs(seconds))
    };
    assert_eq!(check(&f, sent, 12), ModeReply::Waiting);
    assert_eq!(check(&f, sent, 35), ModeReply::Timeout);
    let report = airpods_protocol::AapEvent::ListeningMode(off);
    f.ingest_aap_event(&report, sent + Duration::from_secs(12));
    assert_eq!(check(&f, sent, 12), ModeReply::Confirmed);
    let next = sent + Duration::from_secs(13);
    assert_eq!(check(&f, next, 1), ModeReply::Waiting);
    assert_eq!(check(&f, next, 4), ModeReply::Timeout);
    f.ingest_aap_event(&report, next + Duration::from_millis(100));
    assert_eq!(check(&f, next, 1), ModeReply::Confirmed);
    f.set_aap_status(false, false);
    assert_eq!(check(&f, next, 2), ModeReply::Disconnected);
    assert!(f.snapshot(next).listening_mode_at.is_none());
}

#[cfg(test)]
#[test]
fn repeated_anc_click_does_not_wait_for_a_nonexistent_echo() {
    use ListeningMode::{NoiseCancellation as Anc, Off, Unknown};
    assert!(!needs_mode_command(Off, None, Off));
    assert!(!needs_mode_command(Unknown, Some(Off), Off));
    assert!(needs_mode_command(Off, Some(Anc), Off));
    assert!(needs_mode_command(Unknown, None, Off));
    assert!(needs_mode_command(Off, None, Anc));
}
