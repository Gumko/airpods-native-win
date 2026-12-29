use super::*;
use crate::ui::device_picker::PAGE_SIZE;
use windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F;

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

impl FlyoutRenderer {
    pub(super) fn device_header(
        &self,
        rt: &ID2D1RenderTarget,
        width: f32,
        theme: &Win11Theme,
        ui: &mut UiState,
    ) {
        if !ui.picker.enabled {
            return;
        }
        let area = rect(12.0, 8.0, width - 134.0, 57.0);
        let index = push_hit(ui, area, UiAction::ToggleDevicePicker);
        let open = ui.tab == FlyoutTab::Devices;
        let highlighted = open || ui.hovered_index == Some(index);
        let color = if highlighted {
            theme.accent_light
        } else {
            theme.text_secondary
        };
        unsafe {
            if highlighted {
                draw_rounded_card(rt, area, 10.0, theme.card_bg_hover, theme.card_border);
            }
            if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
                let x = area.right - 10.0;
                let dy = if open { -2.0 } else { 2.0 };
                let mid = D2D_POINT_2F { x, y: 23.0 + dy };
                for offset in [-4.0, 4.0] {
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: x + offset,
                            y: 23.0 - dy,
                        },
                        mid,
                        &brush,
                        1.6,
                        None,
                    );
                }
            }
        }
    }

    pub(super) fn device_list(
        &self,
        rt: &ID2D1RenderTarget,
        width: f32,
        snap: &AirPodsSnapshot,
        cfg: &AppConfig,
        theme: &Win11Theme,
        ui: &mut UiState,
    ) {
        let s = tr(cfg.language);
        let end = width - 16.0;
        let hovered_index = ui.hovered_index;
        let pages = ui.picker.pages();
        let page = ui.picker.page.min(pages - 1);
        let locked = ui.picker.selecting.is_some() || ui.picker.loading;
        let title = if pages > 1 {
            format!("{}  {}/{}", s.picker, page + 1, pages)
        } else {
            s.picker.to_owned()
        };
        unsafe {
            draw_str(
                rt,
                &self.fmt_body,
                &title,
                rect(20.0, 99.0, end - 156.0, 128.0),
                theme.text_primary,
            );
            for (rc, caption, action, active) in [
                (
                    rect(end - 150.0, 100.0, end - 120.0, 127.0),
                    "‹",
                    UiAction::DevicePage(page.saturating_sub(1)),
                    page > 0,
                ),
                (
                    rect(end - 116.0, 100.0, end - 86.0, 127.0),
                    "›",
                    UiAction::DevicePage(page + 1),
                    page + 1 < pages,
                ),
                (
                    rect(end - 80.0, 100.0, end, 127.0),
                    s.picker_refresh,
                    UiAction::RefreshDevices,
                    true,
                ),
            ] {
                if !active {
                    continue;
                }
                let hovered = !locked && hovered_index == Some(push_hit(ui, rc, action));
                draw_rounded_card(
                    rt,
                    rc,
                    6.0,
                    if hovered {
                        theme.card_bg_hover
                    } else {
                        theme.card_bg
                    },
                    theme.card_border,
                );
                draw_str(
                    rt,
                    &self.fmt_body_center,
                    caption,
                    rc,
                    if locked {
                        theme.text_muted
                    } else {
                        theme.text_primary
                    },
                );
            }
            if ui.picker.loading || ui.picker.devices.is_empty() {
                let text = if ui.picker.loading {
                    s.picker_loading
                } else {
                    s.picker_empty
                };
                draw_str(
                    rt,
                    &self.fmt_hint_wrap,
                    text,
                    rect(22.0, 155.0, end - 6.0, 226.0),
                    theme.text_secondary,
                );
                return;
            }
            for row in 0..PAGE_SIZE {
                let index = page * PAGE_SIZE + row;
                let Some(pair) = ui.picker.devices.get(index) else {
                    break;
                };
                let Some(id) = pair.container else { continue };
                let name = ui.picker.label(index);
                let model = pair
                    .link_product_id()
                    .map(airpods_protocol::AirPodsModel::from_product_id)
                    .map_or("AirPods", |m| m.display_name());
                let current = snap.container == Some(id);
                let switching = ui.picker.selecting == Some(id);
                let connected = if current {
                    snap.classic_connected
                } else {
                    pair.classic_connected
                };
                let state = if connected {
                    s.connected
                } else {
                    s.disconnected
                };
                let detail = format!("{model}  ·  {state}");
                let top = 134.0 + row as f32 * 58.0;
                let rc = rect(16.0, top, end, top + 52.0);
                let hovered =
                    !locked && hovered_index == Some(push_hit(ui, rc, UiAction::SelectDevice(id)));
                let fill = if current || switching {
                    with_alpha(theme.accent, 0.14)
                } else if hovered {
                    theme.card_bg_hover
                } else {
                    theme.card_bg
                };
                let border = if current || hovered || switching {
                    with_alpha(theme.accent, 0.65)
                } else {
                    theme.card_border
                };
                draw_rounded_card(rt, rc, 9.0, fill, border);
                draw_str(
                    rt,
                    &self.fmt_body,
                    &name,
                    rect(29.0, top + 5.0, end - 100.0, top + 26.0),
                    theme.text_primary,
                );
                draw_str(
                    rt,
                    &self.fmt_subtitle,
                    &detail,
                    rect(29.0, top + 24.0, end - 96.0, top + 45.0),
                    if connected {
                        theme.green
                    } else {
                        theme.text_secondary
                    },
                );
                let label = if switching {
                    s.picker_busy
                } else if current {
                    s.picker_selected
                } else if connected {
                    "›"
                } else {
                    s.connect
                };
                draw_str(
                    rt,
                    &self.fmt_body_right,
                    label,
                    rect(end - 97.0, top, end - 12.0, top + 52.0),
                    if locked && !switching {
                        theme.text_muted
                    } else {
                        theme.accent_light
                    },
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn picker_hit_regions_match_the_visible_page_at_multiple_dpis() {
    use airpods_transport::pnp::PairedAirPodsInfo;
    use windows::Win32::Graphics::Direct2D::D2D1_RENDER_TARGET_TYPE_SOFTWARE;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
        WICBitmapCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };

    // Render into memory so this runs in a headless Windows service session too.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    for (dpi, language) in [(96, Language::En), (144, Language::Ru)] {
        let renderer = FlyoutRenderer::new().unwrap();
        let rt = unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let bitmap = factory
                .CreateBitmap(
                    384 * dpi / 96,
                    556 * dpi / 96,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )
                .unwrap();
            renderer
                .d2d
                .CreateWicBitmapRenderTarget(
                    &bitmap,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: dpi as f32,
                        dpiY: dpi as f32,
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let cfg = AppConfig {
            language,
            ..Default::default()
        };
        let mut ui = UiState {
            tab: FlyoutTab::Devices,
            ..Default::default()
        };
        ui.picker.enabled = true;
        ui.picker
            .devices
            .extend((1..=7).map(|id| PairedAirPodsInfo {
                name: "Headphones".into(),
                bt_address: u64::from(id),
                container: Some([id; 16]),
                product_id: Some(0x2027),
                product_id_matches_address: true,
                classic_connected: false,
                aap_service_present: true,
            }));
        let theme = Win11Theme::detect();
        let render = |ui: &mut UiState| {
            ui.hit_regions.clear();
            let width = unsafe { rt.GetSize().width };
            unsafe { rt.BeginDraw() };
            renderer.device_header(&rt, width, &theme, ui);
            renderer.device_list(&rt, width, &Default::default(), &cfg, &theme, ui);
            unsafe { rt.EndDraw(None, None).unwrap() };
        };
        render(&mut ui);
        assert_eq!(
            ui.hit_test(100., 24.).unwrap().1,
            UiAction::ToggleDevicePicker
        );
        assert_eq!(ui.hit_test(320., 114.).unwrap().1, UiAction::RefreshDevices);
        assert_eq!(ui.hit_test(265., 114.).unwrap().1, UiAction::DevicePage(1));
        for row in 0..6 {
            assert_eq!(
                ui.hit_test(95., 156. + 58. * f32::from(row)).unwrap().1,
                UiAction::SelectDevice([row + 1; 16])
            );
        }
        ui.picker.page = 1;
        render(&mut ui);
        assert_eq!(
            ui.hit_test(95., 156.).unwrap().1,
            UiAction::SelectDevice([7; 16])
        );
        assert!(ui.hit_test(95., 214.).is_none());
        ui.picker.selecting = Some([7; 16]);
        render(&mut ui);
        assert!(ui.hit_test(95., 156.).is_none());
    }
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
}
