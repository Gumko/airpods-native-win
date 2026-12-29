use crate::{AapCommand, LogCallback};
use airpods_protocol::ipc::SwitchOutcome;
use airpods_protocol::aap::{
    encode_rename_device, encode_set_adaptive_noise_level, encode_set_case_sounds,
    encode_set_click_speed, encode_set_conversation_awareness, encode_set_hold_duration,
    encode_set_listening_mode, encode_set_listening_mode_cycle, encode_set_mic_mode,
    encode_set_one_bud_anc, encode_set_personalized_volume, encode_set_swipe_volume,
    encode_set_tone_volume,
};
use airpods_protocol::{
    AAP_IPC_PIPE_NAME, ClientToService, ServiceToClient, decode_aap_packet, decode_hex,
    encode_hex_compact,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::core::PCWSTR;

pub type AapFrameCallback = Arc<dyn Fn(airpods_protocol::AapEvent) + Send + Sync>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IpcServiceStatus {
    pub service_online: bool,
    pub container: Option<[u8; 16]>,
    pub product_id: Option<u16>,
    pub forwards_ble: bool,
    pub le_scan_enabled: Option<bool>,
    pub acl_connected: bool,
    pub aap_connected: bool,
    pub safe_mode: bool,
    pub last_disconnect_reason: Option<u8>,
}

pub type AapStatusCallback = Arc<dyn Fn(IpcServiceStatus) + Send + Sync>;
pub type BleCallback = Arc<dyn Fn(i16, &[u8]) + Send + Sync>;
pub type IncomingAclCallback = Arc<dyn Fn() + Send + Sync>;

// Bind clicks to the pair visible at enqueue time. An old pipe can be
// retired between WriteFile and the next connection's first status.
type BoundCommand = (Option<[u8; 16]>, ClientToService);

fn pin() -> Option<[u8; 16]> {
    *crate::pnp::SERVICE_CONTAINER.lock().unwrap()
}

/// Non-blocking Windows Named Pipe IPC client talking to `airpods-hci-service` (`\\.\pipe\airpods-aap-v1`).
///
/// Automatically connects when the Tier 1 HCI service is available and falls back silently
/// to Tier 0 BLE when the service is stopped or not installed.
pub struct AapIpcClient {
    tx: Sender<BoundCommand>,
    service_online: Arc<AtomicBool>,
    can_switch: Arc<AtomicBool>,
    aap_connected: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl AapIpcClient {
    pub fn start(
        on_frame: AapFrameCallback,
        on_status: AapStatusCallback,
        on_ble: BleCallback,
        on_incoming_acl: IncomingAclCallback,
        on_log: Option<LogCallback>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<BoundCommand>();
        let service_online = Arc::new(AtomicBool::new(false));
        let can_switch = Arc::new(AtomicBool::new(false));
        let aap_connected = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));

        let online_bg = Arc::clone(&service_online);
        let switch_bg = Arc::clone(&can_switch);
        let conn_bg = Arc::clone(&aap_connected);
        let run_bg = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("airpods-aap-ipc".to_string())
            .spawn(move || {
                ipc_client_loop(
                    rx,
                    online_bg,
                    switch_bg,
                    conn_bg,
                    run_bg,
                    on_frame,
                    on_status,
                    on_ble,
                    on_incoming_acl,
                    on_log,
                );
            })
            .ok();

        Self {
            tx,
            service_online,
            can_switch,
            aap_connected,
            running,
            worker,
        }
    }

    pub fn is_service_online(&self) -> bool {
        self.service_online.load(Ordering::Relaxed)
    }

    pub fn is_aap_connected(&self) -> bool {
        self.aap_connected.load(Ordering::Relaxed)
    }

    pub fn can_switch_device(&self) -> bool {
        !self.is_service_online() || self.can_switch.load(Ordering::Acquire)
    }

    pub fn send_aap_command(&self, cmd: AapCommand) -> Result<(), String> {
        if !self.is_service_online() {
            return Err("AAP service (airpods-hci-service) is not running".to_string());
        }
        if !self.is_aap_connected() {
            return Err("AAP L2CAP 0x1001 session is not open yet".to_string());
        }
        let payload = encode_aap_command(cmd)
            .ok_or_else(|| "Unsupported AAP command parameter".to_string())?;
        let hex = encode_hex_compact(&payload);
        self.tx
            .send((pin(), ClientToService::SendAap { hex }))
            .map_err(|_| "AAP IPC channel closed".to_string())
    }

    pub fn set_safe_mode(&self, enabled: bool) -> Result<(), String> {
        if !self.is_service_online() {
            return Err("AAP service is not running".to_string());
        }
        self.tx
            .send((pin(), ClientToService::SetSafeMode { enabled }))
            .map_err(|_| "AAP IPC channel closed".to_string())
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AapIpcClient {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn encode_aap_command(cmd: AapCommand) -> Option<Vec<u8>> {
    match cmd {
        AapCommand::SetListeningMode(m) => encode_set_listening_mode(m),
        AapCommand::SetListeningModeCycle(mask) => encode_set_listening_mode_cycle(mask),
        AapCommand::SetClickSpeed(speed) => Some(encode_set_click_speed(speed)),
        AapCommand::SetHoldDuration(dur) => Some(encode_set_hold_duration(dur)),
        AapCommand::SetToneVolume(pct) => Some(encode_set_tone_volume(pct)),
        AapCommand::SetConversationAwareness(v) => Some(encode_set_conversation_awareness(v)),
        AapCommand::SetPersonalizedVolume(v) => Some(encode_set_personalized_volume(v)),
        AapCommand::SetAdaptiveNoiseLevel(lvl) => Some(encode_set_adaptive_noise_level(lvl)),
        AapCommand::SetOneBudAnc(v) => Some(encode_set_one_bud_anc(v)),
        AapCommand::SetSwipeVolume(v) => Some(encode_set_swipe_volume(v)),
        AapCommand::SetMicMode(m) => Some(encode_set_mic_mode(m)),
        AapCommand::SetCaseSounds(v) => Some(encode_set_case_sounds(v)),
        AapCommand::RenameDevice(name) => encode_rename_device(&name),
        AapCommand::SetHeadGestures(_) => None,
    }
}

fn open_pipe(name: &str) -> windows::core::Result<HANDLE> {
    let wide: Vec<u16> = name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
}

/// One short-lived pipe per explicit selection. No retries on a later
/// connection. Never fall back to local-only routing when a proxy was online.
pub fn request_device_switch(
    previous: Option<[u8; 16]>,
    container: [u8; 16],
    expect_service: bool,
) -> Result<bool, SwitchOutcome> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY};
    let pipe = match open_pipe(AAP_IPC_PIPE_NAME) {
        Ok(pipe) => pipe,
        Err(e) if !expect_service && e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(false),
        Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => return Err(SwitchOutcome::Busy),
        Err(_) => return Err(SwitchOutcome::Unavailable),
    };
    let result = switch_on_pipe(pipe, previous, container);
    unsafe { let _ = CloseHandle(pipe); }
    result.map(|()| true)
}

fn switch_on_pipe(
    pipe: HANDLE,
    previous: Option<[u8; 16]>,
    container: [u8; 16],
) -> Result<(), SwitchOutcome> {
    let deadline = std::time::Instant::now() + Duration::from_secs(7);
    let mut sent = false;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while std::time::Instant::now() < deadline {
        let mut available = 0;
        unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None) }
            .map_err(|_| SwitchOutcome::Unavailable)?;
        if available == 0 {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let count = chunk.len().min(available as usize);
        let mut read = 0;
        unsafe { ReadFile(pipe, Some(&mut chunk[..count]), Some(&mut read), None) }
            .map_err(|_| SwitchOutcome::Unavailable)?;
        if read == 0 || !append_chunk(&mut buf, &chunk[..read as usize]) {
            return Err(SwitchOutcome::Unavailable);
        }
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let msg = serde_json::from_slice::<ServiceToClient>(&buf[..end]);
            buf.drain(..=end);
            match msg {
                Ok(ServiceToClient::Status { container: current, can_switch, .. }) if !sent => {
                    if !can_switch {
                        return Err(SwitchOutcome::Unsupported);
                    }
                    if current == Some(container) {
                        return Ok(());
                    }
                    if previous != current {
                        return Err(SwitchOutcome::Busy);
                    }
                    let mut line = serde_json::to_vec(&ClientToService::SelectDevice {
                        previous, container,
                    }).map_err(|_| SwitchOutcome::Unsupported)?;
                    line.push(b'\n');
                    let mut written = 0;
                    unsafe { WriteFile(pipe, Some(&line), Some(&mut written), None) }
                        .map_err(|_| SwitchOutcome::Unavailable)?;
                    if written as usize != line.len() {
                        return Err(SwitchOutcome::Unavailable);
                    }
                    sent = true;
                }
                Ok(ServiceToClient::DeviceSelected { container: selected, outcome })
                    if sent && selected == container => {
                    return match outcome {
                        SwitchOutcome::Selected => Ok(()),
                        other => Err(other),
                    };
                }
                _ => {}
            }
        }
    }
    Err(SwitchOutcome::TimedOut)
}

#[allow(clippy::too_many_arguments)]
fn ipc_client_loop(
    rx: Receiver<BoundCommand>,
    service_online: Arc<AtomicBool>,
    can_switch: Arc<AtomicBool>,
    aap_connected: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    on_frame: AapFrameCallback,
    on_status: AapStatusCallback,
    on_ble: BleCallback,
    on_incoming_acl: IncomingAclCallback,
    on_log: Option<LogCallback>,
) {
    let log = |msg: String| {
        if let Some(f) = on_log.as_ref() {
            f(msg);
        }
    };
    let last_err = Mutex::new(String::new());
    let mut pending = None;
    let mut offline_since: Option<std::time::Instant> = None;

    while running.load(Ordering::Relaxed) {
        let Ok(pipe) = open_pipe(AAP_IPC_PIPE_NAME) else {
            let started = *offline_since.get_or_insert_with(std::time::Instant::now);
            // Keep a short reconnect window so a brief pipe drop does not lose the click.
            if started.elapsed() >= Duration::from_secs(3) {
                pending = None;
                while rx.try_recv().is_ok() {}
            }
            thread::sleep(Duration::from_millis(1500));
            continue;
        };
        offline_since = None;

        log("AAP IPC: connected to airpods-hci-service".to_string());
        service_online.store(true, Ordering::Relaxed);
        let mut first_status = true;
        let mut current = None;
        let mut refresh: Option<BoundCommand> = None;

        let mut read_buf = Vec::<u8>::with_capacity(4096);
        let mut chunk = [0u8; 2048];

        while running.load(Ordering::Relaxed) {
            // 1. Flush any outbound ClientToService commands
            let mut write_failed = false;
            if !first_status {
                while let Some((target, cmd)) = refresh.take()
                    .or_else(|| pending.take())
                    .or_else(|| rx.try_recv().ok())
                {
                    if target != current {
                        continue;
                    }
                    if let Ok(mut line) = serde_json::to_string(&cmd) {
                        line.push('\n');
                        let mut written = 0u32;
                        let ok = unsafe {
                            WriteFile(pipe, Some(line.as_bytes()), Some(&mut written), None).is_ok()
                        };
                        if !ok || written as usize != line.len() {
                            pending = Some((target, cmd));
                            write_failed = true;
                            break;
                        }
                    }
                }
            }
            if write_failed {
                break;
            }

            // 2. Non-blocking peek + read inbound JSON lines
            let mut avail = 0u32;
            let peek_ok =
                unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut avail), None).is_ok() };
            if !peek_ok {
                break;
            }
            if avail > 0 {
                let to_read = (avail as usize).min(chunk.len());
                let mut got = 0u32;
                let ok = unsafe {
                    ReadFile(pipe, Some(&mut chunk[..to_read]), Some(&mut got), None).is_ok()
                };
                if !ok || got == 0 {
                    break;
                }
                if !append_chunk(&mut read_buf, &chunk[..got as usize]) {
                    break;
                }

                while let Some(pos) = read_buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = read_buf.drain(..=pos).collect();
                    let Ok(line_str) = std::str::from_utf8(&line_bytes) else {
                        continue;
                    };
                    let trimmed = line_str.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<ServiceToClient>(trimmed) {
                        Ok(ServiceToClient::Status {
                            container,
                            product_id,
                            can_switch: allowed,
                            ble_proximity,
                            le_scan_enabled,
                            last_disconnect_reason,
                            aap_connected: conn,
                            safe_mode,
                            acl_handle,
                            last_error,
                            ..
                        }) => {
                            current = container;
                            let prev = aap_connected.swap(conn, Ordering::Relaxed);
                            if prev != conn {
                                log(format!(
                                    "AAP IPC: status aap_connected={conn} acl={} safe_mode={safe_mode}",
                                    acl_handle.is_some()
                                ));
                            }
                            if let Some(err) = last_error
                                && let Ok(mut le) = last_err.lock()
                                && *le != err
                            {
                                *le = err.clone();
                                log(format!("AAP service notice: {err}"));
                            }
                            if first_status {
                                // The service replays settings only. Ask for live battery and
                                // wear readings once when joining an already open AAP session.
                                if conn && !safe_mode {
                                    refresh = Some((container, ClientToService::SendAap {
                                        hex: encode_hex_compact(
                                            &airpods_protocol::aap::encode_subscribe_notifications(),
                                        ),
                                    }));
                                }
                                log(format!("AAP IPC: service forwards BLE={ble_proximity}"));
                                first_status = false;
                            }
                            if !conn || safe_mode {
                                refresh = None;
                            }
                            on_status(IpcServiceStatus {
                                service_online: true,
                                container,
                                product_id,
                                forwards_ble: ble_proximity,
                                le_scan_enabled,
                                acl_connected: acl_handle.is_some(),
                                aap_connected: conn,
                                safe_mode,
                                last_disconnect_reason,
                            });
                            can_switch.store(allowed, Ordering::Release);
                        }
                        Ok(ServiceToClient::DeviceSelected { .. }) => {}
                        Ok(ServiceToClient::BleProximity { rssi, hex }) => {
                            if (-127..=20).contains(&rssi)
                                && let Some(data) = decode_hex(&hex)
                            {
                                on_ble(rssi, &data);
                            }
                        }
                        Ok(ServiceToClient::IncomingAclRequest) => {
                            log("AAP IPC: incoming Classic ACL request".to_string());
                            on_incoming_acl();
                        }
                        Ok(ServiceToClient::Diagnostic { message }) => {
                            log(format!("HCI diag: {message}"));
                        }
                        Ok(ServiceToClient::AapFrame { hex, .. }) => {
                            if let Some(raw) = decode_hex(&hex)
                                && let Some(ev) = decode_aap_packet(&raw)
                            {
                                // Raw frames and metadata can contain addresses and serial numbers.
                                if !matches!(
                                    ev,
                                    airpods_protocol::AapEvent::Unknown { .. }
                                        | airpods_protocol::AapEvent::Metadata { .. }
                                ) {
                                    log(format!("AAP RX: {ev:?}"));
                                }
                                on_frame(ev);
                            }
                        }
                        Err(_) => {}
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(12));
            }
        }

        unsafe {
            let _ = CloseHandle(pipe);
        }
        can_switch.store(false, Ordering::Release);
        service_online.store(false, Ordering::Relaxed);
        aap_connected.store(false, Ordering::Relaxed);
        on_status(IpcServiceStatus::default());
        log("AAP IPC: disconnected from airpods-hci-service (fallback to Tier 0 BLE)".to_string());
        thread::sleep(Duration::from_millis(1000));
    }
}

fn append_chunk(buf: &mut Vec<u8>, chunk: &[u8]) -> bool {
    // A full 16-bit AAP payload is hex encoded in JSON. Bound each line,
    // allowing a read to contain the end of one frame and the next frame.
    const MAX_LINE: usize = 256 * 1024;
    let mut pending = buf.len();
    for &byte in chunk {
        if byte == b'\n' {
            pending = 0;
        } else if pending >= MAX_LINE {
            return false;
        } else {
            pending += 1;
        }
    }
    buf.extend_from_slice(chunk);
    true
}

#[cfg(test)]
#[test]
fn bounded_pipe_line_allows_coalesced_frames() {
    let mut buf = vec![b'x'; 256 * 1024];
    assert!(!append_chunk(&mut buf, b"x"));
    assert_eq!(buf.len(), 256 * 1024);
    assert!(append_chunk(&mut buf, b"\n{}\n"));
}

#[cfg(test)]
#[test]
fn switch_pipe_waits_for_the_requested_container_and_rejects_legacy_status() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    for supported in [true, false] {
        let name = format!(r"\\.\pipe\airpods-picker-test-{}-{supported}", std::process::id());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let server = unsafe {
            CreateNamedPipeW(PCWSTR(wide.as_ptr()), PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1, 4096, 4096, 0, None)
        };
        assert!(!server.is_invalid());
        let mut server = unsafe { std::fs::File::from_raw_handle(server.0) };
        let pipe = open_pipe(&name).unwrap();
        let (done, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut status = serde_json::json!({
                "type": "status", "container": vec![1; 16],
                "aap_connected": true, "adapter_taken": true, "safe_mode": false,
                "acl_handle": 1, "packets_rx": 0, "packets_tx": 0
            });
            if supported {
                status["can_switch"] = true.into();
            }
            writeln!(server, "{status}").unwrap();
            if supported {
                let mut line = String::new();
                BufReader::new(&server).read_line(&mut line).unwrap();
                let request: ClientToService = serde_json::from_str(line.trim()).unwrap();
                assert_eq!(request, ClientToService::SelectDevice {
                    previous: Some([1; 16]), container: [2; 16],
                });
                for (container, outcome) in [([3; 16], SwitchOutcome::Busy), ([2; 16], SwitchOutcome::Selected)] {
                    let reply = ServiceToClient::DeviceSelected { container, outcome };
                    let bytes = serde_json::to_vec(&reply).unwrap();
                    server.write_all(&bytes[..5]).unwrap();
                    server.write_all(&bytes[5..]).unwrap();
                    server.write_all(b"\n").unwrap();
                }
            }
            let _ = wait.recv_timeout(Duration::from_secs(8));
        });
        let result = switch_on_pipe(pipe, Some([1; 16]), [2; 16]);
        unsafe { let _ = CloseHandle(pipe); }
        let _ = done.send(());
        worker.join().unwrap();
        assert_eq!(result, if supported { Ok(()) } else { Err(SwitchOutcome::Unsupported) });
    }
}
