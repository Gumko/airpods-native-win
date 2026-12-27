mod ble_reports;
mod ipc_server;
mod l2cap_mitm;
mod pcap;
mod scm;
mod setup;
mod usbip_server;
mod watchdog;
mod winusb_host;

use crate::ipc_server::{IpcInboundCmd, IpcServer};
use crate::l2cap_mitm::L2capMitm;
use crate::pcap::PcapNgWriter;
use crate::usbip_server::{AapTxWaker, UsbipEpochOutcome};
use crate::watchdog::{
    DetectedUsbBtAdapter, bind_adapter_to_inbox_winusb, clear_watchdog_strikes, detach_usbip_all,
    disable_virtual_bt_selective_suspend, discover_usb_bt_adapter, find_usbip_exe, load_backup,
    probe_inbox_winusb_driver_nodes, record_watchdog_strike_or_trip,
    restore_original_bluetooth_driver,
};
use crate::winusb_host::WinUsbHost;
use airpods_protocol::ServiceToClient;
use airpods_transport::pnp::discover_paired_airpods;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::BOOL;
use windows::Win32::System::Console::SetConsoleCtrlHandler;

static GLOBAL_RUNNING: AtomicBool = AtomicBool::new(true);

extern "system" fn ctrl_c_handler(_ctrl_type: u32) -> BOOL {
    eprintln!("\n[watchdog] Ctrl+C received — detaching USB/IP and shutting down cleanly...");
    GLOBAL_RUNNING.store(false, Ordering::SeqCst);
    BOOL(1)
}

fn print_usage() {
    println!(
        "airpods-hci-service v{} — Secure-Boot-safe Tier 1 AAP L2CAP 0x1001 proxy (WinUSB + usbip-win2)\n\
         \n\
         USAGE:\n\
           airpods-hci-service --service                                  Windows Service Control Manager only\n\
           airpods-hci-service --setup <prepare|install|ble-only|remove|restore|verify>\n\
                                                                            Manage the AirPodsHci service & driver state (Admin)\n\
           airpods-hci-service --status                                   Read-only check of BT adapter, AirPods, usbip-win2 & backup\n\
           airpods-hci-service --bind-winusb                              Switch BT adapter to inbox Microsoft winusb.inf (Admin)\n\
           airpods-hci-service --restore-bluetooth                        Emergency restore of native Qualcomm/Windows BT driver (Admin)\n\
           airpods-hci-service --run-console [--auto-takeover] [--pcap F] Run proxy in foreground (Ctrl+C restores BT cleanly)\n\
         \n\
         SAFETY:\n\
           - Uses scoped USB/IP detach for the local AirPods proxy only.\n\
           - Uses Microsoft-signed usbip-win2 + built-in WinUSB (NO Test Mode, Secure Boot stays ON).\n\
           - 3-strike Watchdog: 3 unclean exits in 10 min automatically restores native Bluetooth driver.\n\
           - Only intercepts the paired AirPods ACL handle + private CID 0x7F01; Xbox gamepads, mice,\n\
             keyboards and A2DP stereo pass through byte-for-byte untouched.",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_status() {
    println!("=== AirPods Tier 1 AAP Service Status ===");
    match discover_usb_bt_adapter() {
        Some(a) => {
            if let Err(reason) = watchdog::check_takeover(&a.instance_id) {
                println!("  Tier 1 disabled: {reason}");
            }
            println!("  USB BT Adapter : {}", a.friendly_name);
            println!("  InstanceId     : {}", a.instance_id);
            println!("  HardwareId     : {}", a.hardware_id);
            println!("  Active Service : {}", a.current_service);
            println!(
                "  Active INF     : {} ({})",
                a.current_inf, a.current_provider
            );
        }
        None => println!("  USB BT Adapter : NOT FOUND"),
    }

    match discover_paired_airpods() {
        Some(p) => {
            println!("  Paired AirPods : {}", p.name);
            println!(
                "  Product ID     : 0x{:04X} | AAP Server SDP: {} | Connected: {}",
                p.product_id.unwrap_or(0),
                p.aap_service_present,
                p.classic_connected
            );
        }
        None => println!("  Paired AirPods : NOT FOUND"),
    }

    match find_usbip_exe() {
        Some(exe) => println!("  usbip-win2 CLI : {}", exe.display()),
        None => println!(
            "  usbip-win2 CLI : NOT INSTALLED (install via: winget install --id vadimgrn.usbip-win2)"
        ),
    }

    match load_backup() {
        Ok(b) => println!(
            "  Driver Backup  : {} (orig INF={}, active strikes={})",
            b.instance_id,
            b.original_inf,
            b.crash_timestamps.len()
        ),
        Err(_) => {
            println!("  Driver Backup  : none yet (created automatically before first takeover)")
        }
    }
}

const MAX_SUPERVISOR_FAILURES: usize = 3;
const HEALTHY_SESSION_MIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupervisorDecision {
    ShutdownClean,
    Reconnect { consecutive_failures: usize },
    AbortRollback,
}

fn evaluate_epoch_outcome(
    running: bool,
    outcome: UsbipEpochOutcome,
    attach_ok: bool,
    prev_failures: usize,
) -> SupervisorDecision {
    if !running || outcome == UsbipEpochOutcome::Stopped {
        return SupervisorDecision::ShutdownClean;
    }
    let was_healthy = attach_ok
        && matches!(
            outcome,
            UsbipEpochOutcome::Detached {
                had_import: true,
                session_duration,
                ..
            } if session_duration >= HEALTHY_SESSION_MIN
        );
    if was_healthy {
        // Normal Modern Standby (S0ix) or USB port reset after a healthy session:
        // recover in-process with 0 strikes burned!
        return SupervisorDecision::Reconnect {
            consecutive_failures: 0,
        };
    }
    let next = prev_failures + 1;
    if next >= MAX_SUPERVISOR_FAILURES {
        SupervisorDecision::AbortRollback
    } else {
        SupervisorDecision::Reconnect {
            consecutive_failures: next,
        }
    }
}

fn sleep_interruptible(total: Duration, running: &AtomicBool) {
    let deadline = std::time::Instant::now() + total;
    while running.load(Ordering::Relaxed) {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

/// Polls up to 6 seconds on S0ix resume / USB port reset for Windows xHCI to re-enumerate
/// the physical Bluetooth USB device before opening a fresh `WinUsbHost` handle.
fn open_winusb_with_reenum_grace(
    expected_instance_id: &str,
    first_epoch: bool,
    running: &AtomicBool,
) -> Result<(Arc<WinUsbHost>, DetectedUsbBtAdapter), String> {
    let attempts = if first_epoch { 2 } else { 12 };
    let mut last_err = String::from("WinUSB adapter not ready");

    for attempt in 0..attempts {
        if !running.load(Ordering::Relaxed) {
            return Err("Service stopping".into());
        }
        if let Some(cur) = discover_usb_bt_adapter() {
            if !cur.current_service.eq_ignore_ascii_case("WINUSB") {
                last_err = format!(
                    "Physical Bluetooth USB adapter ({}) is bound to '{}' instead of WinUSB",
                    cur.instance_id, cur.current_service
                );
            } else {
                if !cur
                    .instance_id
                    .eq_ignore_ascii_case(expected_instance_id)
                {
                    eprintln!(
                        "[watchdog] Bluetooth USB instance id changed: {expected_instance_id} -> {}",
                        cur.instance_id
                    );
                }
                match WinUsbHost::open_by_instance_id(&cur.instance_id) {
                    Ok(host) => return Ok((Arc::new(host), cur)),
                    Err(e) => last_err = e,
                }
            }
        } else {
            last_err = format!(
                "Physical Bluetooth USB adapter ({expected_instance_id}) not enumerated yet"
            );
        }
        if attempt + 1 < attempts {
            sleep_interruptible(Duration::from_millis(500), running);
        }
    }
    Err(last_err)
}

fn run_console(pcap_path: Option<PathBuf>, auto_takeover: bool) -> Result<(), String> {
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(ctrl_c_handler), true);
    }

    // Panic fail-safe: always detach USB/IP if anything ever panics.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("[watchdog] PANIC: {info} — detaching USB/IP and restoring Bluetooth!");
        detach_usbip_all();
        let _ = restore_original_bluetooth_driver();
        if let Err(e) = watchdog::ensure_bluetooth_radio_on() {
            eprintln!("[watchdog] Radio recovery warning: {e}");
        }
    }));

    let mut adapter = discover_usb_bt_adapter()
        .ok_or_else(|| "No USB Bluetooth adapter found (USB\\VID_...&PID_...)".to_string())?;
    watchdog::check_takeover(&adapter.instance_id)?;
    let airpods = discover_paired_airpods()
        .ok_or_else(|| "No paired Apple AirPods found in Windows Bluetooth".to_string())?;
    *airpods_transport::pnp::SERVICE_CONTAINER.lock().unwrap() = airpods.container;
    let usbip_exe = find_usbip_exe().ok_or_else(|| {
        "usbip-win2 is not installed. Run: winget install --id vadimgrn.usbip-win2".to_string()
    })?;

    println!(
        "Target adapter : {} ({}, service={})",
        adapter.friendly_name, adapter.instance_id, adapter.current_service
    );
    println!(
        "Target AirPods : {} (PID 0x{:04X})",
        airpods.name,
        airpods.product_id.unwrap_or(0)
    );

    // Fail before driver takeover if the capture cannot be created.
    let pcap_writer = match pcap_path {
        Some(p) => {
            println!("PCAPNG logging : {}", p.display());
            Some(PcapNgWriter::create(&p).map_err(|e| format!("PCAPNG create failed: {e}"))?)
        }
        None => None,
    };
    let mut switched_driver = false;
    if !adapter.current_service.eq_ignore_ascii_case("WINUSB") {
        if auto_takeover {
            println!("Binding adapter to Microsoft inbox winusb.inf (Secure Boot stays ON)...");
            let msg = bind_adapter_to_inbox_winusb(&adapter)?;
            println!("{msg}");
            switched_driver = true;
            // Give PnP a brief moment to enable the WinUSB device interface
            thread::sleep(Duration::from_millis(800));
            if let Some(refreshed) = discover_usb_bt_adapter() {
                adapter = refreshed;
            }
        } else {
            return Err(format!(
                "Adapter {} is currently bound to '{}' (not WinUSB yet).\n\
                 Run scripts\\run-aap-proxy.ps1 as Administrator (uses --auto-takeover),\n\
                 or pass --auto-takeover directly. To revert at any time: --restore-bluetooth",
                adapter.instance_id, adapter.current_service
            ));
        }
    } else {
        let _backup = record_watchdog_strike_or_trip(&adapter)?;
    }

    let pcap = Arc::new(Mutex::new(pcap_writer));
    let mitm = Arc::new(Mutex::new(L2capMitm::new(airpods.bt_address)));
    let aap_waker = Arc::new(AapTxWaker::default());
    let (ipc_raw, ipc_cmds) = IpcServer::start(airpods.product_id);
    let ipc = Arc::new(ipc_raw);

    let running = Arc::new(AtomicBool::new(true));

    // Mirror Ctrl+C static flag into `running`
    let run_watch = Arc::clone(&running);
    let _ = thread::spawn(move || {
        while run_watch.load(Ordering::Relaxed) {
            if !GLOBAL_RUNNING.load(Ordering::Relaxed) {
                run_watch.store(false, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    });

    // IPC inbound command dispatcher (routes ANC/Adaptive/Safe Mode clicks from airpods.exe)
    let mitm_cmd = Arc::clone(&mitm);
    let waker_cmd = Arc::clone(&aap_waker);
    let ipc_cmd = Arc::clone(&ipc);
    let run_cmd = Arc::clone(&running);
    let _ = thread::spawn(move || {
        while run_cmd.load(Ordering::Relaxed) {
            match ipc_cmds.recv_timeout(Duration::from_millis(100)) {
                Ok(IpcInboundCmd::PollMotion(request)) => {
                    if let Ok(mut m) = mitm_cmd.lock() {
                        m.queue_motion_poll(request);
                    }
                    waker_cmd.notify();
                }
                Ok(IpcInboundCmd::SendAap(bytes)) => {
                    let mut queued = false;
                    if let Ok(mut m) = mitm_cmd.lock() {
                        match m.queue_aap_payload(&bytes) {
                            Ok(()) => queued = true,
                            Err(err) => {
                                ipc_cmd.broadcast_status(ServiceToClient::Status {
                                    container: *airpods_transport::pnp::SERVICE_CONTAINER
                                        .lock()
                                        .unwrap(),
                                    ble_proximity: true,
                                    le_scan_enabled: m.le_scan_enabled(),
                                    last_disconnect_reason: m.last_disconnect_reason(),
                                    aap_connected: m.is_aap_open(),
                                    adapter_taken: true,
                                    safe_mode: m.is_safe_mode(),
                                    acl_handle: m.acl_handle(),
                                    packets_rx: m.packets_rx,
                                    packets_tx: m.packets_tx,
                                    last_error: Some(err.to_string()),
                                });
                            }
                        }
                    }
                    if queued {
                        waker_cmd.notify();
                    }
                }
                Ok(IpcInboundCmd::SetSafeMode(enabled)) => {
                    if let Ok(mut m) = mitm_cmd.lock() {
                        m.set_safe_mode(enabled);
                        ipc_cmd.broadcast_status(ServiceToClient::Status {
                            container: *airpods_transport::pnp::SERVICE_CONTAINER.lock().unwrap(),
                            ble_proximity: true,
                            le_scan_enabled: m.le_scan_enabled(),
                            last_disconnect_reason: m.last_disconnect_reason(),
                            aap_connected: m.is_aap_open(),
                            adapter_taken: true,
                            safe_mode: m.is_safe_mode(),
                            acl_handle: m.acl_handle(),
                            packets_rx: m.packets_rx,
                            packets_tx: m.packets_tx,
                            last_error: None,
                        });
                    }
                    waker_cmd.notify();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    let mut expected_instance_id = adapter.instance_id.clone();
    let mut first_epoch = true;
    let mut consecutive_failures = 0usize;
    let mut fatal_err: Option<String> = None;

    while running.load(Ordering::Relaxed) {
        if !first_epoch {
            detach_usbip_all();
        }

        let (usb, refreshed_adapter) =
            match open_winusb_with_reenum_grace(&expected_instance_id, first_epoch, &running) {
                Ok(pair) => pair,
                Err(err) => {
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    if first_epoch {
                        eprintln!(
                            "[watchdog] Initial WinUSB open failed ({err}) — restoring native Bluetooth..."
                        );
                        fatal_err = Some(err);
                        break;
                    }
                    consecutive_failures += 1;
                    eprintln!(
                        "[watchdog] WinUSB reopen failure {consecutive_failures}/{MAX_SUPERVISOR_FAILURES}: {err}"
                    );
                    if consecutive_failures >= MAX_SUPERVISOR_FAILURES {
                        let _ = record_watchdog_strike_or_trip(&adapter);
                        fatal_err = Some(format!(
                            "WinUSB recovery failed {consecutive_failures}x after S0ix/USB reset: {err}"
                        ));
                        break;
                    }
                    sleep_interruptible(Duration::from_millis(1500), &running);
                    continue;
                }
            };
        adapter = refreshed_adapter;
        expected_instance_id = adapter.instance_id.clone();

        if first_epoch {
            println!(
                "WinUSB opened  : VID=0x{:04X} PID=0x{:04X} EP_INT=0x{:02X} EP_IN=0x{:02X} EP_OUT=0x{:02X}",
                usb.meta.vendor_id,
                usb.meta.product_id,
                usb.meta.interrupt_in_ep,
                usb.meta.bulk_in_ep,
                usb.meta.bulk_out_ep
            );
        } else {
            println!(
                "[watchdog] WinUSB reopened cleanly (VID=0x{:04X} PID=0x{:04X}) — re-attaching usbip-win2...",
                usb.meta.vendor_id, usb.meta.product_id
            );
        }

        if let Ok(mut m) = mitm.lock() {
            m.reset_link();
        }

        // Clear any stale USB Selective Suspend flags on the virtual usbip-win2 BT instance so
        // bthusb.sys stays 100% awake for instant Mac-style incoming AirPods case-open connections!
        disable_virtual_bt_selective_suspend(
            usb.meta.vendor_id,
            usb.meta.product_id,
            &adapter.instance_id,
        );

        let listener = match usbip_server::bind_usbip_listener() {
            Ok(l) => l,
            Err(err) => {
                fatal_err = Some(err);
                break;
            }
        };
        scm::begin_epoch();
        let epoch_abort = Arc::new(AtomicBool::new(false));
        let abort_attach = Arc::clone(&epoch_abort);
        let usbip_attach = usbip_exe.clone();
        let run_attach = Arc::clone(&running);
        let attach = thread::spawn(move || -> Result<(), String> {
            sleep_interruptible(Duration::from_millis(300), &run_attach);
            if !run_attach.load(Ordering::Relaxed) {
                return Ok(());
            }
            println!(
                "Attaching usbip-win2 virtual adapter -> 127.0.0.1:{}",
                usbip_server::USBIP_PORT
            );
            let mut args = vec!["attach", "--once"];
            // usbip-win2 0.9.8.x zero-copy receive can complete an IN transfer while its
            // buffer pages are still locked. If the upper driver frees that buffer, Windows
            // bugchecks with PFN_LIST_CORRUPT (0x4E / 0x9A). Low-latency receive copies the
            // payload instead, avoiding the locked-buffer lifetime bug.
            // Root cause reported/analyzed by fcs61 in vadimgrn/usbip-win2#209:
            // https://github.com/vadimgrn/usbip-win2/issues/209
            // Same workaround as FPNDev/wpods commit ab64181:
            // https://github.com/FPNDev/wpods/commit/ab64181d00b1f4766d73139fcc55bd262b576a33
            if usbip_supports_low_latency(&usbip_attach) {
                args.extend(["--receive-mode", "low-latency"]);
            }
            args.extend([
                "-r",
                "127.0.0.1",
                "-b",
                usbip_server::USBIP_BUSID,
            ]);
            let out = watchdog::bounded_output(
                Command::new(&usbip_attach).args(&args),
                Duration::from_secs(12),
            );
            match out {
                Ok(o) if o.status.success() => {
                    println!("usbip attach succeeded. Waiting for Bluetooth command completion.");
                    for _ in 0..120 {
                        if !run_attach.load(Ordering::Acquire) || abort_attach.load(Ordering::Acquire) {
                            return Err("USB/IP session ended before Bluetooth initialization".into());
                        }
                        if scm::hci_ready() {
                            scm::attached();
                            return Ok(());
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    abort_attach.store(true, Ordering::SeqCst);
                    Err("USB/IP attached but the virtual controller did not complete an HCI command within 12 s. Check the Bluetooth driver and usbip-win2.".into())
                }
                Ok(o) => {
                    abort_attach.store(true, Ordering::SeqCst);
                    Err(format!(
                        "usbip attach failed: {} {}",
                        String::from_utf8_lossy(&o.stdout).trim(),
                        String::from_utf8_lossy(&o.stderr).trim()
                    ))
                }
                Err(e) => {
                    abort_attach.store(true, Ordering::SeqCst);
                    Err(format!("Failed to execute usbip.exe: {e}"))
                }
            }
        });

        let outcome = usbip_server::run_usbip_epoch(
            &listener,
            Arc::clone(&usb),
            Arc::clone(&mitm),
            Arc::clone(&aap_waker),
            Arc::clone(&ipc),
            Arc::clone(&pcap),
            Arc::clone(&running),
            &epoch_abort,
        );

        // A reconnect queued on an unserviced listener can deadlock
        // usbip detach. Close the backlog before waiting on any CLI.
        drop(listener);
        epoch_abort.store(true, Ordering::Release);
        let attach_res = attach
            .join()
            .unwrap_or_else(|_| Err("USB/IP attach worker panicked".into()));
        usb.abort_all_pipes();
        drop(usb);
        first_epoch = false;

        match evaluate_epoch_outcome(
            running.load(Ordering::Relaxed),
            outcome,
            attach_res.is_ok(),
            consecutive_failures,
        ) {
            SupervisorDecision::ShutdownClean => break,
            SupervisorDecision::Reconnect {
                consecutive_failures: next_failures,
            } => {
                consecutive_failures = next_failures;
                if consecutive_failures == 0 {
                    println!(
                        "[watchdog] S0ix / USB bus reset detected after healthy run — reconnecting in 600 ms..."
                    );
                    sleep_interruptible(Duration::from_millis(600), &running);
                } else {
                    if let Err(ref e) = attach_res {
                        eprintln!(
                            "[watchdog] USB/IP epoch failure {consecutive_failures}/{MAX_SUPERVISOR_FAILURES}: {e}"
                        );
                    } else {
                        eprintln!(
                            "[watchdog] USB/IP session dropped early ({consecutive_failures}/{MAX_SUPERVISOR_FAILURES}) — retrying..."
                        );
                    }
                    sleep_interruptible(Duration::from_millis(1500), &running);
                }
            }
            SupervisorDecision::AbortRollback => {
                let reason = attach_res
                    .err()
                    .unwrap_or_else(|| "USB/IP session dropped 3 consecutive times".into());
                let _ = record_watchdog_strike_or_trip(&adapter);
                fatal_err = Some(format!(
                    "Supervisor aborted after {MAX_SUPERVISOR_FAILURES} consecutive USB/IP failures: {reason}"
                ));
                break;
            }
        }
    }

    running.store(false, Ordering::SeqCst);
    detach_usbip_all();
    // Wait briefly so OS PnP finishes tearing down the virtual USB/IP port before driver restore
    thread::sleep(Duration::from_millis(200));
    if switched_driver || fatal_err.is_some() || load_backup().is_ok() {
        println!("[watchdog] Restoring native Bluetooth driver...");
        match restore_original_bluetooth_driver() {
            Ok(msg) => println!("[watchdog] {msg}"),
            Err(err) => {
                if fatal_err.is_none() {
                    return Err(format!("Bluetooth driver restore failed: {err}"));
                }
                eprintln!("[watchdog] Bluetooth driver restore error: {err}");
            }
        }
        if let Err(e) = watchdog::ensure_bluetooth_radio_on() {
            eprintln!("[watchdog] Radio recovery warning: {e}");
        }
    }
    if let Some(err) = fatal_err {
        return Err(err);
    }
    clear_watchdog_strikes();
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        print_usage();
        return;
    };

    let _guard = match first.as_str() {
        "--run-console" | "--bind-winusb" | "--restore-bluetooth" => {
            Some(watchdog::acquire_proxy_guard().unwrap_or_else(|e| {
                eprintln!("ERROR: {e}");
                std::process::exit(1);
            }))
        }
        _ => None,
    };
    match first.as_str() {
        "--status" => print_status(),
        "--check-adapter" => {
            let Some(adapter) = discover_usb_bt_adapter() else {
                eprintln!("No supported USB Bluetooth adapter detected.");
                std::process::exit(22);
            };
            if let Err(reason) = watchdog::check_takeover(&adapter.instance_id) {
                eprintln!("{reason}");
                std::process::exit(20);
            }
        }
        "--service" => {
            if let Err(err) = scm::dispatch() {
                eprintln!("Windows SCM dispatch failed: {err}");
                std::process::exit(1);
            }
        }
        "--setup" => {
            let Some(sub) = args.next() else {
                eprintln!("ERROR: Missing --setup action");
                std::process::exit(2);
            };
            let Some(action) = setup::parse_setup_action(&sub) else {
                eprintln!("ERROR: Unknown --setup action: {sub}");
                std::process::exit(2);
            };
            std::process::exit(setup::run_setup(action));
        }
        "--probe-winusb-inf" => {
            let Some(adapter) = discover_usb_bt_adapter() else {
                eprintln!("ERROR: No USB Bluetooth adapter found");
                std::process::exit(1);
            };
            match probe_inbox_winusb_driver_nodes(&adapter) {
                Ok(nodes) => {
                    println!(
                        "Read-only inbox winusb.inf probe for {} ({} nodes):",
                        adapter.instance_id,
                        nodes.len()
                    );
                    for n in nodes {
                        println!("  - {n}");
                    }
                }
                Err(err) => {
                    eprintln!("ERROR: {err}");
                    std::process::exit(1);
                }
            }
        }
        "--bind-winusb" => {
            let Some(adapter) = discover_usb_bt_adapter() else {
                eprintln!("ERROR: No USB Bluetooth adapter found");
                std::process::exit(1);
            };
            match bind_adapter_to_inbox_winusb(&adapter) {
                Ok(msg) => println!("OK: {msg}"),
                Err(err) => {
                    eprintln!("ERROR: {err}");
                    std::process::exit(1);
                }
            }
        }
        "--restore-bluetooth" => match restore_original_bluetooth_driver() {
            Ok(msg) => println!("OK: {msg}"),
            Err(err) => {
                eprintln!("ERROR: {err}");
                std::process::exit(1);
            }
        },
        "--run-console" => {
            let mut pcap_path = None;
            let mut auto_takeover = false;
            while let Some(arg) = args.next() {
                if arg == "--pcap" {
                    pcap_path = args.next().map(PathBuf::from);
                } else if arg == "--auto-takeover" {
                    auto_takeover = true;
                }
            }
            if let Err(err) = run_console(pcap_path, auto_takeover) {
                eprintln!("ERROR: {err}");
                std::process::exit(1);
            }
        }
        "--help" | "-h" => print_usage(),
        other => {
            eprintln!("Unknown argument: {other}\n");
            print_usage();
            std::process::exit(2);
        }
    }
}

fn parse_usbip_version(raw: &str) -> Option<(u32, u32, u32)> {
    let version = raw
        .split_whitespace()
        .find(|token| token.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.split(['-', '+']).next()?.parse().ok()?;
    Some((major, minor, patch))
}

fn usbip_supports_low_latency(exe: &std::path::Path) -> bool {
    let Ok(out) = watchdog::bounded_output(
        Command::new(exe).arg("--version"),
        Duration::from_secs(2),
    ) else {
        return false;
    };
    out.status.success()
        && parse_usbip_version(&String::from_utf8_lossy(&out.stdout))
            .is_some_and(|version| version >= (0, 9, 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usbip_low_latency_mode_requires_0_9_8() {
        assert!(parse_usbip_version("0.9.8.1\n").is_some_and(|v| v >= (0, 9, 8)));
        assert!(parse_usbip_version("0.9.8").is_some_and(|v| v >= (0, 9, 8)));
        assert!(parse_usbip_version("1.0.0").is_some_and(|v| v >= (0, 9, 8)));
        assert!(parse_usbip_version("0.9.7.9").is_some_and(|v| v < (0, 9, 8)));
        assert_eq!(parse_usbip_version("not a version"), None);
    }

    #[test]
    fn healthy_s0ix_detach_resets_failure_counter_without_tripping_rollback() {
        let healthy = UsbipEpochOutcome::Detached {
            had_import: true,
            session_duration: Duration::from_secs(120),
            device_lost: true,
        };
        assert_eq!(
            evaluate_epoch_outcome(true, healthy, true, 2),
            SupervisorDecision::Reconnect {
                consecutive_failures: 0
            }
        );
    }

    #[test]
    fn three_consecutive_failed_epochs_trip_rollback_while_stop_exits_cleanly() {
        let failed = UsbipEpochOutcome::Detached {
            had_import: false,
            session_duration: Duration::ZERO,
            device_lost: false,
        };
        assert_eq!(
            evaluate_epoch_outcome(true, failed, false, 0),
            SupervisorDecision::Reconnect {
                consecutive_failures: 1
            }
        );
        assert_eq!(
            evaluate_epoch_outcome(true, failed, false, 1),
            SupervisorDecision::Reconnect {
                consecutive_failures: 2
            }
        );
        assert_eq!(
            evaluate_epoch_outcome(true, failed, false, 2),
            SupervisorDecision::AbortRollback
        );
        assert_eq!(
            evaluate_epoch_outcome(false, failed, false, 2),
            SupervisorDecision::ShutdownClean
        );
    }
}
