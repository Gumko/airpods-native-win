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
    if let Err(e) = watchdog::ensure_bluetooth_radio_on() {
        eprintln!("[watchdog] Radio startup warning: {e}");
    }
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
    if let Err(cause) = &result
        && watchdog::load_backup().is_ok()
        && let Err(rollback) = watchdog::restore_original_bluetooth_driver()
    {
        return Err(format!("{cause}. Recovery failed: {rollback}"));
    }
    if let Err(cause) = &result
        && let Err(e) = watchdog::ensure_bluetooth_radio_on()
    {
        // Service stderr is usually unavailable. Preserve both diagnostics in
        // last-service-error.txt for Event 7024 investigations.
        return Err(format!("{cause}\nBluetooth radio recovery failed: {e}"));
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

// First pairing can take an hour. SCM cannot stop a START_PENDING service,
// and setup times out after 97s. Once idle, keep the service stoppable on the
// native radio. The HCI watchdog still applies separately after pairing.
#[derive(Default)]
struct Startup {
    pairing_since: Option<Instant>,
    idle_started: bool,
}

impl Startup {
    fn poll(&mut self, now: Instant, waiting: bool, deadline: &mut Instant) {
        if waiting {
            let since = *self.pairing_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_secs(15) {
                self.idle_started = true;
            }
        } else if self.pairing_since.take().is_some() && self.idle_started {
            *deadline = now + Duration::from_secs(95);
        }
    }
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
    let mut deadline = Instant::now() + Duration::from_secs(95);
    let mut startup = Startup::default();
    let mut checkpoint = 1;
    let mut tick = Instant::now();
    let mut prev = SERVICE_START_PENDING;
    let mut timeout = false;
    while !job.is_finished() {
        let ready = ATTACHED.load(Ordering::Acquire);
        let waiting = waiting_for_pairing();
        let now = Instant::now();
        startup.poll(now, waiting, &mut deadline);
        if !ready && !waiting && now >= deadline {
            timeout = true;
            GLOBAL_RUNNING.store(false, Ordering::SeqCst);
        }
        let state = if !GLOBAL_RUNNING.load(Ordering::Acquire) {
            SERVICE_STOP_PENDING
        } else if ready || startup.idle_started {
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
    fn waiting_for_user_does_not_consume_hci_watchdog_or_block_stop() {
        let start = Instant::now();
        let mut deadline = start + Duration::from_secs(95);
        let mut startup = Startup::default();
        startup.poll(start, true, &mut deadline);
        assert!(!startup.idle_started);
        startup.poll(start + Duration::from_secs(15), true, &mut deadline);
        assert!(startup.idle_started);
        let paired = start + Duration::from_secs(200);
        startup.poll(paired, false, &mut deadline);
        startup.poll(paired + Duration::from_secs(50), false, &mut deadline);
        assert_eq!(deadline, paired + Duration::from_secs(95));
        assert!(startup.idle_started);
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
