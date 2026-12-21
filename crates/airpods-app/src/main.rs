#![windows_subsystem = "windows"]

mod audio_recovery;
mod config;
mod i18n;
mod low_battery;
mod studio_runner;
mod ui;
mod updates;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::core::w;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("AirPodsWin").join("airpods.log")
}

fn rotated_log_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

fn append_rotated_log(path: &Path, line: &str, max_bytes: u64) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cur_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if cur_len > 0 && cur_len.saturating_add(line.len() as u64) > max_bytes {
        let backup = rotated_log_path(path);
        let _ = std::fs::remove_file(&backup);
        if std::fs::rename(path, &backup).is_err()
            && let Ok(mut f) = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(path)
        {
            let _ = f.write_all(line.as_bytes());
            return;
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn log_line(msg: &str) {
    let path = log_path();
    let time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    // One append per line prevents interleaved writes from BLE, IPC and the UI.
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {msg}\n",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    );
    let _guard = LOG_LOCK.lock();
    append_rotated_log(&path, &line, MAX_LOG_BYTES);
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_line(&format!("PANIC: {info}"));
    }));

    let demo_mode = std::env::args().any(|a| a == "--demo" || a == "--preview-popup");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single-instance guard (skip in --demo so demo can preview independently if needed)
    let mutex = if !demo_mode {
        let h = unsafe { CreateMutexW(None, false, w!("Local\\AirPodsNativeWinMutex")) }.ok();
        if h.is_some() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            log_line("Already running (mutex exists), exiting.");
            if let Some(handle) = h {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
            return;
        }
        h
    } else {
        None
    };

    log_line(&format!("Starting airpods (demo={demo_mode})"));
    match ui::flyout::run(demo_mode) {
        Ok(()) => log_line("Exited cleanly."),
        Err(err) => log_line(&format!("flyout::run error: {err:?}")),
    }

    if let Some(handle) = mutex {
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_rotation_moves_oversized_file_to_dot_1_and_bounds_size() {
        let dir = std::env::temp_dir().join(format!("airpods_log_rot_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("airpods.log");
        let backup = rotated_log_path(&path);

        for i in 0..8 {
            append_rotated_log(&path, &format!("line-{i:02}-payload-1234567890\n"), 64);
        }

        assert!(backup.exists(), "expected rotated backup log.1");
        let active_len = std::fs::metadata(&path).unwrap().len();
        let backup_len = std::fs::metadata(&backup).unwrap().len();
        assert!(active_len <= 64, "active log exceeded cap: {active_len}");
        assert!(backup_len <= 64, "backup log exceeded cap: {backup_len}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
