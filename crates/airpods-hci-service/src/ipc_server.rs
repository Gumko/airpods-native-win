use airpods_protocol::aap::{JitterBuffer, is_jitter_buffer_control};
use airpods_protocol::studio::{
    MAX2_MOTION_SERVICE, MotionRecord, motion_rate_hz, motion_service_allowed,
    parse_rtbuddy_motion_records,
};
use airpods_protocol::{
    AAP_IPC_PIPE_NAME, AirPodsModel, ClientToService, ServiceToClient, decode_hex, encode_hex_compact,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT, PeekNamedPipe,
};
use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::{PCWSTR, w};

const PIPE_IO_TIMEOUT_MS: u32 = 1500;

/// Inbound command delivered from `airpods.exe` to the HCI/L2CAP service loop.
#[derive(Debug, Clone)]
pub enum IpcInboundCmd {
    SendAap(Vec<u8>),
    PollMotion(Weak<()>),
    SetJitterBuffer(JitterBuffer, Weak<()>),
    SetSafeMode(bool),
}

fn private_frame(raw: &[u8]) -> bool {
    matches!(raw, [4, 0, 4, 0, 0x58 | 0x17 | 0x56, 0, ..])
}

fn allow_raw_command(raw: &[u8]) -> bool {
    raw.len() <= 1024 && !private_frame(raw) && !is_jitter_buffer_control(raw)
}

struct StreamOwner {
    client: usize,
    frames: mpsc::SyncSender<ServiceToClient>,
    writer: Option<thread::Thread>,
    mic: bool,
    motion: u8,
    startup: Option<MotionStartup>,
}

// The initial Pro 3 motion burst can stop while the other Bluetooth profiles
// connect. Reassert the rate before Studio's 3 s watchdog, only during startup.
const STARTUP_SILENCE: Duration = Duration::from_millis(1250);
const STARTUP_WINDOW: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct MotionStartup {
    retry_at: Instant,
    ends_at: Instant,
}

fn motion_period_us(id: u8) -> u32 {
    motion_rate_hz(id).map_or(0, |hz| 1_000_000 / hz)
}

fn motion_command(id: u8, enabled: bool) -> Vec<u8> {
    let mut packet = vec![
        4,
        0,
        4,
        0,
        23,
        0,
        0,
        0,
        16,
        0,
        15,
        0,
        8,
        if enabled { 3 } else { 4 },
        66,
        11,
        8,
        id,
        16,
        2,
        26,
        5,
        1,
    ];
    let period = if enabled { motion_period_us(id) } else { 0 };
    packet.extend_from_slice(&period.to_le_bytes());
    packet
}

// Registration and publication share the session lock, so a replay cannot
// overwrite a newer control notification. Never replay wear or case events.
struct Session {
    model: Option<AirPodsModel>,
    max2_catalogued: bool,
    next_poll: Option<Instant>,
    // Dropping the sole strong reference cancels a request anywhere before Bulk OUT.
    poll_token: Option<Arc<()>>,
    studio: Option<StreamOwner>,
    jitter_owner: Option<(usize, Arc<()>)>,
    status: ServiceToClient,
    settings: std::collections::BTreeMap<u8, ServiceToClient>,
}

impl Session {
    fn supports_jitter_buffer(&self) -> bool {
        self.model == Some(AirPodsModel::AirPodsPro3) && Self::active_handle(&self.status).is_some()
    }

    // Independent of mic and motion. Their normal stop/restart operations must
    // neither change the buffer nor keep it active after the owning pipe closes.
    fn set_jitter_buffer(
        &mut self,
        client: usize,
        mode: JitterBuffer,
        request_id: u64,
        commands: &Sender<IpcInboundCmd>,
    ) -> Option<ServiceToClient> {
        if !self.supports_jitter_buffer() {
            return None;
        }
        if self.jitter_owner.as_ref().is_some_and(|(id, _)| *id != client) {
            return Some(ServiceToClient::JitterBuffer {
                request_id,
                requested: JitterBuffer::Standard,
                busy: true,
            });
        }
        let token = if mode == JitterBuffer::Standard {
            self.jitter_owner.take();
            Weak::new()
        } else {
            let (_, token) = self.jitter_owner.get_or_insert_with(|| (client, Arc::new(())));
            Arc::downgrade(token)
        };
        commands.send(IpcInboundCmd::SetJitterBuffer(mode, token)).ok()?;
        Some(ServiceToClient::JitterBuffer { request_id, requested: mode, busy: false })
    }

    fn release_jitter_buffer(&mut self, client: usize, commands: &Sender<IpcInboundCmd>) {
        if self.jitter_owner.as_ref().is_some_and(|(id, _)| *id == client) {
            self.set_jitter_buffer(client, JitterBuffer::Standard, 0, commands);
        }
    }

    fn max2_motion(&self) -> bool {
        self.model == Some(AirPodsModel::AirPodsMax2) && self.max2_catalogued
    }

    fn stream(
        &mut self,
        client: usize,
        frames: &mpsc::SyncSender<ServiceToClient>,
        commands: &Sender<IpcInboundCmd>,
        mic: bool,
        motion: u8,
    ) {
        if Self::active_handle(&self.status).is_none()
            || !(matches!(motion, 0 | 255) || motion_service_allowed(motion, self.max2_motion()))
            || self.studio.as_ref().is_some_and(|s| s.client != client)
        {
            return;
        }
        let send = |packet| {
            let _ = commands.send(IpcInboundCmd::SendAap(packet));
        };
        let (old_mic, old_motion) = self
            .studio
            .as_ref()
            .map_or((false, 0), |s| (s.mic, s.motion));
        let mut startup = self.studio.as_ref().and_then(|s| s.startup);
        if old_motion != motion {
            let now = Instant::now();
            startup = (self.model == Some(AirPodsModel::AirPodsPro3) && matches!(motion, 14..=16))
                .then_some(MotionStartup {
                    retry_at: now + STARTUP_SILENCE,
                    ends_at: now + STARTUP_WINDOW,
                });
            self.poll_token = None;
            if !matches!(old_motion, 0 | 255) {
                send(motion_command(old_motion, false));
            }
            self.next_poll = (motion == MAX2_MOTION_SERVICE)
                .then(|| now + Duration::from_millis(200));
        }
        if mic != old_mic {
            send(if mic {
                vec![4, 0, 4, 0, 88, 0, 0, 0, 9, 0, 0, 1, 130, 0, 0, 0, 4, 150, 0]
            } else {
                vec![4, 0, 4, 0, 88, 0, 0, 0, 2, 0, 3, 1]
            });
        }
        if motion == 255 {
            send(vec![4, 0, 4, 0, 23, 0, 0, 0, 16, 0, 5, 0, 8, 129, 2, 34, 0]);
            send(vec![
                4, 0, 4, 0, 23, 0, 0, 0, 16, 0, 7, 0, 8, 130, 2, 16, 2, 34, 0,
            ]);
        } else if motion != 0 && motion != old_motion {
            send(motion_command(motion, true));
        }
        self.studio = (mic || motion != 0).then(|| StreamOwner {
            client,
            frames: frames.clone(),
            // Max 2 needs the regular timer to generate its own motion polls.
            writer: (motion != MAX2_MOTION_SERVICE).then(thread::current),
            mic,
            motion,
            startup,
        });
    }

    fn forward_private(&mut self, raw: &[u8]) {
        if raw[4] == 0x17 {
            self.observe_motion(raw, Instant::now());
        }
        if let Some(owner) = &self.studio
            && ((raw[4] == 0x58 && owner.mic) || (raw[4] == 0x17 && owner.motion != 0))
        {
            let max2_motion = raw[4] == 0x17 && owner.motion == 255 && self.max2_motion();
            let frame = ServiceToClient::AapFrame {
                hex: encode_hex_compact(raw),
                max2_motion,
            };
            if owner.frames.try_send(frame).is_ok()
                && let Some(writer) = &owner.writer
            {
                // Wake only this pipe's writer. The USB reader must never wait
                // for a slow consumer or write to a pipe itself.
                writer.unpark();
            }
        }
    }

    fn observe_motion(&mut self, raw: &[u8], now: Instant) {
        let Some(owner) = self.studio.as_mut() else { return };
        if let Some(startup) = &mut owner.startup {
            if parse_rtbuddy_motion_records(raw).iter().any(|record| {
                matches!(record, MotionRecord::Sample { service, .. } if *service == owner.motion)
            }) {
                startup.retry_at = now + STARTUP_SILENCE;
            }
            return;
        }
        if self.model != Some(AirPodsModel::AirPodsMax2)
            || !matches!(owner.motion, 255 | MAX2_MOTION_SERVICE)
        {
            return;
        }
        for record in parse_rtbuddy_motion_records(raw) {
            match record {
                MotionRecord::CatalogService(MAX2_MOTION_SERVICE) => self.max2_catalogued = true,
                // Unsolicited reports suppress polling. A response to a poll
                // uses field 3 instead and must not suppress the next request.
                MotionRecord::Sample {
                    service: MAX2_MOTION_SERVICE,
                    ..
                } if self.next_poll.is_some() => {
                    self.poll_token = None;
                    self.next_poll = Some(now + Duration::from_millis(160));
                }
                _ => {}
            }
        }
    }

    fn poll_motion(&mut self, client: usize, now: Instant, tx: &Sender<IpcInboundCmd>) {
        let Some(owner) = self.studio.as_mut().filter(|s| s.client == client) else {
            return;
        };
        if let Some(startup) = &mut owner.startup {
            if now >= startup.ends_at {
                owner.startup = None;
            } else if now >= startup.retry_at {
                let _ = tx.send(IpcInboundCmd::SendAap(motion_command(owner.motion, true)));
                startup.retry_at = now + STARTUP_SILENCE;
            }
            return;
        }
        let Some(due) = self.next_poll else { return };
        if now < due || owner.motion != MAX2_MOTION_SERVICE {
            return;
        }
        // Only this session (under the lock) creates weak references. The request
        // owns one until the dispatcher and USB worker have finished with it.
        let token = self.poll_token.get_or_insert_with(Arc::default);
        if Arc::weak_count(token) == 0 {
            let _ = tx.send(IpcInboundCmd::PollMotion(Arc::downgrade(token)));
        }
        // Skip missed deadlines instead of sending a burst after a stalled client.
        let period = Duration::from_micros(u64::from(motion_period_us(MAX2_MOTION_SERVICE)));
        self.next_poll = Some((due + period).max(now + period / 2));
    }

    fn new() -> Self {
        let status = ServiceToClient::Status {
            container: *airpods_transport::pnp::SERVICE_CONTAINER.lock().unwrap(),
            product_id: None,
            ble_proximity: true,
            le_scan_enabled: None,
            last_disconnect_reason: None,
            aap_connected: false,
            keepalive_suspended: false,
            adapter_taken: false,
            safe_mode: false,
            acl_handle: None,
            packets_rx: 0,
            packets_tx: 0,
            last_error: None,
        };

        Self {
            model: None,
            max2_catalogued: false,
            next_poll: None,
            poll_token: None,
            studio: None,
            jitter_owner: None,
            status,
            settings: Default::default(),
        }
    }

    fn active_handle(status: &ServiceToClient) -> Option<u16> {
        match status {
            ServiceToClient::Status {
                aap_connected: true,
                safe_mode: false,
                acl_handle,
                ..
            } => *acl_handle,
            _ => None,
        }
    }

    fn has_studio_owner(&self) -> bool {
        self.studio.is_some() || self.jitter_owner.is_some()
    }

    fn release_client(
        &mut self,
        client: usize,
        frames: &mpsc::SyncSender<ServiceToClient>,
        commands: &Sender<IpcInboundCmd>,
    ) {
        if self.has_studio_owner() {
            self.release_jitter_buffer(client, commands);
            self.stream(client, frames, commands, false, 0);
        }
    }

    fn clear_session(&mut self) {
        self.settings.clear();
        self.studio = None;
        self.jitter_owner = None;
        self.max2_catalogued = false;
        self.next_poll = None;
        self.poll_token = None;
    }

    fn update(&mut self, status: ServiceToClient) {
        if Self::active_handle(&status) != Self::active_handle(&self.status) {
            self.clear_session();
        }
        self.status = status;
    }

    fn remember(&mut self, raw: &[u8], msg: &ServiceToClient) {
        use airpods_protocol::{AapEvent::*, decode_aap_packet};
        if Self::active_handle(&self.status).is_none() {
            return;
        }
        let key = match decode_aap_packet(raw) {
            Some(Metadata { .. }) => 0,
            Some(DeviceNameChanged(_)) => 0xFF,
            Some(
                ListeningMode(_)
                | ListeningModeCycle(_)
                | ClickSpeed(_)
                | HoldDuration(_)
                | ToneVolume(_)
                | CaseSoundsConfig(_)
                | ConversationAwarenessConfig(_)
                | PersonalizedVolumeConfig(_)
                | AdaptiveNoiseLevel(_)
                | OneBudAncConfig(_)
                | SwipeVolumeConfig(_)
                | MicMode(_),
            ) => raw[6],
            _ => return,
        };
        self.settings.insert(key, msg.clone());
    }

    fn replay(&self, tx: &Sender<ServiceToClient>, studio_allowed: bool) {
        let _ = tx.send(self.status.clone());
        if studio_allowed && self.supports_jitter_buffer() {
            let _ = tx.send(ServiceToClient::JitterBuffer {
                request_id: 0,
                requested: JitterBuffer::Standard,
                busy: self.jitter_owner.is_some(),
            });
        }
        for msg in self.settings.values() {
            let _ = tx.send(msg.clone());
        }
    }
}

/// Multi-client Windows Named Pipe IPC server (`\\.\pipe\airpods-aap-v1`).
///
/// Uses an explicit SDDL DACL allowing LocalSystem + Administrators full control and
/// Authenticated Users (unprivileged `airpods.exe`) read/write access cleanly.
pub struct IpcServer {
    clients: Arc<Mutex<Vec<Sender<ServiceToClient>>>>,
    last_status: Arc<Mutex<Session>>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl IpcServer {
    pub fn start(product_id: Option<u16>) -> (Self, Receiver<IpcInboundCmd>) {
        let (cmd_tx, cmd_rx) = mpsc::channel::<IpcInboundCmd>();
        let clients: Arc<Mutex<Vec<Sender<ServiceToClient>>>> = Arc::new(Mutex::new(Vec::new()));
        let mut session = Session::new();
        session.model = product_id.map(AirPodsModel::from_product_id);
        let last_status = Arc::new(Mutex::new(session));
        let running = Arc::new(AtomicBool::new(true));

        let clients_bg = Arc::clone(&clients);
        let status_bg = Arc::clone(&last_status);
        let run_bg = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("airpods-ipc-accept".to_string())
            .spawn(move || accept_loop(clients_bg, status_bg, cmd_tx, run_bg))
            .ok();

        (
            Self {
                clients,
                last_status,
                running,
                worker,
            },
            cmd_rx,
        )
    }

    pub fn broadcast_aap_frame(&self, raw: &[u8]) {
        if let Ok(mut session) = self.last_status.lock() {
            if private_frame(raw) {
                session.forward_private(raw);
                return;
            }
            let msg = ServiceToClient::AapFrame {
                hex: encode_hex_compact(raw),
                max2_motion: false,
            };
            session.remember(raw, &msg);
            self.broadcast(msg);
        }
    }

    pub fn broadcast_ble_proximity(&self, rssi: i16, apple_mfg_payload: &[u8]) {
        self.broadcast(ServiceToClient::BleProximity {
            rssi,
            hex: encode_hex_compact(apple_mfg_payload),
        });
    }

    pub fn broadcast_incoming_acl(&self) {
        self.broadcast(ServiceToClient::IncomingAclRequest);
    }

    pub fn broadcast_diag(&self, message: String) {
        self.broadcast(ServiceToClient::Diagnostic { message });
    }

    pub fn broadcast_status(&self, link: &crate::l2cap_mitm::L2capMitm, last_error: Option<String>) {
        let Ok(mut session) = self.last_status.lock() else { return };
        let status = ServiceToClient::Status {
            container: *airpods_transport::pnp::SERVICE_CONTAINER.lock().unwrap(),
            product_id: session.model.map(AirPodsModel::product_id),
            ble_proximity: true,
            le_scan_enabled: link.le_scan_enabled(),
            last_disconnect_reason: link.last_disconnect_reason(),
            aap_connected: link.is_aap_open(),
            keepalive_suspended: link.keepalive_suspended(),
            adapter_taken: true,
            safe_mode: link.is_safe_mode(),
            acl_handle: link.acl_handle(),
            packets_rx: link.packets_rx,
            packets_tx: link.packets_tx,
            last_error,
        };
        session.update(status.clone());
        self.broadcast(status);
    }

    fn broadcast(&self, msg: ServiceToClient) {
        if let Ok(mut list) = self.clients.lock() {
            list.retain(|tx| tx.send(msg.clone()).is_ok());
        }
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            wake_blocking_accept();
            let _ = worker.join();
        }
    }
}

fn wake_blocking_accept() {
    let wide: Vec<u16> = AAP_IPC_PIPE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(h) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) && !h.is_invalid()
        {
            let _ = CloseHandle(h);
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn create_secure_pipe_instance() -> Option<HANDLE> {
    create_secure_pipe_instance_named(AAP_IPC_PIPE_NAME, 16384)
}

fn create_secure_pipe_instance_named(name: &str, buf_size: u32) -> Option<HANDLE> {
    let pipe_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    // LocalSystem: GA, Administrators: GA, Interactive desktop users: GRGW.
    // Excludes non-interactive batch/network/service accounts from touching AAP or mic streams.
    let sddl = w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)");
    let mut sd = PSECURITY_DESCRIPTOR::default();

    unsafe {
        let sd_ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl,
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok();

        // Fail closed if SDDL conversion ever fails (never fall back to default LocalSystem DACL,
        // which would lock out non-elevated desktop `airpods.exe` in Phase 4 Session 0).
        if !sd_ok || sd.0.is_null() {
            return None;
        }

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };

        let h = CreateNamedPipeW(
            PCWSTR(pipe_name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            buf_size,
            buf_size,
            0,
            Some(&sa),
        );

        let _ = LocalFree(windows::Win32::Foundation::HLOCAL(sd.0));

        if h.is_invalid() { None } else { Some(h) }
    }
}

fn client_in_session(pipe: HANDLE, active_session: u32) -> bool {
    unsafe {
        let mut pid = 0u32;
        if GetNamedPipeClientProcessId(pipe, &mut pid).is_err() || pid == 0 {
            return false;
        }
        let mut client_session = 0u32;
        if ProcessIdToSessionId(pid, &mut client_session).is_err() {
            return false;
        }
        active_session != u32::MAX && client_session == active_session
    }
}

fn connect_pipe_overlapped(pipe: HANDLE, running: &AtomicBool) -> bool {
    unsafe {
        let Ok(event) = CreateEventW(None, true, false, None) else {
            return false;
        };
        let mut ov = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let connected = match ConnectNamedPipe(pipe, Some(&mut ov)) {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let mut ok = false;
                while running.load(Ordering::Relaxed) {
                    if WaitForSingleObject(event, 200) == WAIT_OBJECT_0 {
                        let mut dummy = 0u32;
                        ok = GetOverlappedResult(pipe, &ov, &mut dummy, false).is_ok();
                        break;
                    }
                }
                if !ok {
                    let _ = CancelIoEx(pipe, Some(&ov));
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(pipe, &ov, &mut dummy, true);
                }
                ok
            }
            Err(_) => false,
        };
        let _ = CloseHandle(event);
        connected
    }
}

fn write_pipe_timeout(pipe: HANDLE, data: &[u8], event: HANDLE, timeout_ms: u32) -> bool {
    unsafe {
        let _ = ResetEvent(event);
        let mut ov = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut written = 0u32;
        match WriteFile(pipe, Some(data), None, Some(&mut ov)) {
            Ok(()) => {
                GetOverlappedResult(pipe, &ov, &mut written, false).is_ok()
                    && written as usize == data.len()
            }
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                if WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 {
                    GetOverlappedResult(pipe, &ov, &mut written, false).is_ok()
                        && written as usize == data.len()
                } else {
                    let _ = CancelIoEx(pipe, Some(&ov));
                    let _ = GetOverlappedResult(pipe, &ov, &mut written, true);
                    false
                }
            }
            Err(_) => false,
        }
    }
}

fn read_pipe_timeout(pipe: HANDLE, buf: &mut [u8], event: HANDLE, timeout_ms: u32) -> Option<usize> {
    unsafe {
        let _ = ResetEvent(event);
        let mut ov = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut got = 0u32;
        match ReadFile(pipe, Some(buf), None, Some(&mut ov)) {
            Ok(()) => {
                if GetOverlappedResult(pipe, &ov, &mut got, false).is_ok() && got > 0 {
                    Some(got as usize)
                } else {
                    None
                }
            }
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                if WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 {
                    if GetOverlappedResult(pipe, &ov, &mut got, false).is_ok() && got > 0 {
                        Some(got as usize)
                    } else {
                        None
                    }
                } else {
                    let _ = CancelIoEx(pipe, Some(&ov));
                    let _ = GetOverlappedResult(pipe, &ov, &mut got, true);
                    None
                }
            }
            Err(_) => None,
        }
    }
}

fn accept_loop(
    clients: Arc<Mutex<Vec<Sender<ServiceToClient>>>>,
    last_status: Arc<Mutex<Session>>,
    cmd_tx: Sender<IpcInboundCmd>,
    running: Arc<AtomicBool>,
) {
    while running.load(Ordering::Relaxed) {
        let Some(pipe) = create_secure_pipe_instance() else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };

        let connected = connect_pipe_overlapped(pipe, &running);
        if !connected || !running.load(Ordering::Relaxed) {
            unsafe {
                let _ = CloseHandle(pipe);
            }
            if !running.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
            continue;
        }

        // Use the same decision for this pipe's capability announcement and commands.
        let studio_allowed = client_in_session(pipe, unsafe { WTSGetActiveConsoleSessionId() });
        let (tx, rx) = mpsc::channel::<ServiceToClient>();
        if let Ok(st) = last_status.lock()
            && let Ok(mut list) = clients.lock()
        {
            st.replay(&tx, studio_allowed);
            list.push(tx);
        }

        let cmd_tx_c = cmd_tx.clone();
        let session = last_status.clone();
        let run_c = Arc::clone(&running);
        let pipe_raw = pipe.0 as isize;
        let _ = thread::Builder::new()
            .name("airpods-ipc-client".to_string())
            .spawn(move || {
                serve_pipe_client(
                    HANDLE(pipe_raw as *mut c_void),
                    rx,
                    cmd_tx_c,
                    run_c,
                    session,
                    studio_allowed,
                    PIPE_IO_TIMEOUT_MS,
                );
            });
    }
}

fn serve_pipe_client(
    pipe: HANDLE,
    rx: Receiver<ServiceToClient>,
    cmd_tx: Sender<IpcInboundCmd>,
    running: Arc<AtomicBool>,
    session: Arc<Mutex<Session>>,
    studio_allowed: bool,
    io_timeout_ms: u32,
) {
    let Ok(io_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
        unsafe {
            let _ = DisconnectNamedPipe(pipe);
            let _ = CloseHandle(pipe);
        }
        return;
    };
    let (frames, media) = mpsc::sync_channel(24);
    let client = pipe.0 as usize;
    let mut read_buf = Vec::<u8>::with_capacity(2048);
    let mut chunk = [0u8; 1024];

    'serve: while running.load(Ordering::Relaxed) {
        // 1. Flush outbound service events to UI client with bounded timeout so a hung
        // client cannot pin `session.studio` and keep the AirPods mic open indefinitely.
        let mut broken = false;
        for msg in rx.try_iter().chain(media.try_iter()).take(32) {
            if let Ok(mut line) = serde_json::to_string(&msg) {
                line.push('\n');
                if !write_pipe_timeout(pipe, line.as_bytes(), io_event, io_timeout_ms) {
                    broken = true;
                    break;
                }
            }
        }
        if broken {
            break;
        }

        let mut wait_for_media = false;
        if studio_allowed && let Ok(mut state) = session.lock() {
            state.poll_motion(client, Instant::now(), &cmd_tx);
            wait_for_media = state
                .studio
                .as_ref()
                .is_some_and(|s| s.client == client && s.writer.is_some());
        }
        // 2. Peek and read inbound commands from UI client
        let mut avail = 0u32;
        if unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut avail), None) }.is_err() {
            break;
        }
        if avail > 0 {
            let to_read = (avail as usize).min(chunk.len());
            let Some(got) = read_pipe_timeout(pipe, &mut chunk[..to_read], io_event, io_timeout_ms)
            else {
                break;
            };
            read_buf.extend_from_slice(&chunk[..got]);
            if read_buf.len() > 16 * 1024 {
                break;
            }
            while let Some(pos) = read_buf.iter().position(|&b| b == b'\n') {
                let bytes: Vec<u8> = read_buf.drain(..=pos).collect();
                let Ok(line) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                if let Ok(cmd) = serde_json::from_str::<ClientToService>(line.trim()) {
                    let Ok(mut state) = session.lock() else { break 'serve };
                    match cmd {
                        ClientToService::Studio { mic, motion } => {
                            if studio_allowed || (!mic && motion == 0) {
                                state.stream(client, &frames, &cmd_tx, mic, motion);
                            }
                        }
                        ClientToService::SetJitterBuffer { mode, request_id } => {
                            if !studio_allowed {
                                continue;
                            }
                            let reply = state.set_jitter_buffer(client, mode, request_id, &cmd_tx);
                            drop(state);
                            if let Some(reply) = reply {
                                let Ok(mut line) = serde_json::to_vec(&reply) else { break 'serve };
                                line.push(b'\n');
                                if !write_pipe_timeout(pipe, &line, io_event, io_timeout_ms) {
                                    break 'serve;
                                }
                            }
                        }
                        ClientToService::SendAap { hex } => {
                            if let Some(raw) = decode_hex(&hex)
                                && allow_raw_command(&raw)
                            {
                                // Keep cached settings fresh for non-echoing H2 0x09 config writes
                                // (excluding ListeningMode 0x0D which AirPods echo authoritatively)
                                // and Rename (0x001A).
                                let is_cacheable_ctrl = raw.len() >= 7
                                    && raw[0..6] == [4, 0, 4, 0, 9, 0]
                                    && raw[6] != airpods_protocol::aap::CTRL_LISTENING_MODE;
                                let is_rename =
                                    raw.len() >= 10 && raw[0..6] == [4, 0, 4, 0, 0x1A, 0];
                                if is_cacheable_ctrl || is_rename {
                                    let msg = ServiceToClient::AapFrame {
                                        hex,
                                        max2_motion: false,
                                    };
                                    state.remember(&raw, &msg);
                                }
                                let _ = cmd_tx.send(IpcInboundCmd::SendAap(raw));
                            }
                        }
                        ClientToService::SetSafeMode { enabled } => {
                            let _ = cmd_tx.send(IpcInboundCmd::SetSafeMode(enabled));
                        }
                        // Packet capture can only be enabled explicitly at service launch.
                        ClientToService::SetPcapLogging { .. } | ClientToService::Ping => {}
                    }
                }
            }
        } else if wait_for_media {
            // An unpark between draining the channel and parking is retained.
            // The timeout still services commands when no samples arrive.
            thread::park_timeout(Duration::from_millis(8));
        } else {
            // Preserve the high-resolution sleep for the 50 Hz poll schedule.
            thread::sleep(Duration::from_millis(8));
        }
    }

    if let Ok(mut state) = session.lock() {
        state.release_client(client, &frames, &cmd_tx);
    }
    unsafe {
        let _ = CloseHandle(io_event);
        let _ = DisconnectNamedPipe(pipe);
        let _ = CloseHandle(pipe);
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn only_console_clients_receive_the_pro3_buffer_capability() {
        let mut s = Session::new();
        s.model = Some(AirPodsModel::AirPodsPro3);
        if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut s.status {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        let (tx, rx) = mpsc::channel();
        s.replay(&tx, false);
        assert_eq!(rx.try_recv().unwrap(), s.status);
        assert!(rx.try_recv().is_err());
        s.replay(&tx, true);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [
            s.status,
            ServiceToClient::JitterBuffer { request_id: 0, requested: JitterBuffer::Standard, busy: false },
        ]);
    }

    #[test]
    fn jitter_buffer_is_pro3_only_and_scoped_to_the_requesting_pipe() {
        let mut s = Session::new();
        let (tx, rx) = mpsc::channel();
        let request = JitterBuffer::LowLatency;
        s.model = Some(AirPodsModel::AirPodsPro3);
        assert!(s.set_jitter_buffer(1, request, 7, &tx).is_none());
        if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut s.status {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        for model in [None, Some(AirPodsModel::AirPodsMax2), Some(AirPodsModel::AirPodsPro2UsbC)] {
            s.model = model;
            assert!(s.set_jitter_buffer(1, request, 7, &tx).is_none());
        }
        assert!(rx.try_recv().is_err());
        assert!(!allow_raw_command(&request.encode()));
        assert!(!allow_raw_command(&[4, 0, 4, 0, 9, 0, 11, 1, 0, 0, 0]));
        assert!(allow_raw_command(&airpods_protocol::aap::encode_claim_connection()));
        s.model = Some(AirPodsModel::AirPodsPro3);
        assert_eq!(s.set_jitter_buffer(1, request, 7, &tx), Some(ServiceToClient::JitterBuffer {
            request_id: 7, requested: request, busy: false,
        }));
        let IpcInboundCmd::SetJitterBuffer(_, owner) = rx.try_recv().unwrap() else { panic!() };
        assert!(matches!(s.set_jitter_buffer(2, JitterBuffer::LowLatency, 8, &tx),
            Some(ServiceToClient::JitterBuffer { request_id: 8, busy: true, .. })));
        s.release_jitter_buffer(2, &tx);
        assert!(owner.upgrade().is_some() && rx.try_recv().is_err());
        s.release_jitter_buffer(1, &tx);
        assert!(owner.upgrade().is_none());
        assert!(matches!(rx.try_recv(), Ok(IpcInboundCmd::SetJitterBuffer(JitterBuffer::Standard, _))));
        s.set_jitter_buffer(2, request, 7, &tx);
        let IpcInboundCmd::SetJitterBuffer(_, owner) = rx.try_recv().unwrap() else { panic!() };
        s.update(Session::new().status);
        assert!(owner.upgrade().is_none());
    }

    #[test]
    fn default_and_studio_pipe_exit_both_restore_150_during_playback() {
        for close_pipe in [false, true] {
            let mut session = Session::new();
            session.model = Some(AirPodsModel::AirPodsPro3);
            if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut session.status {
                *aap_connected = true;
                *acl_handle = Some(1);
            }
            let mut link = crate::l2cap_mitm::test_playback_link();
            link.begin_windows_tx(&[1, 0x20, 7, 0, 3, 0, 0x51, 0, 0x20, 7, 8]);
            link.on_acl_rx(&[1, 0x20, 6, 0, 2, 0, 0x41, 0, 0x22, 7]);
            assert!(link.playback_active());
            let (tx, rx) = mpsc::channel();
            let mut dispatch = |expected: JitterBuffer| {
                let IpcInboundCmd::SetJitterBuffer(mode, owner) = rx.try_recv().unwrap() else {
                    panic!("Expected Studio buffer command");
                };
                assert_eq!(mode, expected);
                link.set_jitter_buffer(mode, owner);
                assert_eq!(&link.pop_tx_acl().unwrap()[8..], expected.encode());
                link.complete_jitter_write();
                assert!(!link.has_pending_aap_tx());
            };
            for (id, mode) in [(1, JitterBuffer::LowLatency), (2, JitterBuffer::Ms40), (3, JitterBuffer::Ms30)] {
                let reply = session.set_jitter_buffer(1, mode, id, &tx).unwrap();
                assert_eq!(reply, ServiceToClient::JitterBuffer { request_id: id, requested: mode, busy: false });
                dispatch(mode);
            }
            if close_pipe {
                session.release_jitter_buffer(1, &tx);
            } else {
                session.set_jitter_buffer(1, JitterBuffer::Standard, 7, &tx).unwrap();
            }
            dispatch(JitterBuffer::Standard);
            session.release_jitter_buffer(1, &tx);
            assert!(rx.try_recv().is_err() && session.jitter_owner.is_none());
        }
    }

    #[test]
    fn pro3_reasserts_the_rate_only_for_its_owner_after_a_startup_gap() {
        let mut s = Session::new();
        if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut s.status {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        let (tx, rx) = mpsc::channel();
        let (frames, _reader) = mpsc::sync_channel(1);
        s.model = Some(AirPodsModel::AirPodsPro3);
        s.stream(1, &frames, &tx, false, 255);
        assert!(s.studio.as_ref().unwrap().startup.is_none());
        s.stream(1, &frames, &tx, false, 16);
        assert_eq!(rx.try_iter().count(), 3);
        let owner = s.studio.as_ref().unwrap();
        assert_eq!(owner.writer.as_ref().unwrap().id(), thread::current().id());
        let startup = owner.startup.unwrap();
        let due = startup.retry_at;
        let report = |id, x: i16| {
            let mut raw = airpods_protocol::studio::AAP_RTBUDDY_PREFIX.to_vec();
            raw.extend([64, 0, 58, 62, 8, id, 26, 58, 1]);
            raw.resize(12 + 64, 0);
            raw[38..40].copy_from_slice(&x.to_le_bytes());
            raw
        };
        s.observe_motion(&report(16, 8192), due);
        s.poll_motion(1, due, &tx);
        assert!(rx.try_recv().is_err());

        // Mic changes preserve the retry clock. Invalid or unrelated frames
        // cannot keep the stream alive, and other clients cannot trigger it.
        s.stream(1, &frames, &tx, true, 16);
        assert_eq!(rx.try_iter().count(), 1);
        let retry = due + STARTUP_SILENCE;
        s.observe_motion(&report(16, 42), retry);
        s.observe_motion(&report(15, 8192), retry);
        s.poll_motion(2, retry, &tx);
        s.poll_motion(1, retry - Duration::from_millis(1), &tx);
        assert!(rx.try_recv().is_err());
        s.poll_motion(1, retry, &tx);
        s.poll_motion(1, retry, &tx);
        let IpcInboundCmd::SendAap(packet) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!(packet, motion_command(16, true));
        assert!(s.studio.as_ref().unwrap().mic);
        s.poll_motion(1, startup.ends_at, &tx);
        assert!(s.studio.as_ref().unwrap().startup.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn startup_retries_do_not_survive_stop_or_link_loss_or_apply_to_other_models() {
        let (tx, rx) = mpsc::channel();
        let (frames, _reader) = mpsc::sync_channel(1);
        for model in [None, Some(AirPodsModel::AirPodsPro2UsbC), Some(AirPodsModel::AirPodsPro3)] {
            let mut s = Session::new();
            if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut s.status {
                *aap_connected = true;
                *acl_handle = Some(42);
            }
            s.model = model;
            s.stream(1, &frames, &tx, false, 16);
            assert_eq!(rx.try_iter().count(), 1);
            s.poll_motion(1, Instant::now() + STARTUP_SILENCE, &tx);
            assert_eq!(rx.try_iter().count(), usize::from(model == Some(AirPodsModel::AirPodsPro3)));
            s.stream(1, &frames, &tx, false, 0);
            s.poll_motion(1, Instant::now() + 2 * STARTUP_SILENCE, &tx);
            assert_eq!(rx.try_iter().count(), 1);
            s.stream(1, &frames, &tx, false, 16);
            s.update(Session::new().status);
            s.poll_motion(1, Instant::now() + STARTUP_SILENCE, &tx);
            assert_eq!(rx.try_iter().count(), 1);
        }
    }

    #[test]
    fn max2_polling_requires_catalog_and_owner_and_stops_with_session() {
        let mut s = Session::new();
        let mut status = s.status.clone();
        if let ServiceToClient::Status {
            aap_connected,
            acl_handle,
            ..
        } = &mut status
        {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        s.update(status);
        let (tx, rx) = mpsc::channel();
        let (frames, reader) = mpsc::sync_channel(1);
        s.stream(1, &frames, &tx, false, 6);
        assert!(rx.try_recv().is_err());
        s.model = Some(AirPodsModel::AirPodsMax2);
        s.stream(1, &frames, &tx, false, 6);
        assert!(rx.try_recv().is_err());
        s.stream(1, &frames, &tx, false, 255);
        assert_eq!(rx.try_iter().count(), 2);
        let wrap = |field: u8, data: &[u8]| {
            let mut packet = airpods_protocol::studio::AAP_RTBUDDY_PREFIX.to_vec();
            packet.extend([data.len() as u8 + 2, 0, field, data.len() as u8]);
            packet.extend(data);
            packet
        };
        let marker = b"AccessoryService\x0a\x00\x00\x09devmotion6";
        let mut record = vec![8, 6, 18, marker.len() as u8];
        record.extend(marker);
        let catalog = wrap(42, &record);
        s.model = None;
        s.forward_private(&catalog);
        assert!(matches!(
            reader.try_recv().unwrap(),
            ServiceToClient::AapFrame { max2_motion: false, .. }
        ));
        assert!(!s.max2_catalogued);
        s.model = Some(AirPodsModel::AirPodsMax2);
        s.forward_private(&catalog);
        assert!(matches!(
            reader.try_recv().unwrap(),
            ServiceToClient::AapFrame { max2_motion: true, .. }
        ));
        s.stream(1, &frames, &tx, false, 6);
        assert!(s.studio.as_ref().unwrap().writer.is_none());
        let IpcInboundCmd::SendAap(start) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(&start[23..], &20_000u32.to_le_bytes());
        for id in 14..=16 {
            assert_eq!(&motion_command(id, true)[23..], &10_000u32.to_le_bytes());
        }
        let due = s.next_poll.unwrap();
        s.poll_motion(2, due, &tx);
        s.poll_motion(1, due - Duration::from_millis(1), &tx);
        assert!(rx.try_recv().is_err());
        s.poll_motion(1, due, &tx);
        let IpcInboundCmd::PollMotion(poll) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(private_frame(&airpods_protocol::studio::MAX2_MOTION_POLL));
        let mut compact = [0; 60];
        compact[0] = 6;
        compact[2] = 1;
        compact[23] = 32;
        s.observe_motion(&wrap(26, &compact), due);
        assert_eq!(s.next_poll, Some(due + Duration::from_millis(20)));
        let mut regular = vec![8, 6, 26, 58];
        regular.extend(&compact[2..]);
        let mut invalid = regular.clone();
        invalid[24..26].copy_from_slice(&42i16.to_le_bytes());
        s.observe_motion(&wrap(58, &invalid), due);
        assert_eq!(s.next_poll, Some(due + Duration::from_millis(20)));
        assert!(poll.upgrade().is_some());
        s.observe_motion(&wrap(58, &regular), due);
        assert!(poll.upgrade().is_none());
        assert_eq!(s.next_poll, Some(due + Duration::from_millis(160)));
        s.poll_motion(1, due + Duration::from_millis(20), &tx);
        assert!(rx.try_recv().is_err());
        s.stream(1, &frames, &tx, false, 0);
        let IpcInboundCmd::SendAap(stop) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(stop, motion_command(6, false));
        assert!(s.next_poll.is_none());
        s.stream(1, &frames, &tx, false, 6);
        assert!(s.next_poll.is_some());
        s.update(Session::new().status);
        assert!(s.studio.is_none() && !s.max2_catalogued && s.next_poll.is_none());
    }

    #[test]
    fn blocked_polls_coalesce_and_cannot_survive_a_stop_or_reconnect() {
        let mut s = Session::new();
        if let ServiceToClient::Status { aap_connected, acl_handle, .. } = &mut s.status {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        s.model = Some(AirPodsModel::AirPodsMax2);
        s.max2_catalogued = true;
        let (tx, rx) = mpsc::channel();
        let (frames, _reader) = mpsc::sync_channel(1);
        let take_poll = || {
            let IpcInboundCmd::PollMotion(request) = rx.try_recv().unwrap() else {
                panic!("expected poll")
            };
            request
        };
        s.stream(1, &frames, &tx, false, 6);
        assert_eq!(rx.try_iter().count(), 1);
        let due = s.next_poll.unwrap();
        for tick in 0..50 {
            s.poll_motion(1, due + Duration::from_millis(tick * 20), &tx);
        }
        let pending = take_poll();
        assert!(rx.try_recv().is_err());
        s.stream(1, &frames, &tx, false, 0);
        assert!(pending.upgrade().is_none());
        s.stream(1, &frames, &tx, false, 6);
        assert_eq!(rx.try_iter().count(), 2);
        assert!(pending.upgrade().is_none());
        s.poll_motion(1, s.next_poll.unwrap(), &tx);
        drop(take_poll()); // USB worker consumed it. The next period can request another.
        s.poll_motion(1, s.next_poll.unwrap(), &tx);
        let pending = take_poll();
        s.update(Session::new().status);
        assert!(pending.upgrade().is_none());
    }

    #[test]
    fn media_is_exclusive_and_disconnect_stops_both_streams() {
        let mut s = Session::new();
        if let ServiceToClient::Status {
            aap_connected,
            acl_handle,
            ..
        } = &mut s.status
        {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        let (tx, rx) = mpsc::channel();
        let (frames, _reader) = mpsc::sync_channel(1);
        s.stream(1, &frames, &tx, true, 15);
        s.stream(2, &frames, &tx, false, 0);
        assert_eq!(s.studio.as_ref().unwrap().client, 1);
        s.stream(1, &frames, &tx, false, 0);
        assert!(s.studio.is_none());
        let packets: Vec<_> = rx
            .try_iter()
            .map(|cmd| match cmd {
                IpcInboundCmd::SendAap(raw) => raw,
                _ => panic!(),
            })
            .collect();
        assert_eq!(packets.len(), 4);
        assert!(packets.iter().all(|p| private_frame(p)));
        assert_eq!(packets[1][17], 15);
        assert_eq!(&packets[2][23..], &[0; 4]);
        assert_eq!(packets[3][10], 3);
    }
    #[test]
    fn replay_latest_settings_only_for_current_channel() {
        let mut session = Session::new();
        let mut status = session.status.clone();
        if let ServiceToClient::Status {
            aap_connected,
            acl_handle,
            ..
        } = &mut status
        {
            *aap_connected = true;
            *acl_handle = Some(42);
        }
        session.update(status.clone());
        let frame = |raw: &[u8]| ServiceToClient::AapFrame {
            hex: encode_hex_compact(raw),
            max2_motion: false,
        };
        let latest = [4, 0, 4, 0, 9, 0, 13, 2, 0, 0, 0];
        let h2 = [4, 0, 4, 0, 9, 0, 37, 1, 0, 0, 0];
        for raw in [
            &[4, 0, 4, 0, 9, 0, 13, 1, 0, 0, 0][..],
            &h2,
            &latest,
            &[4, 0, 4, 0, 6, 0, 0, 0],
            &[4, 0, 4, 0, 4, 0, 1, 8, 1, 50, 2, 1],
        ] {
            session.remember(raw, &frame(raw));
        }
        session.update(status.clone());
        let (tx, rx) = mpsc::channel();
        session.replay(&tx, true);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [status.clone(), frame(&latest), frame(&h2)]
        );
        session.update(Session::new().status);
        session.update(status.clone());
        session.replay(&tx, true);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [status]);
    }

    #[test]
    fn aap_drop_clears_studio_ownership_for_reconnect() {
        let mut s = Session::new();
        let mut connected = s.status.clone();
        if let ServiceToClient::Status {
            aap_connected,
            acl_handle,
            ..
        } = &mut connected
        {
            *aap_connected = true;
            *acl_handle = Some(7);
        }
        s.update(connected.clone());
        let (tx, _rx) = mpsc::channel();
        let (frames, _reader) = mpsc::sync_channel(1);
        s.stream(10, &frames, &tx, true, 15);
        assert_eq!(s.studio.as_ref().unwrap().client, 10);

        // AirPods disconnected (put into case) -> studio ownership released automatically.
        s.update(Session::new().status);
        assert!(s.studio.is_none());

        // Reconnect on new ACL handle -> new client can immediately claim Studio.
        s.update(connected);
        s.stream(20, &frames, &tx, false, 15);
        assert_eq!(s.studio.as_ref().unwrap().client, 20);
    }

    #[test]
    fn hung_studio_client_times_out_and_stops_streams() {
        let pipe_name = format!(r"\\.\pipe\airpods-aap-test-{}", std::process::id());
        // Tiny 256-byte pipe buffer so a client that stops reading stalls WriteFile immediately.
        let server_pipe = create_secure_pipe_instance_named(&pipe_name, 256).expect("test pipe");
        let running = Arc::new(AtomicBool::new(true));
        let session = Arc::new(Mutex::new(Session::new()));
        {
            let mut s = session.lock().unwrap();
            if let ServiceToClient::Status {
                aap_connected,
                acl_handle,
                ..
            } = &mut s.status
            {
                *aap_connected = true;
                *acl_handle = Some(99);
            }
        }
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (srv_tx, srv_rx) = mpsc::channel();
        let run_srv = Arc::clone(&running);
        let sess_srv = Arc::clone(&session);
        let pipe_raw = server_pipe.0 as isize;
        let server_thread = thread::spawn(move || {
            let p = HANDLE(pipe_raw as *mut c_void);
            assert!(connect_pipe_overlapped(p, &run_srv));
            // Both ends live in this test process, even on a headless CI/SSH worker.
            let mut test_session = 0;
            unsafe { ProcessIdToSessionId(std::process::id(), &mut test_session) }.unwrap();
            assert!(!client_in_session(p, u32::MAX));
            assert!(!client_in_session(p, test_session ^ 1));
            let allowed = client_in_session(p, test_session);
            serve_pipe_client(p, srv_rx, cmd_tx, run_srv, sess_srv, allowed, 200);
        });

        // Connect client, claim Studio {mic:true, motion:15}, then intentionally NEVER read.
        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let client_pipe = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
            .expect("client connect")
        };
        let req = serde_json::to_string(&ClientToService::Studio {
            mic: true,
            motion: 15,
        })
        .unwrap()
            + "\n";
        let mut written = 0u32;
        unsafe {
            WriteFile(client_pipe, Some(req.as_bytes()), Some(&mut written), None).unwrap();
        }

        // Wait until server registers Studio ownership.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while session.lock().unwrap().studio.is_none() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(session.lock().unwrap().studio.is_some());

        // Flood large frames so the 256-byte pipe buffer fills up and WriteFile stalls -> 200ms timeout.
        let payload = "AA".repeat(400);
        for _ in 0..8 {
            let _ = srv_tx.send(ServiceToClient::AapFrame {
                hex: payload.clone(),
                max2_motion: false,
            });
        }

        server_thread.join().expect("server exited on timeout");
        unsafe {
            let _ = CloseHandle(client_pipe);
        }

        // Ownership must be released AND both STOP commands (0x17 disable + 0x58 stop) emitted!
        assert!(session.lock().unwrap().studio.is_none());
        let packets: Vec<Vec<u8>> = cmd_rx
            .try_iter()
            .map(|c| match c {
                IpcInboundCmd::SendAap(raw) => raw,
                _ => panic!("unexpected cmd"),
            })
            .collect();
        assert_eq!(packets.len(), 4, "expected start(mic,motion) + stop(motion,mic)");
        assert_eq!(packets[2][4], 0x17);
        assert_eq!(&packets[2][23..], &[0; 4]);
        assert_eq!(packets[3][4], 0x58);
        assert_eq!(packets[3][10], 3);
    }
}
