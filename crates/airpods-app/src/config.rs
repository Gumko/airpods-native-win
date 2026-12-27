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
        Self::load_from(&Self::config_path())
    }

    fn load_from(path: &std::path::Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        if let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) {
            // Keep scaled taskbar arithmetic safe even for hand-edited JSON.
            if !(-32768..=32768).contains(&cfg.slot_offset_dip) {
                cfg.slot_offset_dip = 0;
            }
            cfg.studio_spatial_width_pct = cfg.studio_spatial_width_pct.clamp(50, 150);
            return cfg;
        }
        let corrupt = path.with_extension("corrupt");
        let _ = fs::remove_file(&corrupt);
        let _ = fs::rename(path, &corrupt);
        Self::default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::config_path())
    }

    fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let unique = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let tmp = path.with_extension(format!("{unique}.tmp"));
        let json = serde_json::to_vec_pretty(self)?;
        let mut file = fs::File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(&json)?;
            file.sync_all()?;
            drop(file);
            match fs::read(path) {
                Ok(old) if serde_json::from_slice::<Self>(&old).is_err() => {
                    let mut backup =
                        fs::File::create_new(path.with_extension(format!("{unique}.corrupt")))?;
                    backup.write_all(&old)?;
                    backup.sync_all()?;
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[test]
fn config_replaces_valid_json_preserves_corruption_and_reports_write_failure() {
    let dir = std::env::temp_dir().join(format!("airpods-save-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let path = dir.join("config.json");
    fs::write(&path, b"{bad").unwrap();
    let loaded = AppConfig::load_from(&path);
    assert_eq!(loaded.language, AppConfig::default().language);
    assert!(!path.exists());
    assert_eq!(fs::read(path.with_extension("corrupt")).unwrap(), b"{bad");
    fs::write(&path, b"{bad").unwrap();
    let mut cfg = AppConfig::default();
    cfg.save_to(&path).unwrap();
    cfg.low_battery_notify = !cfg.low_battery_notify;
    cfg.save_to(&path).unwrap();
    let loaded: AppConfig = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(loaded.low_battery_notify, cfg.low_battery_notify);
    assert!(cfg.save_to(&path.join("bad")).is_err());
    let backup = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "corrupt"))
        .unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b"{bad");
    let _ = backup;
    fs::remove_dir_all(dir).unwrap();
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

pub fn set_autostart_enabled(enabled: bool) -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_WRITE, &mut hkey).is_err() {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else if !is_autostart_enabled() {
            true
        } else {
            RegDeleteValueW(hkey, RUN_VALUE_NAME).is_ok()
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

#[cfg(test)]
#[test]
fn config_bounds_manual_layout_and_width() {
    let file = std::env::temp_dir().join(format!("airpods-limits-{}.json", std::process::id()));
    fs::write(&file, r#"{"slot_offset_dip":-2147483648,"studio_spatial_width_pct":255,"keep_alive":false}"#).unwrap();
    let cfg = AppConfig::load_from(&file);
    fs::remove_file(file).unwrap();
    assert_eq!(cfg.slot_offset_dip, 0);
    assert_eq!(cfg.studio_spatial_width_pct, 150);
    assert!(!cfg.keep_alive);
}
