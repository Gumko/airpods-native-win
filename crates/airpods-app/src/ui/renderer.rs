use crate::config::{AppConfig, AutoPauseMode, Language, WidgetMode, is_autostart_enabled};
use crate::i18n::{
    auto_pause_label_for, click_speed_label, ear_state_label, hold_duration_label,
    listening_mode_label, mic_mode_label, nc_off_head_hint, studio_sensor_label, tr, wear_state_label,
    widget_mode_label,
};
use crate::studio_runner::{StudioPhase, StudioSnapshot};
use crate::ui::{Win11Theme, draw_device_glyph, with_alpha};
use airpods_audio::{AudioStatusSnapshot, ChimeSide};
use airpods_protocol::aap::{CYCLE_ADAPTIVE, CYCLE_ANC, CYCLE_OFF, CYCLE_TRANSPARENCY};
use airpods_protocol::{AirPodsModel, AirPodsSnapshot, BatteryLevel, ListeningMode, MicMode, TelemetrySource};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{Interface, w};

pub const FLYOUT_WIDTH_DIP: f32 = 384.0;
pub const FLYOUT_HEIGHT_DIP: f32 = 556.0;
pub const APP_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
pub const GITHUB_URL: &str = "https://github.com/Gumko/airpods-native-win";
pub const RELEASES_URL: &str = "https://github.com/Gumko/airpods-native-win/releases/latest";

pub const DONATION_WALLETS: [(&str, &str); 4] = [
    ("USDT (TRC-20)", "TATdZicvZd18KQ3L8MqtNuw2t9cLL4WmKu"),
    ("TON / GRAM", "UQApB3sRWs_IygkQLdPznIDHQcECTC6AC2oW_wUp1YZPibsx"),
    ("Bitcoin (BTC)", "bc1qa9p2t2fckj7u2ld22yk6xye5du0pg9r80c6n43"),
    ("Ethereum (ETH)", "0xCF6d5504aBb02763bc150011015baDCcfd70FBbd"),
];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FlyoutTab {
    #[default]
    Home,
    H2,
    Studio,
    Settings,
    About,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    SelectTab(FlyoutTab),
    ToggleConnect,
    SetListeningMode(ListeningMode),
    SetDefaultAudio,
    CycleAutoPause,
    ToggleAntiHfp,
    ToggleCasePopup,
    ToggleKeepAlive,
    ToggleFindBud(ChimeSide),
    SetAdaptiveNoiseLevel(u8),
    ToggleOneBudAnc,
    ToggleUnifiedNoiseMode,
    ToggleConversationAwareness,
    TogglePersonalizedVolume,
    ToggleSwipeVolume,
    CycleMicMode,
    ToggleCycleModeBit(u8),
    CycleClickSpeed,
    CycleHoldDuration,
    SetToneVolume(u8),
    ToggleCaseSounds,
    ToggleSafeMode,
    OpenStudio,
    StudioToggleMic,
    StudioToggleClean,
    StudioToggleMute,
    StudioLevelMeter,
    StudioLockedInfo,
    StudioToggleTrack,
    StudioToggleOpenTrack,
    StudioToggleSpatial,
    StudioSetSpatialWidth(u8),
    StudioRecenter,
    StudioToggleRun,
    SetWidgetMode(WidgetMode),
    ToggleMuteOnRemove,
    ToggleLowBatteryNotify,
    ToggleTrayIcon,
    ToggleAutostart,
    ToggleLanguage,
    RenameDevice,
    ToggleAbout,
    CheckUpdates,
    OpenUrl(&'static str),
    CopyWallet(usize),
}

#[derive(Debug, Clone)]
pub struct HitRegion {
    pub rect: D2D_RECT_F,
    pub action: UiAction,
}

#[derive(Debug, Default)]
pub struct UiState {
    pub(super) case_history: super::case_history::CaseHistory,
    pub tab: FlyoutTab,
    pub hit_regions: Vec<HitRegion>,
    pub hovered_index: Option<usize>,
    pub connect_busy: bool,
    pub active_chime: Option<ChimeSide>,
    pub status_toast: Option<String>,
    pub pending_listening_mode: Option<(ListeningMode, std::time::Instant)>,
    pub mode_timeout: Option<std::time::Instant>,
    pub update_ready: bool,
    pub update_animation: Option<std::time::Instant>,
    pub copied_wallet: Option<(usize, std::time::Instant)>,
}

impl UiState {
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<(usize, UiAction)> {
        for (idx, hr) in self.hit_regions.iter().enumerate() {
            if x_dip >= hr.rect.left
                && x_dip <= hr.rect.right
                && y_dip >= hr.rect.top
                && y_dip <= hr.rect.bottom
            {
                return Some((idx, hr.action.clone()));
            }
        }
        None
    }
}

pub struct FlyoutRenderer {
    d2d: ID2D1Factory,
    rt: Option<ID2D1HwndRenderTarget>,
    fmt_title: IDWriteTextFormat,
    fmt_subtitle: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_big_num: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_center: IDWriteTextFormat,
    fmt_body_right: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_small_center: IDWriteTextFormat,
    fmt_tiny: IDWriteTextFormat,
    fmt_hint_wrap: IDWriteTextFormat,
}

impl FlyoutRenderer {
    pub fn new() -> windows::core::Result<Self> {
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let mk = |size: f32,
                  weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                  align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT|
         -> windows::core::Result<IDWriteTextFormat> {
            unsafe {
                let f = dw.CreateTextFormat(
                    w!("Segoe UI Variable"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                let _ = f.SetTextAlignment(align);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                apply_ellipsis_trimming(&dw, &f);
                Ok(f)
            }
        };

        let fmt_hint_wrap = unsafe {
            let f = dw.CreateTextFormat(
                w!("Segoe UI Variable"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                9.8,
                w!(""),
            )?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            f
        };

        Ok(Self {
            d2d,
            rt: None,
            fmt_title: mk(15.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_subtitle: mk(11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_section: mk(11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_big_num: mk(20.0, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            fmt_body: mk(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_body_center: mk(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            fmt_body_right: mk(11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            fmt_small: mk(10.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_small_center: mk(10.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            fmt_tiny: mk(9.2, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            fmt_hint_wrap,
        })
    }

    pub fn invalidate_target(&mut self) {
        self.rt = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        snap: &AirPodsSnapshot,
        audio: &AudioStatusSnapshot,
        studio: &StudioSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
    ) {
        let mut crc = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut crc) }.is_err() {
            return;
        }
        let w_px = (crc.right - crc.left).max(1) as u32;
        let h_px = (crc.bottom - crc.top).max(1) as u32;

        if self.rt.is_none() {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w_px,
                    height: h_px,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            if let Ok(rt) = unsafe { self.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) } {
                unsafe {
                    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                }
                self.rt = Some(rt);
            }
        }

        let Some(rt) = self.rt.as_ref() else {
            return;
        };

        let scale = dpi as f32 / 96.0;
        let w_dip = w_px as f32 / scale;
        let h_dip = h_px as f32 / scale;
        let s = tr(cfg.language);

        let prev_hover = ui.hovered_index;
        let show_h2_tab = has_h2_controls(snap.model);
        let show_studio_tab = snap.model != AirPodsModel::BeatsSolo4;
        if ui.tab == FlyoutTab::H2 && !show_h2_tab {
            ui.tab = FlyoutTab::Home;
        }
        if ui.tab == FlyoutTab::Studio && !show_studio_tab {
            ui.tab = FlyoutTab::Home;
        }
        ui.hit_regions.clear();

        unsafe {
            rt.SetDpi(dpi as f32, dpi as f32);
            let _ = rt.Resize(&D2D_SIZE_U {
                width: w_px,
                height: h_px,
            });
            rt.BeginDraw();
            rt.Clear(Some(&theme.surface_tint));

            // 1. Header bar
            let pad = 16.0;
            let solo4_header = snap.model == AirPodsModel::BeatsSolo4;
            let header_right = if solo4_header {
                w_dip - 152.0
            } else {
                w_dip - 136.0
            };
            let is_closed = snap.is_case_closed_away();
            let is_linked = snap.is_actively_linked();
            let is_conn = is_linked && !is_closed && snap.audio_endpoint_active;
            let is_over_ear = snap.model.capabilities().is_over_ear;
            let headset_unknown =
                snap.left.level == BatteryLevel::Unknown && snap.right.level == BatteryLevel::Unknown;
            let l_glyph_col = if is_closed
                || !is_linked
                || if is_over_ear {
                    headset_unknown
                } else {
                    snap.left.level == BatteryLevel::Unknown
                }
            {
                with_alpha(theme.text_muted, 0.50)
            } else {
                theme.text_primary
            };
            let r_glyph_col = if is_over_ear {
                l_glyph_col
            } else if is_closed || !is_linked || snap.right.level == BatteryLevel::Unknown {
                with_alpha(theme.text_muted, 0.50)
            } else {
                theme.text_primary
            };
            if let (Ok(lb), Ok(rb), Ok(db), Ok(rt_base)) = (
                rt.CreateSolidColorBrush(&l_glyph_col, None),
                rt.CreateSolidColorBrush(&r_glyph_col, None),
                rt.CreateSolidColorBrush(&theme.surface_tint, None),
                rt.cast::<ID2D1RenderTarget>(),
            ) {
                let badge = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: pad,
                        top: 14.0,
                        right: pad + 38.0,
                        bottom: 52.0,
                    },
                    radiusX: 10.0,
                    radiusY: 10.0,
                };
                if let Ok(bg) = rt.CreateSolidColorBrush(&theme.card_bg, None) {
                    rt.FillRoundedRectangle(&badge, &bg);
                }
                draw_device_glyph(&rt_base, pad + 6.0, 20.0, 26.0, is_over_ear, &lb, &rb, &db);
            }

            draw_str(
                rt,
                &self.fmt_title,
                &snap.device_name,
                D2D_RECT_F {
                    left: pad + 48.0,
                    top: 13.0,
                    right: header_right,
                    bottom: 33.0,
                },
                theme.text_primary,
            );

            let tier_txt = match snap.source {
                TelemetrySource::AapL2cap => "AAP",
                TelemetrySource::BleContinuity => "BLE",
                TelemetrySource::PnpFallback => "BT",
                TelemetrySource::None => "—",
            };
            let short_model = snap
                .model
                .display_name()
                .split(" (")
                .next()
                .unwrap_or("AirPods");
            let subtitle = if is_closed {
                format!("{short_model} · {}", s.case_closed)
            } else {
                let conn_txt = if is_conn { s.connected } else { s.disconnected };
                if solo4_header {
                    format!("{conn_txt} · {tier_txt}")
                } else {
                    format!("{short_model} · {conn_txt} ({tier_txt})")
                }
            };
            draw_str(
                rt,
                &self.fmt_subtitle,
                &subtitle,
                D2D_RECT_F {
                    left: pad + 48.0,
                    top: 32.0,
                    right: header_right,
                    bottom: 50.0,
                },
                if is_conn {
                    theme.green
                } else {
                    theme.text_secondary
                },
            );

            // About / Support icon button. On Solo 4 it sits left of the header battery.
            let about_rect = D2D_RECT_F {
                left: if solo4_header { w_dip - 44.0 } else { w_dip - 130.0 },
                top: 18.0,
                right: if solo4_header { w_dip - pad } else { w_dip - 102.0 },
                bottom: 46.0,
            };
            let about_idx = push_hit(ui, about_rect, UiAction::ToggleAbout);
            let about_active = ui.tab == FlyoutTab::About;
            let about_hover = prev_hover == Some(about_idx);
            let about_bg = if about_active {
                with_alpha(theme.accent, 0.24)
            } else if about_hover {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            draw_rounded_card(
                rt,
                about_rect,
                7.0,
                about_bg,
                if about_active {
                    with_alpha(theme.accent, 0.6)
                } else {
                    theme.card_border
                },
            );
            if let Some(start) = ui.update_animation {
                draw_update_ring(rt, about_rect, start.elapsed().as_secs_f32());
            }
            draw_str(
                rt,
                &self.fmt_body_center,
                "i",
                about_rect,
                if about_active {
                    theme.accent_light
                } else {
                    theme.text_primary
                },
            );

            // Beats Solo 4: the single battery indicator lives in the header, no battery card.
            if solo4_header {
                let level = snap
                    .left
                    .level
                    .as_percent()
                    .into_iter()
                    .chain(snap.right.level.as_percent())
                    .max()
                    .map(BatteryLevel::Percent)
                    .unwrap_or(BatteryLevel::Unknown);
                let charging =
                    (snap.left.charging || snap.right.charging) && is_linked && !is_closed;
                let cached = snap.left.level_cached && snap.right.level_cached;
                let dimmed = !is_linked || is_closed || cached;
                let pct_txt = match level.as_percent() {
                    Some(p) if charging => format!("{p}% \u{26A1}"),
                    Some(p) => format!("{p}%"),
                    None => "--".to_string(),
                };
                let pct_rc = D2D_RECT_F {
                    left: w_dip - 146.0,
                    top: 11.0,
                    right: w_dip - 54.0,
                    bottom: 35.0,
                };
                draw_str(
                    rt,
                    &self.fmt_big_num,
                    &pct_txt,
                    pct_rc,
                    if dimmed {
                        theme.text_muted
                    } else {
                        theme.text_primary
                    },
                );
                let bar_rc = D2D_RECT_F {
                    left: w_dip - 146.0,
                    top: 38.0,
                    right: w_dip - 54.0,
                    bottom: 43.0,
                };
                draw_rounded_card(
                    rt,
                    bar_rc,
                    2.5,
                    with_alpha(theme.text_muted, 0.24),
                    with_alpha(theme.card_border, 0.0),
                );
                if let Some(p) = level.as_percent() {
                    let fw =
                        (bar_rc.right - bar_rc.left) * (p as f32 / 100.0).clamp(0.08, 1.0);
                    let raw_bar = theme.battery_color(level, charging);
                    let fill_rc = D2D_RECT_F {
                        left: bar_rc.left,
                        top: bar_rc.top,
                        right: bar_rc.left + fw,
                        bottom: bar_rc.bottom,
                    };
                    draw_rounded_card(
                        rt,
                        fill_rc,
                        2.5,
                        if dimmed {
                            with_alpha(raw_bar, 0.42)
                        } else {
                            raw_bar
                        },
                        with_alpha(theme.card_border, 0.0),
                    );
                }
            }

            // Connect / Disconnect button (removed from the Solo 4 header).
            if !solo4_header {
                // Connect / Disconnect button
                let conn_rect = D2D_RECT_F {
                    left: w_dip - 96.0,
                    top: 18.0,
                    right: w_dip - pad,
                    bottom: 46.0,
                };
                let conn_idx = push_hit(ui, conn_rect, UiAction::ToggleConnect);
                let conn_hover = prev_hover == Some(conn_idx);
                let conn_bg = if is_conn {
                    if conn_hover {
                        theme.card_bg_hover
                    } else {
                        theme.card_bg
                    }
                } else {
                    with_alpha(theme.accent, if conn_hover { 0.92 } else { 0.78 })
                };
                draw_rounded_card(rt, conn_rect, 7.0, conn_bg, theme.card_border);
                draw_str(
                    rt,
                    &self.fmt_body_center,
                    if ui.connect_busy {
                        s.busy
                    } else if is_conn {
                        s.disconnect
                    } else {
                        s.connect
                    },
                    conn_rect,
                    if is_conn {
                        theme.text_primary
                    } else {
                        crate::ui::rgba_u8(255, 255, 255, 1.0)
                    },
                );
            }

            // 2. Segmented Tab Bar (Overview / H2 / Studio) + Settings cog button
            let cog_size = 30.0;
            let cog_gap = 6.0;
            let tab_bar = D2D_RECT_F {
                left: pad,
                top: 62.0,
                right: w_dip - pad - cog_size - cog_gap,
                bottom: 92.0,
            };
            let settings_rect = D2D_RECT_F {
                left: w_dip - pad - cog_size,
                top: 62.0,
                right: w_dip - pad,
                bottom: 92.0,
            };
            draw_rounded_card(rt, tab_bar, 8.0, theme.pill_bg, theme.card_border);
            let mut tabs: Vec<(FlyoutTab, &str)> = vec![
                (FlyoutTab::Home, s.tab_home),
                (FlyoutTab::H2, s.tab_h2),
                (FlyoutTab::Studio, s.tab_studio),
            ];
            if !show_h2_tab {
                tabs.retain(|(tab, _)| *tab != FlyoutTab::H2);
            }
            if !show_studio_tab {
                tabs.retain(|(tab, _)| *tab != FlyoutTab::Studio);
            }
            let seg_w = (tab_bar.right - tab_bar.left - 6.0) / tabs.len() as f32;
            for (i, (tab, label)) in tabs.iter().enumerate() {
                let rc = D2D_RECT_F {
                    left: tab_bar.left + 3.0 + i as f32 * seg_w,
                    top: tab_bar.top + 3.0,
                    right: tab_bar.left + 3.0 + (i + 1) as f32 * seg_w,
                    bottom: tab_bar.bottom - 3.0,
                };
                let idx = push_hit(ui, rc, UiAction::SelectTab(*tab));
                let active = ui.tab == *tab;
                let hovered = prev_hover == Some(idx);
                if active {
                    draw_rounded_card(rt, rc, 6.0, theme.card_bg_hover, theme.card_border);
                } else if hovered {
                    draw_rounded_card(rt, rc, 6.0, theme.card_bg, with_alpha(theme.card_border, 0.4));
                }
                let tab_color = if *tab == FlyoutTab::Studio && studio.phase == StudioPhase::Running
                {
                    theme.green
                } else if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                };
                draw_str(rt, &self.fmt_body_center, label, rc, tab_color);
            }

            // Settings cog button (replaces the old Settings tab).
            let settings_idx = push_hit(ui, settings_rect, UiAction::SelectTab(FlyoutTab::Settings));
            let settings_active = ui.tab == FlyoutTab::Settings;
            let settings_hover = prev_hover == Some(settings_idx);
            let settings_bg = if settings_active {
                with_alpha(theme.accent, 0.24)
            } else if settings_hover {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            draw_rounded_card(
                rt,
                settings_rect,
                7.0,
                settings_bg,
                if settings_active {
                    with_alpha(theme.accent, 0.6)
                } else {
                    theme.card_border
                },
            );
            let cog_col = if settings_active {
                theme.accent_light
            } else {
                theme.text_secondary
            };
            draw_gear_icon(
                rt,
                (settings_rect.left + settings_rect.right) * 0.5,
                (settings_rect.top + settings_rect.bottom) * 0.5,
                6.2,
                &cog_col,
            );

            // 3. Tab body
            match ui.tab {
                FlyoutTab::Home => {
                    self.render_home_tab(rt, w_dip, snap, studio, cfg, theme, ui, prev_hover);
                }
                FlyoutTab::H2 => {
                    self.render_h2_tab(rt, w_dip, snap, cfg, theme, ui, prev_hover);
                }
                FlyoutTab::Studio => {
                    self.render_studio_tab(rt, w_dip, snap, studio, cfg, theme, ui, prev_hover);
                }
                FlyoutTab::Settings => {
                    self.render_settings_tab(rt, w_dip, snap, audio, cfg, theme, ui, prev_hover);
                }
                FlyoutTab::About => {
                    self.render_about_tab(rt, w_dip, cfg, theme, ui, prev_hover);
                }
            }

            // 4. Interactive Hover Description / Status Card
            let hovered_action = prev_hover
                .and_then(|idx| ui.hit_regions.get(idx))
                .map(|hr| &hr.action);
            let (hint_text, is_highlighted) = if let Some(act) = hovered_action
                && let Some(tip) = action_tooltip(act, cfg.language, is_conn, snap.model)
            {
                (tip.to_string(), true)
            } else if (ui.tab == FlyoutTab::Studio
                || (ui.tab == FlyoutTab::Home && snap.model == AirPodsModel::BeatsSolo4))
                && let Some(err) = studio.last_error.as_ref()
            {
                (err.clone(), true)
            } else if let Some(toast) = ui.status_toast.as_ref() {
                (toast.clone(), true)
            } else {
                let default_hint = if snap.model == AirPodsModel::BeatsSolo4 {
                    s.hint_solo4
                } else {
                    s.hint_default
                };
                (default_hint.to_string(), false)
            };

            let info_box = D2D_RECT_F {
                left: pad,
                top: h_dip - 66.0,
                right: w_dip - pad,
                bottom: h_dip - 10.0,
            };
            draw_rounded_card(
                rt,
                info_box,
                8.0,
                if is_highlighted {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                },
                if is_highlighted {
                    with_alpha(theme.accent_light, 0.38)
                } else {
                    theme.card_border
                },
            );
            draw_str(
                rt,
                &self.fmt_hint_wrap,
                &hint_text,
                D2D_RECT_F {
                    left: info_box.left + 10.0,
                    top: info_box.top + 6.0,
                    right: info_box.right - 10.0,
                    bottom: info_box.bottom - 5.0,
                },
                if is_highlighted {
                    theme.text_primary
                } else {
                    theme.text_muted
                },
            );

            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_home_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        studio: &StudioSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);

        let is_closed = snap.is_case_closed_away();
        let is_linked = snap.is_actively_linked();
        let dim_buds = is_closed || !is_linked;

        // Battery cards (Left / Right / Case)
        let card_gap = 8.0;
        let caps = snap.model.capabilities();
        let count = if caps.is_over_ear {
            1
        } else if caps.has_case {
            3
        } else {
            2
        };
        let card_w = (w_dip - pad * 2.0 - card_gap * (count-1) as f32) / count as f32;
        let history = ui.case_history.reading(snap, cfg.language, std::time::SystemTime::now());
        let headset_level = snap
            .left
            .level
            .as_percent()
            .into_iter()
            .chain(snap.right.level.as_percent())
            .max()
            .map(BatteryLevel::Percent)
            .unwrap_or(BatteryLevel::Unknown);
        let cards = [
            (
                if snap.model == AirPodsModel::BeatsSolo4 {
                    snap.model.display_name()
                } else if caps.is_over_ear {
                    s.headset
                } else {
                    s.left
                },
                if caps.is_over_ear {
                    headset_level
                } else {
                    snap.left.level
                },
                (snap.left.charging || (caps.is_over_ear && snap.right.charging)) && !dim_buds,
                if caps.is_over_ear {
                    if snap.left.level_cached && snap.right.level_cached {
                        format!("({})", s.cached)
                    } else if !caps.has_ear_detection {
                        if snap.aap_connected {
                            s.connected.to_string()
                        } else {
                            s.disconnected.to_string()
                        }
                    } else {
                        let wear = wear_state_label(cfg.language, snap.left.ear_state, true);
                        if snap.headset_ble_estimate && headset_level.as_percent().is_some() {
                            let step = if cfg.language == Language::Ru { "шаг 10%" } else { "10% steps" };
                            format!("{wear} · BLE · {step}")
                        } else {
                            wear.to_string()
                        }
                    }
                } else if snap.left.level_cached {
                    s.in_case_cached.to_string()
                } else {
                    ear_state_label(cfg.language, snap.left.ear_state).to_string()
                },
                dim_buds || if caps.is_over_ear {
                    snap.left.level_cached && snap.right.level_cached
                } else {
                    snap.left.level_cached
                },
            ),
            (
                s.right,
                snap.right.level,
                snap.right.charging && !dim_buds,
                if snap.right.level_cached {
                    s.in_case_cached.to_string()
                } else {
                    ear_state_label(cfg.language, snap.right.ear_state).to_string()
                },
                dim_buds || snap.right.level_cached,
            ),
            (
                s.case_label,
                history.as_ref().map_or(snap.case_level, |(p, _)| BatteryLevel::Percent(*p)),
                snap.case_charging && is_linked && history.is_none(),
                if let Some((_, age)) = &history {
                    age.clone()
                } else if snap.lid_open {
                    s.case_opened.to_string()
                } else if is_closed || snap.ble_lid_closed_confirmed {
                    s.case_closed.to_string()
                } else if snap.case_level_cached {
                    format!("({})", s.cached)
                } else {
                    "—".to_string()
                },
                !is_linked || snap.case_level_cached || history.is_some(),
            ),
        ];

        // Beats Solo 4 shows its single battery in the header, so no battery card here.
        if snap.model != AirPodsModel::BeatsSolo4 {
            for (i, (label, level, chg, sub, dimmed)) in cards.iter().take(count).enumerate() {
                let x = pad + i as f32 * (card_w + card_gap);
                let rc = D2D_RECT_F {
                    left: x,
                    top: 104.0,
                    right: x + card_w,
                    bottom: 202.0,
                };
                unsafe {
                    draw_rounded_card(rt, rc, 10.0, theme.card_bg, theme.card_border);
                    draw_str(
                        rt,
                        &self.fmt_small_center,
                        label,
                        D2D_RECT_F {
                            left: x,
                            top: 110.0,
                            right: x + card_w,
                            bottom: 128.0,
                        },
                        theme.text_secondary,
                    );

                    let pct_txt = match level.as_percent() {
                        Some(p) if caps.is_over_ear => {
                            let bolt = if *chg { "⚡" } else { "" };
                            format!("{}{bolt}", super::headset_percent(p, snap.headset_ble_estimate))
                        }
                        Some(p) if *chg => format!("{p}%⚡"),
                        Some(p) => format!("{p}%"),
                        None => "--".to_string(),
                    };
                    draw_str(
                        rt,
                        &self.fmt_big_num,
                        &pct_txt,
                        D2D_RECT_F {
                            left: x,
                            top: 128.0,
                            right: x + card_w,
                            bottom: 158.0,
                        },
                        if *dimmed {
                            theme.text_muted
                        } else {
                            theme.text_primary
                        },
                    );

                    // Progress bar
                    let bar_rc = D2D_RECT_F {
                        left: x + 12.0,
                        top: 164.0,
                        right: x + card_w - 12.0,
                        bottom: 170.0,
                    };
                    draw_rounded_card(
                        rt,
                        bar_rc,
                        3.0,
                        with_alpha(theme.text_muted, 0.24),
                        with_alpha(theme.card_border, 0.0),
                    );
                    if let Some(p) = level.as_percent() {
                        let fw = (bar_rc.right - bar_rc.left) * (p as f32 / 100.0).clamp(0.08, 1.0);
                        let fill_rc = D2D_RECT_F {
                            left: bar_rc.left,
                            top: bar_rc.top,
                            right: bar_rc.left + fw,
                            bottom: bar_rc.bottom,
                        };
                        let raw_bar = theme.battery_color(*level, *chg);
                        draw_rounded_card(
                            rt,
                            fill_rc,
                            3.0,
                            if *dimmed {
                                with_alpha(raw_bar, 0.42)
                            } else {
                                raw_bar
                            },
                            with_alpha(theme.card_border, 0.0),
                        );
                    }

                    draw_str(
                        rt,
                        &self.fmt_small_center,
                        sub,
                        D2D_RECT_F {
                            left: x + 4.0,
                            top: 176.0,
                            right: x + card_w - 4.0,
                            bottom: 196.0,
                        },
                        theme.text_muted,
                    );
                }
            }
        }

        // Noise Control / Listening Modes Card (AirPods 5 full 4-mode bar + inline Adaptive strength when Adaptive is active)
        let show_adaptive = caps.has_adaptive_audio
            && !is_closed
            && snap.listening_mode == ListeningMode::Adaptive;
        let show_nc_card = caps.has_ear_detection;
        if show_nc_card {
        let nc_card = D2D_RECT_F {
            left: pad,
            top: 212.0,
            right: w_dip - pad,
            bottom: if show_adaptive { 314.0 } else { 292.0 },
        };
        unsafe {
            draw_rounded_card(rt, nc_card, 10.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_section,
                s.listening_mode,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 217.0,
                    right: w_dip - pad - 12.0,
                    bottom: 235.0,
                },
                theme.text_primary,
            );
        }

        let modes = [
            ListeningMode::Off,
            ListeningMode::NoiseCancellation,
            ListeningMode::Transparency,
            ListeningMode::Adaptive,
        ];
        let seg_gap = 6.0;
        let modes = &modes[..if caps.has_adaptive_audio {4} else if caps.has_anc {3} else {1}];
        let seg_w = (nc_card.right - nc_card.left - 24.0 - seg_gap * (modes.len()-1) as f32) / modes.len() as f32;
        let mode_bottom = if show_adaptive { 266.0 } else { 270.0 };
        for (i, mode) in modes.iter().enumerate() {
            let rc = D2D_RECT_F {
                left: nc_card.left + 12.0 + i as f32 * (seg_w + seg_gap),
                top: 238.0,
                right: nc_card.left + 12.0 + i as f32 * (seg_w + seg_gap) + seg_w,
                bottom: mode_bottom,
            };
            let idx = if caps.has_anc { push_hit(ui, rc, UiAction::SetListeningMode(*mode)) } else {usize::MAX};
            let active = !is_closed && snap.listening_mode == *mode;
            let hovered = prev_hover == Some(idx);
            let bg = if active {
                with_alpha(theme.accent, if snap.any_in_ear() { 0.85 } else { 0.50 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.pill_bg
            };
            let fg = if active {
                crate::ui::rgba_u8(255, 255, 255, if snap.any_in_ear() { 1.0 } else { 0.85 })
            } else if snap.aap_connected && !is_closed && snap.any_in_ear() {
                theme.text_primary
            } else {
                theme.text_muted
            };
            unsafe {
                draw_rounded_card(rt, rc, 7.0, bg, theme.card_border);
                draw_str(
                    rt,
                    &self.fmt_small_center,
                    listening_mode_label(cfg.language, *mode),
                    rc,
                    fg,
                );
            }
        }

        if show_adaptive {
            let steps = [0u8, 25, 50, 75, 100];
            let adp_gap = 5.0;
            let adp_w = (nc_card.right - nc_card.left - 24.0 - adp_gap * 4.0) / 5.0;
            let cur_lvl = snap.adaptive_noise_level;
            for (i, &lvl) in steps.iter().enumerate() {
                let rc = D2D_RECT_F {
                    left: nc_card.left + 12.0 + i as f32 * (adp_w + adp_gap),
                    top: 272.0,
                    right: nc_card.left + 12.0 + i as f32 * (adp_w + adp_gap) + adp_w,
                    bottom: 294.0,
                };
                let idx = push_hit(ui, rc, UiAction::SetAdaptiveNoiseLevel(lvl));
                let active = cur_lvl.is_some_and(|v| v.abs_diff(lvl) <= 12);
                let hovered = prev_hover == Some(idx);
                let bg = if active {
                    with_alpha(theme.accent, 0.85)
                } else if hovered {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                };
                let fg = if active {
                    crate::ui::rgba_u8(255, 255, 255, 1.0)
                } else if snap.aap_connected {
                    theme.text_primary
                } else {
                    theme.text_muted
                };
                let label = format!("{lvl}%");
                unsafe {
                    draw_rounded_card(rt, rc, 6.0, bg, theme.card_border);
                    draw_str(rt, &self.fmt_small_center, &label, rc, fg);
                }
            }
        }

        let nc_hint = if snap.aap_connected && !is_closed && ui.pending_listening_mode.is_some() {
            match cfg.language {
                Language::Ru => "Ждём подтверждения AirPods…",
                Language::En => "Waiting for AirPods to confirm…",
            }.to_string()
        } else if snap.aap_connected && !is_closed && ui.mode_timeout.is_some_and(|timeout| {
            snap.listening_mode_at.is_none_or(|at| at < timeout)
        }) {
            match cfg.language {
                Language::Ru => "AirPods не подтвердили смену режима",
                Language::En => "AirPods did not confirm the change",
            }.to_string()
        } else if show_adaptive {
            s.h2_adaptive_level.to_string()
        } else if is_closed {
            s.nc_case_closed_hint.to_string()
        } else if snap.aap_connected {
            if !snap.any_in_ear() {
                nc_off_head_hint(cfg.language, caps.is_over_ear).to_string()
            } else if !snap.both_in_ear() && snap.one_bud_anc == Some(false) {
                format!(
                    "{} · {}",
                    s.nc_one_bud_hint,
                    listening_mode_label(cfg.language, snap.listening_mode)
                )
            } else {
                format!(
                    "AAP L2CAP 0x1001 · {}",
                    listening_mode_label(cfg.language, snap.listening_mode)
                )
            }
        } else {
            s.aap_phase2_hint.to_string()
        };
        unsafe {
            draw_str(
                rt,
                &self.fmt_small,
                &nc_hint,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: if show_adaptive { 296.0 } else { 272.0 },
                    right: w_dip - pad - 12.0,
                    bottom: if show_adaptive { 311.0 } else { 288.0 },
                },
                theme.text_muted,
            );
        }
        }

        // 2x2 Quick Feature Toggle Tiles (compact layout without redundant Windows volume slider)
        let tile_gap = if show_adaptive { 6.0 } else { 8.0 };
        let tile_w = (w_dip - pad * 2.0 - tile_gap) * 0.5;
        let tile_h = if show_adaptive { 39.0 } else { 44.0 };
        let tiles_top = if snap.model == AirPodsModel::BeatsSolo4 {
            100.0
        } else if !show_nc_card {
            212.0
        } else if show_adaptive {
            322.0
        } else {
            304.0
        };
        let mut toggles: Vec<(&str, String, bool, UiAction)> = Vec::new();
        if caps.has_ear_detection {
            toggles.push((
                s.auto_pause,
                auto_pause_label_for(cfg.language, cfg.auto_pause, caps.is_over_ear).to_string(),
                cfg.auto_pause != AutoPauseMode::Off,
                UiAction::CycleAutoPause,
            ));
        }
        toggles.push((
            s.anti_hfp,
            if cfg.anti_hfp_guard {
                if snap.hfp_guard_blocked_count > 0 {
                    format!("{} ({})", s.enabled, snap.hfp_guard_blocked_count)
                } else {
                    s.enabled.to_string()
                }
            } else {
                s.disabled.to_string()
            },
            cfg.anti_hfp_guard,
            UiAction::ToggleAntiHfp,
        ));
        if caps.has_case {
            toggles.push((
                s.case_popup,
                if cfg.case_popup {
                    s.enabled.to_string()
                } else {
                    s.disabled.to_string()
                },
                cfg.case_popup,
                UiAction::ToggleCasePopup,
            ));
        }
        toggles.push((
            s.keep_alive,
            if cfg.keep_alive {
                s.enabled.to_string()
            } else {
                s.disabled.to_string()
            },
            cfg.keep_alive,
            UiAction::ToggleKeepAlive,
        ));

        for (i, (title, val, on, action)) in toggles.into_iter().enumerate() {
            let col = (i % 2) as f32;
            let row = (i / 2) as f32;
            let rc = D2D_RECT_F {
                left: pad + col * (tile_w + tile_gap),
                top: tiles_top + row * (tile_h + tile_gap),
                right: pad + col * (tile_w + tile_gap) + tile_w,
                bottom: tiles_top + row * (tile_h + tile_gap) + tile_h,
            };
            let idx = push_hit(ui, rc, action);
            let hovered = prev_hover == Some(idx);
            let bg = if on {
                with_alpha(theme.accent, if hovered { 0.24 } else { 0.16 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            let border = if on {
                with_alpha(theme.accent_light, 0.45)
            } else {
                theme.card_border
            };
            unsafe {
                draw_rounded_card(rt, rc, 9.0, bg, border);
                draw_str(
                    rt,
                    &self.fmt_body,
                    title,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 4.0,
                        right: rc.right - 10.0,
                        bottom: rc.top + 24.0,
                    },
                    theme.text_primary,
                );
                draw_str(
                    rt,
                    &self.fmt_small,
                    &val,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 22.0,
                        right: rc.right - 10.0,
                        bottom: rc.bottom - 4.0,
                    },
                    if on {
                        theme.accent_light
                    } else {
                        theme.text_muted
                    },
                );
            }
        }

        // Beats Solo 4: Motion controls also live on Overview, so every
        // Solo 4 feature fits in one tab.
        if snap.model == AirPodsModel::BeatsSolo4 {
            unsafe {
                self.render_motion_master(
                    rt,
                    w_dip,
                    snap,
                    studio,
                    cfg,
                    theme,
                    ui,
                    prev_hover,
                    154.0,
                    44.0,
                );
                self.render_motion_card(
                    rt,
                    w_dip,
                    snap,
                    studio,
                    cfg,
                    theme,
                    ui,
                    prev_hover,
                    204.0,
                );
            }
        }

        // Find My Earbud (Left / Right WASAPI chime routed strictly to AirPods)
        let find_top = 414.0;
        let find_h = 34.0;
        let find_gap = 8.0;
        let find_w = (w_dip - pad * 2.0 - find_gap) * 0.5;
        let find_enabled = snap.audio_endpoint_active;
        let find_items = [
            (ChimeSide::Left, s.find_left, s.find_stop_left),
            (ChimeSide::Right, s.find_right, s.find_stop_right),
        ];
        if !caps.is_over_ear {
        for (i, (side, idle_lbl, stop_lbl)) in find_items.into_iter().enumerate() {
            let rc = D2D_RECT_F {
                left: pad + i as f32 * (find_w + find_gap),
                top: find_top,
                right: pad + i as f32 * (find_w + find_gap) + find_w,
                bottom: find_top + find_h,
            };
            let idx = push_hit(ui, rc, UiAction::ToggleFindBud(side));
            let playing = ui.active_chime == Some(side);
            let hovered = (find_enabled || playing) && prev_hover == Some(idx);
            let bg = if playing {
                with_alpha(theme.amber, if hovered { 0.34 } else { 0.24 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            let border = if playing {
                with_alpha(theme.amber, 0.65)
            } else {
                theme.card_border
            };
            let fg = if playing {
                theme.amber
            } else if find_enabled {
                theme.text_primary
            } else {
                theme.text_muted
            };
            unsafe {
                draw_rounded_card(rt, rc, 8.0, bg, border);
                draw_str(
                    rt,
                    &self.fmt_small_center,
                    if playing { stop_lbl } else { idle_lbl },
                    rc,
                    fg,
                );
            }
        }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_h2_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);
        let caps = snap.model.capabilities();
        let tiles_top = 104.0;

        // 2. 2x3 AirPods H2 Hardware Feature Tiles
        let opt_lbl = |opt: Option<bool>| match opt {
            Some(true) => s.enabled,
            Some(false) => s.disabled,
            None => "—",
        };
        let mic_pinned = matches!(
            snap.mic_mode,
            Some(MicMode::AlwaysLeft | MicMode::AlwaysRight)
        );
        let tiles = [
            (
                s.h2_one_bud_anc,
                opt_lbl(snap.one_bud_anc),
                snap.one_bud_anc == Some(true),
                snap.aap_connected,
                UiAction::ToggleOneBudAnc,
            ),
            (
                s.h2_unified_mode,
                if cfg.unified_noise_mode {
                    s.enabled
                } else {
                    s.disabled
                },
                cfg.unified_noise_mode,
                true,
                UiAction::ToggleUnifiedNoiseMode,
            ),
            (
                s.h2_conv_awareness,
                opt_lbl(snap.conversation_awareness),
                snap.conversation_awareness == Some(true),
                snap.aap_connected,
                UiAction::ToggleConversationAwareness,
            ),
            (
                s.h2_pers_volume,
                opt_lbl(snap.personalized_volume),
                snap.personalized_volume == Some(true),
                snap.aap_connected,
                UiAction::TogglePersonalizedVolume,
            ),
            (
                s.h2_swipe_volume,
                opt_lbl(snap.swipe_volume),
                snap.swipe_volume == Some(true),
                snap.aap_connected,
                UiAction::ToggleSwipeVolume,
            ),
            (
                s.h2_mic_mode,
                mic_mode_label(cfg.language, snap.mic_mode),
                mic_pinned,
                snap.aap_connected,
                UiAction::CycleMicMode,
            ),
        ];

        let tile_gap = 6.0;
        let tile_w = (w_dip - pad * 2.0 - tile_gap) * 0.5;
        let tile_h = 40.0;
        for (i, (title, val, on, available, action)) in tiles.into_iter().enumerate() {
            let col = (i % 2) as f32;
            let row = (i / 2) as f32;
            let rc = D2D_RECT_F {
                left: pad + col * (tile_w + tile_gap),
                top: tiles_top + row * (tile_h + tile_gap),
                right: pad + col * (tile_w + tile_gap) + tile_w,
                bottom: tiles_top + row * (tile_h + tile_gap) + tile_h,
            };
            let caps=snap.model.capabilities();
            let available=available && match action {
                UiAction::ToggleOneBudAnc | UiAction::ToggleUnifiedNoiseMode | UiAction::CycleMicMode => {
                    caps.has_anc && !caps.is_over_ear
                }
                UiAction::ToggleConversationAwareness => caps.has_conversation_awareness,
                UiAction::TogglePersonalizedVolume => caps.has_personalized_volume,
                UiAction::ToggleSwipeVolume => caps.has_swipe_volume,
                _=>true,
            };
            let hovered = available && prev_hover == Some(push_hit(ui,rc,action));
            let bg = if on && available {
                with_alpha(theme.accent, if hovered { 0.28 } else { 0.18 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            let border = if on && available {
                with_alpha(theme.accent_light, 0.45)
            } else {
                theme.card_border
            };
            unsafe {
                draw_rounded_card(rt, rc, 9.0, bg, border);
                draw_str(
                    rt,
                    &self.fmt_body,
                    title,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 3.0,
                        right: rc.right - 10.0,
                        bottom: rc.top + 21.0,
                    },
                    if available {
                        theme.text_primary
                    } else {
                        theme.text_muted
                    },
                );
                draw_str(
                    rt,
                    &self.fmt_small,
                    val,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 20.0,
                        right: rc.right - 10.0,
                        bottom: rc.bottom - 3.0,
                    },
                    if on && available {
                        theme.accent_light
                    } else {
                        theme.text_muted
                    },
                );
            }
        }

        if caps.has_stem_controls {
        // 2b. Stem Press-and-Hold Listening Mode Cycle (AAP 0x1A)
        let cycle_card = D2D_RECT_F {
            left: pad,
            top: 242.0,
            right: w_dip - pad,
            bottom: 300.0,
        };
        let cycle_enabled = snap.aap_connected && snap.model.capabilities().has_anc;
        let cycle_mask = snap.listening_mode_cycle.unwrap_or(0);
        unsafe {
            draw_rounded_card(rt, cycle_card, 9.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_small,
                s.h2_cycle_title,
                D2D_RECT_F {
                    left: cycle_card.left + 12.0,
                    top: 246.0,
                    right: cycle_card.right - 12.0,
                    bottom: 262.0,
                },
                if cycle_enabled {
                    theme.text_secondary
                } else {
                    theme.text_muted
                },
            );
        }
        let cycle_items = [
            (s.mode_off, CYCLE_OFF),
            (s.mode_anc, CYCLE_ANC),
            (s.mode_transparency, CYCLE_TRANSPARENCY),
            (s.mode_adaptive, CYCLE_ADAPTIVE),
        ];
        let cyc_gap = 6.0;
        let cyc_w = (cycle_card.right - cycle_card.left - 24.0 - cyc_gap * 3.0) / 4.0;
        for (i, (label, bit)) in cycle_items.into_iter().enumerate() {
            let rc = D2D_RECT_F {
                left: cycle_card.left + 12.0 + i as f32 * (cyc_w + cyc_gap),
                top: 266.0,
                right: cycle_card.left + 12.0 + i as f32 * (cyc_w + cyc_gap) + cyc_w,
                bottom: 292.0,
            };
            let idx = push_hit(ui, rc, UiAction::ToggleCycleModeBit(bit));
            let active = cycle_enabled && (cycle_mask & bit) != 0;
            let hovered = cycle_enabled && prev_hover == Some(idx);
            let bg = if active {
                with_alpha(theme.accent, if hovered { 0.90 } else { 0.78 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.pill_bg
            };
            let fg = if active {
                crate::ui::rgba_u8(255, 255, 255, 1.0)
            } else if cycle_enabled {
                theme.text_primary
            } else {
                theme.text_muted
            };
            unsafe {
                draw_rounded_card(rt, rc, 6.0, bg, theme.card_border);
                draw_str(rt, &self.fmt_small_center, label, rc, fg);
            }
        }

        // 2c. Stem Press Speed (0x17) & Press-and-Hold Duration (0x18)
        let stem_items = [
            (
                s.h2_click_speed,
                click_speed_label(cfg.language, snap.click_speed),
                snap.click_speed
                    .is_some_and(|v| v != airpods_protocol::ClickSpeed::Default),
                UiAction::CycleClickSpeed,
            ),
            (
                s.h2_hold_duration,
                hold_duration_label(cfg.language, snap.hold_duration),
                snap.hold_duration
                    .is_some_and(|v| v != airpods_protocol::HoldDuration::Default),
                UiAction::CycleHoldDuration,
            ),
        ];
        for (i, (title, val, custom, action)) in stem_items.into_iter().enumerate() {
            let rc = D2D_RECT_F {
                left: pad + i as f32 * (tile_w + tile_gap),
                top: 306.0,
                right: pad + i as f32 * (tile_w + tile_gap) + tile_w,
                bottom: 344.0,
            };
            let idx = push_hit(ui, rc, action);
            let hovered = snap.aap_connected && prev_hover == Some(idx);
            let bg = if custom && snap.aap_connected {
                with_alpha(theme.accent, if hovered { 0.28 } else { 0.18 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.card_bg
            };
            let border = if custom && snap.aap_connected {
                with_alpha(theme.accent_light, 0.45)
            } else {
                theme.card_border
            };
            unsafe {
                draw_rounded_card(rt, rc, 8.0, bg, border);
                draw_str(
                    rt,
                    &self.fmt_small,
                    title,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 3.0,
                        right: rc.right - 10.0,
                        bottom: rc.top + 19.0,
                    },
                    if snap.aap_connected {
                        theme.text_primary
                    } else {
                        theme.text_muted
                    },
                );
                draw_str(
                    rt,
                    &self.fmt_small,
                    val,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top + 18.0,
                        right: rc.right - 10.0,
                        bottom: rc.bottom - 3.0,
                    },
                    if custom && snap.aap_connected {
                        theme.accent_light
                    } else {
                        theme.text_muted
                    },
                );
            }
        }

        }

        // 2d. H2 Tone Volume (0x1F) + Charging Case Sounds (0x31)
        if caps.has_tone_volume || caps.has_case {
        let sound_card = D2D_RECT_F {
            left: pad,
            top: 350.0,
            right: w_dip - pad,
            bottom: 412.0,
        };
        let cs_btn = D2D_RECT_F {
            left: sound_card.right - 134.0,
            top: 354.0,
            right: sound_card.right - 10.0,
            bottom: 376.0,
        };
        let cs_idx = if caps.has_case {
            push_hit(ui, cs_btn, UiAction::ToggleCaseSounds)
        } else {
            usize::MAX
        };
        let cs_on = snap.case_sounds == Some(true);
        let cs_hover = snap.aap_connected && prev_hover == Some(cs_idx);
        let cs_lbl = format!(
            "{}: {}",
            s.h2_case_sounds,
            match snap.case_sounds {
                Some(true) => s.enabled,
                Some(false) => s.disabled,
                None => "—",
            }
        );
        let tone_title = match snap.tone_volume {
            Some(v) => format!("{} · {v}%", s.h2_tone_volume),
            None => s.h2_tone_volume.to_string(),
        };
        unsafe {
            draw_rounded_card(rt, sound_card, 9.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_small,
                &tone_title,
                D2D_RECT_F {
                    left: sound_card.left + 12.0,
                    top: 355.0,
                    right: if caps.has_case {
                        cs_btn.left - 6.0
                    } else {
                        sound_card.right - 12.0
                    },
                    bottom: 374.0,
                },
                if snap.aap_connected {
                    theme.text_secondary
                } else {
                    theme.text_muted
                },
            );
            if caps.has_case {
                draw_rounded_card(
                    rt,
                    cs_btn,
                    6.0,
                    if cs_on && snap.aap_connected {
                        with_alpha(theme.accent, if cs_hover { 0.30 } else { 0.18 })
                    } else if cs_hover {
                        theme.card_bg_hover
                    } else {
                        theme.pill_bg
                    },
                    if cs_on && snap.aap_connected {
                        with_alpha(theme.accent_light, 0.45)
                    } else {
                        theme.card_border
                    },
                );
                draw_str(
                    rt,
                    &self.fmt_small_center,
                    &cs_lbl,
                    cs_btn,
                    if cs_on && snap.aap_connected {
                        theme.accent_light
                    } else if snap.aap_connected {
                        theme.text_primary
                    } else {
                        theme.text_muted
                    },
                );
            }
        }
        let tone_steps = [20u8, 50, 80, 100];
        let tone_gap = 6.0;
        let tone_w = (sound_card.right - sound_card.left - 24.0 - tone_gap * 3.0) / 4.0;
        for (i, &pct) in tone_steps.iter().enumerate() {
            let rc = D2D_RECT_F {
                left: sound_card.left + 12.0 + i as f32 * (tone_w + tone_gap),
                top: 381.0,
                right: sound_card.left + 12.0 + i as f32 * (tone_w + tone_gap) + tone_w,
                bottom: 405.0,
            };
            let idx = push_hit(ui, rc, UiAction::SetToneVolume(pct));
            let active = snap.aap_connected
                && snap.tone_volume.is_some_and(|v| v.abs_diff(pct) <= 14);
            let hovered = snap.aap_connected && prev_hover == Some(idx);
            let bg = if active {
                with_alpha(theme.accent, if hovered { 0.90 } else { 0.78 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.pill_bg
            };
            let fg = if active {
                crate::ui::rgba_u8(255, 255, 255, 1.0)
            } else if snap.aap_connected {
                theme.text_primary
            } else {
                theme.text_muted
            };
            let lbl = format!("{pct}%");
            unsafe {
                draw_rounded_card(rt, rc, 6.0, bg, theme.card_border);
                draw_str(rt, &self.fmt_small_center, &lbl, rc, fg);
            }
        }

        }

        // 3. 1-Click Safe / Game Mode Toggle Row
        let safe_top = 418.0;
        let safe_rc = D2D_RECT_F {
            left: pad,
            top: safe_top,
            right: w_dip - pad,
            bottom: safe_top + 38.0,
        };
        let safe_idx = push_hit(ui, safe_rc, UiAction::ToggleSafeMode);
        let safe_hover = prev_hover == Some(safe_idx);
        let safe_bg = if snap.safe_mode {
            with_alpha(theme.amber, if safe_hover { 0.26 } else { 0.18 })
        } else if safe_hover {
            theme.card_bg_hover
        } else {
            theme.card_bg
        };
        let safe_badge = if snap.safe_mode {
            s.h2_safe_active
        } else if snap.aap_connected {
            s.h2_safe_off
        } else {
            "—"
        };
        unsafe {
            draw_rounded_card(
                rt,
                safe_rc,
                9.0,
                safe_bg,
                if snap.safe_mode {
                    with_alpha(theme.amber, 0.5)
                } else {
                    theme.card_border
                },
            );
            draw_str(
                rt,
                &self.fmt_body,
                s.h2_safe_mode,
                D2D_RECT_F {
                    left: safe_rc.left + 12.0,
                    top: safe_rc.top,
                    right: safe_rc.right - 120.0,
                    bottom: safe_rc.bottom,
                },
                theme.text_primary,
            );
            draw_str(
                rt,
                &self.fmt_small,
                safe_badge,
                D2D_RECT_F {
                    left: safe_rc.right - 118.0,
                    top: safe_rc.top,
                    right: safe_rc.right - 10.0,
                    bottom: safe_rc.bottom,
                },
                if snap.safe_mode {
                    theme.amber
                } else if snap.aap_connected {
                    theme.green
                } else {
                    theme.text_muted
                },
            );

            let fw_txt = snap.firmware_version.as_deref().unwrap_or("—");
            let model_num = snap
                .model_number
                .as_deref()
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            let meta_line = format!(
                "PID 0x{:04X}{model_num} · FW {fw_txt} · {}",
                snap.model.product_id(),
                if snap.aap_connected {
                    "AAP 0x1001"
                } else {
                    "BLE"
                }
            );
            draw_str(
                rt,
                &self.fmt_small,
                &meta_line,
                D2D_RECT_F {
                    left: pad + 4.0,
                    top: safe_top + 43.0,
                    right: w_dip - pad - 4.0,
                    bottom: safe_top + 60.0,
                },
                theme.text_muted,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_settings_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        audio: &AudioStatusSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);

        // Widget Style 3-segment selector
        let style_card = D2D_RECT_F {
            left: pad,
            top: 104.0,
            right: w_dip - pad,
            bottom: 166.0,
        };
        unsafe {
            draw_rounded_card(rt, style_card, 10.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_section,
                s.widget_style,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 108.0,
                    right: w_dip - pad - 12.0,
                    bottom: 126.0,
                },
                theme.text_primary,
            );
        }
        let styles = [WidgetMode::Compact, WidgetMode::Minimal, WidgetMode::Detailed];
        let sw = (style_card.right - style_card.left - 24.0 - 12.0) / 3.0;
        for (i, mode) in styles.iter().enumerate() {
            let rc = D2D_RECT_F {
                left: style_card.left + 12.0 + i as f32 * (sw + 6.0),
                top: 130.0,
                right: style_card.left + 12.0 + i as f32 * (sw + 6.0) + sw,
                bottom: 158.0,
            };
            let idx = push_hit(ui, rc, UiAction::SetWidgetMode(*mode));
            let active = cfg.widget_mode == *mode;
            let hovered = prev_hover == Some(idx);
            unsafe {
                draw_rounded_card(
                    rt,
                    rc,
                    7.0,
                    if active {
                        with_alpha(theme.accent, 0.85)
                    } else if hovered {
                        theme.card_bg_hover
                    } else {
                        theme.pill_bg
                    },
                    theme.card_border,
                );
                draw_str(
                    rt,
                    &self.fmt_small_center,
                    widget_mode_label(cfg.language, *mode),
                    rc,
                    if active {
                        crate::ui::rgba_u8(255, 255, 255, 1.0)
                    } else {
                        theme.text_primary
                    },
                );
            }
        }

        // Settings rows (5 compact rows: 172..352)
        let autostart_on = is_autostart_enabled();
        let mut rows: Vec<(&str, &str, bool, UiAction)> = Vec::new();
        if snap.model.capabilities().has_ear_detection {
            rows.push((
                s.mute_on_remove,
                auto_pause_label_for(
                    cfg.language,
                    cfg.mute_on_remove,
                    snap.model.capabilities().is_over_ear,
                ),
                cfg.mute_on_remove != AutoPauseMode::Off,
                UiAction::ToggleMuteOnRemove,
            ));
        }
        rows.push((
            s.low_battery_notify,
            if cfg.low_battery_notify {
                s.enabled
            } else {
                s.disabled
            },
            cfg.low_battery_notify,
            UiAction::ToggleLowBatteryNotify,
        ));
        rows.push((
            s.tray_icon,
            if cfg.show_tray_icon {
                s.enabled
            } else {
                s.disabled
            },
            cfg.show_tray_icon,
            UiAction::ToggleTrayIcon,
        ));
        rows.push((
            s.autostart,
            if autostart_on { s.enabled } else { s.disabled },
            autostart_on,
            UiAction::ToggleAutostart,
        ));
        rows.push((
            s.language,
            match cfg.language {
                Language::Ru => "Русский",
                Language::En => "English",
            },
            true,
            UiAction::ToggleLanguage,
        ));

        for (i, (label, val, accent_val, action)) in rows.into_iter().enumerate() {
            let y = 172.0 + i as f32 * 37.0;
            let rc = D2D_RECT_F {
                left: pad,
                top: y,
                right: w_dip - pad,
                bottom: y + 32.0,
            };
            let idx = push_hit(ui, rc, action);
            let hovered = prev_hover == Some(idx);
            unsafe {
                draw_rounded_card(
                    rt,
                    rc,
                    8.0,
                    if hovered {
                        theme.card_bg_hover
                    } else {
                        theme.card_bg
                    },
                    theme.card_border,
                );
                draw_str(
                    rt,
                    &self.fmt_body,
                    label,
                    D2D_RECT_F {
                        left: rc.left + 12.0,
                        top: rc.top,
                        right: rc.right - 92.0,
                        bottom: rc.bottom,
                    },
                    theme.text_primary,
                );
                draw_str(
                    rt,
                    &self.fmt_body_right,
                    val,
                    D2D_RECT_F {
                        left: rc.right - 88.0,
                        top: rc.top,
                        right: rc.right - 12.0,
                        bottom: rc.bottom,
                    },
                    if accent_val {
                        theme.accent_light
                    } else {
                        theme.text_muted
                    },
                );
            }
        }

        // Device Info & Diagnostics Card (360..478)
        let diag_card = D2D_RECT_F {
            left: pad,
            top: 360.0,
            right: w_dip - pad,
            bottom: 478.0,
        };
        let def_btn = D2D_RECT_F {
            left: diag_card.right - 102.0,
            top: 365.0,
            right: diag_card.right - 10.0,
            bottom: 387.0,
        };
        let rename_btn = D2D_RECT_F {
            left: def_btn.left - 62.0,
            top: 365.0,
            right: def_btn.left - 6.0,
            bottom: 387.0,
        };
        unsafe {
            draw_rounded_card(rt, diag_card, 10.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_section,
                s.diagnostics,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 366.0,
                    right: rename_btn.left - 6.0,
                    bottom: 386.0,
                },
                theme.text_primary,
            );
        }

        // Compact Rename button (AAP 0x1A)
        let rename_idx = push_hit(ui, rename_btn, UiAction::RenameDevice);
        let rename_hover = snap.aap_connected && prev_hover == Some(rename_idx);
        unsafe {
            draw_rounded_card(
                rt,
                rename_btn,
                6.0,
                if rename_hover {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                },
                theme.card_border,
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                s.rename_btn,
                rename_btn,
                if snap.aap_connected {
                    theme.text_primary
                } else {
                    theme.text_muted
                },
            );
        }

        // Compact 1-click Set Default Output button
        let def_idx = push_hit(ui, def_btn, UiAction::SetDefaultAudio);
        let def_hover = prev_hover == Some(def_idx);
        unsafe {
            draw_rounded_card(
                rt,
                def_btn,
                6.0,
                if audio.airpods_is_default_render {
                    with_alpha(theme.green, 0.16)
                } else if def_hover {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                },
                theme.card_border,
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                if audio.airpods_is_default_render {
                    s.default_audio_ok
                } else {
                    s.set_default_audio
                },
                def_btn,
                if audio.airpods_is_default_render {
                    theme.green
                } else {
                    theme.text_primary
                },
            );
        }

        let rssi_str = snap
            .rssi_dbm
            .map(|r| format!("{r} dBm"))
            .unwrap_or_else(|| "—".to_string());
        let age_str = snap
            .last_ble_age_secs
            .map(|a| format!("{a}s"))
            .unwrap_or_else(|| "—".to_string());
        let mic_str = audio.fallback_mic_name.as_deref().unwrap_or("—");
        let fw_str = snap.firmware_version.as_deref().unwrap_or("—");
        let model_num = snap.model_number.as_deref().unwrap_or("—");
        let case_sn = snap.case_serial.as_deref().unwrap_or("—");
        let left_sn = snap.left_serial.as_deref().unwrap_or("—");
        let right_sn = snap.right_serial.as_deref().unwrap_or("—");
        let session_str = if snap.safe_mode {
            s.diag_session_safe
        } else if snap.aap_connected {
            s.diag_session_active
        } else {
            s.diag_session_ble
        };

        let has_case = snap.model.capabilities().has_case;
        let serial_line = match (cfg.language, has_case) {
            (Language::Ru, true) => format!("FW: {fw_str} • SN чехла: {case_sn}"),
            (Language::En, true) => format!("FW: {fw_str} • Case SN: {case_sn}"),
            (Language::Ru, false) => format!("FW: {fw_str} • SN: {case_sn}"),
            (Language::En, false) => format!("FW: {fw_str} • Serial: {case_sn}"),
        };
        let solo4 = snap.model == AirPodsModel::BeatsSolo4;
        let model_display = snap
            .model_number
            .clone()
            .unwrap_or_else(|| snap.model.display_name().to_string());
        let first_line = if solo4 {
            format!(
                "PID: 0x{:04X} • {model_display}",
                snap.model.product_id()
            )
        } else {
            format!(
                "PID: 0x{:04X} • {model_num} • BLE: {rssi_str} ({age_str})",
                snap.model.product_id()
            )
        };
        let second_line = if solo4 {
            format!("AAP: {session_str} • {}: {mic_str}", s.diag_safe_mic)
        } else {
            format!(
                "AAP: {session_str} ({}) • {}: {mic_str}",
                if snap.aap_available {
                    s.diag_detected
                } else {
                    s.diag_not_seen
                },
                s.diag_safe_mic
            )
        };
        let mut lines: Vec<(bool, String)> = vec![
            (false, first_line),
            (false, second_line),
            (false, serial_line),
        ];
        if has_case {
            lines.push((true, format!("SN L: {left_sn} • R: {right_sn}")));
        }

        for (i, (tiny, line)) in lines.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let y = 393.0 + i as f32 * 20.0;
            unsafe {
                draw_str(
                    rt,
                    if *tiny { &self.fmt_tiny } else { &self.fmt_small },
                    line,
                    D2D_RECT_F {
                        left: pad + 12.0,
                        top: y,
                        right: w_dip - pad - 12.0,
                        bottom: y + 18.0,
                    },
                    theme.text_secondary,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_about_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);

        use crate::updates::{Check, is_checking, result};
        let ru = cfg.language == Language::Ru;
        let available = matches!(result(), Some(Check::Available(_)));
        let message = if is_checking() || result().is_none() {
            s.about_checking.to_owned()
        } else {
            match result() {
                Some(Check::Available(tag)) => if ru {
                    format!("Доступна новая версия {tag}")
                } else {
                    format!("Update available   {tag}")
                },
                Some(Check::Current) => s.about_current.to_owned(),
                Some(Check::Unavailable) => s.about_unavailable.to_owned(),
                None => s.about_checking.to_owned(),
            }
        };
        // 1. About Header Card (100..194)
        let head_card = D2D_RECT_F {
            left: pad,
            top: 100.0,
            right: w_dip - pad,
            bottom: 194.0,
        };
        let ver_pill = D2D_RECT_F {
            left: head_card.right - 58.0,
            top: 107.0,
            right: head_card.right - 10.0,
            bottom: 127.0,
        };
        unsafe {
            draw_rounded_card(rt, head_card, 10.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_section,
                s.about_title,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 107.0,
                    right: ver_pill.left - 8.0,
                    bottom: 127.0,
                },
                theme.text_primary,
            );
            draw_rounded_card(
                rt,
                ver_pill,
                6.0,
                with_alpha(theme.accent, 0.22),
                with_alpha(theme.accent, 0.45),
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                APP_VERSION,
                ver_pill,
                theme.accent_light,
            );
            draw_str(
                rt,
                if available { &self.fmt_section } else { &self.fmt_hint_wrap },
                &message,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 130.0,
                    right: head_card.right - 12.0,
                    bottom: 160.0,
                },
                if available { theme.text_primary } else { theme.text_secondary },
            );
        }

        // GitHub + update check buttons (162..186)
        let btn_w = (head_card.right - head_card.left - 24.0 - 8.0) / 2.0;
        let github_rc = D2D_RECT_F {
            left: head_card.left + 12.0,
            top: 162.0,
            right: head_card.left + 12.0 + btn_w,
            bottom: 186.0,
        };
        let github_idx = push_hit(ui, github_rc, UiAction::OpenUrl(GITHUB_URL));
        let github_hover = prev_hover == Some(github_idx);
        unsafe {
            draw_rounded_card(
                rt,
                github_rc,
                6.0,
                if github_hover {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                },
                theme.card_border,
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                s.about_github,
                github_rc,
                theme.text_primary,
            );
        }

        let check_rc = D2D_RECT_F {
            left: github_rc.right + 8.0,
            top: 162.0,
            right: github_rc.right + 8.0 + btn_w,
            bottom: 186.0,
        };
        let check_action = if available {
            UiAction::OpenUrl(RELEASES_URL)
        } else {
            UiAction::CheckUpdates
        };
        let check_idx = push_hit(ui, check_rc, check_action);
        let check_hover = prev_hover == Some(check_idx);
        unsafe {
            draw_rounded_card(
                rt,
                check_rc,
                6.0,
                if available {
                    with_alpha(theme.accent, if check_hover { 0.44 } else { 0.26 })
                } else if check_hover {
                    theme.card_bg_hover
                } else {
                    theme.pill_bg
                },
                if available {
                    theme.accent
                } else {
                    theme.card_border
                },
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                if available {
                    s.about_download
                } else {
                    s.about_check_updates
                },
                check_rc,
                theme.text_primary,
            );
        }

        // 2. Support the Project / Donations Card (202..482)
        let sup_card = D2D_RECT_F {
            left: pad,
            top: 202.0,
            right: w_dip - pad,
            bottom: 482.0,
        };
        unsafe {
            draw_rounded_card(rt, sup_card, 10.0, theme.card_bg, theme.card_border);
            draw_str(
                rt,
                &self.fmt_section,
                s.about_support_title,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 209.0,
                    right: sup_card.right - 12.0,
                    bottom: 229.0,
                },
                theme.text_primary,
            );
            draw_str(
                rt,
                &self.fmt_hint_wrap,
                s.about_support_desc,
                D2D_RECT_F {
                    left: pad + 12.0,
                    top: 230.0,
                    right: sup_card.right - 12.0,
                    bottom: 258.0,
                },
                theme.text_secondary,
            );
        }

        let now = std::time::Instant::now();
        for (i, (coin, addr)) in DONATION_WALLETS.iter().enumerate() {
            let y = 262.0 + i as f32 * 54.0;
            let row = D2D_RECT_F {
                left: sup_card.left + 10.0,
                top: y,
                right: sup_card.right - 10.0,
                bottom: y + 48.0,
            };
            let copy_btn = D2D_RECT_F {
                left: row.right - 72.0,
                top: y + 11.0,
                right: row.right - 8.0,
                bottom: y + 37.0,
            };
            let idx = push_hit(ui, row, UiAction::CopyWallet(i));
            let hovered = prev_hover == Some(idx);
            let just_copied = ui
                .copied_wallet
                .is_some_and(|(ci, ts)| ci == i && now.saturating_duration_since(ts).as_secs_f32() < 2.5);
            unsafe {
                draw_rounded_card(
                    rt,
                    row,
                    8.0,
                    if hovered {
                        theme.card_bg_hover
                    } else {
                        theme.pill_bg
                    },
                    if just_copied {
                        with_alpha(theme.green, 0.55)
                    } else {
                        theme.card_border
                    },
                );
                draw_str(
                    rt,
                    &self.fmt_body,
                    coin,
                    D2D_RECT_F {
                        left: row.left + 10.0,
                        top: y + 5.0,
                        right: copy_btn.left - 8.0,
                        bottom: y + 23.0,
                    },
                    theme.text_primary,
                );
                draw_str(
                    rt,
                    &self.fmt_tiny,
                    addr,
                    D2D_RECT_F {
                        left: row.left + 10.0,
                        top: y + 24.0,
                        right: copy_btn.left - 8.0,
                        bottom: y + 43.0,
                    },
                    theme.text_muted,
                );
                draw_rounded_card(
                    rt,
                    copy_btn,
                    6.0,
                    if just_copied {
                        with_alpha(theme.green, 0.22)
                    } else if hovered {
                        with_alpha(theme.accent, 0.28)
                    } else {
                        theme.card_bg
                    },
                    if just_copied {
                        with_alpha(theme.green, 0.65)
                    } else {
                        theme.card_border
                    },
                );
                draw_str(
                    rt,
                    &self.fmt_small_center,
                    if just_copied {
                        s.about_copied
                    } else {
                        s.about_copy
                    },
                    copy_btn,
                    if just_copied {
                        theme.green
                    } else {
                        theme.text_primary
                    },
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_studio_tab(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        studio: &StudioSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);
        let has_hd_mic = snap.model.capabilities().has_hd_mic;
        let running = studio.phase == StudioPhase::Running;

        // 1. Master Power Card at TOP (top: 102..146)
        unsafe {
            self.render_motion_master(
                rt,
                w_dip,
                snap,
                studio,
                cfg,
                theme,
                ui,
                prev_hover,
                102.0,
                44.0,
            );
        }

        let inner_w = (w_dip - pad * 2.0) - 20.0;
        let gap = 6.0;

        // Pill helper: when disabled (e.g. Studio is OFF), stays dark and subtly dimmed.
        let draw_pill = |rc: D2D_RECT_F,
                         label: &str,
                         on: bool,
                         enabled: bool,
                         idx: usize| unsafe {
            let hovered = enabled && prev_hover == Some(idx);
            let bg = if !enabled {
                with_alpha(theme.pill_bg, theme.pill_bg.a * 0.45)
            } else if on {
                with_alpha(theme.accent, if hovered { 0.88 } else { 0.72 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.pill_bg
            };
            let fg = if !enabled {
                with_alpha(theme.text_muted, 0.55)
            } else if on {
                crate::ui::rgba_u8(255, 255, 255, 1.0)
            } else {
                theme.text_primary
            };
            draw_rounded_card(
                rt,
                rc,
                7.0,
                bg,
                if enabled {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.55)
                },
            );
            draw_str(rt, &self.fmt_small_center, label, rc, fg);
        };

        // 2. Optional HD Microphone Card (top: 152..242) — locked & dimmed when Studio is OFF
        let mic_card = D2D_RECT_F {
            left: pad,
            top: 152.0,
            right: w_dip - pad,
            bottom: 242.0,
        };
        if has_hd_mic {
        unsafe {
            draw_rounded_card(
                rt,
                mic_card,
                10.0,
                if running {
                    theme.card_bg
                } else {
                    with_alpha(theme.card_bg, theme.card_bg.a * 0.55)
                },
                if running {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.6)
                },
            );
        }

        let mic_btn = D2D_RECT_F {
            left: mic_card.left + 10.0,
            top: 160.0,
            right: mic_card.left + 10.0 + inner_w * 0.50 - gap * 0.5,
            bottom: 189.0,
        };
        let clean_btn = D2D_RECT_F {
            left: mic_btn.right + gap,
            top: 160.0,
            right: mic_card.right - 10.0,
            bottom: 189.0,
        };

        let mic_on = running && studio.active_mic;
        let mic_idx = if running {
            push_hit(ui, mic_btn, UiAction::StudioToggleMic)
        } else {
            push_hit(ui, mic_btn, UiAction::StudioLockedInfo)
        };
        let clean_idx = if mic_on {
            push_hit(ui, clean_btn, UiAction::StudioToggleClean)
        } else if !running {
            push_hit(ui, clean_btn, UiAction::StudioLockedInfo)
        } else {
            push_hit(ui, clean_btn, UiAction::StudioLevelMeter)
        };

        draw_pill(mic_btn, s.studio_mic, mic_on, running, mic_idx);
        draw_pill(
            clean_btn,
            s.studio_clean,
            mic_on && studio.active_clean,
            mic_on,
            clean_idx,
        );

        // Live voice level bar (195..209)
        let meter_row = D2D_RECT_F {
            left: mic_card.left + 10.0,
            top: 194.0,
            right: mic_card.right - 10.0,
            bottom: 209.0,
        };
        let _ = push_hit(
            ui,
            meter_row,
            if running {
                UiAction::StudioLevelMeter
            } else {
                UiAction::StudioLockedInfo
            },
        );
        let meter_bg = D2D_RECT_F {
            left: mic_card.left + 64.0,
            top: 198.0,
            right: mic_card.right - 10.0,
            bottom: 206.0,
        };
        unsafe {
            draw_str(
                rt,
                &self.fmt_small,
                s.studio_level,
                D2D_RECT_F {
                    left: mic_card.left + 10.0,
                    top: 194.0,
                    right: meter_bg.left - 4.0,
                    bottom: 210.0,
                },
                if mic_on {
                    theme.text_secondary
                } else {
                    with_alpha(theme.text_muted, 0.55)
                },
            );
            draw_rounded_card(rt, meter_bg, 4.0, theme.pill_bg, theme.card_border);
            let norm = (studio.mic_peak.max(0.0).sqrt() * 1.6).clamp(0.0, 1.0);
            if mic_on && norm > 0.01 && !studio.mic_muted {
                let fill_rc = D2D_RECT_F {
                    left: meter_bg.left,
                    top: meter_bg.top,
                    right: meter_bg.left + (meter_bg.right - meter_bg.left) * norm,
                    bottom: meter_bg.bottom,
                };
                let bar_col = if norm > 0.85 {
                    theme.amber
                } else {
                    theme.green
                };
                draw_rounded_card(rt, fill_rc, 4.0, bar_col, bar_col);
            }
        }

        // Bottom row of Mic card: route / external-mic battery note + Mute button
        let mute_rc = D2D_RECT_F {
            left: mic_card.right - 78.0,
            top: 213.0,
            right: mic_card.right - 10.0,
            bottom: 235.0,
        };
        let mute_idx = if mic_on {
            push_hit(ui, mute_rc, UiAction::StudioToggleMute)
        } else if !running {
            push_hit(ui, mute_rc, UiAction::StudioLockedInfo)
        } else {
            usize::MAX
        };
        unsafe {
            let mic_sub = if mic_on && studio.mic_muted {
                "● MUTE"
            } else if mic_on {
                s.studio_mic_hint
            } else {
                s.studio_mic_off_hint
            };
            draw_str(
                rt,
                &self.fmt_small,
                mic_sub,
                D2D_RECT_F {
                    left: mic_card.left + 10.0,
                    top: 214.0,
                    right: mute_rc.left - 6.0,
                    bottom: 235.0,
                },
                if mic_on && studio.mic_muted {
                    theme.amber
                } else if mic_on {
                    theme.text_secondary
                } else {
                    theme.text_muted
                },
            );
            let mute_hover = mic_on && prev_hover == Some(mute_idx);
            let mute_bg = if mic_on && studio.mic_muted {
                with_alpha(theme.amber, if mute_hover { 0.42 } else { 0.28 })
            } else if mute_hover {
                theme.card_bg_hover
            } else if mic_on {
                theme.pill_bg
            } else {
                with_alpha(theme.pill_bg, theme.pill_bg.a * 0.45)
            };
            draw_rounded_card(
                rt,
                mute_rc,
                6.0,
                mute_bg,
                if mic_on {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.55)
                },
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                if mic_on && studio.mic_muted {
                    s.studio_unmute
                } else {
                    s.studio_mute
                },
                mute_rc,
                if mic_on {
                    theme.text_primary
                } else {
                    with_alpha(theme.text_muted, 0.55)
                },
            );
        }
        }

        // 3. Head Tracking & Spatial Card (below the optional HD Mic card)
        unsafe {
            self.render_motion_card(
                rt,
                w_dip,
                snap,
                studio,
                cfg,
                theme,
                ui,
                prev_hover,
                if has_hd_mic { 248.0 } else { 152.0 },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_motion_master(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        studio: &StudioSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
        top: f32,
        height: f32,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);
        let solo4 = snap.model == AirPodsModel::BeatsSolo4;
        let studio_title = if solo4 { s.motion_title } else { s.studio_title };
        let running = studio.phase == StudioPhase::Running;

        let master_card = D2D_RECT_F {
            left: pad,
            top,
            right: w_dip - pad,
            bottom: top + height,
        };
        let can_enable = snap.aap_connected && !snap.safe_mode;
        let master_clickable = match studio.phase {
            StudioPhase::Idle => can_enable,
            StudioPhase::Starting | StudioPhase::Running => true,
            StudioPhase::Stopping => false,
        };
        let power_btn = D2D_RECT_F {
            left: master_card.right - 102.0,
            top: master_card.top + 7.0,
            right: master_card.right - 10.0,
            bottom: master_card.top + 37.0,
        };
        let power_idx = if master_clickable {
            push_hit(ui, power_btn, UiAction::StudioToggleRun)
        } else {
            usize::MAX
        };
        let power_hover = master_clickable && prev_hover == Some(power_idx);

        let (sub_txt, sub_col, btn_txt, btn_bg, btn_fg) = match studio.phase {
            StudioPhase::Idle => (
                s.studio_off_sub,
                theme.text_muted,
                s.studio_enable,
                if can_enable {
                    with_alpha(theme.accent, if power_hover { 0.94 } else { 0.80 })
                } else {
                    theme.pill_bg
                },
                if can_enable {
                    crate::ui::rgba_u8(255, 255, 255, 1.0)
                } else {
                    theme.text_muted
                },
            ),
            StudioPhase::Starting => (
                s.studio_starting,
                theme.amber,
                s.studio_starting,
                with_alpha(theme.amber, 0.28),
                theme.text_primary,
            ),
            StudioPhase::Running => (
                s.studio_on_sub,
                theme.green,
                s.studio_disable,
                with_alpha(theme.red, if power_hover { 0.92 } else { 0.78 }),
                crate::ui::rgba_u8(255, 255, 255, 1.0),
            ),
            StudioPhase::Stopping => (
                s.studio_stopping,
                theme.amber,
                s.studio_stopping,
                theme.pill_bg,
                theme.text_muted,
            ),
        };
        unsafe {
            draw_rounded_card(
                rt,
                master_card,
                10.0,
                if running {
                    with_alpha(theme.green, 0.08)
                } else {
                    theme.card_bg
                },
                if running {
                    with_alpha(theme.green, 0.35)
                } else {
                    theme.card_border
                },
            );
            draw_str(
                rt,
                &self.fmt_body,
                studio_title,
                D2D_RECT_F {
                    left: master_card.left + 12.0,
                    top: master_card.top + 4.0,
                    right: power_btn.left - 8.0,
                    bottom: master_card.top + 22.0,
                },
                theme.text_primary,
            );
            draw_str(
                rt,
                &self.fmt_small,
                sub_txt,
                D2D_RECT_F {
                    left: master_card.left + 12.0,
                    top: master_card.top + 22.0,
                    right: power_btn.left - 8.0,
                    bottom: master_card.top + 40.0,
                },
                sub_col,
            );
            draw_rounded_card(rt, power_btn, 7.0, btn_bg, theme.card_border);
            draw_str(rt, &self.fmt_small_center, btn_txt, power_btn, btn_fg);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_motion_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        w_dip: f32,
        snap: &AirPodsSnapshot,
        studio: &StudioSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
        prev_hover: Option<usize>,
        top: f32,
    ) {
        let pad = 16.0;
        let s = tr(cfg.language);
        let solo4 = snap.model == AirPodsModel::BeatsSolo4;
        let running = studio.phase == StudioPhase::Running;
        let inner_w = (w_dip - pad * 2.0) - 20.0;
        let gap = 6.0;

        // Pill helper: when disabled (e.g. Studio is OFF), stays dark and subtly dimmed.
        let draw_pill = |rc: D2D_RECT_F,
                         label: &str,
                         on: bool,
                         enabled: bool,
                         idx: usize| unsafe {
            let hovered = enabled && prev_hover == Some(idx);
            let bg = if !enabled {
                with_alpha(theme.pill_bg, theme.pill_bg.a * 0.45)
            } else if on {
                with_alpha(theme.accent, if hovered { 0.88 } else { 0.72 })
            } else if hovered {
                theme.card_bg_hover
            } else {
                theme.pill_bg
            };
            let fg = if !enabled {
                with_alpha(theme.text_muted, 0.55)
            } else if on {
                crate::ui::rgba_u8(255, 255, 255, 1.0)
            } else {
                theme.text_primary
            };
            draw_rounded_card(
                rt,
                rc,
                7.0,
                bg,
                if enabled {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.55)
                },
            );
            draw_str(rt, &self.fmt_small_center, label, rc, fg);
        };

        // Head Tracking & Spatial Card (top .. top + 152), locked & dimmed when Studio is OFF.
        let head_card = D2D_RECT_F {
            left: pad,
            top,
            right: w_dip - pad,
            bottom: top + 152.0,
        };
        unsafe {
            draw_rounded_card(
                rt,
                head_card,
                10.0,
                if running {
                    theme.card_bg
                } else {
                    with_alpha(theme.card_bg, theme.card_bg.a * 0.55)
                },
                if running {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.6)
                },
            );
        }

        let third_w = (inner_w - gap * 2.0) / 3.0;
        let mode_items = [
            (
                s.studio_track,
                running && studio.active_tracking,
                UiAction::StudioToggleTrack,
            ),
            (
                s.studio_opentrack,
                running && studio.active_opentrack,
                UiAction::StudioToggleOpenTrack,
            ),
            (
                s.studio_spatial,
                running && studio.active_spatial,
                UiAction::StudioToggleSpatial,
            ),
        ];
        for (i, (lbl, on, act)) in mode_items.into_iter().enumerate() {
            let rc = D2D_RECT_F {
                left: head_card.left + 10.0 + i as f32 * (third_w + gap),
                top: head_card.top + 8.0,
                right: head_card.left + 10.0 + i as f32 * (third_w + gap) + third_w,
                bottom: head_card.top + 37.0,
            };
            let idx = if running {
                push_hit(ui, rc, act)
            } else {
                push_hit(ui, rc, UiAction::StudioLockedInfo)
            };
            draw_pill(rc, lbl, on, running, idx);
        }

        // Spatial Stage Width 5-step selector (unlocked when Spatial is active!)
        let spatial_on = running && studio.active_spatial;
        unsafe {
            draw_str(
                rt,
                &self.fmt_small,
                s.studio_width,
                D2D_RECT_F {
                    left: head_card.left + 10.0,
                    top: head_card.top + 43.0,
                    right: head_card.right - 10.0,
                    bottom: head_card.top + 59.0,
                },
                if spatial_on {
                    theme.text_secondary
                } else {
                    with_alpha(theme.text_muted, 0.55)
                },
            );
        }
        let steps = [50u8, 75, 100, 125, 150];
        let step_gap = 5.0;
        let step_w = (inner_w - step_gap * 4.0) / 5.0;
        for (i, &pct) in steps.iter().enumerate() {
            let rc = D2D_RECT_F {
                left: head_card.left + 10.0 + i as f32 * (step_w + step_gap),
                top: head_card.top + 62.0,
                right: head_card.left + 10.0 + i as f32 * (step_w + step_gap) + step_w,
                bottom: head_card.top + 86.0,
            };
            let idx = if spatial_on {
                push_hit(ui, rc, UiAction::StudioSetSpatialWidth(pct))
            } else if !running {
                push_hit(ui, rc, UiAction::StudioLockedInfo)
            } else {
                usize::MAX
            };
            let active = spatial_on && cfg.studio_spatial_width_pct.abs_diff(pct) <= 12;
            let lbl = format!("{pct}%");
            draw_pill(rc, &lbl, active, spatial_on, idx);
        }

        // Live Angles Readout + Recenter button (340..392)
        let track_on = running && studio.active_tracking;
        let angle_txt = if let Some([yaw, pitch, roll]) = studio.angles_deg {
            match cfg.language {
                Language::Ru => {
                    format!("Поворот {yaw:+.0}°  ·  Наклон {pitch:+.0}°  ·  Крен {roll:+.0}°")
                }
                Language::En => {
                    format!("Yaw {yaw:+.0}°  ·  Pitch {pitch:+.0}°  ·  Roll {roll:+.0}°")
                }
            }
        } else if track_on {
            s.studio_calibrating.to_string()
        } else {
            match cfg.language {
                Language::Ru => "Поворот —  ·  Наклон —  ·  Крен —".to_string(),
                Language::En => "Yaw —  ·  Pitch —  ·  Roll —".to_string(),
            }
        };
        let center_rc = D2D_RECT_F {
            left: head_card.right - 110.0,
            top: head_card.top + 119.0,
            right: head_card.right - 10.0,
            bottom: head_card.top + 144.0,
        };
        let center_idx = if track_on {
            push_hit(ui, center_rc, UiAction::StudioRecenter)
        } else if !running {
            push_hit(ui, center_rc, UiAction::StudioLockedInfo)
        } else {
            usize::MAX
        };
        unsafe {
            draw_str(
                rt,
                &self.fmt_body_center,
                &angle_txt,
                D2D_RECT_F {
                    left: head_card.left + 10.0,
                    top: head_card.top + 93.0,
                    right: head_card.right - 10.0,
                    bottom: head_card.top + 114.0,
                },
                if studio.angles_deg.is_some() {
                    theme.text_primary
                } else {
                    with_alpha(theme.text_muted, if running { 0.85 } else { 0.55 })
                },
            );

            let sub_info = if let Some(sid) = studio.sensor_id {
                if studio.remote_hid {
                    let source = "RemoteHID #1".to_string();
                    if studio.active_spatial {
                        format!("{source} -> Spatial")
                    } else if studio.active_opentrack {
                        format!("{source} -> UDP :4242")
                    } else {
                        format!("{source} -> 100 Hz")
                    }
                } else {
                    let mut label = studio_sensor_label(cfg.language, sid);
                    if studio.active_spatial {
                        label.push_str(" · Spatial");
                    } else if studio.active_opentrack {
                        label.push_str(" · UDP :4242");
                    }
                    label
                }
            } else if solo4 {
                s.studio_spatial_hint_solo4.to_string()
            } else {
                s.studio_spatial_hint.to_string()
            };
            draw_str(
                rt,
                &self.fmt_small,
                &sub_info,
                D2D_RECT_F {
                    left: head_card.left + 10.0,
                    top: head_card.top + 120.0,
                    right: center_rc.left - 6.0,
                    bottom: head_card.top + 143.0,
                },
                if studio.sensor_id.is_some() {
                    theme.green
                } else {
                    with_alpha(theme.text_muted, if running { 0.85 } else { 0.55 })
                },
            );
            let center_hover = track_on && prev_hover == Some(center_idx);
            draw_rounded_card(
                rt,
                center_rc,
                6.0,
                if center_hover {
                    theme.card_bg_hover
                } else if track_on {
                    theme.pill_bg
                } else {
                    with_alpha(theme.pill_bg, theme.pill_bg.a * 0.45)
                },
                if track_on {
                    theme.card_border
                } else {
                    with_alpha(theme.card_border, theme.card_border.a * 0.55)
                },
            );
            draw_str(
                rt,
                &self.fmt_small_center,
                s.studio_center,
                center_rc,
                if track_on {
                    theme.text_primary
                } else {
                    with_alpha(theme.text_muted, 0.55)
                },
            );
        }    }

}

fn has_h2_controls(model: AirPodsModel) -> bool {
    let c = model.capabilities();
    c.has_ear_detection
        || c.has_anc
        || c.has_transparency
        || c.has_adaptive_audio
        || c.has_conversation_awareness
        || c.has_personalized_volume
        || c.has_swipe_volume
        || c.has_stem_controls
        || c.has_tone_volume
        || c.has_hd_mic
        || c.has_head_gestures
}

fn solo4_tooltip(action: &UiAction, lang: Language) -> Option<&'static str> {
    let s = tr(lang);
    match action {
        UiAction::OpenStudio => Some(s.tip_open_solo4_motion),
        UiAction::StudioLockedInfo => Some(s.tip_motion_locked_solo4),
        UiAction::StudioToggleTrack => Some(s.tip_toggle_track_solo4),
        UiAction::StudioToggleOpenTrack => Some(s.tip_toggle_opentrack_solo4),
        UiAction::StudioToggleSpatial => Some(s.tip_toggle_spatial_solo4),
        UiAction::StudioSetSpatialWidth(_) => Some(s.hint_studio_width),
        UiAction::StudioRecenter => Some(s.hint_studio_center),
        UiAction::StudioToggleRun => Some(s.tip_toggle_run_solo4),
        _ => None,
    }
}

fn action_tooltip(action: &UiAction, lang: Language, is_connected: bool, model: AirPodsModel) -> Option<&'static str> {
    let s = tr(lang);
    if model == AirPodsModel::BeatsSolo4
        && let Some(tip) = solo4_tooltip(action, lang)
    {
        return Some(tip);
    }
    match action {
        UiAction::SelectTab(tab) => match tab {
            FlyoutTab::Settings => Some(s.tip_settings),
            _ => None,
        },
        UiAction::ToggleConnect => Some(if is_connected {
            s.hint_disconnect
        } else {
            s.hint_connect
        }),
        UiAction::SetListeningMode(_) => Some(s.hint_noise_control),
        UiAction::SetDefaultAudio => Some(s.hint_set_default),
        UiAction::CycleAutoPause => Some(s.hint_auto_pause),
        UiAction::ToggleAntiHfp => Some(s.hint_anti_hfp),
        UiAction::ToggleCasePopup => Some(s.hint_case_popup),
        UiAction::ToggleKeepAlive => Some(s.hint_keep_alive),
        UiAction::ToggleFindBud(_) => Some(s.hint_find_bud),
        UiAction::SetAdaptiveNoiseLevel(_) => Some(s.hint_adaptive_level),
        UiAction::ToggleOneBudAnc => Some(s.hint_one_bud_anc),
        UiAction::ToggleUnifiedNoiseMode => Some(s.hint_unified_mode),
        UiAction::ToggleConversationAwareness => Some(s.hint_conv_awareness),
        UiAction::TogglePersonalizedVolume => Some(s.hint_pers_volume),
        UiAction::ToggleSwipeVolume => Some(s.hint_swipe_volume),
        UiAction::CycleMicMode => Some(s.hint_mic_mode),
        UiAction::ToggleCycleModeBit(_) => Some(s.hint_cycle_modes),
        UiAction::CycleClickSpeed => Some(s.hint_click_speed),
        UiAction::CycleHoldDuration => Some(s.hint_hold_duration),
        UiAction::SetToneVolume(_) => Some(s.hint_tone_volume),
        UiAction::ToggleCaseSounds => Some(s.hint_case_sounds),
        UiAction::ToggleSafeMode => Some(s.hint_safe_mode),
        UiAction::OpenStudio => Some(s.hint_studio),
        UiAction::StudioToggleMic => Some(s.hint_studio_mic),
        UiAction::StudioToggleClean => Some(s.hint_studio_clean),
        UiAction::StudioToggleMute => Some(s.hint_studio_mute),
        UiAction::StudioLevelMeter => Some(s.hint_studio_level),
        UiAction::StudioLockedInfo => Some(s.hint_studio_locked),
        UiAction::StudioToggleTrack => Some(s.hint_studio_track),
        UiAction::StudioToggleOpenTrack => Some(s.hint_studio_opentrack),
        UiAction::StudioToggleSpatial => Some(s.hint_studio_spatial),
        UiAction::StudioSetSpatialWidth(_) => Some(s.hint_studio_width),
        UiAction::StudioRecenter => Some(s.hint_studio_center),
        UiAction::StudioToggleRun => Some(s.hint_studio_run),
        UiAction::SetWidgetMode(_) => Some(s.hint_widget_style),
        UiAction::ToggleMuteOnRemove => Some(s.hint_mute_on_remove),
        UiAction::ToggleLowBatteryNotify => Some(s.hint_low_battery),
        UiAction::ToggleTrayIcon => Some(s.hint_tray_icon),
        UiAction::ToggleAutostart => Some(s.hint_autostart),
        UiAction::ToggleLanguage => Some(s.hint_language),
        UiAction::RenameDevice => Some(s.hint_rename),
        UiAction::ToggleAbout => Some(s.hint_about),
        UiAction::CheckUpdates => Some(s.hint_check_updates),
        UiAction::OpenUrl(url) => Some(if *url == RELEASES_URL {
            s.hint_open_update
        } else {
            s.hint_open_github
        }),
        UiAction::CopyWallet(_) => Some(s.hint_copy_wallet),
    }
}

fn push_hit(ui: &mut UiState, rect: D2D_RECT_F, action: UiAction) -> usize {
    let idx = ui.hit_regions.len();
    ui.hit_regions.push(HitRegion { rect, action });
    idx
}

unsafe fn draw_gear_icon(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    r: f32,
    color: &D2D1_COLOR_F,
) {
    use windows::Win32::Graphics::Direct2D::{Common::D2D_POINT_2F, D2D1_ELLIPSE};
    let Ok(br) = (unsafe { rt.CreateSolidColorBrush(color, None) }) else {
        return;
    };
    let stroke = (r * 0.24).max(1.4);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let (sn, cs) = a.sin_cos();
        let inner = r * 0.62;
        let outer = r * 1.08;
        unsafe {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + sn * inner,
                    y: cy - cs * inner,
                },
                D2D_POINT_2F {
                    x: cx + sn * outer,
                    y: cy - cs * outer,
                },
                &br,
                stroke,
                None,
            );
        }
    }
    unsafe {
        rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r * 0.58,
                radiusY: r * 0.58,
            },
            &br,
            stroke,
            None,
        );
        rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r * 0.16,
                radiusY: r * 0.16,
            },
            &br,
        );
    }
}

unsafe fn draw_update_ring(rt: &ID2D1HwndRenderTarget, rect: D2D_RECT_F, elapsed: f32) {
    use windows::Win32::Graphics::Direct2D::{
        Common::{D2D1_GRADIENT_STOP, D2D_POINT_2F}, D2D1_EXTEND_MODE_CLAMP,
        D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    };
    let (dy, dx) = (elapsed * 2.1).sin_cos();
    let point = |k: f32| D2D_POINT_2F {
        x: (rect.left + rect.right) * 0.5 + k * dx,
        y: (rect.top + rect.bottom) * 0.5 + k * dy,
    };
    let stop = |position, r, g, b| D2D1_GRADIENT_STOP {
        position, color: D2D1_COLOR_F { r, g, b, a: 1.0 },
    };
    let colors = [stop(0.0, 0.57, 0.31, 0.99), stop(0.44, 0.10, 0.53, 1.0),
        stop(0.79, 0.14, 0.93, 0.88), stop(1.0, 0.86, 0.98, 1.0)];
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: point(-16.0), endPoint: point(16.0),
    };
    unsafe {
        if let Ok(stops) = rt.CreateGradientStopCollection(&colors, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            && let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &stops)
        {
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 7.0, radiusY: 7.0 }, &brush, 2.0, None);
        }
    }
}

unsafe fn draw_rounded_card(
    rt: &ID2D1HwndRenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    fill: D2D1_COLOR_F,
    border: D2D1_COLOR_F,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    if fill.a > 0.005
        && let Ok(br) = unsafe { rt.CreateSolidColorBrush(&fill, None) }
    {
        unsafe { rt.FillRoundedRectangle(&rr, &br) };
    }
    if border.a > 0.005
        && let Ok(br) = unsafe { rt.CreateSolidColorBrush(&border, None) }
    {
        unsafe { rt.DrawRoundedRectangle(&rr, &br, 1.0, None) };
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

unsafe fn draw_str(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    let Ok(br) = (unsafe { rt.CreateSolidColorBrush(&color, None) }) else {
        return;
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        rt.DrawText(
            &wide,
            fmt,
            &rect,
            &br,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}
