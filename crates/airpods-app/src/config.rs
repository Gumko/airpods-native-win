use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::Win32::Globalization::{GetUserDefaultLangID, GetUserDefaultUILanguage};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::w;

const RUN_SUBKEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: windows::core::PCWSTR = w!("AirPodsNativeWin");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    Ru,
    En,
}

impl Language {
    pub fn detect_system() -> Self {
        let ui_primary = unsafe { GetUserDefaultUILanguage() } & 0x03FF;
        let locale_primary = unsafe { GetUserDefaultLangID() } & 0x03FF;
        if ui_primary == 0x19 || locale_primary == 0x19 {
            Self::Ru
        } else {
            Self::En
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetMode {
    Compact,
    Minimal,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoPauseMode {
    Off,
    AllRemoved,
    OneRemoved,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub language: Language,
    pub taskbar_widget: bool,
    pub widget_mode: WidgetMode,
    pub show_tray_icon: bool,
    pub case_popup: bool,
    pub low_battery_notify: bool,
    pub mute_on_remove: AutoPauseMode,
    pub auto_pause: AutoPauseMode,
    pub anti_hfp_guard: bool,
    pub keep_alive: bool,
    pub auto_switch_audio: bool,
    pub unified_noise_mode: bool,
    pub min_rssi_dbm: i16,
    pub slot_offset_dip: i32,
    pub studio_clean: bool,
    pub studio_spatial_width_pct: u8,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: Language::detect_system(),
            taskbar_widget: true,
            widget_mode: WidgetMode::Compact,
            show_tray_icon: false,
            case_popup: true,
            low_battery_notify: true,
            mute_on_remove: AutoPauseMode::Off,
            auto_pause: AutoPauseMode::AllRemoved,
            anti_hfp_guard: true,
            keep_alive: false,
            auto_switch_audio: true,
            unified_noise_mode: false,
            min_rssi_dbm: -82,
            slot_offset_dip: 0,
            studio_clean: true,
            studio_spatial_width_pct: 100,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("AirPodsWin").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(cfg) = serde_json::from_str::<Self>(&raw)
        {
            return cfg;
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart_enabled(enabled: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_WRITE, &mut hkey).is_err() {
            return;
        }
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                let _ = RegSetValueExW(hkey, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
        }
        let _ = RegCloseKey(hkey);
    }
}
