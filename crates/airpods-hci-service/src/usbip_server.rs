use crate::ipc_server::IpcServer;
use crate::l2cap_mitm::{L2capMitm, MitmAclRxAction, MitmEventAction};
use crate::pcap::{H4PacketType, HciDirection, PcapNgWriter};
use crate::winusb_host::{UsbDeviceMetadata, UsbPipeError, WinUsbHost};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

fn hci_elapsed_secs() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn trace_hci_event(ev: &[u8]) {
    if ev.len() < 2 {
        return;
    }
    let code = ev[0];
    let params = &ev[2..];
    match code {
        0x03 if params.len() >= 3 => {
            let status = params[0];
            let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
            println!(
                "[hci +{:.3}s] EVT ConnComplete status=0x{status:02X} handle=0x{handle:04X}",
                hci_elapsed_secs()
            );
        }
        0x04 => {
            println!("[hci +{:.3}s] EVT ConnRequest (incoming)", hci_elapsed_secs());
        }
        0x05 if params.len() >= 4 => {
            let status = params[0];
            let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
            let reason = params[3];
            println!(
                "[hci +{:.3}s] EVT DisconnComplete status=0x{status:02X} handle=0x{handle:04X} reason=0x{reason:02X}",
                hci_elapsed_secs()
            );
        }
        _ => {}
    }
}

fn trace_hci_command(cmd: &[u8]) {
    if cmd.len() < 3 {
        return;
    }
    let opcode = u16::from_le_bytes([cmd[0], cmd[1]]);
    let params = &cmd[3..];
    match opcode {
        0x200C if !params.is_empty() => {
            println!(
                "[hci +{:.3}s] CMD LE_Set_Scan_Enable enable={}",
                hci_elapsed_secs(),
                params[0]
            );
        }
        0x2042 if !params.is_empty() => {
            println!(
                "[hci +{:.3}s] CMD LE_Set_Extended_Scan_Enable enable={}",
                hci_elapsed_secs(),
                params[0]
            );
        }
        0x0405 => {
            println!(
                "[hci +{:.3}s] CMD Create_Connection (Classic page)",
                hci_elapsed_secs()
            );
        }
        0x0409 => {
            println!(
                "[hci +{:.3}s] CMD Accept_Connection_Request",
                hci_elapsed_secs()
            );
        }
        _ => {}
    }
}

pub const USBIP_PORT: u16 = 3240;
pub const USBIP_BUSID: &str = "1-1";
const USBIP_VERSION: u16 = 0x0111;

const OP_REQ_DEVLIST: u16 = 0x8005;
const OP_REP_DEVLIST: u16 = 0x0005;
const OP_REQ_IMPORT: u16 = 0x8003;
const OP_REP_IMPORT: u16 = 0x0003;

const USBIP_CMD_SUBMIT: u32 = 0x0000_0001;
const USBIP_CMD_UNLINK: u32 = 0x0000_0002;
const USBIP_RET_SUBMIT: u32 = 0x0000_0003;
const USBIP_RET_UNLINK: u32 = 0x0000_0004;

const USBIP_DIR_OUT: u32 = 0;
const USBIP_DIR_IN: u32 = 1;

/// Maximum consecutive WinUSB pipe stalls before treating the physical USB handle as reset/lost.
const MAX_CONSECUTIVE_PIPE_STALLS: u32 = 8;

/// Outcome of a single supervised USB/IP import epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbipEpochOutcome {
    /// Clean service stop requested (`running == false`).
    Stopped,
    /// Active USB/IP session detached or attach timed out; supervisor should reopen WinUSB & re-attach.
    Detached {
        had_import: bool,
        session_duration: Duration,
        device_lost: bool,
    },
}

/// Cross-thread zero-latency notifier waking the Bulk OUT worker immediately whenever an IPC
/// command (`SendAap` / `SetSafeMode`) or inbound HCI/L2CAP frame enqueues outbound AAP traffic.
#[derive(Default)]
pub struct AapTxWaker {
    active_queue: Mutex<Option<Weak<BulkOutQueue>>>,
}

impl AapTxWaker {
    pub fn notify(&self) {
        let target = self
            .active_queue
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(Weak::upgrade));
        if let Some(q) = target {
            q.notify_all();
        }
    }

    fn bind(&self, q: &Arc<BulkOutQueue>) {
        if let Ok(mut g) = self.active_queue.lock() {
            *g = Some(Arc::downgrade(q));
        }
    }

    fn clear(&self) {
        if let Ok(mut g) = self.active_queue.lock() {
            *g = None;
        }
    }
}

/// Binds the loopback-only USB/IP v1.1.1 listener (`127.0.0.1:3240`) once across S0ix reconnect epochs.
pub fn bind_usbip_listener() -> Result<TcpListener, String> {
    let listener = TcpListener::bind(("127.0.0.1", USBIP_PORT))
        .map_err(|e| format!("Failed to bind 127.0.0.1:{USBIP_PORT}: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking failed: {e}"))?;
    println!("USB/IP v1.1.1 server listening on 127.0.0.1:{USBIP_PORT} (busid={USBIP_BUSID})");
    Ok(listener)
}

/// Runs one USB/IP import epoch (`OP_REQ_DEVLIST` discovery followed by a single `OP_REQ_IMPORT`
/// session), joining all USB pipe workers deterministically before returning so the caller can
/// safely reopen `WinUsbHost` after Modern Standby (S0ix) or USB port resets.
#[allow(clippy::too_many_arguments)]
pub fn run_usbip_epoch(
    listener: &TcpListener,
    usb: Arc<WinUsbHost>,
    mitm: Arc<Mutex<L2capMitm>>,
    aap_waker: Arc<AapTxWaker>,
    ipc: Arc<IpcServer>,
    pcap: Arc<Mutex<Option<PcapNgWriter>>>,
    running: Arc<AtomicBool>,
    epoch_abort: &AtomicBool,
) -> UsbipEpochOutcome {
    let wait_started = Instant::now();

    while running.load(Ordering::Relaxed) && !epoch_abort.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _peer)) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));

                let mut hdr = [0u8; 8];
                if stream.read_exact(&mut hdr).is_err() {
                    continue;
                }
                let version = u16::from_be_bytes([hdr[0], hdr[1]]);
                let code = u16::from_be_bytes([hdr[2], hdr[3]]);
                if version != USBIP_VERSION {
                    continue;
                }

                match code {
                    OP_REQ_DEVLIST => {
                        let mut resp = Vec::with_capacity(340);
                        resp.extend_from_slice(&USBIP_VERSION.to_be_bytes());
                        resp.extend_from_slice(&OP_REP_DEVLIST.to_be_bytes());
                        resp.extend_from_slice(&0u32.to_be_bytes()); // status OK
                        resp.extend_from_slice(&1u32.to_be_bytes()); // 1 device
                        encode_usbip_device(&mut resp, &usb.meta, true);
                        let _ = stream.write_all(&resp);
                        let _ = stream.flush();
                    }
                    OP_REQ_IMPORT => {
                        let mut busid_buf = [0u8; 32];
                        if stream.read_exact(&mut busid_buf).is_err() {
                            continue;
                        }
                        let busid_end = busid_buf.iter().position(|&b| b == 0).unwrap_or(32);
                        let req_busid = std::str::from_utf8(&busid_buf[..busid_end]).unwrap_or("");

                        let mut resp = Vec::with_capacity(320);
                        resp.extend_from_slice(&USBIP_VERSION.to_be_bytes());
                        resp.extend_from_slice(&OP_REP_IMPORT.to_be_bytes());
                        if req_busid != USBIP_BUSID {
                            resp.extend_from_slice(&1u32.to_be_bytes()); // status error
                            let _ = stream.write_all(&resp);
                            continue;
                        }
                        resp.extend_from_slice(&0u32.to_be_bytes()); // status OK
                        encode_usbip_device(&mut resp, &usb.meta, false);
                        if stream.write_all(&resp).is_err() || stream.flush().is_err() {
                            continue;
                        }

                        println!(
                            "USB/IP client attached to virtual Bluetooth adapter ({req_busid})"
                        );
                        let import_started = Instant::now();
                        let device_lost =
                            run_urb_loop(stream, usb, mitm, aap_waker, ipc, pcap, Arc::clone(&running));
                        let session_duration = import_started.elapsed();
                        println!("USB/IP client detached.");

                        if !running.load(Ordering::Relaxed) {
                            return UsbipEpochOutcome::Stopped;
                        }
                        return UsbipEpochOutcome::Detached {
                            had_import: true,
                            session_duration,
                            device_lost,
                        };
                    }
                    _ => {}
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if epoch_abort.load(Ordering::Relaxed)
                    || wait_started.elapsed() >= Duration::from_secs(15)
                {
                    return UsbipEpochOutcome::Detached {
                        had_import: false,
                        session_duration: Duration::ZERO,
                        device_lost: false,
                    };
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    if !running.load(Ordering::Relaxed) {
        UsbipEpochOutcome::Stopped
    } else {
        UsbipEpochOutcome::Detached {
            had_import: false,
            session_duration: Duration::ZERO,
            device_lost: false,
        }
    }
}

struct Ep0Job {
    seqnum: u32,
    transfer_len: usize,
    setup: [u8; 8],
    out_data: Vec<u8>,
}

struct BulkOutJob {
    seqnum: u32,
    pipe_id: u8,
    data: Vec<u8>,
}

struct OutQueueState {
    jobs: VecDeque<BulkOutJob>,
    wake_gen: u64,
}

/// Condvar-driven FIFO queue for Bulk OUT URBs + zero-latency AAP TX / credit-release wakeups.
struct BulkOutQueue {
    state: Mutex<OutQueueState>,
    cv: Condvar,
}

enum OutNext {
    AapReady,
    Job(BulkOutJob),
    Exit,
}

impl BulkOutQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(OutQueueState {
                jobs: VecDeque::new(),
                wake_gen: 0,
            }),
            cv: Condvar::new(),
        }
    }

    fn push(&self, job: BulkOutJob) {
        if let Ok(mut st) = self.state.lock() {
            st.jobs.push_back(job);
            st.wake_gen = st.wake_gen.wrapping_add(1);
            self.cv.notify_all();
        }
    }

    fn notify_all(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.wake_gen = st.wake_gen.wrapping_add(1);
            self.cv.notify_all();
        }
    }

    fn current_gen(&self) -> u64 {
        self.state.lock().map(|s| s.wake_gen).unwrap_or(0)
    }

    fn wait_for_credit_change(
        &self,
        seen_gen: u64,
        timeout: Duration,
        session_alive: &AtomicBool,
        running: &AtomicBool,
    ) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        if st.wake_gen == seen_gen
            && session_alive.load(Ordering::Relaxed)
            && running.load(Ordering::Relaxed)
        {
            let _ = self.cv.wait_timeout(st, timeout);
            return;
        }
        let _ = &mut st;
    }

    fn wait_next(
        &self,
        mitm: &Mutex<L2capMitm>,
        session_alive: &AtomicBool,
        running: &AtomicBool,
    ) -> OutNext {
        let Ok(mut st) = self.state.lock() else {
            return OutNext::Exit;
        };
        loop {
            if !session_alive.load(Ordering::Relaxed) || !running.load(Ordering::Relaxed) {
                return OutNext::Exit;
            }
            let aap_can_send = mitm
                .lock()
                .ok()
                .is_some_and(|m| m.has_pending_aap_tx() && !m.at_classic_credit_cap());
            if aap_can_send {
                return OutNext::AapReady;
            }
            if let Some(job) = st.jobs.pop_front() {
                return OutNext::Job(job);
            }
            let Ok((next_st, _)) = self.cv.wait_timeout(st, Duration::from_millis(50)) else {
                return OutNext::Exit;
            };
            st = next_st;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingInUrb {
    seqnum: u32,
    transfer_len: usize,
}

/// Strict-FIFO queue of live (non-unlinked) USB IN URBs for a single USB endpoint.
///
/// Prevents a subtle Windows `bthusb.sys` USB Selective Suspend bug: when Windows cancels
/// a pending Interrupt IN (`0x81`) or Bulk IN (`0x82`) URB via `USBIP_CMD_UNLINK`, removing
/// its `seqnum` here ensures our single persistent `WinUsb_ReadPipe` thread NEVER delivers
/// an incoming HCI Event (like `HCI_Connection_Complete`) to an already-unlinked URB!
struct PendingInQueue {
    urbs: Mutex<VecDeque<PendingInUrb>>,
    cv: Condvar,
}

impl PendingInQueue {
    fn new() -> Self {
        Self {
            urbs: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        }
    }

    fn push(&self, seqnum: u32, transfer_len: usize) {
        if let Ok(mut q) = self.urbs.lock() {
            q.push_back(PendingInUrb {
                seqnum,
                transfer_len,
            });
            self.cv.notify_all();
        }
    }

    fn remove(&self, seqnum: u32) -> bool {
        if let Ok(mut q) = self.urbs.lock()
            && let Some(pos) = q.iter().position(|u| u.seqnum == seqnum)
        {
            q.remove(pos);
            return true;
        }
        false
    }

    fn wait_front_len(&self, session_alive: &AtomicBool, running: &AtomicBool) -> Option<usize> {
        let mut q = self.urbs.lock().ok()?;
        while q.is_empty()
            && session_alive.load(Ordering::Relaxed)
            && running.load(Ordering::Relaxed)
        {
            q = self.cv.wait(q).ok()?;
        }
        if !session_alive.load(Ordering::Relaxed) || !running.load(Ordering::Relaxed) {
            return None;
        }
        q.front().map(|u| u.transfer_len)
    }

    fn wait_pop_live(
        &self,
        session_alive: &AtomicBool,
        running: &AtomicBool,
    ) -> Option<PendingInUrb> {
        let mut q = self.urbs.lock().ok()?;
        while q.is_empty()
            && session_alive.load(Ordering::Relaxed)
            && running.load(Ordering::Relaxed)
        {
            q = self.cv.wait(q).ok()?;
        }
        if !session_alive.load(Ordering::Relaxed) || !running.load(Ordering::Relaxed) {
            return None;
        }
        q.pop_front()
    }

    fn try_pop_live(&self) -> Option<PendingInUrb> {
        self.urbs.lock().ok()?.pop_front()
    }

    fn notify_all(&self) {
        let _guard = self.urbs.lock();
        self.cv.notify_all();
    }
}

static A2DP_OUT_LOG_COUNT: AtomicU64 = AtomicU64::new(0);
static UNLINK_LOG_COUNT: AtomicU64 = AtomicU64::new(0);

// Submit one complete injected L2CAP PDU per turn in the Windows Bulk OUT worker.
// No lock is held during WinUSB I/O, so the interrupt reader can still release credits.
#[allow(clippy::too_many_arguments)]
fn send_next_aap_pdu(
    ipc: &IpcServer,
    usb: &WinUsbHost,
    mitm: &Mutex<L2capMitm>,
    pcap: &Mutex<Option<PcapNgWriter>>,
    out_queue: &BulkOutQueue,
    session_alive: &AtomicBool,
    running: &AtomicBool,
    device_lost: &AtomicBool,
    writer: &Arc<Mutex<TcpStream>>,
) {
    let mut first = true;
    loop {
        if !session_alive.load(Ordering::Relaxed) || !running.load(Ordering::Relaxed) {
            return;
        }
        let seen_gen = out_queue.current_gen();
        let mut wait_credit = false;
        let next = mitm.lock().ok().and_then(|mut m| {
            if !first && !m.next_is_continuation() {
                return None;
            }
            if m.has_pending_aap_tx() && m.at_classic_credit_cap() {
                wait_credit = true;
                return None;
            }
            m.pop_tx_acl()
        });
        let next = if wait_credit {
            // All 7 Classic controller slots are busy; wait briefly for 0x13 to free 1 slot
            // so AAP takes the very next slot without overflowing the controller buffer pool.
            out_queue.wait_for_credit_change(
                seen_gen,
                Duration::from_millis(15),
                session_alive,
                running,
            );
            mitm.lock().ok().and_then(|mut m| {
                if !first && !m.next_is_continuation() {
                    return None;
                }
                m.pop_tx_acl()
            })
        } else {
            next
        };
        let Some(acl) = next else {
            return;
        };
        if !transmit_aap_acl(ipc, usb, mitm, pcap, &acl, session_alive, device_lost, writer) {
            return;
        }
        first = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn transmit_aap_acl(
    ipc: &IpcServer,
    usb: &WinUsbHost,
    mitm: &Mutex<L2capMitm>,
    pcap: &Mutex<Option<PcapNgWriter>>,
    acl: &[u8],
    session_alive: &AtomicBool,
    device_lost: &AtomicBool,
    writer: &Arc<Mutex<TcpStream>>,
) -> bool {
    if let Ok(mut p) = pcap.lock()
        && let Some(w) = p.as_mut()
    {
        let _ = w.write_hci_packet(HciDirection::Sent, H4PacketType::AclData, acl);
    }
    let jitter = acl.len() == 19 && airpods_protocol::aap::is_jitter_buffer_control(&acl[8..]);
    let result = usb.write_pipe(usb.meta.bulk_out_ep, acl);
    if matches!(result, Ok(n) if n == acl.len()) {
        if let Ok(mut m) = mitm.lock() {
            if jitter {
                let held = m.keepalive_suspended();
                m.complete_jitter_write();
                if held != m.keepalive_suspended() {
                    ipc.broadcast_status(&m, None);
                }
            }
            m.finish_bulk_write();
        }
        if jitter {
            let ms = u32::from_le_bytes(acl[15..19].try_into().unwrap());
            println!("[aap] A2DP jitter buffer request sent: {ms} ms (0x0B)");
        }
        return true;
    }
    if let Ok(mut m) = mitm.lock() {
        m.abort_tx();
    }
    if let Err(UsbPipeError::Disconnected(ref msg)) = result {
        eprintln!("[usbip] AAP Bulk OUT device disconnected ({msg}) — ending session");
        flag_device_lost(device_lost, session_alive, writer);
    } else if !matches!(result, Err(UsbPipeError::Aborted)) {
        if jitter && matches!(result, Err(UsbPipeError::PipeStall(_))) {
            usb.reset_pipe(usb.meta.bulk_out_ep);
        }
        eprintln!(
            "[usbip] AAP Bulk OUT failed (expected {} bytes): {result:?}",
            acl.len()
        );
    }
    false
}

fn flag_device_lost(
    device_lost: &AtomicBool,
    session_alive: &AtomicBool,
    writer: &Arc<Mutex<TcpStream>>,
) {
    device_lost.store(true, Ordering::SeqCst);
    session_alive.store(false, Ordering::SeqCst);
    if let Ok(s) = writer.lock() {
        let _ = s.shutdown(Shutdown::Both);
    }
}

fn read_exact_while_alive(
    reader: &mut TcpStream,
    mut buf: &mut [u8],
    session_alive: &AtomicBool,
    running: &AtomicBool,
) -> std::io::Result<()> {
    while !buf.is_empty() {
        if !session_alive.load(Ordering::Relaxed) || !running.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "session stopping",
            ));
        }
        match reader.read(buf) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "usbip peer closed",
                ));
            }
            Ok(n) => buf = &mut buf[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn run_urb_loop(
    mut reader: TcpStream,
    usb: Arc<WinUsbHost>,
    mitm: Arc<Mutex<L2capMitm>>,
    aap_waker: Arc<AapTxWaker>,
    ipc: Arc<IpcServer>,
    pcap: Arc<Mutex<Option<PcapNgWriter>>>,
    running: Arc<AtomicBool>,
) -> bool {
    let _ = reader.set_read_timeout(Some(Duration::from_millis(200)));
    let Ok(writer_clone) = reader.try_clone() else {
        return false;
    };
    let writer = Arc::new(Mutex::new(writer_clone));
    let session_alive = Arc::new(AtomicBool::new(true));
    let device_lost = Arc::new(AtomicBool::new(false));

    // Dedicated strict-FIFO EP0 Control worker (HCI Commands & USB descriptor requests)
    let (ep0_tx, ep0_rx) = mpsc::channel::<Ep0Job>();
    let usb_ep0 = Arc::clone(&usb);
    let mitm_ep0 = Arc::clone(&mitm);
    let pcap_ep0 = Arc::clone(&pcap);
    let writer_ep0 = Arc::clone(&writer);
    let ep0_worker = thread::Builder::new()
        .name("usbip-ep0-fifo".to_string())
        .spawn(move || {
            while let Ok(mut job) = ep0_rx.recv() {
                execute_ep0_control(
                    job.seqnum,
                    job.transfer_len,
                    job.setup,
                    &mut job.out_data,
                    &usb_ep0,
                    &mitm_ep0,
                    &pcap_ep0,
                    &writer_ep0,
                );
            }
        })
        .ok();

    // Submit both sources here. A mutex around WritePipe alone cannot keep the completion
    // ledger in wire order and cannot prevent AAP from splitting a Windows L2CAP PDU.
    let out_queue = Arc::new(BulkOutQueue::new());
    aap_waker.bind(&out_queue);
    let out_q_worker = Arc::clone(&out_queue);
    let usb_out = Arc::clone(&usb);
    let mitm_out = Arc::clone(&mitm);
    let alive_out = Arc::clone(&session_alive);
    let lost_out = Arc::clone(&device_lost);
    let run_out = Arc::clone(&running);
    let pcap_out = Arc::clone(&pcap);
    let writer_out = Arc::clone(&writer);
    let ipc_out = Arc::clone(&ipc);
    let out_worker = thread::Builder::new()
        .name("usbip-bulk-out-fifo".to_string())
        .spawn(move || {
            while alive_out.load(Ordering::Relaxed) && run_out.load(Ordering::Relaxed) {
                send_next_aap_pdu(
                    &ipc_out,
                    &usb_out,
                    &mitm_out,
                    &pcap_out,
                    &out_q_worker,
                    &alive_out,
                    &run_out,
                    &lost_out,
                    &writer_out,
                );
                let job = match out_q_worker.wait_next(&mitm_out, &alive_out, &run_out) {
                    OutNext::AapReady => continue,
                    OutNext::Job(job) => job,
                    OutNext::Exit => break,
                };
                let mut tracked = false;
                let mut avdtp_write = false;
                if job.pipe_id == usb_out.meta.bulk_out_ep {
                    if job.data.len() > 64 {
                        let n = A2DP_OUT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                        if n < 5 {
                            println!(
                                "[usbip] Bulk OUT A2DP/large frame #{} len={}B pipe=0x{:02X}",
                                n + 1,
                                job.data.len(),
                                job.pipe_id
                            );
                        }
                    }
                    if let Ok(mut p) = pcap_out.lock()
                        && let Some(w) = p.as_mut()
                    {
                        let _ = w.write_hci_packet(
                            HciDirection::Sent,
                            H4PacketType::AclData,
                            &job.data,
                        );
                    }
                    let diags = if let Ok(mut m) = mitm_out.lock() {
                        tracked = m.begin_windows_tx(&job.data);
                        avdtp_write = tracked && m.awaiting_avdtp_write();
                        m.drain_diag_events()
                    } else {
                        Vec::new()
                    };
                    for msg in diags {
                        ipc_out.broadcast_diag(msg);
                    }
                } else {
                    println!(
                        "[usbip] Non-default OUT pipe=0x{:02X} seq={} len={}B",
                        job.pipe_id,
                        job.seqnum,
                        job.data.len()
                    );
                }

                let result = usb_out.write_pipe(job.pipe_id, &job.data);
                let written = matches!(result, Ok(n) if n == job.data.len());
                if tracked && let Ok(mut m) = mitm_out.lock() {
                    if !written {
                        m.abort_tx();
                    } else if avdtp_write {
                        let held = m.keepalive_suspended();
                        m.complete_avdtp_write();
                        m.finish_bulk_write();
                        if held != m.keepalive_suspended() {
                            ipc_out.broadcast_status(&m, None);
                        }
                        let diags = m.drain_diag_events();
                        drop(m);
                        for msg in diags {
                            ipc_out.broadcast_diag(msg);
                        }
                    } else {
                        m.finish_bulk_write();
                    }
                }
                match result {
                    Ok(n) => {
                        let _ = send_ret_submit(&writer_out, job.seqnum, 0, n as u32, &[]);
                    }
                    Err(UsbPipeError::Disconnected(err)) => {
                        eprintln!(
                            "[usbip] PIPE OUT 0x{:02X} seq={} DISCONNECTED: {err}",
                            job.pipe_id, job.seqnum
                        );
                        let _ = send_ret_submit(&writer_out, job.seqnum, -19, 0, &[]);
                        flag_device_lost(&lost_out, &alive_out, &writer_out);
                        break;
                    }
                    Err(UsbPipeError::Aborted) => break,
                    Err(UsbPipeError::PipeStall(err)) => {
                        eprintln!(
                            "[usbip] PIPE OUT 0x{:02X} seq={} STALL: {err}",
                            job.pipe_id, job.seqnum
                        );
                        usb_out.reset_pipe(job.pipe_id);
                        let _ = send_ret_submit(&writer_out, job.seqnum, -71, 0, &[]);
                    }
                }
            }
        })
        .ok();

    // One persistent reader thread + strict-FIFO PendingInQueue per USB IN endpoint (0x81, 0x82, ...).
    let mut in_pipes: HashMap<u8, (Arc<PendingInQueue>, Option<JoinHandle<()>>)> = HashMap::new();

    while running.load(Ordering::Relaxed) && session_alive.load(Ordering::Relaxed) {
        let mut cmd_hdr = [0u8; 48];
        if read_exact_while_alive(&mut reader, &mut cmd_hdr, &session_alive, &running).is_err() {
            break;
        }
        let command = u32::from_be_bytes([cmd_hdr[0], cmd_hdr[1], cmd_hdr[2], cmd_hdr[3]]);
        let seqnum = u32::from_be_bytes([cmd_hdr[4], cmd_hdr[5], cmd_hdr[6], cmd_hdr[7]]);
        let direction = u32::from_be_bytes([cmd_hdr[12], cmd_hdr[13], cmd_hdr[14], cmd_hdr[15]]);
        let ep = u32::from_be_bytes([cmd_hdr[16], cmd_hdr[17], cmd_hdr[18], cmd_hdr[19]]) as u8;

        match command {
            USBIP_CMD_SUBMIT => {
                let transfer_len_raw =
                    i32::from_be_bytes([cmd_hdr[24], cmd_hdr[25], cmd_hdr[26], cmd_hdr[27]]);
                // USB Bluetooth traffic is much smaller than a megabyte. Reject
                // malformed lengths before allocating or losing framing.
                if !(0..=1_048_576).contains(&transfer_len_raw) || direction > USBIP_DIR_IN {
                    break;
                }
                let transfer_len = transfer_len_raw as usize;
                // USB/IP v1.1.1 encodes `number_of_packets = -1` (`0xFFFFFFFF`, signed INT32)
                // for all non-isochronous (Control, Interrupt, Bulk) transfers!
                let num_iso_raw =
                    i32::from_be_bytes([cmd_hdr[32], cmd_hdr[33], cmd_hdr[34], cmd_hdr[35]]);
                if !(-1..=1024).contains(&num_iso_raw) {
                    break;
                }
                let num_iso = parse_cmd_submit_iso_count(num_iso_raw);
                let mut setup = [0u8; 8];
                setup.copy_from_slice(&cmd_hdr[40..48]);

                let out_data = if direction == USBIP_DIR_OUT && transfer_len > 0 {
                    let mut buf = vec![0u8; transfer_len];
                    if read_exact_while_alive(&mut reader, &mut buf, &session_alive, &running)
                        .is_err()
                    {
                        break;
                    }
                    buf
                } else {
                    Vec::new()
                };

                // Consume trailing ISO descriptors if present and short-circuit with a
                // framing-valid USBIP_RET_SUBMIT (preserving TCP stream framing for usbip2_ude.sys!).
                if num_iso > 0 {
                    println!(
                        "[usbip] ISO URB ep={ep} dir={direction} packets={num_iso} len={transfer_len} -> rejecting cleanly"
                    );
                    let mut iso_desc = vec![0u8; num_iso * 16];
                    if read_exact_while_alive(&mut reader, &mut iso_desc, &session_alive, &running)
                        .is_err()
                    {
                        break;
                    }
                    let iso_reply = build_iso_reject_ret_submit(seqnum, num_iso, &iso_desc);
                    if send_raw_usbip_packet(&writer, &iso_reply).is_err() {
                        break;
                    }
                    continue;
                }

                if ep == 0 {
                    if ep0_tx
                        .send(Ep0Job {
                            seqnum,
                            transfer_len,
                            setup,
                            out_data,
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                if direction == USBIP_DIR_OUT {
                    let pipe_id = ep & 0x7F;
                    out_queue.push(BulkOutJob {
                        seqnum,
                        pipe_id,
                        data: out_data,
                    });
                    continue;
                }

                // USB IN endpoint (Interrupt IN 0x81 = HCI Events, Bulk IN 0x82 = ACL RX):
                // enqueue into the endpoint's single persistent FIFO reader!
                if direction == USBIP_DIR_IN {
                    let pipe_id = ep | 0x80;
                    let queue = ensure_in_pipe_reader(
                        &mut in_pipes,
                        pipe_id,
                        &usb,
                        &mitm,
                        &out_queue,
                        &ipc,
                        &pcap,
                        &writer,
                        &session_alive,
                        &device_lost,
                        &running,
                    );
                    queue.push(seqnum, transfer_len);
                }
            }
            USBIP_CMD_UNLINK => {
                let unlink_seq =
                    u32::from_be_bytes([cmd_hdr[20], cmd_hdr[21], cmd_hdr[22], cmd_hdr[23]]);
                let mut removed = false;
                for (q, _) in in_pipes.values() {
                    if q.remove(unlink_seq) {
                        removed = true;
                        break;
                    }
                }
                // USB/IP v1.1.1: `-ECONNRESET` (-104) confirms a pending URB was unlinked;
                // `0` indicates it had already completed prior to CMD_UNLINK.
                let status = if removed { -104 } else { 0 };
                let ucount = UNLINK_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                if ucount < 15 {
                    println!(
                        "[usbip] UNLINK seq={seqnum} target={unlink_seq} removed={removed} -> status={status}"
                    );
                }
                let _ = send_ret_unlink(&writer, seqnum, unlink_seq, status);
            }
            _ => break,
        }
    }

    session_alive.store(false, Ordering::SeqCst);
    aap_waker.clear();
    drop(ep0_tx);
    out_queue.notify_all();
    for (q, _) in in_pipes.values() {
        q.notify_all();
    }
    usb.abort_all_pipes();

    if let Some(h) = ep0_worker {
        let _ = h.join();
    }
    if let Some(h) = out_worker {
        let _ = h.join();
    }
    for (_, (_, handle)) in in_pipes {
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
    if let Ok(mut m) = mitm.lock() {
        m.reset_link();
    }
    publish_mitm_status_throttled(&mitm, &ipc, true);
    device_lost.load(Ordering::Relaxed)
}

#[allow(clippy::too_many_arguments)]
fn ensure_in_pipe_reader(
    in_pipes: &mut HashMap<u8, (Arc<PendingInQueue>, Option<JoinHandle<()>>)>,
    pipe_id: u8,
    usb: &Arc<WinUsbHost>,
    mitm: &Arc<Mutex<L2capMitm>>,
    out_queue: &Arc<BulkOutQueue>,
    ipc: &Arc<IpcServer>,
    pcap: &Arc<Mutex<Option<PcapNgWriter>>>,
    writer: &Arc<Mutex<TcpStream>>,
    session_alive: &Arc<AtomicBool>,
    device_lost: &Arc<AtomicBool>,
    running: &Arc<AtomicBool>,
) -> Arc<PendingInQueue> {
    if let Some((q, _)) = in_pipes.get(&pipe_id) {
        return Arc::clone(q);
    }

    let queue = Arc::new(PendingInQueue::new());
    let q_bg = Arc::clone(&queue);
    let usb_bg = Arc::clone(usb);
    let mitm_bg = Arc::clone(mitm);
    let out_q_bg = Arc::clone(out_queue);
    let ipc_bg = Arc::clone(ipc);
    let pcap_bg = Arc::clone(pcap);
    let writer_bg = Arc::clone(writer);
    let alive_bg = Arc::clone(session_alive);
    let lost_bg = Arc::clone(device_lost);
    let run_bg = Arc::clone(running);

    let handle = thread::Builder::new()
        .name(format!("usbip-in-0x{pipe_id:02x}"))
        .spawn(move || {
            run_in_pipe_reader(
                pipe_id, &q_bg, &usb_bg, &mitm_bg, &out_q_bg, &ipc_bg, &pcap_bg, &writer_bg,
                &alive_bg, &lost_bg, &run_bg,
            );
        })
        .ok();

    in_pipes.insert(pipe_id, (Arc::clone(&queue), handle));
    queue
}

#[allow(clippy::too_many_arguments)]
fn run_in_pipe_reader(
    pipe_id: u8,
    queue: &PendingInQueue,
    usb: &WinUsbHost,
    mitm: &Arc<Mutex<L2capMitm>>,
    out_queue: &BulkOutQueue,
    ipc: &IpcServer,
    pcap: &Arc<Mutex<Option<PcapNgWriter>>>,
    writer: &Arc<Mutex<TcpStream>>,
    session_alive: &AtomicBool,
    device_lost: &AtomicBool,
    running: &AtomicBool,
) {
    let mut in_buf = Vec::new();
    let mut consecutive_stalls = 0u32;
    while session_alive.load(Ordering::Relaxed) && running.load(Ordering::Relaxed) {
        let Some(front_len) = queue.wait_front_len(session_alive, running) else {
            break;
        };
        let read_len = front_len.max(1);
        if in_buf.len() < read_len {
            in_buf.resize(read_len, 0);
        }

        let n = match usb.read_pipe(pipe_id, &mut in_buf[..read_len]) {
            Ok(n) => {
                consecutive_stalls = 0;
                n
            }
            Err(err) => {
                if !session_alive.load(Ordering::Relaxed)
                    || !running.load(Ordering::Relaxed)
                    || matches!(err, UsbPipeError::Aborted)
                {
                    break;
                }
                match err {
                    UsbPipeError::Disconnected(msg) => {
                        eprintln!(
                            "[usbip] IN pipe 0x{pipe_id:02X} device disconnected ({msg}) — triggering S0ix/USB recovery"
                        );
                        flag_device_lost(device_lost, session_alive, writer);
                        break;
                    }
                    UsbPipeError::PipeStall(msg) => {
                        consecutive_stalls += 1;
                        if consecutive_stalls >= MAX_CONSECUTIVE_PIPE_STALLS {
                            eprintln!(
                                "[usbip] IN pipe 0x{pipe_id:02X} stalled {consecutive_stalls}x ({msg}) — reopening WinUSB"
                            );
                            flag_device_lost(device_lost, session_alive, writer);
                            break;
                        }
                        usb.reset_pipe(pipe_id);
                        if let Some(urb) = queue.try_pop_live() {
                            let _ = send_ret_submit(writer, urb.seqnum, -71, 0, &[]);
                        }
                        thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                    UsbPipeError::Aborted => break,
                }
            }
        };
        let slice = &in_buf[..n];

        let forward_payload = if pipe_id == usb.meta.interrupt_in_ep {
            if let Ok(mut p) = pcap.lock()
                && let Some(w) = p.as_mut()
            {
                let _ = w.write_hci_packet(HciDirection::Received, H4PacketType::Event, slice);
            }
            // Observe advertisements already requested by Windows. Never consume or
            // synthesize controller events, or take ownership of Windows' scan state.
            crate::scm::observe_event(slice);
            trace_hci_event(slice);
            crate::ble_reports::visit_proximity(slice, |rssi, tlv| {
                static LAST_BLE_LOG_MS: AtomicU64 = AtomicU64::new(0);
                let now_ms = (hci_elapsed_secs() * 1000.0) as u64;
                let prev = LAST_BLE_LOG_MS.load(Ordering::Relaxed);
                if tlv.len() >= 5
                    && tlv[3] == 0x30
                    && tlv[4] == 0x20
                    && now_ms.saturating_sub(prev) >= 2000
                {
                    LAST_BLE_LOG_MS.store(now_ms, Ordering::Relaxed);
                    println!(
                        "[hci +{:.3}s] BLE 0x2030 rssi={rssi}",
                        now_ms as f64 / 1000.0
                    );
                }
                ipc.broadcast_ble_proximity(rssi, tlv);
            });
            let (action, state_changed, incoming_acl, wake_out, diags) = mitm
                .lock()
                .map(|mut m| {
                    // Exclude le_scan_enabled from state_changed so scan toggles piggyback on
                    // the 1500ms heartbeat without forcing immediate status broadcasts.
                    let prev = (
                        m.is_aap_open(),
                        m.acl_handle(),
                        m.is_safe_mode(),
                        m.last_disconnect_reason(),
                        m.keepalive_suspended(),
                    );
                    let prev_in_flight = m.total_classic_in_flight();
                    let act = m.on_hci_event(slice);
                    let incoming = m.take_incoming_acl_request();
                    let diags = m.drain_diag_events();
                    let next = (
                        m.is_aap_open(),
                        m.acl_handle(),
                        m.is_safe_mode(),
                        m.last_disconnect_reason(),
                        m.keepalive_suspended(),
                    );
                    let wake =
                        m.has_pending_aap_tx() || m.total_classic_in_flight() < prev_in_flight;
                    (act, prev != next, incoming, wake, diags)
                })
                .unwrap_or_else(|_| {
                    (
                        MitmEventAction::Forward(slice.to_vec()),
                        false,
                        false,
                        false,
                        Vec::new(),
                    )
                });
            if wake_out {
                out_queue.notify_all();
            }
            if incoming_acl {
                ipc.broadcast_incoming_acl();
            }
            for msg in diags {
                ipc.broadcast_diag(msg);
            }
            publish_mitm_status_throttled(mitm, ipc, state_changed);
            match action {
                MitmEventAction::Forward(fwd) => Some(fwd),
                MitmEventAction::Consume => None,
            }
        } else if pipe_id == usb.meta.bulk_in_ep {
            if let Ok(mut p) = pcap.lock()
                && let Some(w) = p.as_mut()
            {
                let _ = w.write_hci_packet(HciDirection::Received, H4PacketType::AclData, slice);
            }
            let (action, aap_frames, state_changed, wake_out, diags) =
                if let Ok(mut m) = mitm.lock() {
                    let prev = (
                        m.is_aap_open(),
                        m.acl_handle(),
                        m.is_safe_mode(),
                        m.last_disconnect_reason(),
                        m.keepalive_suspended(),
                    );
                    let act = m.on_acl_rx(slice);
                    let mut frames = Vec::new();
                    while let Some(f) = m.pop_inbound_aap() {
                        frames.push(f);
                    }
                    let next = (
                        m.is_aap_open(),
                        m.acl_handle(),
                        m.is_safe_mode(),
                        m.last_disconnect_reason(),
                        m.keepalive_suspended(),
                    );
                    (
                        act,
                        frames,
                        prev != next,
                        m.has_pending_aap_tx(),
                        m.drain_diag_events(),
                    )
                } else {
                    (
                        MitmAclRxAction::Forward,
                        Vec::new(),
                        false,
                        false,
                        Vec::new(),
                    )
                };
            if wake_out {
                out_queue.notify_all();
            }
            for f in aap_frames {
                ipc.broadcast_aap_frame(&f);
            }
            for msg in diags {
                ipc.broadcast_diag(msg);
            }
            publish_mitm_status_throttled(mitm, ipc, state_changed);
            match action {
                MitmAclRxAction::Forward => Some(slice.to_vec()),
                MitmAclRxAction::ForwardRebuilt(rebuilt) => Some(rebuilt),
                MitmAclRxAction::Consume => None,
            }
        } else {
            Some(slice.to_vec())
        };

        let Some(payload) = forward_payload else {
            continue;
        };

        // Deliver strictly to the next LIVE (non-unlinked) URB so an unlinked suspend URB
        // can NEVER swallow an incoming HCI Connection Complete or ACL packet!
        let Some(urb) = queue.wait_pop_live(session_alive, running) else {
            break;
        };
        let send_len = payload.len().min(urb.transfer_len);
        let _ = send_ret_submit(writer, urb.seqnum, 0, send_len as u32, &payload[..send_len]);
    }
}

static URB_TRACE_COUNT: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::too_many_arguments)]
fn execute_ep0_control(
    seqnum: u32,
    transfer_len: usize,
    setup: [u8; 8],
    out_data: &mut [u8],
    usb: &WinUsbHost,
    mitm: &Arc<Mutex<L2capMitm>>,
    pcap: &Arc<Mutex<Option<PcapNgWriter>>>,
    writer: &Arc<Mutex<TcpStream>>,
) {
    let trace_n = URB_TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
    let is_in = (setup[0] & 0x80) != 0;
    // Control Endpoint 0 (includes HCI Commands when bmRequestType == 0x20)
    if !is_in {
        if setup[0] == 0x20 {
            if let Ok(mut m) = mitm.lock() {
                m.on_hci_command(out_data);
                let _ = m.rewrite_hci_command(out_data);
            }
            trace_hci_command(out_data);
            if let Ok(mut p) = pcap.lock()
                && let Some(w) = p.as_mut()
            {
                let _ = w.write_hci_packet(HciDirection::Sent, H4PacketType::Command, out_data);
            }
        }
        match usb.control_transfer(setup, out_data) {
            Ok(n) => {
                if trace_n < 30 {
                    println!(
                        "[usbip] EP0 OUT seq={seqnum} setup={:02X?} len={} -> OK({n})",
                        setup,
                        out_data.len()
                    );
                }
                let _ = send_ret_submit(writer, seqnum, 0, n as u32, &[]);
            }
            Err(err) => {
                eprintln!(
                    "[usbip] EP0 OUT seq={seqnum} setup={:02X?} ERR: {err}",
                    setup
                );
                let _ = send_ret_submit(writer, seqnum, -32, 0, &[]);
            }
        }
    } else {
        let mut in_buf = vec![0u8; transfer_len];
        match usb.control_transfer(setup, &mut in_buf) {
            Ok(n) => {
                let n = n.min(transfer_len);
                if trace_n < 30 {
                    println!(
                        "[usbip] EP0 IN  seq={seqnum} setup={:02X?} req={transfer_len} -> OK({n})",
                        setup
                    );
                }
                let _ = send_ret_submit(writer, seqnum, 0, n as u32, &in_buf[..n]);
            }
            Err(err) => {
                if trace_n < 40 {
                    eprintln!(
                        "[usbip] EP0 IN  seq={seqnum} setup={:02X?} ERR: {err}",
                        setup
                    );
                }
                let _ = send_ret_submit(writer, seqnum, -32, 0, &[]);
            }
        }
    }
}

static LAST_STATUS_PUBLISH_MS: AtomicU64 = AtomicU64::new(0);

fn publish_mitm_status_throttled(mitm: &Arc<Mutex<L2capMitm>>, ipc: &IpcServer, force: bool) {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let now_ms = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    if !force {
        let prev = LAST_STATUS_PUBLISH_MS.load(Ordering::Relaxed);
        if now_ms.saturating_sub(prev) < 1500 {
            return;
        }
    }
    LAST_STATUS_PUBLISH_MS.store(now_ms, Ordering::Relaxed);

    if let Ok(m) = mitm.lock() {
        ipc.broadcast_status(&m, None);
    }
}

/// Builds a wire-valid USB/IP v1.1.1 `USBIP_RET_SUBMIT` rejection for an Isochronous URB
/// (`num_iso > 0`), preserving exact `48 + num_iso * 16` TCP framing (`actual_length = 0`,
/// `number_of_packets = num_iso`, `error_count = num_iso`, and `num_iso` 16-byte descriptors).
fn build_iso_reject_ret_submit(seqnum: u32, num_iso: usize, req_iso_desc: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(48 + num_iso * 16);
    let status: i32 = -32; // -EPIPE (endpoint stalled / SCO alt-setting unsupported)
    let count = num_iso as u32;
    buf.extend_from_slice(&USBIP_RET_SUBMIT.to_be_bytes());
    buf.extend_from_slice(&seqnum.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes()); // devid
    buf.extend_from_slice(&0u32.to_be_bytes()); // direction
    buf.extend_from_slice(&0u32.to_be_bytes()); // ep
    buf.extend_from_slice(&status.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes()); // actual_length = 0
    buf.extend_from_slice(&0u32.to_be_bytes()); // start_frame
    buf.extend_from_slice(&count.to_be_bytes()); // number_of_packets
    buf.extend_from_slice(&count.to_be_bytes()); // error_count
    buf.extend_from_slice(&[0u8; 8]); // padding

    let pkt_err = (status as u32).to_be_bytes();
    for i in 0..num_iso {
        let base = i * 16;
        if base + 8 <= req_iso_desc.len() {
            // Preserve original offset + length fields from inbound usbip_iso_packet_descriptor
            buf.extend_from_slice(&req_iso_desc[base..base + 8]);
        } else {
            buf.extend_from_slice(&[0u8; 8]);
        }
        buf.extend_from_slice(&0u32.to_be_bytes()); // actual_length = 0
        buf.extend_from_slice(&pkt_err); // status = -EPIPE
    }
    buf
}

fn send_raw_usbip_packet(writer: &Arc<Mutex<TcpStream>>, raw: &[u8]) -> std::io::Result<()> {
    let mut stream = writer
        .lock()
        .map_err(|_| std::io::Error::other("tcp writer lock poisoned"))?;
    stream.write_all(raw)?;
    stream.flush()
}

fn send_ret_submit(
    writer: &Arc<Mutex<TcpStream>>,
    seqnum: u32,
    status: i32,
    actual_length: u32,
    data: &[u8],
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(48 + data.len());
    buf.extend_from_slice(&USBIP_RET_SUBMIT.to_be_bytes());
    buf.extend_from_slice(&seqnum.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes()); // devid
    buf.extend_from_slice(&0u32.to_be_bytes()); // direction
    buf.extend_from_slice(&0u32.to_be_bytes()); // ep
    buf.extend_from_slice(&status.to_be_bytes());
    buf.extend_from_slice(&actual_length.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes()); // start_frame
    buf.extend_from_slice(&0u32.to_be_bytes()); // number_of_packets
    buf.extend_from_slice(&0u32.to_be_bytes()); // error_count
    buf.extend_from_slice(&[0u8; 8]); // padding
    buf.extend_from_slice(data);

    let mut stream = writer
        .lock()
        .map_err(|_| std::io::Error::other("tcp writer lock poisoned"))?;
    stream.write_all(&buf)?;
    stream.flush()
}

fn send_ret_unlink(
    writer: &Arc<Mutex<TcpStream>>,
    seqnum: u32,
    _unlink_seq: u32,
    status: i32,
) -> std::io::Result<()> {
    let mut buf = [0u8; 48];
    buf[0..4].copy_from_slice(&USBIP_RET_UNLINK.to_be_bytes());
    buf[4..8].copy_from_slice(&seqnum.to_be_bytes());
    buf[20..24].copy_from_slice(&status.to_be_bytes());
    let mut stream = writer
        .lock()
        .map_err(|_| std::io::Error::other("tcp writer lock poisoned"))?;
    stream.write_all(&buf)?;
    stream.flush()
}

/// Encodes the standard 312-byte USB/IP v1.1.1 device descriptor record (+ 4-byte interface list if requested).
fn encode_usbip_device(out: &mut Vec<u8>, meta: &UsbDeviceMetadata, include_interfaces: bool) {
    let mut path = [0u8; 256];
    let p = b"/sys/devices/pci0000:00/usb1/1-1";
    path[..p.len()].copy_from_slice(p);
    out.extend_from_slice(&path);

    let mut busid = [0u8; 32];
    let b = USBIP_BUSID.as_bytes();
    busid[..b.len()].copy_from_slice(b);
    out.extend_from_slice(&busid);

    out.extend_from_slice(&1u32.to_be_bytes()); // busnum
    out.extend_from_slice(&1u32.to_be_bytes()); // devnum
    out.extend_from_slice(&meta.usb_speed.to_be_bytes()); // USB_SPEED_FULL (2) / HIGH (3)
    out.extend_from_slice(&meta.vendor_id.to_be_bytes());
    out.extend_from_slice(&meta.product_id.to_be_bytes());
    out.extend_from_slice(&meta.bcd_device.to_be_bytes());
    out.push(meta.device_class);
    out.push(meta.device_subclass);
    out.push(meta.device_protocol);
    out.push(meta.configuration_value);
    out.push(meta.num_configurations);
    out.push(meta.interfaces.len() as u8);

    if include_interfaces {
        for iface in &meta.interfaces {
            out.push(iface.class);
            out.push(iface.subclass);
            out.push(iface.protocol);
            out.push(0); // padding
        }
    }
}

/// Parses `header_cmd_submit.number_of_packets` (signed `INT32`).
/// Non-isochronous transfers (Control, Interrupt, Bulk) send `-1` (`0xFFFFFFFF`), which means 0 ISO descriptors.
fn parse_cmd_submit_iso_count(raw: i32) -> usize {
    if raw > 0 && raw <= 1024 {
        raw as usize
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winusb_host::UsbInterfaceSummary;

    #[test]
    fn non_isoch_minus_one_number_of_packets_maps_to_zero_iso_descriptors() {
        assert_eq!(parse_cmd_submit_iso_count(-1), 0);
        assert_eq!(parse_cmd_submit_iso_count(0), 0);
        assert_eq!(parse_cmd_submit_iso_count(8), 8);
        assert_eq!(parse_cmd_submit_iso_count(2048), 0);
    }

    #[test]
    fn encodes_exact_312_byte_usbip_import_device_record() {
        let meta = UsbDeviceMetadata {
            vendor_id: 0x2C7C,
            product_id: 0x0130,
            bcd_device: 0x0001,
            usb_speed: 2,
            device_class: 0xE0,
            device_subclass: 0x01,
            device_protocol: 0x01,
            num_configurations: 1,
            configuration_value: 1,
            interfaces: vec![UsbInterfaceSummary {
                class: 0xE0,
                subclass: 0x01,
                protocol: 0x01,
            }],
            interrupt_in_ep: 0x81,
            bulk_in_ep: 0x82,
            bulk_out_ep: 0x02,
        };
        let mut import_buf = Vec::new();
        encode_usbip_device(&mut import_buf, &meta, false);
        assert_eq!(import_buf.len(), 312);

        let mut list_buf = Vec::new();
        encode_usbip_device(&mut list_buf, &meta, true);
        assert_eq!(list_buf.len(), 316);
    }

    #[test]
    fn pending_in_queue_unlink_skips_canceled_urb_and_delivers_fifo_to_next_live_urb() {
        let q = PendingInQueue::new();
        let alive = AtomicBool::new(true);
        let running = AtomicBool::new(true);

        q.push(101, 257);
        q.push(102, 257);
        q.push(103, 257);

        // Simulate USB Selective Suspend cancelling seqnum 101 mid-flight:
        assert!(q.remove(101));
        assert!(!q.remove(101)); // second unlink reports already gone

        // Next incoming HCI Event MUST go strictly to live URB 102, then 103!
        assert_eq!(
            q.wait_pop_live(&alive, &running),
            Some(PendingInUrb {
                seqnum: 102,
                transfer_len: 257
            })
        );
        assert_eq!(
            q.wait_pop_live(&alive, &running),
            Some(PendingInUrb {
                seqnum: 103,
                transfer_len: 257
            })
        );
    }

    #[test]
    fn iso_urb_rejection_preserves_exact_usbip_ret_submit_wire_framing() {
        let num_iso = 3usize;
        let mut req_desc = Vec::with_capacity(num_iso * 16);
        for i in 0..num_iso {
            req_desc.extend_from_slice(&((i as u32) * 49).to_be_bytes()); // offset
            req_desc.extend_from_slice(&49u32.to_be_bytes()); // length
            req_desc.extend_from_slice(&0u32.to_be_bytes()); // actual_length
            req_desc.extend_from_slice(&0u32.to_be_bytes()); // status
        }

        let pkt = build_iso_reject_ret_submit(0x1234_5678, num_iso, &req_desc);
        assert_eq!(pkt.len(), 48 + num_iso * 16);
        assert_eq!(
            u32::from_be_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]),
            USBIP_RET_SUBMIT
        );
        assert_eq!(
            u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]),
            0x1234_5678
        );
        assert_eq!(i32::from_be_bytes([pkt[20], pkt[21], pkt[22], pkt[23]]), -32);
        assert_eq!(u32::from_be_bytes([pkt[24], pkt[25], pkt[26], pkt[27]]), 0); // actual_length
        assert_eq!(
            u32::from_be_bytes([pkt[32], pkt[33], pkt[34], pkt[35]]),
            num_iso as u32
        ); // number_of_packets
        assert_eq!(
            u32::from_be_bytes([pkt[36], pkt[37], pkt[38], pkt[39]]),
            num_iso as u32
        ); // error_count

        for i in 0..num_iso {
            let d = &pkt[48 + i * 16..48 + (i + 1) * 16];
            assert_eq!(
                u32::from_be_bytes([d[0], d[1], d[2], d[3]]),
                (i as u32) * 49
            );
            assert_eq!(u32::from_be_bytes([d[4], d[5], d[6], d[7]]), 49);
            assert_eq!(u32::from_be_bytes([d[8], d[9], d[10], d[11]]), 0);
            assert_eq!(i32::from_be_bytes([d[12], d[13], d[14], d[15]]), -32);
        }
    }
}
