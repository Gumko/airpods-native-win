//! SCM host. Only the service thread reports status, including during driver rollback.
use super::{GLOBAL_RUNNING, run_console, watchdog};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::System::Services::*;
use windows::core::{PWSTR, w};

static HCI_READY: AtomicBool = AtomicBool::new(false);
pub fn begin_epoch() { HCI_READY.store(false, Ordering::Release); }
pub fn hci_ready() -> bool { HCI_READY.load(Ordering::Acquire) }

fn successful_command(event: &[u8]) -> bool {
    event.len() >= 6 && event[0] == 0x0e && event[1] >= 4
        && event.len() >= usize::from(event[1]) + 2 && event[5] == 0
}

pub fn observe_event(event: &[u8]) {
    if !hci_ready() && successful_command(event) {
        HCI_READY.store(true, Ordering::Release);
    }
}

static ATTACHED: AtomicBool = AtomicBool::new(false);
static WAITING_FOR_PAIRING: AtomicBool = AtomicBool::new(false);
pub fn attached() {
    ATTACHED.store(true, Ordering::Release);
}
pub fn waiting_for_pairing() -> bool {
    WAITING_FOR_PAIRING.load(Ordering::Acquire)
}

pub fn dispatch() -> windows::core::Result<()> {
    let mut name: Vec<_> = "AirPodsHci\0".encode_utf16().collect();
    let entries = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe { StartServiceCtrlDispatcherW(entries.as_ptr()) }
}

unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_PRESHUTDOWN | SERVICE_CONTROL_SHUTDOWN => {
            GLOBAL_RUNNING.store(false, Ordering::SeqCst)
        }
        SERVICE_CONTROL_INTERROGATE => (),
        _ => return 120,
    }
    0
}

fn status(state: SERVICE_STATUS_CURRENT_STATE, checkpoint: u32, failed: bool) -> SERVICE_STATUS {
    let pending = matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: if failed { 1066 } else { 0 },
        dwServiceSpecificExitCode: u32::from(failed),
        dwCheckPoint: if pending { checkpoint } else { 0 },
        dwWaitHint: if pending { 15000 } else { 0 },
    }
}

fn worker() -> Result<(), String> {
    let _guard = watchdog::acquire_proxy_guard()?;
    // At boot the USB device can appear after SCM starts us. PnP publishes
    // paired devices separately after BTHUSB returns from a driver switch.
    let _ = watchdog::ensure_bluetooth_radio_on();
    let deadline = Instant::now() + Duration::from_secs(30);
    wait_for_pnp(
        deadline,
        || watchdog::discover_usb_bt_adapter().is_some(),
        "USB Bluetooth adapter",
    )?;
    // A previous abrupt termination can leave the physical adapter on WinUSB.
    if watchdog::load_backup().is_ok() {
        watchdog::restore_original_bluetooth_driver()?;
    }
    if let Some(adapter) = watchdog::discover_usb_bt_adapter() {
        watchdog::check_takeover(&adapter.instance_id)?;
    }
    WAITING_FOR_PAIRING.store(true, Ordering::Release);
    let paired = wait_for_pnp(
        Instant::now() + Duration::from_secs(60 * 60),
        || super::discover_paired_airpods().is_some(),
        "paired AirPods (pair them in Windows Bluetooth settings before starting the service)",
    );
    WAITING_FOR_PAIRING.store(false, Ordering::Release);
    paired?;
    if !GLOBAL_RUNNING.load(Ordering::Acquire) {
        return Ok(());
    }
    let result = run_console(None, true);
    if result.is_err() && watchdog::load_backup().is_ok() {
        watchdog::restore_original_bluetooth_driver()?;
    }
    if result.is_err() {
        let _ = watchdog::ensure_bluetooth_radio_on();
    }
    result
}

fn wait_for_pnp(
    deadline: Instant,
    mut present: impl FnMut() -> bool,
    name: &str,
) -> Result<(), String> {
    while GLOBAL_RUNNING.load(Ordering::Acquire) && !present() {
        if Instant::now() >= deadline {
            return Err(format!("Timed out waiting for {name} in Windows PnP"));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    let Ok(handle) =
        (unsafe { RegisterServiceCtrlHandlerExW(w!("AirPodsHci"), Some(control), None) })
    else {
        return;
    };
    let report = |s| unsafe { SetServiceStatus(handle, &s) };
    if report(status(SERVICE_START_PENDING, 1, false)).is_err() {
        return;
    }
    let job = std::thread::spawn(worker);
    let start = Instant::now();
    let mut checkpoint = 1;
    let mut tick = Instant::now();
    let mut prev = SERVICE_START_PENDING;
    let mut timeout = false;
    while !job.is_finished() {
        let ready = ATTACHED.load(Ordering::Acquire);
        if !ready
            && !waiting_for_pairing()
            && start.elapsed() >= Duration::from_secs(95)
        {
            timeout = true;
            GLOBAL_RUNNING.store(false, Ordering::SeqCst);
        }
        let state = if !GLOBAL_RUNNING.load(Ordering::Acquire) {
            SERVICE_STOP_PENDING
        } else if ready {
            SERVICE_RUNNING
        } else {
            SERVICE_START_PENDING
        };
        if state != prev || (state != SERVICE_RUNNING && tick.elapsed() >= Duration::from_secs(2)) {
            checkpoint = if state != prev { 1 } else { checkpoint + 1 };
            if report(status(state, checkpoint, false)).is_err() {
                GLOBAL_RUNNING.store(false, Ordering::SeqCst);
            }
            tick = Instant::now();
            prev = state;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let result = job.join().unwrap_or_else(|_| Err("Worker panic".into()));
    let error_file = watchdog::backup_file_path().with_file_name("last-service-error.txt");
    if let Err(ref err) = result {
        let _ = std::fs::write(error_file, err);
    } else if timeout {
        let _ = std::fs::write(error_file, "Service startup timed out before Bluetooth initialization");
    } else {
        let _ = std::fs::remove_file(error_file);
    }
    let _ = report(status(SERVICE_STOPPED, 0, result.is_err() || timeout));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_successful_hci_response_proves_readiness() {
        assert!(!successful_command(&[0x0e,4,1,3,12]));
        assert!(!successful_command(&[0x0e,4,1,3,12,1]));
        assert!(!successful_command(&[0x3e,4,1,3,12,0]));
        assert!(successful_command(&[0x0e,4,1,3,12,0]));
    }

    #[test]
    fn late_pairing_is_retried_but_missing_device_times_out() {
        let mut calls = 0;
        assert!(
            wait_for_pnp(
                Instant::now() + Duration::from_secs(2),
                || {
                    calls += 1;
                    calls == 2
                },
                "device"
            )
            .is_ok()
        );
        assert!(wait_for_pnp(Instant::now(), || false, "device").is_err());
    }
    #[test]
    fn only_running_accepts_stop_and_pending_has_checkpoints() {
        for state in [SERVICE_START_PENDING, SERVICE_STOP_PENDING] {
            let s = status(state, 3, false);
            assert_eq!(s.dwCheckPoint, 3);
            assert!(s.dwWaitHint > 0);
            assert_eq!(s.dwControlsAccepted, 0);
        }
        let running = status(SERVICE_RUNNING, 7, false);
        assert_ne!(running.dwControlsAccepted & SERVICE_ACCEPT_STOP, 0);
        assert_eq!(running.dwCheckPoint, 0);
        assert_ne!(status(SERVICE_STOPPED, 0, true).dwWin32ExitCode, 0);
    }
}
