//! Native Rust SCM & ACL installer helper (`airpods-hci-service --setup <action>`).
//!
//! Replaces the temporary `%TEMP%\service.ps1` hidden PowerShell invocation so the
//! Inno Setup installer never spawns `powershell.exe -ExecutionPolicy Bypass` or embeds
//! `.ps1` scripts.

use crate::watchdog::{self, RestoreGoal};
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, ENUM_SERVICE_TYPE, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatus, SC_ACTION, SC_ACTION_RESTART,
    SC_ACTION_RUN_COMMAND, SC_HANDLE, SC_MANAGER_ALL_ACCESS, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
    SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_ERROR, SERVICE_ERROR_NORMAL,
    SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_FAILURE_ACTIONSW, SERVICE_NO_CHANGE, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_START_TYPE, SERVICE_STATUS, SERVICE_STOPPED,
    SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};
use windows::core::{PCWSTR, PWSTR, w};

const SERVICE_NAME: &str = "AirPodsHci";
const STATE_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    Prepare,
    Install,
    BleOnly,
    Remove,
    Restore,
    Verify,
}

pub fn parse_setup_action(s: &str) -> Option<SetupAction> {
    match s.to_ascii_lowercase().as_str() {
        "prepare" => Some(SetupAction::Prepare),
        "install" => Some(SetupAction::Install),
        "ble-only" => Some(SetupAction::BleOnly),
        "remove" => Some(SetupAction::Remove),
        "restore" => Some(SetupAction::Restore),
        "verify" => Some(SetupAction::Verify),
        _ => None,
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn wide_ptr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        OsString::from_wide(std::slice::from_raw_parts(ptr.0, len))
            .to_string_lossy()
            .into_owned()
    }
}

fn expected_service_command(exe_path: &Path) -> String {
    format!("\"{}\" --service", exe_path.display())
}

fn is_trusted_owner_sid(sid: &str) -> bool {
    matches!(sid, "S-1-5-18" | "S-1-5-32-544")
}

fn install_root_dir() -> PathBuf {
    let base = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    base.join("AirPodsWin")
}

fn state_dir_path() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("AirPodsWin")
}

struct ScHandleGuard(SC_HANDLE);

impl ScHandleGuard {
    fn as_raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn open_scm() -> Result<ScHandleGuard, String> {
    let h = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }
        .map_err(|e| format!("OpenSCManagerW failed: {e}"))?;
    Ok(ScHandleGuard(h))
}

fn query_service_binary_path(svc: SC_HANDLE) -> Result<String, String> {
    let mut needed = 0u32;
    let first = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
    if let Err(err) = first
        && err.code().0 != ERROR_INSUFFICIENT_BUFFER.to_hresult().0
        && needed == 0
    {
        return Err(format!("QueryServiceConfigW(size) failed: {err}"));
    }
    let mut buf = vec![0u8; (needed as usize).max(std::mem::size_of::<QUERY_SERVICE_CONFIGW>())];
    unsafe {
        QueryServiceConfigW(
            svc,
            Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
            buf.len() as u32,
            &mut needed,
        )
        .map_err(|e| format!("QueryServiceConfigW failed: {e}"))?;
        let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        Ok(wide_ptr_to_string(cfg.lpBinaryPathName))
    }
}

fn open_existing_service(
    scm: SC_HANDLE,
    expected_exe: &Path,
) -> Result<Option<ScHandleGuard>, String> {
    let svc = match unsafe { OpenServiceW(scm, w!("AirPodsHci"), SERVICE_ALL_ACCESS) } {
        Ok(h) => ScHandleGuard(h),
        Err(err) if err.code().0 == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult().0 => {
            return Ok(None);
        }
        Err(err) => return Err(format!("OpenServiceW({SERVICE_NAME}) failed: {err}")),
    };
    let actual = query_service_binary_path(svc.0)?;
    let expected = expected_service_command(expected_exe);
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(format!("Another service owns {SERVICE_NAME}."));
    }
    Ok(Some(svc))
}

fn query_service_state(svc: SC_HANDLE) -> Result<u32, String> {
    let mut st = SERVICE_STATUS::default();
    unsafe { QueryServiceStatus(svc, &mut st) }
        .map_err(|e| format!("QueryServiceStatus failed: {e}"))?;
    Ok(st.dwCurrentState.0)
}

fn needs_stop(state: u32) -> bool {
    state != SERVICE_STOPPED.0 && state != windows::Win32::System::Services::SERVICE_STOP_PENDING.0
}

fn stop_service_and_wait(svc: &ScHandleGuard) -> Result<(), String> {
    let raw = svc.as_raw();
    let state = query_service_state(raw)?;
    if state == SERVICE_STOPPED.0 {
        return Ok(());
    }
    let mut status = SERVICE_STATUS::default();
    if needs_stop(state)
        && let Err(err) = unsafe { ControlService(raw, SERVICE_CONTROL_STOP, &mut status) }
        && err.code().0 != ERROR_SERVICE_NOT_ACTIVE.to_hresult().0
    {
        return Err(format!("ControlService(STOP) failed: {err}"));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if query_service_state(raw)? == SERVICE_STOPPED.0 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err(format!("Timed out waiting for {SERVICE_NAME} to stop."))
}

fn wait_for_proxy_exit() -> Result<(), String> {
    for _ in 0..150 {
        if let Ok(guard) = watchdog::acquire_proxy_guard() {
            drop(guard);
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("AirPods proxy or driver operation is still running. Stop it first.".into())
}

fn restore_goal(action: SetupAction) -> RestoreGoal {
    match action {
        SetupAction::Prepare | SetupAction::BleOnly | SetupAction::Remove => RestoreGoal::SetupCleanup,
        SetupAction::Install | SetupAction::Verify | SetupAction::Restore => RestoreGoal::Started,
    }
}

fn restore_native_bluetooth(action: SetupAction) -> Result<(), String> {
    let _guard = watchdog::acquire_proxy_guard()?;
    watchdog::restore_bluetooth(restore_goal(action)).map(|msg| {
        println!("{msg}");
    })
}

fn verify_trusted_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let wide = to_wide_z(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(format!("Cannot inspect path: {}", path.display()));
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return Err(format!("Untrusted service path (reparse point): {}", path.display()));
    }

    let mut owner_sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            None,
            None,
            &mut sd,
        )
    };
    if err.0 != 0 {
        return Err(format!("GetNamedSecurityInfoW({}) failed: {}", path.display(), err.0));
    }

    let mut sid_ptr = PWSTR::null();
    let conv = unsafe { ConvertSidToStringSidW(owner_sid, &mut sid_ptr) };
    let sid_text = if conv.is_ok() {
        let s = wide_ptr_to_string(sid_ptr);
        if !sid_ptr.is_null() {
            unsafe {
                let _ = LocalFree(HLOCAL(sid_ptr.0 as *mut _));
            }
        }
        Ok(s)
    } else {
        Err(format!("ConvertSidToStringSidW({}) failed", path.display()))
    };
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
    }
    let sid_text = sid_text?;
    if !is_trusted_owner_sid(&sid_text) {
        return Err(format!("Untrusted service path: {}", path.display()));
    }
    Ok(())
}

fn apply_state_dir_acl(state_dir: &Path) -> Result<(), String> {
    let sddl_w = to_wide_z(STATE_SDDL);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(|e| format!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}"))?;
    }

    let result = (|| {
        let mut present = BOOL(0);
        let mut defaulted = BOOL(0);
        let mut dacl = std::ptr::null_mut();
        unsafe {
            GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)
                .map_err(|e| format!("GetSecurityDescriptorDacl failed: {e}"))?;
        }
        if !present.as_bool() {
            return Err("SDDL descriptor did not contain a DACL.".into());
        }
        let path_w = to_wide_z(&state_dir.to_string_lossy());
        let err = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(path_w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl),
                None,
            )
        };
        if err.0 != 0 {
            return Err(format!("SetNamedSecurityInfoW({}) failed: {}", state_dir.display(), err.0));
        }
        Ok(())
    })();

    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
    }
    result
}

fn set_service_start_type(svc: &ScHandleGuard, start_type: SERVICE_START_TYPE) -> Result<(), String> {
    unsafe {
        ChangeServiceConfigW(
            svc.as_raw(),
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start_type,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .map_err(|e| format!("ChangeServiceConfigW failed: {e}"))
    }
}

fn configure_failure_actions(svc: &ScHandleGuard, exe_path: &Path) -> Result<(), String> {
    let raw = svc.as_raw();
    let mut cmd_w = to_wide_z(&format!("\"{}\" --restore-bluetooth", exe_path.display()));
    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 4000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 12000,
        },
        SC_ACTION {
            Type: SC_ACTION_RUN_COMMAND,
            Delay: 4000,
        },
    ];
    let fa = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 600,
        lpRebootMsg: PWSTR::null(),
        lpCommand: PWSTR(cmd_w.as_mut_ptr()),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    unsafe {
        ChangeServiceConfig2W(
            raw,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some(&fa as *const _ as *const _),
        )
        .map_err(|e| format!("ChangeServiceConfig2W(FAILURE_ACTIONS) failed: {e}"))?;

        let flag = SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: BOOL(0),
        };
        ChangeServiceConfig2W(
            raw,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            Some(&flag as *const _ as *const _),
        )
        .map_err(|e| format!("ChangeServiceConfig2W(FAILURE_ACTIONS_FLAG) failed: {e}"))?;
    }
    Ok(())
}

fn create_service(scm: SC_HANDLE, exe_path: &Path) -> Result<ScHandleGuard, String> {
    let cmd_w = to_wide_z(&expected_service_command(exe_path));
    let h = unsafe {
        CreateServiceW(
            scm,
            w!("AirPodsHci"),
            w!("AirPods Bluetooth"),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            PCWSTR(cmd_w.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .map_err(|e| format!("CreateServiceW({SERVICE_NAME}) failed: {e}"))?;
    Ok(ScHandleGuard(h))
}

fn start_service_and_wait(svc: &ScHandleGuard) -> Result<(), String> {
    let raw = svc.as_raw();
    if let Err(err) = unsafe { StartServiceW(raw, None) }
        && err.code().0 != ERROR_SERVICE_ALREADY_RUNNING.to_hresult().0
    {
        return Err(format!("StartServiceW({SERVICE_NAME}) failed: {err}"));
    }
    thread::sleep(Duration::from_secs(2));
    let deadline = Instant::now() + Duration::from_secs(95);
    loop {
        let state = query_service_state(raw)?;
        if state == SERVICE_RUNNING.0 {
            return Ok(());
        }
        if state != SERVICE_START_PENDING.0 {
            return Err("Proxy stopped during startup.".into());
        }
        if Instant::now() >= deadline {
            return Err("Timed out waiting for service to reach Running state.".into());
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn print_last_service_error(state_dir: &Path) {
    let report = state_dir.join("last-service-error.txt");
    if let Ok(content) = fs::read_to_string(&report)
        && let Some(first) = content.lines().next()
        && !first.trim().is_empty()
    {
        // Emit to stderr as well so Inno Setup's `Output.StdErr[0]` shows the real reason.
        eprintln!("{first}");
    }
}

fn cleanup_state_dir(state_dir: &Path) {
    let last_err = state_dir.join("last-service-error.txt");
    if last_err.is_file() {
        let _ = fs::remove_file(&last_err);
    }
    if state_dir.is_dir()
        && fs::read_dir(state_dir)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false)
    {
        let _ = fs::remove_dir(state_dir);
    }
}

fn run_non_install(action: SetupAction) -> Result<(), String> {
    let root = install_root_dir();
    let expected_exe = root.join("airpods-hci-service.exe");
    let state_dir = state_dir_path();
    let scm = open_scm()?;
    let svc = open_existing_service(scm.0, &expected_exe)?;
    let existed = svc.is_some();

    if let Some(ref handle) = svc {
        stop_service_and_wait(handle)?;
    }
    wait_for_proxy_exit()?;
    if existed || action == SetupAction::Restore {
        restore_native_bluetooth(action)?;
    }
    if matches!(action, SetupAction::BleOnly | SetupAction::Remove)
        && let Some(ref handle) = svc
    {
        unsafe { DeleteService(handle.0) }
            .map_err(|e| format!("DeleteService({SERVICE_NAME}) failed: {e}"))?;
    }
    if action == SetupAction::Remove {
        cleanup_state_dir(&state_dir);
    }
    Ok(())
}

fn run_install_or_verify(action: SetupAction) -> Result<(), i32> {
    let root = install_root_dir();
    let expected_exe = root.join("airpods-hci-service.exe");
    let state_dir = state_dir_path();

    if let Err(e) = wait_for_proxy_exit() {
        eprintln!("{e}");
        return Err(1);
    }

    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to resolve current executable: {e}");
            return Err(1);
        }
    };
    if !expected_exe.is_file()
        || !current_exe
            .to_string_lossy()
            .eq_ignore_ascii_case(&expected_exe.to_string_lossy())
    {
        eprintln!("Unexpected application directory.");
        return Err(1);
    }

    let scm = match open_scm() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return Err(1);
        }
    };
    let mut svc = match open_existing_service(scm.0, &expected_exe) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return Err(1);
        }
    };

    let Some(adapter) = watchdog::discover_usb_bt_adapter() else {
        if let Some(ref handle) = svc
            && let Err(e) = set_service_start_type(handle, SERVICE_DEMAND_START)
        {
            eprintln!("Warning: failed to set {SERVICE_NAME} to manual start: {e}");
        }
        eprintln!("No supported USB Bluetooth adapter detected.");
        return Err(22);
    };
    if let Err(reason) = watchdog::check_takeover(&adapter.instance_id) {
        if let Some(ref handle) = svc
            && let Err(e) = set_service_start_type(handle, SERVICE_DEMAND_START)
        {
            eprintln!("Warning: failed to set {SERVICE_NAME} to manual start: {e}");
        }
        eprintln!("{reason}");
        return Err(20);
    }
    if watchdog::find_usbip_exe().is_none() {
        if let Some(ref handle) = svc
            && let Err(e) = set_service_start_type(handle, SERVICE_DEMAND_START)
        {
            eprintln!("Warning: failed to set {SERVICE_NAME} to manual start: {e}");
        }
        eprintln!("usbip-win2 was not found.");
        return Err(21);
    }

    if let Err(e) = fs::create_dir_all(&state_dir) {
        eprintln!("Failed to create {}: {e}", state_dir.display());
        return Err(1);
    }
    for path in [
        root.as_path(),
        state_dir.as_path(),
        &state_dir.join("bt_driver_backup.json"),
        &state_dir.join("last-service-error.txt"),
    ] {
        if let Err(e) = verify_trusted_path(path) {
            eprintln!("{e}");
            return Err(1);
        }
    }
    if let Err(e) = apply_state_dir_acl(&state_dir) {
        eprintln!("{e}");
        return Err(1);
    }

    if svc.is_none() {
        svc = match create_service(scm.0, &expected_exe) {
            Ok(h) => Some(h),
            Err(e) => {
                eprintln!("{e}");
                return Err(1);
            }
        };
    }
    // Clear any stale error report from an earlier failed attempt before starting.
    let _ = fs::remove_file(state_dir.join("last-service-error.txt"));

    // Keep the ScHandleGuard alive across every SCM call (never `.expect(...).0` which drops it!).
    let svc = svc.expect("service created above");

    let outcome = (|| -> Result<(), String> {
        set_service_start_type(&svc, SERVICE_AUTO_START)?;
        configure_failure_actions(&svc, &expected_exe)?;
        start_service_and_wait(&svc)?;
        if action == SetupAction::Verify {
            stop_service_and_wait(&svc)?;
            wait_for_proxy_exit()?;
            restore_native_bluetooth(action)?;
            start_service_and_wait(&svc)?;
            println!("Verified SCM start, stop, native driver and restart");
        }
        Ok(())
    })();

    if let Err(e) = outcome {
        if let Err(re) = set_service_start_type(&svc, SERVICE_DEMAND_START) {
            eprintln!("Warning: failed to revert {SERVICE_NAME} to manual start: {re}");
        }
        // Preserve the actual start failure before any secondary rollback warnings.
        let stopped = wait_for_proxy_exit();
        print_last_service_error(&state_dir);
        eprintln!("{e}");
        if let Err(re) = stopped.and_then(|_| restore_native_bluetooth(action)) {
            eprintln!("Warning: failed to restore native Bluetooth: {re}");
        }
        return Err(1);
    }

    Ok(())
}

pub fn run_setup(action: SetupAction) -> i32 {
    match action {
        SetupAction::Prepare
        | SetupAction::BleOnly
        | SetupAction::Remove
        | SetupAction::Restore => match run_non_install(action) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        SetupAction::Install | SetupAction::Verify => match run_install_or_verify(action) {
            Ok(()) => 0,
            Err(code) => code,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_removal_and_upgrade_cleanup_accept_a_disabled_native_adapter() {
        use SetupAction::*;
        for action in [Prepare, BleOnly, Remove] {
            assert_eq!(restore_goal(action), RestoreGoal::SetupCleanup);
        }
        for action in [Install, Restore, Verify] {
            assert_eq!(restore_goal(action), RestoreGoal::Started);
        }
    }

    #[test]
    fn parses_all_setup_actions_case_insensitively() {
        assert_eq!(parse_setup_action("prepare"), Some(SetupAction::Prepare));
        assert_eq!(parse_setup_action("INSTALL"), Some(SetupAction::Install));
        assert_eq!(parse_setup_action("Ble-Only"), Some(SetupAction::BleOnly));
        assert_eq!(parse_setup_action("remove"), Some(SetupAction::Remove));
        assert_eq!(parse_setup_action("restore"), Some(SetupAction::Restore));
        assert_eq!(parse_setup_action("verify"), Some(SetupAction::Verify));
        assert_eq!(parse_setup_action("unknown"), None);
    }

    #[test]
    fn trusts_only_system_and_administrators_owner_sids() {
        assert!(is_trusted_owner_sid("S-1-5-18"));
        assert!(is_trusted_owner_sid("S-1-5-32-544"));
        assert!(!is_trusted_owner_sid("S-1-5-11"));
        assert!(!is_trusted_owner_sid("S-1-5-21-123456-7890"));
    }

    #[test]
    fn formats_expected_service_command_with_quotes() {
        let p = Path::new(r"C:\Program Files\AirPodsWin\airpods-hci-service.exe");
        assert_eq!(
            expected_service_command(p),
            r#""C:\Program Files\AirPodsWin\airpods-hci-service.exe" --service"#
        );
    }

    #[test]
    fn borrowed_guard_stays_alive_until_scope_exit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct MockGuard<'a>(&'a AtomicUsize);
        impl Drop for MockGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let drops = AtomicUsize::new(0);
        {
            let opt = std::hint::black_box(Some(MockGuard(&drops)));
            let g = opt.expect("created");
            let use_borrowed = |m: &MockGuard<'_>| m.0.load(Ordering::SeqCst);
            assert_eq!(use_borrowed(&g), 0);
            assert_eq!(use_borrowed(&g), 0);
        }
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
#[test]
fn stop_pending_is_not_stopped_twice() {
    use windows::Win32::System::Services::SERVICE_STOP_PENDING;
    assert!(!needs_stop(SERVICE_STOP_PENDING.0));
    assert!(needs_stop(SERVICE_RUNNING.0));
}
