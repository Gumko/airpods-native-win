use crate::{AapCommand, LogCallback};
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
    pub forwards_ble: bool,
    pub le_scan_enabled: Option<bool>,
    pub acl_connected: bool,
    pub aap_connected: bool,
    pub safe_mode: bool,
    pub keepalive_suspended: bool,
    pub last_disconnect_reason: Option<u8>,
}

pub type AapStatusCallback = Arc<dyn Fn(IpcServiceStatus) + Send + Sync>;
pub type BleCallback = Arc<dyn Fn(i16, &[u8]) + Send + Sync>;
pub type IncomingAclCallback = Arc<dyn Fn() + Send + Sync>;

/// Non-blocking Windows Named Pipe IPC client talking to `airpods-hci-service` (`\\.\pipe\airpods-aap-v1`).
///
/// Automatically connects when the Tier 1 HCI service is available and falls back silently
/// to Tier 0 BLE when the service is stopped or not installed.
pub struct AapIpcClient {
    tx: Sender<ClientToService>,
    service_online: Arc<AtomicBool>,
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
        let (tx, rx) = mpsc::channel::<ClientToService>();
        let service_online = Arc::new(AtomicBool::new(false));
        let aap_connected = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));

        let online_bg = Arc::clone(&service_online);
        let conn_bg = Arc::clone(&aap_connected);
        let run_bg = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("airpods-aap-ipc".to_string())
            .spawn(move || {
                ipc_client_loop(
                    rx,
                    online_bg,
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
            .send(ClientToService::SendAap { hex })
            .map_err(|_| "AAP IPC channel closed".to_string())
    }

    pub fn set_safe_mode(&self, enabled: bool) -> Result<(), String> {
        if !self.is_service_online() {
            return Err("AAP service is not running".to_string());
        }
        self.tx
            .send(ClientToService::SetSafeMode { enabled })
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

fn open_pipe() -> Option<HANDLE> {
    let wide: Vec<u16> = AAP_IPC_PIPE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        if handle.is_invalid() {
            None
        } else {
            Some(handle)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ipc_client_loop(
    rx: Receiver<ClientToService>,
    service_online: Arc<AtomicBool>,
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
        let Some(pipe) = open_pipe() else {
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
        let mut refresh = pending.take();

        let mut read_buf = Vec::<u8>::with_capacity(4096);
        let mut chunk = [0u8; 2048];

        while running.load(Ordering::Relaxed) {
            // 1. Flush any outbound ClientToService commands
            let mut write_failed = false;
            while let Some(cmd) = refresh.take().or_else(|| rx.try_recv().ok()) {
                if let Ok(mut line) = serde_json::to_string(&cmd) {
                    line.push('\n');
                    let mut written = 0u32;
                    let ok = unsafe {
                        WriteFile(pipe, Some(line.as_bytes()), Some(&mut written), None).is_ok()
                    };
                    if !ok || written as usize != line.len() {
                        pending = Some(cmd);
                        write_failed = true;
                        break;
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
                            ble_proximity,
                            le_scan_enabled,
                            last_disconnect_reason,
                            aap_connected: conn,
                            keepalive_suspended,
                            safe_mode,
                            acl_handle,
                            last_error,
                            ..
                        }) => {
                            if let Ok(mut target) = crate::pnp::SERVICE_CONTAINER.lock() {
                                *target = container;
                            }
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
                                    refresh = Some(ClientToService::SendAap {
                                        hex: encode_hex_compact(
                                            &airpods_protocol::aap::encode_subscribe_notifications(),
                                        ),
                                    });
                                }
                                log(format!("AAP IPC: service forwards BLE={ble_proximity}"));
                                first_status = false;
                            }
                            if !conn || safe_mode {
                                refresh = None;
                            }
                            on_status(IpcServiceStatus {
                                service_online: true,
                                forwards_ble: ble_proximity,
                                le_scan_enabled,
                                acl_connected: acl_handle.is_some(),
                                aap_connected: conn,
                                keepalive_suspended,
                                safe_mode,
                                last_disconnect_reason,
                            });
                        }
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
                        // The dedicated Studio pipe owns buffer selection.
                        Ok(ServiceToClient::JitterBuffer { .. }) | Err(_) => {}
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(12));
            }
        }

        unsafe {
            let _ = CloseHandle(pipe);
        }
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
