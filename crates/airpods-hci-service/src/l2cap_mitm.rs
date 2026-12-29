use airpods_protocol::aap::{
    AAP_L2CAP_PSM, JitterBuffer, encode_claim_connection, encode_enable_features, encode_handshake,
    encode_subscribe_notifications, is_jitter_buffer_control,
};
use airpods_protocol::studio::MAX2_MOTION_POLL;
use std::collections::{HashMap, VecDeque};
use std::sync::Weak;

/// Private high Local CID reserved for our injected AAP L2CAP channel so it never collides
/// with Windows `BthPort.sys` dynamic CIDs (`0x0040..0x0FFF`).
pub const LOCAL_AAP_CID: u16 = 0x7F01;

/// L2CAP Signaling Channel CID for Bluetooth Classic ACL.
const L2CAP_SIGNALING_CID: u16 = 0x0001;

/// Default controller ACL payload MTU for safe outbound fragmentation
/// (matches 1024-byte Qualcomm FastConnect 7800 `HC_ACL_Data_Packet_Length` with 4-byte margin).
pub const DEFAULT_ACL_FRAG_SIZE: usize = 1020;

/// Conservative default Classic ACL controller credit pool (Qualcomm FastConnect 7800 reports 7 via `0x1005`).
pub const DEFAULT_CLASSIC_MAX_BUFFERS: usize = 7;

// HCI Event Codes
const HCI_EVT_CONN_COMPLETE: u8 = 0x03;
const HCI_EVT_CONN_REQUEST: u8 = 0x04;
const HCI_EVT_DISCONN_COMPLETE: u8 = 0x05;
const HCI_EVT_ENCRYPTION_CHANGE: u8 = 0x08;
const HCI_EVT_COMMAND_COMPLETE: u8 = 0x0E;
const HCI_EVT_NUM_COMPLETED_PACKETS: u8 = 0x13;
const HCI_EVT_SYNC_CONN_COMPLETE: u8 = 0x2C;

const AVDTP_PSM: u16 = 0x0019;
const AVDTP_SET_CONFIGURATION: u8 = 0x03;
const AVDTP_RECONFIGURE: u8 = 0x05;
const AVDTP_START: u8 = 0x07;
const AVDTP_CLOSE: u8 = 0x08;
const AVDTP_SUSPEND: u8 = 0x09;
const AVDTP_ABORT: u8 = 0x0A;
const AVDTP_DELAY_REPORT: u8 = 0x0D;
const MEDIA_CODEC: u8 = 0x07;
const DELAY_REPORTING: u8 = 0x08;

// Keep only signaling metadata from one Windows USB transfer. Compound
// signaling PDUs may contain several channel responses or disconnects.
enum AvdtpWrite {
    Connection { id: u8, body: [u8; 8] },
    Disconnect { code: u8, id: u8, body: [u8; 4] },
    Reply { cid: u16, header: [u8; 2] },
}

/// Passive observation only. CID numbers belong to different namespaces on the
/// two ends of the same ACL. Media and signaling CIDs can numerically overlap.
#[derive(Default)]
struct AvdtpMonitor {
    deferred: Vec<AvdtpWrite>,
    // (initiated by Windows, signaling identifier, source CID)
    opening: Option<(bool, u8, u16)>,
    // (Windows CID, AirPods CID) of the first AVDTP channel on this ACL
    channel: Option<(u16, u16)>,
    // A second PSM 0x19 connection carries media in the single-stream AAC
    // configuration. Keep it independent of the signaling transaction.
    media_opening: Option<(bool, u8, u16)>,
    media_channel: Option<(u16, u16)>,
    // Each initiator owns its own 4-bit transaction label space.
    pending: HashMap<(bool, u8), AvdtpCommand>,
    accepted: Option<(StreamEndpoints, Configuration)>,
    // Received on the signaling CID. No AAP request or host default populates it.
    last_delay: Option<(std::time::Instant, u16)>,
    streaming: Option<StreamEndpoints>,
}

#[derive(Clone, Copy)]
struct StreamEndpoints {
    windows: Option<u8>,
    airpods: Option<u8>,
}

impl StreamEndpoints {
    // SET_CONFIGURATION binds both SEIDs. If observation began at START,
    // only one end of this stereo stream is known. Never compare SEIDs
    // belonging to opposite devices.
    fn matches(self, other: Self) -> bool {
        self.windows.zip(other.windows).is_none_or(|(a, b)| a == b)
            && self.airpods.zip(other.airpods).is_none_or(|(a, b)| a == b)
    }
}

struct AvdtpCommand {
    signal: u8,
    endpoints: StreamEndpoints,
    config: Option<Configuration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Configuration {
    codec: Codec,
    delay_reporting: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Codec {
    Aac { bitrate: u32, vbr: bool },
    AppleAacEld,
    Sbc { min: u8, max: u8 },
    Other(u8),
    Unknown,
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Aac { bitrate, vbr } => write!(f, "AAC bitrate={bitrate} vbr={vbr}"),
            Self::AppleAacEld => f.write_str("Apple AAC-ELD"),
            Self::Sbc { min, max } => write!(f, "SBC bitpool={min}..{max}"),
            Self::Other(id) => write!(f, "codec=0x{id:02X}"),
            Self::Unknown => f.write_str("unknown"),
        }
    }
}

impl Configuration {
    // Read the whole list. Delay Reporting can follow Media Codec.
    fn parse(mut caps: &[u8]) -> Option<Self> {
        let mut codec = Codec::Unknown;
        let mut delay = false;
        while !caps.is_empty() {
            let [category, len, rest @ ..] = caps else { return None };
            let (body, remaining) = rest.split_at_checked(usize::from(*len))?;
            caps = remaining;
            match *category {
                MEDIA_CODEC => {
                    if codec != Codec::Unknown {
                        return None;
                    }
                    codec = match body {
                        [0, 0, _, _, min, max] => Codec::Sbc { min: *min, max: *max },
                        [0, 2, _, _, _, hi, mid, lo] => Codec::Aac {
                            bitrate: u32::from_be_bytes([0, hi & 0x7F, *mid, *lo]),
                            vbr: hi & 0x80 != 0,
                        },
                        [0, 0xFF, 0x4C, 0, 0, 0, 1, 0x80, ..] => Codec::AppleAacEld,
                        [_, id, ..] => Codec::Other(*id),
                        _ => return None,
                    };
                }
                DELAY_REPORTING if body.is_empty() && !delay => delay = true,
                DELAY_REPORTING => return None,
                _ => {}
            }
        }
        Some(Self { codec, delay_reporting: Some(delay) })
    }
}

impl AvdtpMonitor {
    fn disconnect_pair(from_windows: bool, code: u8, first: u16, second: u16) -> (u16, u16) {
        // Responses echo the request's DCID and SCID in the same order.
        if from_windows == (code == L2CAP_DISCONN_RSP) {
            (first, second)
        } else {
            (second, first)
        }
    }

    // Record requests immediately so a fast peer response can find them.
    // Windows responses and teardown take effect only after a full Bulk OUT.
    fn defer_signaling(&mut self, code: u8, id: u8, data: &[u8]) -> bool {
        match code {
            L2CAP_CONN_RSP => {
                if let Ok(body) = <[u8; 8]>::try_from(data) {
                    let key = Some((false, id, u16::from_le_bytes([body[2], body[3]])));
                    if self.opening == key || self.media_opening == key {
                        self.deferred.push(AvdtpWrite::Connection { id, body });
                    }
                }
            }
            L2CAP_DISCONN_REQ | L2CAP_DISCONN_RSP => {
                if let Ok(body) = <[u8; 4]>::try_from(data) {
                    self.deferred.push(AvdtpWrite::Disconnect { code, id, body });
                }
            }
            _ => return false,
        }
        true
    }

    fn defer_reply(&mut self, cid: u16, pdu: &[u8]) -> bool {
        if self.channel.is_some_and(|(_, remote)| cid == remote)
            && let [tag, signal, ..] = pdu
            && matches!(tag & 0x0F, 1..=3)
        {
            self.deferred.push(AvdtpWrite::Reply { cid, header: [*tag, *signal] });
            return true;
        }
        false
    }

    fn signaling(&mut self, from_windows: bool, code: u8, id: u8, data: &[u8]) {
        let [a, b, c, d, rest @ ..] = data else {
            return;
        };
        let first = u16::from_le_bytes([*a, *b]);
        let second = u16::from_le_bytes([*c, *d]);
        match code {
            L2CAP_CONN_REQ if first == AVDTP_PSM && self.channel.is_none() => {
                self.opening = Some((from_windows, id, second));
            }
            L2CAP_CONN_REQ if first == AVDTP_PSM && self.accepted.is_some()
                && self.media_channel.is_none() => {
                self.media_opening = Some((from_windows, id, second));
            }
            L2CAP_CONN_RSP if rest.len() >= 4 => {
                let key = Some((!from_windows, id, second));
                let (pending, channel) = if self.opening == key {
                    (&mut self.opening, &mut self.channel)
                } else if self.media_opening == key {
                    (&mut self.media_opening, &mut self.media_channel)
                } else {
                    return;
                };
                let result = u16::from_le_bytes([rest[0], rest[1]]);
                if result != 1 {
                    *pending = None;
                    if result == 0 {
                        *channel = Some(if from_windows {
                            (first, second)
                        } else {
                            (second, first)
                        });
                    }
                }
            }
            L2CAP_DISCONN_REQ | L2CAP_DISCONN_RSP => {
                let pair = Self::disconnect_pair(from_windows, code, first, second);
                if self.channel == Some(pair) {
                    *self = Self::default();
                } else if self.media_channel == Some(pair) {
                    self.media_channel = None;
                    self.streaming = None;
                    self.last_delay = None;
                    // A late START reply cannot restart a bearer that no longer exists.
                    self.pending.retain(|_, cmd| cmd.signal != AVDTP_START);
                }
            }
            _ => {}
        }
    }

    fn observe(&mut self, from_windows: bool, cid: u16, pdu: &[u8]) -> Option<String> {
        let (local, remote) = self.channel?;
        let destination = if from_windows { remote } else { local };
        if cid != destination || pdu.len() < 2 {
            return None;
        }
        match pdu[0] & 0x0F {
            0 => self.command(from_windows, pdu),
            1..=3 => self.response(from_windows, pdu),
            _ => None, // Fragmented AVDTP signaling.
        }
    }

    fn command(&mut self, from_windows: bool, pdu: &[u8]) -> Option<String> {
        let key = (from_windows, pdu[0] >> 4);
        self.pending.remove(&key);
        let signal = pdu[1] & 0x3F;
        if signal == AVDTP_DELAY_REPORT {
            // Sink -> source command, ACP SEID is in Windows' namespace.
            // The reported transport delay is a big-endian count of 100 us.
            let [_, AVDTP_DELAY_REPORT, acp, hi, lo] = pdu else { return None };
            let seid = acp >> 2;
            if from_windows || acp & 3 != 0 || !(1..=62).contains(&seid)
                || self.accepted.as_ref()?.0.windows != Some(seid)
            {
                return None;
            }
            let delay = u16::from_be_bytes([*hi, *lo]);
            self.last_delay = Some((std::time::Instant::now(), delay));
            return Some(format!("A2DP AVDTP DELAY_REPORT: {}.{} ms", delay / 10, delay % 10));
        }
        let acceptor = Some(pdu.get(2)? >> 2);
        let initiator = if signal == AVDTP_SET_CONFIGURATION {
            Some(pdu.get(3)? >> 2)
        } else {
            None
        };
        let endpoints = if from_windows {
            StreamEndpoints { windows: initiator, airpods: acceptor }
        } else {
            StreamEndpoints { windows: acceptor, airpods: initiator }
        };
        let config = match signal {
            AVDTP_SET_CONFIGURATION => Some(Configuration::parse(pdu.get(4..)?)?),
            AVDTP_RECONFIGURE => Some(Configuration::parse(&pdu[3..])?),
            AVDTP_START | AVDTP_SUSPEND | AVDTP_CLOSE | AVDTP_ABORT => None,
            _ => return None,
        };
        let request = config.as_ref().map(|cfg| {
            let name = if signal == AVDTP_SET_CONFIGURATION {
                "SET_CONFIGURATION"
            } else {
                "RECONFIGURE"
            };
            format!("A2DP AVDTP {name}: {} (requested)", cfg.codec)
        });
        self.pending.insert(key, AvdtpCommand { signal, endpoints, config });
        request
    }

    fn response(&mut self, from_windows: bool, pdu: &[u8]) -> Option<String> {
        let key = (!from_windows, pdu[0] >> 4);
        if self.pending.get(&key)?.signal != pdu[1] & 0x3F {
            return None;
        }
        let cmd = self.pending.remove(&key)?;
        if pdu[0] & 3 != 2 {
            return Some(format!("A2DP AVDTP rejected signal=0x{:02X}", cmd.signal));
        }
        // A label matches a transaction, not necessarily the configured stream.
        // Only SET_CONFIGURATION can replace the tracked pair of SEIDs.
        let endpoints = match &self.accepted {
            Some((pair, _)) if cmd.signal != AVDTP_SET_CONFIGURATION => {
                if !pair.matches(cmd.endpoints) {
                    return None;
                }
                *pair
            }
            _ => cmd.endpoints,
        };
        match cmd.signal {
            AVDTP_SET_CONFIGURATION | AVDTP_RECONFIGURE => {
                let mut cfg = cmd.config?;
                if cmd.signal == AVDTP_SET_CONFIGURATION {
                    self.media_opening = None;
                    self.media_channel = None;
                }
                if cmd.signal == AVDTP_RECONFIGURE {
                    // RECONFIGURE omits transport services already negotiated at SET.
                    let prev = self.accepted.as_ref().filter(|(pair, _)| pair.matches(endpoints));
                    cfg.delay_reporting = prev.and_then(|(_, cfg)| cfg.delay_reporting);
                    if cfg.codec == Codec::Unknown && let Some((_, previous)) = prev {
                        cfg.codec = previous.codec.clone();
                    }
                }
                self.last_delay = None;
                self.accepted = Some((endpoints, cfg));
            }
            AVDTP_START => self.streaming = Some(endpoints),
            AVDTP_SUSPEND | AVDTP_CLOSE | AVDTP_ABORT => {
                if self.streaming.is_some_and(|pair| pair.matches(endpoints)) {
                    self.streaming = None;
                }
                if cmd.signal != AVDTP_SUSPEND {
                    // An opposite-direction START or RECONFIGURE may still
                    // be awaiting a reply for the stream that just ended.
                    self.pending.retain(|_, old| !old.endpoints.matches(endpoints));
                    self.accepted = None;
                    self.last_delay = None;
                    self.media_opening = None;
                    self.media_channel = None;
                }
                return None;
            }
            _ => {}
        }
        let cfg = self.accepted.as_ref().filter(|(pair, _)| pair.matches(endpoints));
        let codec = cfg.map_or(&Codec::Unknown, |(_, cfg)| &cfg.codec);
        if cmd.signal == AVDTP_START {
            Some(format!("A2DP AVDTP START accepted: {codec}"))
        } else {
            let reporting = match cfg.and_then(|(_, cfg)| cfg.delay_reporting) {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            };
            Some(format!("A2DP AVDTP configuration accepted: {codec} delay_reporting={reporting}"))
        }
    }
}

// L2CAP Signaling Command Codes
const L2CAP_CMD_REJECT: u8 = 0x01;
const L2CAP_CONN_REQ: u8 = 0x02;
const L2CAP_CONN_RSP: u8 = 0x03;
const L2CAP_CONF_REQ: u8 = 0x04;
const L2CAP_CONF_RSP: u8 = 0x05;
const L2CAP_DISCONN_REQ: u8 = 0x06;
const L2CAP_DISCONN_RSP: u8 = 0x07;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum L2capState {
    Idle,
    WaitingForEncryption,
    ConnReqSent {
        sig_id: u8,
    },
    Configuring {
        remote_cid: u16,
        local_cfg_done: bool,
        remote_cfg_done: bool,
        sig_id: u8,
    },
    Open {
        remote_cid: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MitmEventAction {
    /// Forward the (possibly credit-adjusted) HCI Event to Windows `BthPort.sys`.
    Forward(Vec<u8>),
    /// Consume completely (e.g. a Number Of Completed Packets solely for our injected TX).
    Consume,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MitmAclRxAction {
    /// Forward untouched to Windows `BthPort.sys` (all other devices: Xbox gamepad, mice, A2DP, AVRCP).
    Forward,
    /// Forward a rebuilt ACL packet (e.g. compound/reassembled `CID 0x0001` with private AAP commands stripped).
    ForwardRebuilt(Vec<u8>),
    /// Consume (belongs exclusively to our private L2CAP `LOCAL_AAP_CID` / signaling `sig_id`).
    Consume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastTx {
    Target,
    Motion,
    Jitter(JitterBuffer),
    RestoreBeforeClose { cid: u16, attempts: u8 },
    OtherClassic(u16),
}

// A permanent USB failure must not starve Windows' Bulk OUT queue.
const MAX_JITTER_ATTEMPTS: u8 = 3;

enum QueuedAcl {
    Packet(Vec<u8>),
    // Keep the restore ahead of its disconnect even if a write fails.
    RestoreBeforeClose { cid: u16, attempts: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AapInitStage {
    NotStarted,
    HandshakeSent,
    FeaturesSent,
    Subscribed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AclOwner {
    Windows,
    Aap,
}

/// Pure-Rust Bluetooth Classic HCI/ACL/L2CAP multiplexer for opening and maintaining
/// Apple Accessory Protocol (`PSM 0x1001`) alongside Windows' native Bluetooth stack.
///
/// Key isolation guarantees:
/// - Only inspects the single `acl_handle` matching `target_bd_addr` (the paired AirPods).
/// - Leaves every other connected device (Xbox gamepad, mice, keyboards, BLE) 100% untouched.
/// - Reconciles `HCI_Number_Of_Completed_Packets` (`0x13`) credits for all injected TX packets
///   so Windows `BthPort.sys` controller flow control stays exact.
pub struct L2capMitm {
    target_bd_addr: [u8; 6],
    safe_mode: bool,
    encrypted: bool,
    acl_handle: Option<u16>,
    state: L2capState,
    aap_stage: AapInitStage,
    settings_burst_seen: bool,
    settings_reasked: bool,
    next_sig_id: u8,
    acl_frag_size: usize,
    classic_max_buffers: usize,
    /// Actual Bulk OUT submission order on the target handle. Queued packets have no credits.
    in_flight: VecDeque<AclOwner>,
    /// In-flight packet counts for non-target Classic ACL handles (`0x03` `link_type == 0x01`),
    /// keeping LE mouse/keyboard/Xbox handles (`0x3E`, separate 16-slot LE pool) isolated.
    other_classic_in_flight: HashMap<u16, usize>,
    last_tx: Option<LastTx>,
    /// Remaining bytes of a Windows L2CAP PDU. AAP must not split its ACL fragments.
    windows_fragment_remaining: usize,
    /// Partial L2CAP reassembly buffer for RX packets on `acl_handle`.
    rx_reassembly: Vec<u8>,
    rx_expected_total_len: usize,
    rx_target_cid: u16,
    rx_buffering_for_us: bool,
    /// Passively observed `LE_Set_Scan_Enable` (`0x200C`) / `LE_Set_Extended_Scan_Enable` (`0x2042`).
    le_scan_enabled: Option<bool>,
    /// Last HCI `Disconnection Complete` (`0x05`) reason byte for `target_bd_addr`.
    last_disconnect_reason: Option<u8>,
    /// Latched when `HCI_Connection_Request` (`0x04`, ACL) arrives from `target_bd_addr`.
    pending_incoming_acl: bool,
    /// Outbound HCI ACL frames ready to transmit directly to the physical USB Bulk OUT pipe.
    tx_queue: VecDeque<QueuedAcl>,
    /// At most one deferred sample request. Control and signaling PDUs take priority.
    motion_poll: Option<Weak<()>>,
    /// A pipe owns the request, never the adapter. Resolve it at submission time
    /// so a stalled controller cannot replay presets from a closed Studio session.
    jitter_request: Option<(JitterBuffer, Weak<()>)>,
    // A true bearer teardown restores Standard until the next stream or click.
    // An ordinary SUSPEND retains the selection for the following START.
    studio_wait_for_stream: bool,
    // After restoring Standard during playback, the current stream may still
    // use the previous buffer. Let Windows reach its next natural pause.
    resume_keepalive_after_pause: bool,
    written_jitter: JitterBuffer,
    failed_jitter: Option<(JitterBuffer, u8)>,
    /// Decoded inbound raw AAP payloads ready to broadcast to Named Pipe IPC clients.
    inbound_aap: VecDeque<Vec<u8>>,
    avdtp: AvdtpMonitor,
    /// Non-PII audio diagnostics (`AVDTP SET_CONFIGURATION` codec / `HCI SCO 0x2C`).
    diag_events: VecDeque<String>,
    pub packets_rx: u64,
    pub packets_tx: u64,
}

impl L2capMitm {
    /// Creates a new MITM state machine targeting a paired AirPods Bluetooth address (`u64` big-endian
    /// as returned by Win32 `BLUETOOTH_ADDRESS.ullLong`, stored internally as 6-byte HCI little-endian).
    pub fn new(target_bt_addr_u64: u64) -> Self {
        let be = target_bt_addr_u64.to_be_bytes();
        // HCI Connection Complete encodes BD_ADDR in little-endian byte order!
        let target_bd_addr = [be[7], be[6], be[5], be[4], be[3], be[2]];
        Self {
            target_bd_addr,
            safe_mode: false,
            encrypted: false,
            acl_handle: None,
            state: L2capState::Idle,
            aap_stage: AapInitStage::NotStarted,
            settings_burst_seen: false,
            settings_reasked: false,
            next_sig_id: 0xE1,
            acl_frag_size: DEFAULT_ACL_FRAG_SIZE,
            classic_max_buffers: DEFAULT_CLASSIC_MAX_BUFFERS,
            in_flight: VecDeque::new(),
            other_classic_in_flight: HashMap::new(),
            last_tx: None,
            windows_fragment_remaining: 0,
            rx_reassembly: Vec::new(),
            rx_expected_total_len: 0,
            rx_target_cid: 0,
            rx_buffering_for_us: false,
            le_scan_enabled: None,
            last_disconnect_reason: None,
            pending_incoming_acl: false,
            tx_queue: VecDeque::new(),
            motion_poll: None,
            jitter_request: None,
            studio_wait_for_stream: false,
            resume_keepalive_after_pause: false,
            written_jitter: JitterBuffer::Standard,
            failed_jitter: None,
            inbound_aap: VecDeque::new(),
            avdtp: AvdtpMonitor::default(),
            diag_events: VecDeque::new(),
            packets_rx: 0,
            packets_tx: 0,
        }
    }

    pub fn set_safe_mode(&mut self, enabled: bool) {
        if self.safe_mode == enabled {
            return;
        }
        self.safe_mode = enabled;
        if enabled {
            self.disconnect_aap_cleanly();
        } else if self.encrypted
            && let Some(handle) = self.acl_handle
        {
            // The ACL can remain encrypted throughout game mode. Windows won't
            // generate another encryption-change event just because we resumed.
            self.initiate_l2cap_aap(handle);
        }
    }

    pub fn is_safe_mode(&self) -> bool {
        self.safe_mode
    }

    pub fn is_aap_open(&self) -> bool {
        matches!(self.state, L2capState::Open { .. })
    }

    pub fn acl_handle(&self) -> Option<u16> {
        self.acl_handle
    }

    pub fn le_scan_enabled(&self) -> Option<bool> {
        self.le_scan_enabled
    }

    pub fn last_disconnect_reason(&self) -> Option<u8> {
        self.last_disconnect_reason
    }

    pub fn take_incoming_acl_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_incoming_acl)
    }

    pub fn total_classic_in_flight(&self) -> usize {
        self.in_flight.len() + self.other_classic_in_flight.values().sum::<usize>()
    }

    pub fn has_pending_aap_tx(&self) -> bool {
        self.windows_fragment_remaining == 0
            && (!self.tx_queue.is_empty()
                || self.pending_jitter_buffer().is_some()
                || self.motion_poll.as_ref().is_some_and(|p| p.strong_count() != 0))
    }

    pub fn set_jitter_buffer(&mut self, mode: JitterBuffer, owner: Weak<()>) {
        if self.is_aap_open() && !self.safe_mode {
            self.jitter_request = (mode != JitterBuffer::Standard).then_some((mode, owner));
            self.studio_wait_for_stream = false;
            self.failed_jitter = None;
        }
    }

    pub fn keepalive_suspended(&self) -> bool {
        self.resume_keepalive_after_pause
            || self.jitter_request.as_ref().is_some_and(|(_, owner)| owner.strong_count() != 0)
            || self.written_jitter != JitterBuffer::Standard
    }

    fn pending_jitter_buffer(&self) -> Option<JitterBuffer> {
        if self.safe_mode || !self.is_aap_open() || self.aap_stage != AapInitStage::Subscribed
            || matches!(self.last_tx, Some(LastTx::Jitter(_)))
        {
            return None;
        }
        let target = self.studio_jitter_change()?;
        let exhausted = self.failed_jitter.is_some_and(|(mode, attempts)| {
            mode == target && attempts >= MAX_JITTER_ATTEMPTS
        });
        (!exhausted).then_some(target)
    }

    fn studio_jitter_change(&self) -> Option<JitterBuffer> {
        let target = match &self.jitter_request {
            Some((mode, owner)) if owner.strong_count() != 0 && !self.studio_wait_for_stream => *mode,
            _ => JitterBuffer::Standard,
        };
        (target != self.written_jitter).then_some(target)
    }

    /// Only the Bulk OUT worker can commit a write. AAP may close while the
    /// same physical ACL is still alive, including during the final restore.
    pub fn complete_jitter_write(&mut self) {
        let mode = match self.last_tx.take() {
            Some(LastTx::RestoreBeforeClose { .. }) => JitterBuffer::Standard,
            Some(LastTx::Jitter(mode)) => mode,
            _ => return,
        };
        self.resume_keepalive_after_pause = mode == JitterBuffer::Standard
            && self.written_jitter != JitterBuffer::Standard
            && self.avdtp.streaming.is_some();
        self.written_jitter = mode;
        self.failed_jitter = None;
    }

    fn release_buffer_owner(&mut self) {
        // Keep the last completed value and any in-flight write on this ACL.
        // If restoration fails, a new subscription must try Standard again.
        self.jitter_request = None;
        self.studio_wait_for_stream = false;
        self.failed_jitter = None;
    }

    pub fn queue_motion_poll(&mut self, request: Weak<()>) {
        if self.is_aap_open() && !self.safe_mode {
            self.motion_poll = Some(request);
        }
    }

    pub fn at_classic_credit_cap(&self) -> bool {
        self.total_classic_in_flight() >= self.classic_max_buffers
    }

    /// Passively observes host-to-controller HCI commands on EP0 OUT without mutating or consuming them.
    pub fn on_hci_command(&mut self, cmd: &[u8]) {
        if cmd.len() < 3 {
            return;
        }
        let opcode = u16::from_le_bytes([cmd[0], cmd[1]]);
        let param_len = cmd[2] as usize;
        if cmd.len() < 3 + param_len {
            return;
        }
        let params = &cmd[3..3 + param_len];
        // HCI_LE_Set_Scan_Enable (0x200C) & HCI_LE_Set_Extended_Scan_Enable (0x2042)
        if matches!(opcode, 0x200C | 0x2042) && !params.is_empty() {
            self.le_scan_enabled = Some(params[0] != 0);
        }
    }

    /// Softens Windows `DeviceWatcher` 50-100% duty-cycle Active LE scan parameters
    /// (`0x2041` / `0x200B`, e.g. `11.25 ms / 11.25 ms`) to low-duty-cycle scanning so the
    /// 2.4 GHz radio is not starved during Classic A2DP audio and AirPods bud handoffs.
    ///
    /// Leaves `HCI_Write_Automatic_Flush_Timeout` (`0x0C28`) at Windows' native 95.6 ms so stale
    /// A2DP packets from a Primary<->Secondary handoff are flushed instead of bursting late and
    /// causing a second decoder resync glitch.
    ///
    /// Returns `true` if `cmd` was modified. Strict no-op in Safe/Game Mode.
    pub fn rewrite_hci_command(&mut self, cmd: &mut [u8]) -> bool {
        if self.safe_mode || cmd.len() < 3 {
            return false;
        }
        let opcode = u16::from_le_bytes([cmd[0], cmd[1]]);
        let param_len = cmd[2] as usize;
        if cmd.len() < 3 + param_len {
            return false;
        }
        let params = &mut cmd[3..3 + param_len];

        match opcode {
            // HCI_LE_Set_Extended_Scan_Parameters (OGF 0x08, OCF 0x0041)
            0x2041 if params.len() >= 8 => {
                let phy_count = (params[2] & 0x05).count_ones() as usize;
                if phy_count == 0 || params.len() < 3 + phy_count * 5 {
                    return false;
                }
                let mut changed = false;
                for i in 0..phy_count {
                    let base = 3 + i * 5;
                    let interval = u16::from_le_bytes([params[base + 1], params[base + 2]]);
                    let window = u16::from_le_bytes([params[base + 3], params[base + 4]]);
                    if interval <= 0x0030 && window.saturating_mul(2) >= interval {
                        let (new_type, new_interval, new_window) = if self.acl_handle.is_some() {
                            // Connected to AirPods: Passive 12.5 ms / 100 ms (12.5% duty, zero SCAN_REQ TX).
                            (0x00u8, 0x00A0u16, 0x0014u16)
                        } else {
                            // Idle/disconnected: preserve Scan_Type for OS pairing, cap at 25% duty (15 ms / 60 ms).
                            (params[base], 0x0060u16, 0x0018u16)
                        };
                        params[base] = new_type;
                        params[base + 1..base + 3].copy_from_slice(&new_interval.to_le_bytes());
                        params[base + 3..base + 5].copy_from_slice(&new_window.to_le_bytes());
                        changed = true;
                    }
                }
                changed
            }
            // HCI_LE_Set_Scan_Parameters (legacy, OGF 0x08, OCF 0x000B)
            0x200B if params.len() == 7 => {
                let interval = u16::from_le_bytes([params[1], params[2]]);
                let window = u16::from_le_bytes([params[3], params[4]]);
                if interval <= 0x0030 && window.saturating_mul(2) >= interval {
                    let (new_type, new_interval, new_window) = if self.acl_handle.is_some() {
                        (0x00u8, 0x00A0u16, 0x0014u16)
                    } else {
                        (params[0], 0x0060u16, 0x0018u16)
                    };
                    params[0] = new_type;
                    params[1..3].copy_from_slice(&new_interval.to_le_bytes());
                    params[3..5].copy_from_slice(&new_window.to_le_bytes());
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Called only by the single Bulk OUT worker, immediately before submitting to USB.
    pub fn pop_tx_acl(&mut self) -> Option<Vec<u8>> {
        if self.windows_fragment_remaining != 0 || self.at_classic_credit_cap() {
            return None;
        }
        // Both controls fit into one fragment. Re-evaluate the live request only
        // after queued signaling and control traffic and when a credit is free.
        let (packet, tx) = match self.tx_queue.pop_front() {
            Some(QueuedAcl::Packet(packet)) => (packet, LastTx::Target),
            Some(QueuedAcl::RestoreBeforeClose { cid, attempts }) => {
                let packet = self.control_packet(cid, &JitterBuffer::Standard.encode())?;
                (packet, LastTx::RestoreBeforeClose { cid, attempts })
            }
            None => {
                let L2capState::Open { remote_cid } = self.state else {
                    return None;
                };
                if let Some(target) = self.pending_jitter_buffer() {
                    let packet = self.control_packet(remote_cid, &target.encode())?;
                    (packet, LastTx::Jitter(target))
                } else {
                    let _live = self.motion_poll.take()?.upgrade()?;
                    let packet = self.control_packet(remote_cid, &MAX2_MOTION_POLL)?;
                    (packet, LastTx::Motion)
                }
            }
        };
        self.in_flight.push_back(AclOwner::Aap);
        self.last_tx = Some(tx);
        Some(packet)
    }

    fn control_packet(&mut self, cid: u16, payload: &[u8]) -> Option<Vec<u8>> {
        let handle = self.acl_handle?;
        self.packets_tx = self.packets_tx.saturating_add(1);
        // PB=0, a single non-flushable packet even at the minimum ACL MTU.
        debug_assert!(payload.len() + 4 <= 27);
        Some(build_acl_l2cap(handle, cid, payload))
    }

    pub fn next_is_continuation(&self) -> bool {
        self.tx_queue
            .front()
            .is_some_and(|tx| matches!(tx, QueuedAcl::Packet(acl) if acl[1] & 0x30 == 0x10))
    }

    /// Returns true if this write belongs to a tracked Classic handle and needs rollback on failure.
    pub fn begin_windows_tx(&mut self, acl: &[u8]) -> bool {
        if acl.len() < 4 || u16::from_le_bytes([acl[2], acl[3]]) as usize != acl.len() - 4 {
            return false;
        }
        let flags = u16::from_le_bytes([acl[0], acl[1]]);
        let handle = flags & 0x0fff;
        if self.acl_handle != Some(handle) {
            if let Some(other_cnt) = self.other_classic_in_flight.get_mut(&handle) {
                *other_cnt += 1;
                self.last_tx = Some(LastTx::OtherClassic(handle));
                return true;
            }
            return false;
        }
        let data = &acl[4..];
        let pb = (flags >> 12) & 3;
        self.last_tx = Some(LastTx::Target);
        self.inspect_avdtp(true, pb, data);
        self.windows_fragment_remaining = match pb {
            1 => self.windows_fragment_remaining.saturating_sub(data.len()),
            0 | 2 if data.len() >= 2 => {
                let total = 4 + u16::from_le_bytes([data[0], data[1]]) as usize;
                total.saturating_sub(data.len())
            }
            _ => 0,
        };
        self.in_flight.push_back(AclOwner::Windows);
        true
    }

    pub fn finish_bulk_write(&mut self) {
        self.last_tx = None;
    }

    pub fn awaiting_avdtp_write(&self) -> bool {
        !self.avdtp.deferred.is_empty()
    }

    pub fn complete_avdtp_write(&mut self) {
        for update in std::mem::take(&mut self.avdtp.deferred) {
            match update {
                AvdtpWrite::Connection { id, body } => {
                    self.observe_l2cap_signal(true, L2CAP_CONN_RSP, id, &body);
                }
                AvdtpWrite::Disconnect { code, id, body } => {
                    self.observe_l2cap_signal(true, code, id, &body);
                }
                AvdtpWrite::Reply { cid, header } => self.observe_avdtp_signal(true, cid, &header),
            }
        }
    }

    /// No later write can have started, but the interrupt reader may already have completed
    /// earlier packets or cleared the ledger on disconnect.
    pub fn abort_tx(&mut self) {
        match self.last_tx.take() {
            None => return, // The handle was reset during the write.
            Some(LastTx::OtherClassic(handle)) => {
                if let Some(cnt) = self.other_classic_in_flight.get_mut(&handle) {
                    *cnt = cnt.saturating_sub(1);
                }
                return;
            }
            Some(LastTx::Jitter(mode)) => {
                let attempts = match self.failed_jitter {
                    Some((failed, n)) if failed == mode => n + 1,
                    _ => 1,
                };
                self.failed_jitter = Some((mode, attempts));
            }
            Some(LastTx::RestoreBeforeClose { cid, attempts }) if attempts < MAX_JITTER_ATTEMPTS => {
                self.tx_queue.push_front(QueuedAcl::RestoreBeforeClose { cid, attempts: attempts + 1 });
            }
            _ => {}
        }
        self.avdtp.deferred.clear();
        match self.in_flight.pop_back() {
            Some(AclOwner::Windows) => self.windows_fragment_remaining = 0,
            Some(AclOwner::Aap) => {
                while self.next_is_continuation() {
                    self.tx_queue.pop_front();
                }
            }
            None => {}
        }
    }

    pub fn reset_link(&mut self) {
        self.acl_handle = None;
        self.encrypted = false;
        self.state = L2capState::Idle;
        self.aap_stage = AapInitStage::NotStarted;
        self.settings_burst_seen = false;
        self.settings_reasked = false;
        self.in_flight.clear();
        self.last_tx = None;
        self.windows_fragment_remaining = 0;
        self.pending_incoming_acl = false;
        self.tx_queue.clear();
        self.motion_poll = None;
        self.release_buffer_owner();
        self.written_jitter = JitterBuffer::Standard;
        self.resume_keepalive_after_pause = false;
        self.inbound_aap.clear();
        self.rx_reassembly.clear();
        self.rx_buffering_for_us = false;
        self.avdtp = AvdtpMonitor::default();
        debug_assert!(self.private_channel_drained());
    }

    fn private_channel_drained(&self) -> bool {
        self.tx_queue.is_empty()
            && !self.in_flight.contains(&AclOwner::Aap)
            && self.written_jitter == JitterBuffer::Standard
    }

    pub fn drain_diag_events(&mut self) -> Vec<String> {
        self.diag_events.drain(..).collect()
    }

    fn observe_l2cap_signal(&mut self, from_windows: bool, code: u8, id: u8, data: &[u8]) {
        let had_media = self.avdtp.media_channel.is_some();
        let had_signaling = self.avdtp.channel.is_some();
        self.avdtp.signaling(from_windows, code, id, data);
        if (had_media && self.avdtp.media_channel.is_none())
            || (had_signaling && self.avdtp.channel.is_none())
        {
            self.studio_wait_for_stream = true;
            self.resume_keepalive_after_pause = false;
            self.failed_jitter = None;
        } else if !had_media && self.avdtp.media_channel.is_some() {
            self.studio_wait_for_stream = false;
        }
    }

    /// Observe complete PDUs without taking ownership of any ACL fragments.
    fn inspect_avdtp(&mut self, from_windows: bool, pb: u16, data: &[u8]) {
        if !matches!(pb, 0 | 2) || data.len() < 4 {
            return;
        }
        let l2cap_len = u16::from_le_bytes([data[0], data[1]]) as usize;
        let cid = u16::from_le_bytes([data[2], data[3]]);
        let pdu = &data[4..];
        if pdu.len() < l2cap_len {
            return;
        }
        let pdu = &pdu[..l2cap_len];
        if cid == L2CAP_SIGNALING_CID {
            let mut off = 0usize;
            while off + 4 <= pdu.len() {
                let code = pdu[off];
                let id = pdu[off + 1];
                let clen = u16::from_le_bytes([pdu[off + 2], pdu[off + 3]]) as usize;
                if off + 4 + clen > pdu.len() {
                    break;
                }
                let data = &pdu[off + 4..off + 4 + clen];
                if !from_windows || !self.avdtp.defer_signaling(code, id, data) {
                    self.observe_l2cap_signal(from_windows, code, id, data);
                }
                off += 4 + clen;
            }
        } else if !from_windows || !self.avdtp.defer_reply(cid, pdu) {
            self.observe_avdtp_signal(from_windows, cid, pdu);
        }
    }

    fn observe_avdtp_signal(&mut self, from_windows: bool, cid: u16, pdu: &[u8]) {
        let streaming = self.avdtp.streaming.is_some();
        let configured = self.avdtp.accepted.is_some();
        let msg = self.avdtp.observe(from_windows, cid, pdu);
        if (configured && self.avdtp.accepted.is_none())
            || (streaming && self.avdtp.streaming.is_none()
                && matches!(pdu.get(1).map(|v| v & 0x3f), Some(AVDTP_CLOSE | AVDTP_ABORT)))
        {
            self.studio_wait_for_stream = true;
        } else if (!configured && self.avdtp.accepted.is_some())
            || (!streaming && self.avdtp.streaming.is_some())
        {
            self.studio_wait_for_stream = false;
        }
        if let Some(msg) = msg {
            self.diag_events.push_back(msg);
        }
        if streaming != self.avdtp.streaming.is_some() {
            self.resume_keepalive_after_pause = false;
            self.failed_jitter = None;
        }
    }

    pub fn pop_inbound_aap(&mut self) -> Option<Vec<u8>> {
        self.inbound_aap.pop_front()
    }

    /// Queues an outbound AAP command payload (e.g. ANC / Adaptive / Conversation Awareness)
    /// over our open L2CAP `PSM 0x1001` channel.
    pub fn queue_aap_payload(&mut self, aap_bytes: &[u8]) -> Result<(), &'static str> {
        if self.safe_mode {
            return Err("Safe/Game Mode is active");
        }
        let (Some(handle), L2capState::Open { remote_cid }) = (self.acl_handle, self.state) else {
            return Err("AAP L2CAP 0x1001 channel is not open");
        };
        if aap_bytes.len() > u16::MAX as usize {
            return Err("AAP payload exceeds the L2CAP length field");
        }
        self.enqueue_l2cap_pdu(handle, remote_cid, aap_bytes);
        self.packets_tx = self.packets_tx.saturating_add(1);
        Ok(())
    }

    pub fn disconnect_aap_cleanly(&mut self) {
        self.motion_poll = None;
        if let (Some(handle), L2capState::Open { remote_cid }) = (self.acl_handle, self.state) {
            if self.written_jitter != JitterBuffer::Standard
                || matches!(self.last_tx, Some(LastTx::Jitter(_)))
            {
                self.tx_queue.push_back(QueuedAcl::RestoreBeforeClose {
                    cid: remote_cid,
                    attempts: 1,
                });
            }
            let sig_id = self.alloc_sig_id();
            let mut body = Vec::with_capacity(8);
            body.push(L2CAP_DISCONN_REQ);
            body.push(sig_id);
            body.extend_from_slice(&4u16.to_le_bytes());
            body.extend_from_slice(&remote_cid.to_le_bytes());
            body.extend_from_slice(&LOCAL_AAP_CID.to_le_bytes());
            self.enqueue_l2cap_pdu(handle, L2CAP_SIGNALING_CID, &body);
        }
        self.release_buffer_owner();
        self.state = L2capState::Idle;
        self.aap_stage = AapInitStage::NotStarted;
        self.settings_burst_seen = false;
        self.settings_reasked = false;
        self.rx_reassembly.clear();
        self.rx_buffering_for_us = false;
    }

    /// Processes an inbound USB Interrupt IN packet (HCI Event) from the physical BT adapter.
    pub fn on_hci_event(&mut self, evt: &[u8]) -> MitmEventAction {
        if evt.len() < 2 {
            return MitmEventAction::Forward(evt.to_vec());
        }
        let code = evt[0];
        let param_len = evt[1] as usize;
        if evt.len() < 2 + param_len {
            return MitmEventAction::Forward(evt.to_vec());
        }
        let params = &evt[2..2 + param_len];

        match code {
            HCI_EVT_CONN_REQUEST if params.len() >= 10 => {
                // params: [bd_addr(6 LE), class_of_device(3), link_type(1: 0x01 = ACL)]
                if params[0..6] == self.target_bd_addr
                    && params[9] == 0x01
                    && self.acl_handle.is_none()
                {
                    self.pending_incoming_acl = true;
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            HCI_EVT_CONN_COMPLETE if params.len() >= 11 => {
                // params: [status(1), handle(2 LE), bd_addr(6 LE), link_type(1), enc_enabled(1)]
                let status = params[0];
                let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                let link_type = params[9]; // 0x01 = ACL
                if status == 0 && link_type == 0x01 {
                    if params[3..9] == self.target_bd_addr {
                        self.other_classic_in_flight.remove(&handle);
                        self.reset_link();
                        self.last_disconnect_reason = None;
                        self.acl_handle = Some(handle);
                        self.state = L2capState::WaitingForEncryption;
                        let enc_enabled = params[10];
                        self.encrypted = enc_enabled != 0;
                        if enc_enabled != 0 && !self.safe_mode {
                            self.initiate_l2cap_aap(handle);
                        }
                    } else {
                        self.other_classic_in_flight.insert(handle, 0);
                    }
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            HCI_EVT_ENCRYPTION_CHANGE if params.len() >= 4 => {
                // params: [status(1), handle(2 LE), enc_enabled(1)]
                let status = params[0];
                let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                let enc_enabled = params[3];
                if status == 0 && self.acl_handle == Some(handle) {
                    self.encrypted = enc_enabled != 0;
                }
                if status == 0
                    && enc_enabled != 0
                    && self.acl_handle == Some(handle)
                    && matches!(
                        self.state,
                        L2capState::WaitingForEncryption | L2capState::Idle
                    )
                    && !self.safe_mode
                {
                    self.initiate_l2cap_aap(handle);
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            HCI_EVT_DISCONN_COMPLETE if params.len() >= 4 => {
                let status = params[0];
                let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                let reason = params[3];
                if status == 0 {
                    if self.acl_handle == Some(handle) {
                        self.last_disconnect_reason = Some(reason);
                        self.reset_link();
                    } else {
                        self.other_classic_in_flight.remove(&handle);
                    }
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            // Successful HCI Reset (opcode 0x0C03) invalidates all connection handles & disables LE scan.
            HCI_EVT_COMMAND_COMPLETE if matches!(params, [_, 0x03, 0x0c, 0]) => {
                self.other_classic_in_flight.clear();
                if self.le_scan_enabled.is_some() {
                    self.le_scan_enabled = Some(false);
                }
                self.reset_link();
                MitmEventAction::Forward(evt.to_vec())
            }
            // Successful HCI Read_Buffer_Size (opcode 0x1005) reports controller Classic ACL MTU & buffer count.
            HCI_EVT_COMMAND_COMPLETE
                if params.len() >= 9 && params[1..3] == [0x05, 0x10] && params[3] == 0 =>
            {
                let acl_mtu = u16::from_le_bytes([params[4], params[5]]) as usize;
                let acl_pkts = u16::from_le_bytes([params[7], params[8]]) as usize;
                if acl_mtu >= 27 {
                    self.acl_frag_size = acl_mtu.min(DEFAULT_ACL_FRAG_SIZE);
                }
                if acl_pkts > 0 {
                    self.classic_max_buffers = acl_pkts;
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            HCI_EVT_NUM_COMPLETED_PACKETS
                if !params.is_empty()
                    && (!self.in_flight.is_empty() || !self.other_classic_in_flight.is_empty()) =>
            {
                self.reconcile_completed_packets_event(evt)
            }
            HCI_EVT_SYNC_CONN_COMPLETE if params.len() >= 17 => {
                // params: [status(1), handle(2 LE), bd_addr(6 LE), link_type(1), ..., air_mode(1 at 16)]
                if params[3..9] == self.target_bd_addr {
                    self.diag_events.push_back(format!(
                        "HCI SCO 0x2C status=0x{:02X} link_type={} air_mode={}",
                        params[0], params[9], params[16]
                    ));
                }
                MitmEventAction::Forward(evt.to_vec())
            }
            _ => MitmEventAction::Forward(evt.to_vec()),
        }
    }

    /// Processes an inbound USB Bulk IN packet (HCI ACL Data RX) from the physical BT adapter.
    ///
    /// Returns `MitmAclRxAction::Forward` for every packet not belonging to our private L2CAP channel
    /// (zero impact on Xbox gamepad, mice, keyboards, A2DP stereo, AVRCP, SDP, RFCOMM).
    pub fn on_acl_rx(&mut self, acl: &[u8]) -> MitmAclRxAction {
        if acl.len() < 4 {
            return MitmAclRxAction::Forward;
        }
        let Some(target_handle) = self.acl_handle else {
            return MitmAclRxAction::Forward;
        };

        let handle_flags = u16::from_le_bytes([acl[0], acl[1]]);
        let handle = handle_flags & 0x0FFF;
        if handle != target_handle {
            return MitmAclRxAction::Forward;
        }

        let pb_flag = (handle_flags >> 12) & 0x03;
        let data_len = u16::from_le_bytes([acl[2], acl[3]]) as usize;
        if acl.len() < 4 + data_len {
            return MitmAclRxAction::Forward;
        }
        let payload = &acl[4..4 + data_len];
        if self.safe_mode {
            // A2DP can start, suspend or reopen while AAP is closed. Keep its
            // signaling state current, but pass every packet through untouched.
            self.inspect_avdtp(false, pb_flag, payload);
            return MitmAclRxAction::Forward;
        }

        match pb_flag {
            // 0b10 = First automatically flushable L2CAP fragment
            0x02 => {
                // A fresh start invalidates any truncated PDU. Otherwise a continuation
                // on a Windows channel could be consumed as the tail of an old AAP frame.
                self.rx_buffering_for_us = false;
                self.rx_reassembly.clear();
                if payload.len() < 4 {
                    return MitmAclRxAction::Forward;
                }
                let l2cap_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                let cid = u16::from_le_bytes([payload[2], payload[3]]);
                let body = &payload[4..];

                if body.len() < l2cap_len {
                    if !matches!(cid, LOCAL_AAP_CID | L2CAP_SIGNALING_CID) {
                        return MitmAclRxAction::Forward;
                    }
                    self.rx_reassembly.extend_from_slice(body);
                    self.rx_expected_total_len = l2cap_len;
                    self.rx_target_cid = cid;
                    self.rx_buffering_for_us = true;
                    return MitmAclRxAction::Consume;
                }

                let body = &body[..l2cap_len];
                if cid == LOCAL_AAP_CID {
                    self.handle_inbound_aap_frame(body);
                    return MitmAclRxAction::Consume;
                }
                if cid == L2CAP_SIGNALING_CID {
                    return self.process_signaling_pdu(target_handle, body, false);
                }
                self.observe_avdtp_signal(false, cid, body);
                MitmAclRxAction::Forward
            }
            // 0b01 = Continuing L2CAP fragment
            0x01 if self.rx_buffering_for_us => {
                self.rx_reassembly.extend_from_slice(payload);
                if self.rx_reassembly.len() >= self.rx_expected_total_len {
                    let complete: Vec<u8> = self
                        .rx_reassembly
                        .drain(..self.rx_expected_total_len)
                        .collect();
                    self.rx_buffering_for_us = false;
                    if self.rx_target_cid == LOCAL_AAP_CID {
                        self.handle_inbound_aap_frame(&complete);
                    } else if self.rx_target_cid == L2CAP_SIGNALING_CID {
                        return self.process_signaling_pdu(target_handle, &complete, true);
                    }
                }
                MitmAclRxAction::Consume
            }
            _ => MitmAclRxAction::Forward,
        }
    }

    fn alloc_sig_id(&mut self) -> u8 {
        let id = self.next_sig_id;
        self.next_sig_id = if self.next_sig_id >= 0xEF {
            0xE1
        } else {
            self.next_sig_id + 1
        };
        id
    }

    fn initiate_l2cap_aap(&mut self, handle: u16) {
        let sig_id = self.alloc_sig_id();
        let mut sig = Vec::with_capacity(8);
        sig.push(L2CAP_CONN_REQ);
        sig.push(sig_id);
        sig.extend_from_slice(&4u16.to_le_bytes());
        sig.extend_from_slice(&AAP_L2CAP_PSM.to_le_bytes());
        sig.extend_from_slice(&LOCAL_AAP_CID.to_le_bytes());
        self.enqueue_l2cap_pdu(handle, L2CAP_SIGNALING_CID, &sig);
        self.state = L2capState::ConnReqSent { sig_id };
    }

    /// Iterates every TLV command inside a `CID 0x0001` L2CAP Signaling PDU (Core Vol 3 Part A §4.1
    /// permits packing multiple signaling commands into one PDU). Consumes commands targeting
    /// `LOCAL_AAP_CID` / our active `sig_id`, and rebuilds a clean `CID 0x0001` ACL packet if any
    /// non-AAP Windows signaling commands were coalesced in the same PDU.
    fn process_signaling_pdu(
        &mut self,
        handle: u16,
        sig_pdu: &[u8],
        was_reassembled: bool,
    ) -> MitmAclRxAction {
        let mut offset = 0usize;
        let mut consumed_any = false;
        let mut windows_cmds: Vec<u8> = Vec::new();

        while offset < sig_pdu.len() {
            if offset + 4 > sig_pdu.len() {
                windows_cmds.extend_from_slice(&sig_pdu[offset..]);
                break;
            }
            let code = sig_pdu[offset];
            let id = sig_pdu[offset + 1];
            let cmd_len = u16::from_le_bytes([sig_pdu[offset + 2], sig_pdu[offset + 3]]) as usize;
            if offset + 4 + cmd_len > sig_pdu.len() {
                windows_cmds.extend_from_slice(&sig_pdu[offset..]);
                break;
            }
            let cmd_slice = &sig_pdu[offset..offset + 4 + cmd_len];
            let data = &cmd_slice[4..];
            self.observe_l2cap_signal(false, code, id, data);

            if self.maybe_handle_single_signaling_cmd(handle, code, id, data) {
                consumed_any = true;
            } else {
                windows_cmds.extend_from_slice(cmd_slice);
            }
            offset += 4 + cmd_len;
        }

        if !consumed_any {
            if was_reassembled {
                return MitmAclRxAction::ForwardRebuilt(build_acl_l2cap_rx(
                    handle,
                    L2CAP_SIGNALING_CID,
                    &windows_cmds,
                ));
            }
            return MitmAclRxAction::Forward;
        }
        if windows_cmds.is_empty() {
            return MitmAclRxAction::Consume;
        }
        MitmAclRxAction::ForwardRebuilt(build_acl_l2cap_rx(
            handle,
            L2CAP_SIGNALING_CID,
            &windows_cmds,
        ))
    }

    fn maybe_handle_single_signaling_cmd(
        &mut self,
        handle: u16,
        code: u8,
        id: u8,
        data: &[u8],
    ) -> bool {
        match code {
            L2CAP_CMD_REJECT => {
                let matches_sig = matches!(
                    self.state,
                    L2capState::ConnReqSent { sig_id } | L2capState::Configuring { sig_id, .. }
                        if id == sig_id
                );
                let mentions_our_cid = data.len() >= 6
                    && u16::from_le_bytes([data[0], data[1]]) == 0x0002
                    && (u16::from_le_bytes([data[2], data[3]]) == LOCAL_AAP_CID
                        || u16::from_le_bytes([data[4], data[5]]) == LOCAL_AAP_CID);
                if matches_sig || mentions_our_cid {
                    self.state = L2capState::Idle;
                    return true;
                }
                false
            }
            L2CAP_CONN_RSP if data.len() >= 8 => {
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                let scid = u16::from_le_bytes([data[2], data[3]]);
                let result = u16::from_le_bytes([data[4], data[5]]);
                if scid != LOCAL_AAP_CID {
                    return false;
                }
                if let L2capState::ConnReqSent { sig_id } = self.state
                    && id == sig_id
                {
                    match result {
                        0x0000 => {
                            // Connection successful -> send Configuration Request (MTU = 1024)
                            let cfg_id = self.alloc_sig_id();
                            let mut cfg_req = Vec::with_capacity(12);
                            cfg_req.push(L2CAP_CONF_REQ);
                            cfg_req.push(cfg_id);
                            cfg_req.extend_from_slice(&8u16.to_le_bytes());
                            cfg_req.extend_from_slice(&dcid.to_le_bytes());
                            cfg_req.extend_from_slice(&0u16.to_le_bytes()); // flags
                            cfg_req.push(0x01); // Option: MTU
                            cfg_req.push(0x02); // Len: 2
                            cfg_req.extend_from_slice(&1024u16.to_le_bytes());
                            self.enqueue_l2cap_pdu(handle, L2CAP_SIGNALING_CID, &cfg_req);
                            self.state = L2capState::Configuring {
                                remote_cid: dcid,
                                local_cfg_done: false,
                                remote_cfg_done: false,
                                sig_id: cfg_id,
                            };
                        }
                        0x0001 => {
                            // Pending (authentication/authorization in progress) — wait for final response
                        }
                        _ => {
                            self.state = L2capState::Idle;
                        }
                    }
                }
                true
            }
            L2CAP_CONF_REQ if data.len() >= 4 => {
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                if dcid != LOCAL_AAP_CID {
                    return false;
                }
                // Reply with Configuration Response (Success)
                if let L2capState::Configuring {
                    remote_cid,
                    local_cfg_done,
                    sig_id,
                    ..
                } = self.state
                {
                    let mut rsp = Vec::with_capacity(10);
                    rsp.push(L2CAP_CONF_RSP);
                    rsp.push(id);
                    rsp.extend_from_slice(&6u16.to_le_bytes());
                    rsp.extend_from_slice(&remote_cid.to_le_bytes());
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // flags
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // result = Success
                    self.enqueue_l2cap_pdu(handle, L2CAP_SIGNALING_CID, &rsp);

                    if local_cfg_done {
                        self.enter_open_state(handle, remote_cid);
                    } else {
                        self.state = L2capState::Configuring {
                            remote_cid,
                            local_cfg_done,
                            remote_cfg_done: true,
                            sig_id,
                        };
                    }
                }
                true
            }
            L2CAP_CONF_RSP if data.len() >= 6 => {
                let scid = u16::from_le_bytes([data[0], data[1]]);
                let result = u16::from_le_bytes([data[4], data[5]]);
                if scid != LOCAL_AAP_CID {
                    return false;
                }
                if let L2capState::Configuring {
                    remote_cid,
                    remote_cfg_done,
                    sig_id,
                    ..
                } = self.state
                    && id == sig_id
                {
                    if result == 0 {
                        if remote_cfg_done {
                            self.enter_open_state(handle, remote_cid);
                        } else {
                            self.state = L2capState::Configuring {
                                remote_cid,
                                local_cfg_done: true,
                                remote_cfg_done,
                                sig_id,
                            };
                        }
                    } else {
                        self.state = L2capState::Idle;
                    }
                }
                true
            }
            L2CAP_DISCONN_REQ if data.len() >= 4 => {
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                let scid = u16::from_le_bytes([data[2], data[3]]);
                if dcid != LOCAL_AAP_CID {
                    return false;
                }
                let mut rsp = Vec::with_capacity(8);
                rsp.push(L2CAP_DISCONN_RSP);
                rsp.push(id);
                rsp.extend_from_slice(&4u16.to_le_bytes());
                rsp.extend_from_slice(&dcid.to_le_bytes());
                rsp.extend_from_slice(&scid.to_le_bytes());
                self.enqueue_l2cap_pdu(handle, L2CAP_SIGNALING_CID, &rsp);
                self.motion_poll = None;
                self.release_buffer_owner();
                self.state = L2capState::Idle;
                self.aap_stage = AapInitStage::NotStarted;
                self.settings_burst_seen = false;
                self.settings_reasked = false;
                true
            }
            L2CAP_DISCONN_RSP if data.len() >= 4 => {
                let scid = u16::from_le_bytes([data[2], data[3]]);
                // disconnect_aap_cleanly already moved to Idle. A delayed
                // response must not close a new session on the same ACL.
                scid == LOCAL_AAP_CID
            }
            _ => false,
        }
    }

    fn enter_open_state(&mut self, handle: u16, remote_cid: u16) {
        self.state = L2capState::Open { remote_cid };
        self.aap_stage = AapInitStage::HandshakeSent;
        // Stage 1 of Apple H2 AAP init: send ONLY Handshake first, then wait for
        // Handshake ACK (`01 00 04 00`) before sending Features (`0x4D`), then wait for
        // Features ACK (`04 00 04 00 2B 00`) before subscribing to Notifications (`0x0F`).
        self.enqueue_l2cap_pdu(handle, remote_cid, &encode_handshake());
        self.packets_tx = self.packets_tx.saturating_add(1);
    }

    fn handle_inbound_aap_frame(&mut self, aap_bytes: &[u8]) {
        self.packets_rx = self.packets_rx.saturating_add(1);
        if is_jitter_buffer_control(aap_bytes) && aap_bytes.len() == 11 {
            let ms = u32::from_le_bytes(aap_bytes[7..11].try_into().unwrap());
            self.diag_events.push_back(format!("A2DP: AirPods reported jitter buffer {ms} ms"));
        }

        // Advance staged Apple H2 AAP initialization cleanly upon each ACK
        if let (Some(handle), L2capState::Open { remote_cid }) = (self.acl_handle, self.state) {
            if self.aap_stage == AapInitStage::HandshakeSent
                && aap_bytes.starts_with(&[0x01, 0x00, 0x04, 0x00])
            {
                println!("[aap] Handshake ACK received -> sending H2 Features (0x4D)");
                self.enqueue_l2cap_pdu(handle, remote_cid, &encode_enable_features());
                self.packets_tx = self.packets_tx.saturating_add(1);
                self.aap_stage = AapInitStage::FeaturesSent;
            } else if self.aap_stage == AapInitStage::FeaturesSent
                && aap_bytes.starts_with(&[0x04, 0x00, 0x04, 0x00, 0x2B, 0x00])
            {
                println!(
                    "[aap] Features ACK (0x2B) received -> subscribing Notifications (0x0F) + OwnsConnection"
                );
                self.enqueue_l2cap_pdu(handle, remote_cid, &encode_subscribe_notifications());
                self.enqueue_l2cap_pdu(handle, remote_cid, &encode_claim_connection());
                self.packets_tx = self.packets_tx.saturating_add(2);
                self.aap_stage = AapInitStage::Subscribed;
            } else if self.aap_stage == AapInitStage::Subscribed
                && aap_bytes.len() >= 6
                && aap_bytes[0..4] == [0x04, 0x00, 0x04, 0x00]
            {
                let opcode = u16::from_le_bytes([aap_bytes[4], aap_bytes[5]]);
                if opcode == 0x0009 || opcode == 0x001D {
                    self.settings_burst_seen = true;
                } else if opcode == 0x0006
                    && !self.settings_burst_seen
                    && !self.settings_reasked
                    && aap_bytes.len() >= 8
                    && (aap_bytes[6] == 0x00 || aap_bytes[7] == 0x00)
                {
                    // AirPods 5 sometimes hold back the initial 0x1D + 0x09 burst for 10-30s
                    // when subscribed while both buds are still inside the case; re-ask once
                    // as soon as a bud enters an ear so ListeningMode arrives right away.
                    self.settings_reasked = true;
                    self.enqueue_l2cap_pdu(handle, remote_cid, &encode_subscribe_notifications());
                    self.enqueue_l2cap_pdu(handle, remote_cid, &encode_claim_connection());
                    self.packets_tx = self.packets_tx.saturating_add(2);
                }
            }
        }

        self.inbound_aap.push_back(aap_bytes.to_vec());
    }

    fn enqueue_l2cap_pdu(&mut self, handle: u16, cid: u16, payload: &[u8]) {
        let mut pdu = Vec::with_capacity(4 + payload.len());
        pdu.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        pdu.extend_from_slice(&cid.to_le_bytes());
        pdu.extend_from_slice(payload);

        let frag_size = self.acl_frag_size.max(27);
        let mut offset = 0usize;
        let mut first = true;
        while offset < pdu.len() {
            let end = (offset + frag_size).min(pdu.len());
            let chunk = &pdu[offset..end];
            // PB=0b00 (First Non-Automatically-Flushable) matches Windows BthPort.sys so
            // A2DP Automatic_Flush_Timeout never flushes AAP control/signaling packets!
            let pb: u16 = if first { 0x0000 } else { 0x1000 };
            let hdr_handle = (handle & 0x0FFF) | pb;
            let mut acl = Vec::with_capacity(4 + chunk.len());
            acl.extend_from_slice(&hdr_handle.to_le_bytes());
            acl.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            acl.extend_from_slice(chunk);
            self.tx_queue.push_back(QueuedAcl::Packet(acl));
            first = false;
            offset = end;
        }
    }

    /// Subtracts our injected TX packet credits from `HCI_Number_Of_Completed_Packets` (`0x13`)
    /// so Windows `BthPort.sys` never observes negative/corrupted controller buffer counts,
    /// while also tracking completions across non-target Classic handles.
    fn reconcile_completed_packets_event(&mut self, evt: &[u8]) -> MitmEventAction {
        let target_handle = self.acl_handle;
        let params = &evt[2..];
        let num_handles = params[0] as usize;
        if num_handles == 0
            || params.len() != evt[1] as usize
            || params.len() != 1 + num_handles * 4
        {
            return MitmEventAction::Forward(evt.to_vec());
        }

        // Core Vol 4 Part E §5: arrayed parameters are interleaved (handle, count) pairs.
        let mut rebuilt = Vec::with_capacity(evt.len());
        rebuilt.extend_from_slice(&[HCI_EVT_NUM_COMPLETED_PACKETS, 1, 0]);
        for pair in params[1..].as_chunks::<4>().0 {
            let handle = u16::from_le_bytes([pair[0], pair[1]]) & 0x0fff;
            let mut count = u16::from_le_bytes([pair[2], pair[3]]);
            if Some(handle) == target_handle && count > 0 {
                let tracked = self.in_flight.len().min(count as usize);
                for owner in self.in_flight.drain(..tracked) {
                    if owner == AclOwner::Aap {
                        count -= 1;
                    }
                }
                if count == 0 {
                    continue;
                }
            } else if let Some(other_cnt) = self.other_classic_in_flight.get_mut(&handle) {
                *other_cnt = other_cnt.saturating_sub(count as usize);
            }
            rebuilt.extend_from_slice(&pair[..2]);
            rebuilt.extend_from_slice(&count.to_le_bytes());
            rebuilt[1] += 4;
            rebuilt[2] += 1;
        }
        if rebuilt[2] == 0 {
            return MitmEventAction::Consume;
        }
        MitmEventAction::Forward(rebuilt)
    }
}

fn build_acl_l2cap_rx(handle: u16, cid: u16, body: &[u8]) -> Vec<u8> {
    build_acl_l2cap((handle & 0x0FFF) | 0x2000, cid, body)
}

fn build_acl_l2cap(handle_flags: u16, cid: u16, body: &[u8]) -> Vec<u8> {
    let mut acl = Vec::with_capacity(8 + body.len());
    acl.extend_from_slice(&handle_flags.to_le_bytes());
    acl.extend_from_slice(&((4 + body.len()) as u16).to_le_bytes());
    acl.extend_from_slice(&(body.len() as u16).to_le_bytes());
    acl.extend_from_slice(&cid.to_le_bytes());
    acl.extend_from_slice(body);
    acl
}

#[cfg(test)]
pub(crate) fn test_playback_link() -> L2capMitm {
    let mut m = L2capMitm::new(0);
    m.acl_handle = Some(1);
    m.encrypted = true;
    m.state = L2capState::Open { remote_cid: 0x42 };
    m.aap_stage = AapInitStage::Subscribed;
    m.avdtp.channel = Some((0x41, 0x51));
    m.avdtp.media_channel = Some((0x43, 0x53));
    m.avdtp.accepted = Some((
        StreamEndpoints {
            windows: Some(1),
            airpods: Some(2),
        },
        Configuration {
            codec: Codec::Aac {
                bitrate: 256000,
                vbr: true,
            },
            delay_reporting: Some(true),
        },
    ));
    m
}

#[cfg(test)]
impl L2capMitm {
    pub(crate) fn playback_active(&self) -> bool {
        self.avdtp.streaming.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airpods_protocol::{AapEvent, EarState, decode_aap_packet};

    fn make_acl_rx(handle: u16, cid: u16, body: &[u8]) -> Vec<u8> {
        let mut acl = Vec::with_capacity(8 + body.len());
        acl.extend_from_slice(&((handle & 0x0FFF) | 0x2000).to_le_bytes());
        acl.extend_from_slice(&((4 + body.len()) as u16).to_le_bytes());
        acl.extend_from_slice(&(body.len() as u16).to_le_bytes());
        acl.extend_from_slice(&cid.to_le_bytes());
        acl.extend_from_slice(body);
        acl
    }

    fn connected() -> L2capMitm {
        let mut m = L2capMitm::new(0);
        m.acl_handle = Some(1);
        m.state = L2capState::Open { remote_cid: 0x0509 };
        m
    }

    fn write_jitter(m: &mut L2capMitm, mode: JitterBuffer) {
        assert!(m.has_pending_aap_tx());
        let acl = m.pop_tx_acl().unwrap();
        assert_eq!(&acl[8..], mode.encode());
        m.complete_jitter_write();
    }

    #[test]
    fn studio_writes_while_idle_and_keeps_the_override_across_natural_restarts() {
        let mut m = connected();
        m.classic_max_buffers = 32;
        m.aap_stage = AapInitStage::Subscribed;
        m.avdtp.channel = Some((0x41, 0x55));
        let owner = std::sync::Arc::new(());
        let control = |m: &mut L2capMitm, signal, response| {
            assert!(m.begin_windows_tx(&make_acl_rx(1, 0x55, &[0x10, signal, 4])));
            assert_eq!(m.on_acl_rx(&make_acl_rx(1, 0x41, &[response, signal])), MitmAclRxAction::Forward);
        };
        let expect = |m: &mut L2capMitm, mode: JitterBuffer| {
            write_jitter(m, mode);
            assert!(!m.has_pending_aap_tx());
        };
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        expect(&mut m, JitterBuffer::LowLatency);
        control(&mut m, AVDTP_START, 0x13); // rejected
        control(&mut m, AVDTP_START, 0x22); // unmatched transaction
        assert!(m.pop_tx_acl().is_none());
        control(&mut m, AVDTP_START, 0x12);
        assert!(m.pop_tx_acl().is_none());
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        expect(&mut m, JitterBuffer::Balanced);
        control(&mut m, AVDTP_SUSPEND, 0x13);
        assert!(m.pop_tx_acl().is_none());
        for _ in 0..3 {
            control(&mut m, AVDTP_SUSPEND, 0x12);
            assert!(!m.playback_active() && m.pop_tx_acl().is_none());
            control(&mut m, AVDTP_START, 0x12);
            assert!(m.playback_active() && m.pop_tx_acl().is_none());
        }
        control(&mut m, AVDTP_SUSPEND, 0x12);
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        expect(&mut m, JitterBuffer::LowLatency);
        drop(owner);
        expect(&mut m, JitterBuffer::Standard);
        control(&mut m, AVDTP_CLOSE, 0x12);
        control(&mut m, AVDTP_START, 0x12);
        assert!(m.pop_tx_acl().is_none());
    }

    #[test]
    fn keepalive_waits_for_a_real_pause_after_default_or_pipe_exit() {
        for close in [false, true] {
            let mut m = test_playback_link();
            m.classic_max_buffers = 32;
            let owner = std::sync::Arc::new(());
            assert!(!m.keepalive_suspended());
            m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
            assert!(m.keepalive_suspended());
            write_jitter(&mut m, JitterBuffer::LowLatency);
            m.avdtp.streaming = Some(m.avdtp.accepted.as_ref().unwrap().0);
            if close {
                drop(owner);
            } else {
                m.set_jitter_buffer(JitterBuffer::Standard, Weak::new());
            }
            assert!(m.keepalive_suspended());
            write_jitter(&mut m, JitterBuffer::Standard);
            assert!(m.keepalive_suspended());
            for response in [0x13, 0x12] {
                m.begin_windows_tx(&make_acl_rx(1, 0x51, &[0x10, AVDTP_SUSPEND, 8]));
                m.on_acl_rx(&make_acl_rx(1, 0x41, &[response, AVDTP_SUSPEND]));
                assert_eq!(m.keepalive_suspended(), response == 0x13);
            }
            assert!(!m.has_pending_aap_tx());
        }
    }

    #[test]
    fn keepalive_can_resume_immediately_after_idle_restore_or_link_loss() {
        let mut m = test_playback_link();
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        write_jitter(&mut m, JitterBuffer::Balanced);
        m.set_jitter_buffer(JitterBuffer::Standard, Weak::new());
        write_jitter(&mut m, JitterBuffer::Standard);
        assert!(!m.keepalive_suspended());
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        write_jitter(&mut m, JitterBuffer::Balanced);
        m.reset_link();
        assert!(!m.keepalive_suspended());
    }

    #[test]
    fn losing_only_the_media_channel_restores_studio() {
        let mut m = test_playback_link();
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        m.begin_windows_tx(&make_acl_rx(1, 0x51, &[0x20, AVDTP_START, 8]));
        m.on_acl_rx(&make_acl_rx(1, 0x41, &[0x22, AVDTP_START]));
        write_jitter(&mut m, JitterBuffer::LowLatency);
        let disconnect = |peer| make_acl_rx(1, 1, &[6, 3, 4, 0, 0x43, 0, peer, 0]);
        assert_eq!(m.on_acl_rx(&disconnect(0x54)), MitmAclRxAction::Forward);
        assert!(m.playback_active());
        assert_eq!(m.on_acl_rx(&disconnect(0x53)), MitmAclRxAction::Forward);
        assert!(!m.playback_active());
        assert_eq!(m.avdtp.channel, Some((0x41, 0x51)));
        write_jitter(&mut m, JitterBuffer::Standard);
    }

    #[test]
    fn failed_media_accept_keeps_standard_until_a_successful_retry() {
        let mut m = test_playback_link();
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::Ms40, std::sync::Arc::downgrade(&owner));
        write_jitter(&mut m, JitterBuffer::Ms40);
        m.on_acl_rx(&make_acl_rx(1, 1, &[6, 3, 4, 0, 0x43, 0, 0x53, 0]));
        write_jitter(&mut m, JitterBuffer::Standard);
        m.on_acl_rx(&make_acl_rx(1, 1, &[2, 4, 4, 0, 0x19, 0, 0x54, 0]));
        let accept = make_acl_rx(1, 1, &[3, 4, 8, 0, 0x44, 0, 0x54, 0, 0, 0, 0, 0]);
        assert!(m.begin_windows_tx(&accept) && m.awaiting_avdtp_write());
        m.abort_tx();
        assert!(m.avdtp.media_channel.is_none() && !m.has_pending_aap_tx());
        assert!(m.begin_windows_tx(&accept));
        assert!(!m.has_pending_aap_tx());
        m.complete_avdtp_write();
        assert_eq!(m.avdtp.media_channel, Some((0x44, 0x54)));
        write_jitter(&mut m, JitterBuffer::Ms40);
    }

    #[test]
    fn outbound_disconnect_waits_for_a_complete_write_and_handles_compound_signaling() {
        for code in [L2CAP_DISCONN_REQ, L2CAP_DISCONN_RSP] {
            let mut m = test_playback_link();
            m.avdtp.streaming = Some(m.avdtp.accepted.as_ref().unwrap().0);
            let owner = std::sync::Arc::new(());
            m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
            write_jitter(&mut m, JitterBuffer::LowLatency);
            let mut signals = Vec::new();
            for (local, peer) in [(0x41, 0x51), (0x43, 0x53), (0x45, 0x56)] {
                let (a, b) = if code == L2CAP_DISCONN_REQ { (peer, local) } else { (local, peer) };
                signals.extend([code, local, 4, 0, a, 0, b, 0]);
            }
            let acl = make_acl_rx(1, 1, &signals);
            assert!(m.begin_windows_tx(&acl) && m.awaiting_avdtp_write());
            m.abort_tx();
            assert_eq!(m.avdtp.media_channel, Some((0x43, 0x53)));
            assert!(m.playback_active() && !m.has_pending_aap_tx());
            assert!(m.begin_windows_tx(&acl));
            m.complete_avdtp_write();
            assert!(m.avdtp.channel.is_none() && m.avdtp.media_channel.is_none());
            write_jitter(&mut m, JitterBuffer::Standard);
        }
    }

    #[test]
    fn airpods_can_suspend_and_resume_a_windows_stream_with_distinct_seids() {
        let mut m = connected();
        m.classic_max_buffers = 32;
        m.aap_stage = AapInitStage::Subscribed;
        m.avdtp.channel = Some((0x41, 0x55));
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        let windows = |m: &mut L2capMitm, pdu: &[u8]| {
            assert!(m.begin_windows_tx(&make_acl_rx(1, 0x55, pdu)));
            if m.awaiting_avdtp_write() {
                m.complete_avdtp_write();
            }
        };
        let airpods = |m: &mut L2capMitm, pdu: &[u8]| {
            assert_eq!(m.on_acl_rx(&make_acl_rx(1, 0x41, pdu)), MitmAclRxAction::Forward);
        };
        // AirPods SEID 1, Windows SEID 3.
        windows(&mut m, &[0x10, AVDTP_SET_CONFIGURATION, 4, 12, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        airpods(&mut m, &[0x12, AVDTP_SET_CONFIGURATION]);
        windows(&mut m, &[0x20, AVDTP_START, 4]);
        airpods(&mut m, &[0x22, AVDTP_START]);
        write_jitter(&mut m, JitterBuffer::LowLatency);

        // A different Windows endpoint and a rejected suspend must not stop it.
        airpods(&mut m, &[0x30, AVDTP_SUSPEND, 4]);
        windows(&mut m, &[0x32, AVDTP_SUSPEND]);
        assert!(!m.has_pending_aap_tx());
        // Same label and signal, opposite initiators. Reject only the Windows request.
        windows(&mut m, &[0x40, AVDTP_SUSPEND, 4]);
        airpods(&mut m, &[0x40, AVDTP_SUSPEND, 12]);
        airpods(&mut m, &[0x43, AVDTP_SUSPEND]);
        windows(&mut m, &[0x52, AVDTP_SUSPEND]);
        assert!(!m.has_pending_aap_tx());
        // A stalled Bulk OUT must not restore Standard or consume the transaction.
        assert!(m.begin_windows_tx(&make_acl_rx(1, 0x55, &[0x42, AVDTP_SUSPEND])));
        assert!(m.awaiting_avdtp_write());
        m.abort_tx();
        assert!(!m.has_pending_aap_tx());
        windows(&mut m, &[0x42, AVDTP_SUSPEND]);
        assert!(!m.playback_active() && !m.has_pending_aap_tx());
        airpods(&mut m, &[0x50, AVDTP_START, 12]);
        windows(&mut m, &[0x52, AVDTP_START]);
        assert!(m.playback_active() && !m.has_pending_aap_tx());
        airpods(&mut m, &[0x60, AVDTP_CLOSE, 12]);
        windows(&mut m, &[0x62, AVDTP_CLOSE]);
        write_jitter(&mut m, JitterBuffer::Standard);
        assert!(m.avdtp.accepted.is_none());
        windows(&mut m, &[0x70, AVDTP_SET_CONFIGURATION, 4, 12, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        airpods(&mut m, &[0x72, AVDTP_SET_CONFIGURATION]);
        write_jitter(&mut m, JitterBuffer::LowLatency);
    }

    #[test]
    fn jitter_waits_for_aap_and_credits_and_cancels_stale_requests() {
        let mut m = connected();
        m.avdtp.streaming = Some(StreamEndpoints { windows: None, airpods: Some(1) });
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        assert!(!m.has_pending_aap_tx());
        m.aap_stage = AapInitStage::Subscribed;
        m.classic_max_buffers = 1;
        m.in_flight.push_back(AclOwner::Windows);
        assert!(m.pop_tx_acl().is_none());
        drop(owner);
        m.in_flight.clear();
        assert!(m.pop_tx_acl().is_none());

        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        write_jitter(&mut m, JitterBuffer::Balanced);
        m.set_safe_mode(true);
        m.in_flight.clear();
        write_jitter(&mut m, JitterBuffer::Standard);
        m.in_flight.clear();
        assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_DISCONN_REQ);
        m.reset_link();
        assert!(m.jitter_request.is_none() && !m.has_pending_aap_tx());
    }

    #[test]
    fn failed_jitter_write_rechecks_ownership_and_restores_the_last_written_mode() {
        let mut m = connected();
        m.aap_stage = AapInitStage::Subscribed;
        m.avdtp.streaming = Some(StreamEndpoints { windows: None, airpods: Some(1) });
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        write_jitter(&mut m, JitterBuffer::LowLatency);
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        assert_eq!(&m.pop_tx_acl().unwrap()[8..], JitterBuffer::Balanced.encode());
        assert_eq!(m.written_jitter, JitterBuffer::LowLatency);
        drop(owner);
        m.abort_tx();
        assert_eq!(m.total_classic_in_flight(), 1);

        let restore = m.pop_tx_acl().unwrap();
        assert_eq!(&restore[8..], JitterBuffer::Standard.encode());
        assert!(!m.has_pending_aap_tx());
        m.abort_tx();
        assert_eq!(m.written_jitter, JitterBuffer::LowLatency);
        assert_eq!(m.total_classic_in_flight(), 1);
        write_jitter(&mut m, JitterBuffer::Standard);
        assert_eq!(m.written_jitter, JitterBuffer::Standard);
        assert!(!m.has_pending_aap_tx());
    }

    #[test]
    fn jitter_retries_are_bounded_and_a_late_write_cannot_follow_a_link_reset() {
        let mut m = connected();
        m.aap_stage = AapInitStage::Subscribed;
        m.avdtp.streaming = Some(StreamEndpoints { windows: None, airpods: Some(1) });
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        for _ in 0..MAX_JITTER_ATTEMPTS {
            assert!(m.pop_tx_acl().is_some());
            m.abort_tx();
        }
        assert_eq!(m.total_classic_in_flight(), 0);
        assert!(!m.has_pending_aap_tx() && m.pop_tx_acl().is_none());
        m.set_jitter_buffer(JitterBuffer::Balanced, std::sync::Arc::downgrade(&owner));
        assert!(m.pop_tx_acl().is_some());
        m.reset_link();
        m.complete_jitter_write();
        assert_eq!(m.written_jitter, JitterBuffer::Standard);
        assert!(!m.has_pending_aap_tx());
    }

    fn reopen_aap(m: &mut L2capMitm) {
        m.set_safe_mode(false);
        let conn = m.pop_tx_acl().unwrap();
        let [lo, hi] = LOCAL_AAP_CID.to_le_bytes();
        m.on_acl_rx(&make_acl_rx(1, 1, &[3, conn[9], 8, 0, 9, 5, lo, hi, 0, 0, 0, 0]));
        let cfg = m.pop_tx_acl().unwrap();
        m.on_acl_rx(&make_acl_rx(1, 1, &[4, 7, 4, 0, lo, hi, 0, 0]));
        m.on_acl_rx(&make_acl_rx(1, 1, &[5, cfg[9], 6, 0, lo, hi, 0, 0, 0, 0]));
        m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &[1, 0, 4, 0]));
        m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &[4, 0, 4, 0, 0x2b, 0]));
        assert_eq!(m.aap_stage, AapInitStage::Subscribed);
        while !m.tx_queue.is_empty() {
            m.pop_tx_acl().unwrap();
        }
    }

    #[test]
    fn safe_mode_only_forgets_an_override_after_a_completed_restore_or_link_reset() {
        for restored in [false, true] {
            let mut m = test_playback_link();
            m.classic_max_buffers = 32;
            m.avdtp.streaming = Some(m.avdtp.accepted.as_ref().unwrap().0);
            let owner = std::sync::Arc::new(());
            m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
            write_jitter(&mut m, JitterBuffer::LowLatency);
            m.set_safe_mode(true);
            if restored {
                write_jitter(&mut m, JitterBuffer::Standard);
            } else {
                for _ in 0..MAX_JITTER_ATTEMPTS {
                    assert_eq!(&m.pop_tx_acl().unwrap()[8..], JitterBuffer::Standard.encode());
                    m.abort_tx();
                }
                assert_eq!(m.written_jitter, JitterBuffer::LowLatency);
            }
            assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_DISCONN_REQ);
            assert!(!m.has_pending_aap_tx());
            reopen_aap(&mut m);
            if !restored {
                assert_eq!(m.pending_jitter_buffer(), Some(JitterBuffer::Standard));
                m.set_jitter_buffer(JitterBuffer::Standard, Weak::new());
                write_jitter(&mut m, JitterBuffer::Standard);
            }
            assert_eq!(m.written_jitter, JitterBuffer::Standard);
            assert!(!m.has_pending_aap_tx());
        }
    }

    #[test]
    fn safe_mode_retries_the_restore_before_disconnecting_even_during_a_write() {
        let mut m = connected();
        m.aap_stage = AapInitStage::Subscribed;
        m.avdtp.streaming = Some(StreamEndpoints { windows: None, airpods: Some(1) });
        let owner = std::sync::Arc::new(());
        m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
        assert!(m.pop_tx_acl().is_some());
        m.set_safe_mode(true);
        m.complete_jitter_write();
        assert_eq!(m.written_jitter, JitterBuffer::LowLatency);
        for _ in 0..MAX_JITTER_ATTEMPTS {
            let acl = m.pop_tx_acl().unwrap();
            assert_eq!(&acl[6..8], &0x0509_u16.to_le_bytes());
            assert_eq!(&acl[8..], JitterBuffer::Standard.encode());
            m.abort_tx();
        }
        assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_DISCONN_REQ);
        assert!(!m.has_pending_aap_tx());
    }

    #[test]
    fn buffer_reports_are_not_inferred_from_outgoing_requests() {
        let mut m = connected();
        let packet = JitterBuffer::LowLatency.encode();
        m.queue_aap_payload(&packet).unwrap();
        assert!(m.drain_diag_events().is_empty());
        m.handle_inbound_aap_frame(&packet[..10]);
        assert!(m.drain_diag_events().is_empty());
        m.handle_inbound_aap_frame(&packet);
        assert_eq!(m.drain_diag_events(), ["A2DP: AirPods reported jitter buffer 60 ms"]);
    }

    #[test]
    fn poll_waits_for_credit_and_never_delays_control_or_survives_cancellation() {
        use std::sync::Arc;
        let mut m = connected();
        let token = Arc::new(());
        m.classic_max_buffers = 1;
        m.in_flight.push_back(AclOwner::Windows);
        for _ in 0..50 {
            m.queue_motion_poll(Arc::downgrade(&token));
            assert!(m.pop_tx_acl().is_none());
        }
        assert_eq!(m.packets_tx, 0);
        assert!(m.tx_queue.is_empty());
        m.queue_aap_payload(&[0x09]).unwrap();
        let complete = [0x13, 5, 1, 1, 0, 1, 0];
        m.on_hci_event(&complete);
        assert_eq!(&m.pop_tx_acl().unwrap()[8..], &[0x09]);
        m.on_hci_event(&complete);
        assert_eq!(&m.pop_tx_acl().unwrap()[8..], &[4, 0, 4, 0, 0x56, 0]);
        assert!(!m.has_pending_aap_tx());
        m.queue_motion_poll(Arc::downgrade(&token));
        drop(token);
        m.on_hci_event(&complete);
        assert!(!m.has_pending_aap_tx());
        assert!(m.pop_tx_acl().is_none());
        assert_eq!(m.packets_tx, 2);
        assert_eq!(m.total_classic_in_flight(), 0);
    }

    #[test]
    fn safe_mode_tracks_playback_without_consuming_packets_or_injecting_aap() {
        for suspend in [false, true] {
            let mut m = connected();
            m.encrypted = true;
            m.classic_max_buffers = 32;
            let forward = |m: &mut L2capMitm, cid, body: &[u8]| {
                assert_eq!(m.on_acl_rx(&make_acl_rx(1, cid, body)), MitmAclRxAction::Forward);
            };
            let enter_safe_mode = |m: &mut L2capMitm| {
                m.set_safe_mode(true);
                assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_DISCONN_REQ);
            };
            if !suspend {
                enter_safe_mode(&mut m);
            }
            // Also cover a signaling channel first opened while in game mode.
            m.begin_windows_tx(&make_acl_rx(1, 1, &[2, 1, 4, 0, 0x19, 0, 0x41, 0]));
            forward(&mut m, 1, &[3, 1, 8, 0, 0x55, 0, 0x41, 0, 0, 0, 0, 0]);
            m.begin_windows_tx(&make_acl_rx(1, 0x55, &[0x10, AVDTP_START, 4]));
            forward(&mut m, 0x41, &[0x12, AVDTP_START]);
            assert!(m.avdtp.streaming.is_some());
            if suspend {
                enter_safe_mode(&mut m);
                m.begin_windows_tx(&make_acl_rx(1, 0x55, &[0x20, AVDTP_SUSPEND, 4]));
                forward(&mut m, 0x41, &[0x22, AVDTP_SUSPEND]);
            }
            forward(&mut m, LOCAL_AAP_CID, &[1, 0, 4, 0]);
            assert!(m.pop_inbound_aap().is_none() && m.pop_tx_acl().is_none());

            reopen_aap(&mut m);
            let owner = std::sync::Arc::new(());
            m.set_jitter_buffer(JitterBuffer::LowLatency, std::sync::Arc::downgrade(&owner));
            assert_eq!(m.playback_active(), !suspend);
            assert_eq!(m.pending_jitter_buffer(), Some(JitterBuffer::LowLatency));
        }
    }

    #[test]
    fn leaving_safe_mode_reopens_aap_only_on_a_live_encrypted_link() {
        let mut m = L2capMitm::new(0);
        m.set_safe_mode(true);
        m.on_hci_event(&[3, 11, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
        m.set_safe_mode(false);
        assert!(m.pop_tx_acl().is_none());
        m.set_safe_mode(true);
        m.on_hci_event(&[8, 4, 0, 1, 0, 1]);
        assert!(m.pop_tx_acl().is_none());
        m.set_safe_mode(false);
        m.set_safe_mode(false);
        assert!(m.pop_tx_acl().is_some());
        assert!(m.pop_tx_acl().is_none());
        m.set_safe_mode(true);
        m.reset_link();
        m.set_safe_mode(false);
        assert!(m.pop_tx_acl().is_none());
    }

    #[test]
    fn credits_follow_wire_order_even_if_aap_was_queued_first() {
        let mut m = connected();
        let one = [0x13, 5, 1, 1, 0, 1, 0];
        m.queue_aap_payload(&[1]).unwrap();
        // The captured incoming link submits two Windows packets before the AAP ConnReq.
        let windows = make_acl_rx(1, L2CAP_SIGNALING_CID, &[0; 8]);
        assert!(m.begin_windows_tx(&windows));
        assert!(m.begin_windows_tx(&windows));
        assert!(m.pop_tx_acl().is_some());
        assert!(m.begin_windows_tx(&windows));
        assert_eq!(m.on_hci_event(&one), MitmEventAction::Forward(one.to_vec()));
        assert_eq!(m.on_hci_event(&one), MitmEventAction::Forward(one.to_vec()));
        assert_eq!(m.on_hci_event(&one), MitmEventAction::Consume);
        assert_eq!(m.on_hci_event(&one), MitmEventAction::Forward(one.to_vec()));
        assert!(m.in_flight.is_empty());
    }

    #[test]
    fn completed_packets_preserve_interleaved_other_handles_and_windows_counts() {
        let mut m = connected();
        m.queue_aap_payload(&[1]).unwrap();
        assert!(m.pop_tx_acl().is_some());
        assert!(!m.begin_windows_tx(&make_acl_rx(0x99, 0x40, &[1, 2])));
        assert!(m.begin_windows_tx(&make_acl_rx(1, 0x42, &[1, 2])));
        let mixed = [0x13, 13, 3, 0x99, 0, 5, 0, 1, 0, 2, 0, 0x23, 1, 4, 0];
        let kept = vec![0x13, 13, 3, 0x99, 0, 5, 0, 1, 0, 1, 0, 0x23, 1, 4, 0];
        assert_eq!(m.on_hci_event(&mixed), MitmEventAction::Forward(kept));
        m.queue_aap_payload(&[2]).unwrap();
        assert!(m.pop_tx_acl().is_some());
        let mixed = [0x13, 9, 2, 1, 0, 1, 0, 0x99, 0, 5, 0];
        let kept = vec![0x13, 5, 1, 0x99, 0, 5, 0];
        assert_eq!(m.on_hci_event(&mixed), MitmEventAction::Forward(kept));
        assert!(m.in_flight.is_empty());
    }

    #[test]
    fn aborted_aap_does_not_consume_windows_credit_or_send_an_orphan_fragment() {
        let mut m = connected();
        let one = [0x13, 5, 1, 1, 0, 1, 0];
        assert!(m.begin_windows_tx(&make_acl_rx(1, 0x42, &[1, 2])));
        m.queue_aap_payload(&[0; 1024]).unwrap();
        assert!(m.pop_tx_acl().is_some());
        assert!(m.next_is_continuation());
        m.abort_tx();
        assert!(m.pop_tx_acl().is_none());
        assert_eq!(m.on_hci_event(&one), MitmEventAction::Forward(one.to_vec()));
        assert!(m.in_flight.is_empty());
    }

    #[test]
    fn fragmentation_keeps_aap_and_windows_separate_in_both_directions() {
        let mut m = connected();
        let mut partial = make_acl_rx(1, 0x42, &[1, 2]);
        partial[4] = 4;
        m.queue_aap_payload(&[1]).unwrap();
        assert!(m.begin_windows_tx(&partial));
        assert!(m.pop_tx_acl().is_none());
        assert!(m.begin_windows_tx(&[1, 0x10, 2, 0, 3, 4]));
        assert!(m.pop_tx_acl().is_some());

        let mut truncated = make_acl_rx(1, LOCAL_AAP_CID, &[1, 2]);
        truncated[4] = 4;
        assert_eq!(m.on_acl_rx(&truncated), MitmAclRxAction::Consume);
        assert_eq!(m.on_acl_rx(&partial), MitmAclRxAction::Forward);
        assert_eq!(
            m.on_acl_rx(&[1, 0x10, 2, 0, 3, 4]),
            MitmAclRxAction::Forward
        );
        assert!(m.pop_inbound_aap().is_none());
    }

    #[test]
    fn disconnect_and_controller_reset_discard_stale_traffic_before_handle_reuse() {
        for event in [[0x05, 4, 0, 1, 0, 0x13], [0x0e, 4, 1, 3, 0x0c, 0]] {
            let mut m = connected();
            m.queue_aap_payload(&[1]).unwrap();
            m.queue_aap_payload(&[2]).unwrap();
            assert!(m.pop_tx_acl().is_some());
            m.on_hci_event(&event);
            assert_eq!(m.acl_handle(), None);
            assert!(m.in_flight.is_empty());
            assert!(m.pop_tx_acl().is_none());
            m.on_hci_event(&[3, 11, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 1]);
            assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_CONN_REQ);
            assert!(m.pop_tx_acl().is_none());
        }
    }

    #[test]
    fn full_airpods_l2cap_handshake_aap_and_credit_reconciliation() {
        let airpods_mac: u64 = 0xAABB_CCDD_EEFF;
        let mut mitm = L2capMitm::new(airpods_mac);

        // 1. HCI Connection Complete for AirPods (handle 0x0042, BD_ADDR LE)
        let conn_evt = [
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00, // status OK
            0x42,
            0x00, // handle 0x0042
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA, // BD_ADDR LE
            0x01, // ACL
            0x00, // enc not yet enabled
        ];
        assert!(matches!(
            mitm.on_hci_event(&conn_evt),
            MitmEventAction::Forward(_)
        ));
        assert_eq!(mitm.acl_handle(), Some(0x0042));
        assert!(mitm.pop_tx_acl().is_none());

        // 2. HCI Encryption Change -> sends L2CAP Connection Request for PSM 0x1001
        let enc_evt = [HCI_EVT_ENCRYPTION_CHANGE, 4, 0x00, 0x42, 0x00, 0x01];
        assert!(matches!(
            mitm.on_hci_event(&enc_evt),
            MitmEventAction::Forward(_)
        ));
        let conn_req = mitm.pop_tx_acl().expect("L2CAP ConnReq queued");
        assert_eq!(conn_req[8], L2CAP_CONN_REQ);
        let sig_id = conn_req[9];

        // 3. AirPods replies L2CAP Connection Response (DCID=0x0055, SCID=0x7F01, Success)
        let conn_rsp = [
            L2CAP_CONN_RSP,
            sig_id,
            8,
            0,
            0x55,
            0x00, // DCID
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00, // Success
            0x00,
            0x00,
        ];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, L2CAP_SIGNALING_CID, &conn_rsp)),
            MitmAclRxAction::Consume
        );
        let cfg_req = mitm.pop_tx_acl().expect("L2CAP ConfReq queued");
        let cfg_id = cfg_req[9];

        // 4. AirPods sends its ConfReq + ConfRsp
        let peer_cfg_req = [
            L2CAP_CONF_REQ,
            0x07,
            4,
            0,
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00,
        ];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, L2CAP_SIGNALING_CID, &peer_cfg_req)),
            MitmAclRxAction::Consume
        );
        let _cfg_rsp_tx = mitm.pop_tx_acl().expect("our ConfRsp queued");

        let peer_cfg_rsp = [
            L2CAP_CONF_RSP,
            cfg_id,
            6,
            0,
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, L2CAP_SIGNALING_CID, &peer_cfg_rsp)),
            MitmAclRxAction::Consume
        );
        assert!(mitm.is_aap_open());

        // Stage 1: Expect ONLY Handshake frame first!
        assert!(mitm.pop_tx_acl().is_some());
        assert!(mitm.pop_tx_acl().is_none());

        // Stage 2: AirPods replies with Handshake ACK (01 00 04 00) -> queues H2 Features (0x4D)
        let hs_ack = [0x01, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, LOCAL_AAP_CID, &hs_ack)),
            MitmAclRxAction::Consume
        );
        let _ = mitm.pop_inbound_aap();
        assert!(mitm.pop_tx_acl().is_some());
        assert!(mitm.pop_tx_acl().is_none());

        // Stage 3: AirPods replies with Features ACK (04 00 04 00 2B 00) -> queues 0x0F + 0x06
        let feat_ack = [0x04, 0x00, 0x04, 0x00, 0x2B, 0x00, 0x01, 0x00];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, LOCAL_AAP_CID, &feat_ack)),
            MitmAclRxAction::Consume
        );
        let _ = mitm.pop_inbound_aap();
        assert!(mitm.pop_tx_acl().is_some()); // 0x0F subscribe
        assert!(mitm.pop_tx_acl().is_some()); // 0x06 claim connection

        // 5. Credit reconciliation: we injected 7 packets total (ConnReq + ConfReq + ConfRsp + 4 AAP).
        // Controller reports 7 completed packets -> should be completely consumed!
        let ncp_all_ours = [HCI_EVT_NUM_COMPLETED_PACKETS, 5, 1, 0x42, 0x00, 7, 0x00];
        assert_eq!(mitm.on_hci_event(&ncp_all_ours), MitmEventAction::Consume);

        // 6. Xbox gamepad traffic on different handle (0x0099) passes through untouched!
        let xbox_pkt = make_acl_rx(0x0099, 0x0041, &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(mitm.on_acl_rx(&xbox_pkt), MitmAclRxAction::Forward);

        // 7. Inbound AAP Ear Detection frame on LOCAL_AAP_CID is consumed & emitted to IPC!
        let ear_aap = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x02];
        assert_eq!(
            mitm.on_acl_rx(&make_acl_rx(0x0042, LOCAL_AAP_CID, &ear_aap)),
            MitmAclRxAction::Consume
        );
        let raw_out = mitm.pop_inbound_aap().expect("decoded AAP event queued");
        assert_eq!(
            decode_aap_packet(&raw_out),
            Some(AapEvent::EarDetection {
                primary: EarState::InEar,
                secondary: EarState::InCase,
            })
        );
    }

    #[test]
    fn settings_reasked_fires_once_on_first_in_ear_before_burst_and_resets_on_disconnect() {
        let mut m = L2capMitm::new(0);
        m.acl_handle = Some(0x0001);
        m.state = L2capState::Open { remote_cid: 0x0055 };
        m.aap_stage = AapInitStage::Subscribed;

        // Both buds still in case (0x02, 0x02) -> must NOT re-ask yet.
        let both_in_case = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x02, 0x02];
        assert_eq!(
            m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &both_in_case)),
            MitmAclRxAction::Consume
        );
        assert!(m.pop_tx_acl().is_none());

        // First InEar (primary=0x00) before 0x09/0x1D burst -> re-sends 0x0F + 0x06 once!
        let one_in_ear = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x02];
        assert_eq!(
            m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &one_in_ear)),
            MitmAclRxAction::Consume
        );
        assert!(m.pop_tx_acl().is_some()); // 0x0F subscribe
        assert!(m.pop_tx_acl().is_some()); // 0x06 claim
        assert!(m.pop_tx_acl().is_none());

        // Second InEar event -> must NOT re-send a second time.
        m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &one_in_ear));
        assert!(m.pop_tx_acl().is_none());

        // Reset link + new Subscribed session where 0x0009 arrives first -> blocks re-ask!
        m.reset_link();
        m.acl_handle = Some(0x0001);
        m.state = L2capState::Open { remote_cid: 0x0055 };
        m.aap_stage = AapInitStage::Subscribed;
        let listening_mode_pkt = [0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x0D, 0x02, 0, 0, 0];
        m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &listening_mode_pkt));
        m.on_acl_rx(&make_acl_rx(1, LOCAL_AAP_CID, &one_in_ear));
        assert!(m.pop_tx_acl().is_none());
    }

    #[test]
    fn compound_and_fragmented_l2cap_signaling_handles_multi_aap_and_mixed_windows_commands() {
        let airpods_mac: u64 = 0xAABB_CCDD_EEFF;
        let mut m = L2capMitm::new(airpods_mac);
        m.on_hci_event(&[
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00,
            0x01,
            0x00,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x01,
            0x01,
        ]);
        let conn_req = m.pop_tx_acl().expect("ConnReq sent");
        let sig_id = conn_req[9];

        // 1. Compound CID 0x0001 PDU packing TWO AAP commands together: CONN_RSP + peer CONF_REQ!
        let mut compound_aap = Vec::new();
        compound_aap.extend_from_slice(&[
            L2CAP_CONN_RSP,
            sig_id,
            8,
            0,
            0x55,
            0x00,
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00,
            0x00,
            0x00,
        ]);
        compound_aap.extend_from_slice(&[
            L2CAP_CONF_REQ,
            0x09,
            4,
            0,
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00,
        ]);
        // Deliver fragmented across 2 ACL RX chunks to exercise CID 0x0001 reassembly too!
        let full_acl = make_acl_rx(0x0001, L2CAP_SIGNALING_CID, &compound_aap);
        let split = 12; // 4B ACL + 4B L2CAP + first 4 bytes of signaling
        let mut frag1 = Vec::new();
        frag1.extend_from_slice(&((0x0001u16) | 0x2000).to_le_bytes());
        frag1.extend_from_slice(&((split - 4) as u16).to_le_bytes());
        frag1.extend_from_slice(&full_acl[4..split]);
        let mut frag2 = Vec::new();
        frag2.extend_from_slice(&((0x0001u16) | 0x1000).to_le_bytes());
        frag2.extend_from_slice(&((full_acl.len() - split) as u16).to_le_bytes());
        frag2.extend_from_slice(&full_acl[split..]);

        assert_eq!(m.on_acl_rx(&frag1), MitmAclRxAction::Consume);
        assert_eq!(m.on_acl_rx(&frag2), MitmAclRxAction::Consume);

        // Both commands must have been processed: our ConfReq + our ConfRsp queued!
        let cfg_req = m.pop_tx_acl().expect("our ConfReq queued");
        let cfg_id = cfg_req[9];
        assert!(m.pop_tx_acl().is_some(), "our ConfRsp queued");

        // 2. Mixed compound CID 0x0001 PDU: Windows AVDTP ConfReq (DCID=0x0040) + AAP ConfRsp (SCID=0x7F01)!
        let win_cmd = [L2CAP_CONF_REQ, 0x33, 4, 0, 0x40, 0x00, 0x00, 0x00];
        let aap_cfg_rsp = [
            L2CAP_CONF_RSP,
            cfg_id,
            6,
            0,
            (LOCAL_AAP_CID & 0xFF) as u8,
            (LOCAL_AAP_CID >> 8) as u8,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        let mut mixed = Vec::new();
        mixed.extend_from_slice(&win_cmd);
        mixed.extend_from_slice(&aap_cfg_rsp);

        let expected_rebuilt = make_acl_rx(0x0001, L2CAP_SIGNALING_CID, &win_cmd);
        assert_eq!(
            m.on_acl_rx(&make_acl_rx(0x0001, L2CAP_SIGNALING_CID, &mixed)),
            MitmAclRxAction::ForwardRebuilt(expected_rebuilt)
        );
        // AAP channel must now be Open and have queued the Handshake frame!
        assert!(m.is_aap_open());
        assert!(m.pop_tx_acl().is_some());
    }

    #[test]
    fn classic_7_buffer_cap_tracks_multi_handle_and_resets_cleanly_on_disconnect_and_hci_reset() {
        let airpods_mac: u64 = 0xAABB_CCDD_EEFF;
        let mut m = L2capMitm::new(airpods_mac);

        // Parse Qualcomm FastConnect 7800 Read_Buffer_Size (0x1005 -> MTU=1024, max_pkts=7)
        m.on_hci_event(&[
            HCI_EVT_COMMAND_COMPLETE,
            11,
            0x01,
            0x05,
            0x10,
            0x00,
            0x00,
            0x04,
            0xF0,
            0x07,
            0x00,
            0x08,
            0x00,
        ]);

        // Connect AirPods on handle 0x0001 + a second Classic device (e.g. Classic gamepad) on 0x0005
        m.on_hci_event(&[
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00,
            0x01,
            0x00,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x01,
            0x00,
        ]);
        m.on_hci_event(&[
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00,
            0x05,
            0x00,
            0x11,
            0x22,
            0x33,
            0x44,
            0x55,
            0x66,
            0x01,
            0x00,
        ]);
        m.state = L2capState::Open { remote_cid: 0x0055 };

        // Fill 4 slots on handle 0x0005 + 3 slots on AirPods handle 0x0001 = 7/7 Classic slots full
        for _ in 0..4 {
            assert!(m.begin_windows_tx(&make_acl_rx(0x0005, 0x0040, &[1, 2, 3])));
        }
        for _ in 0..3 {
            assert!(m.begin_windows_tx(&make_acl_rx(0x0001, 0x0041, &[4, 5, 6])));
        }
        assert!(m.at_classic_credit_cap());

        // Queued AAP frame (600B fits in 1 fragment with 1020B MTU!) must wait while at 7/7 cap
        m.queue_aap_payload(&[0xAA; 600]).unwrap();
        assert!(m.has_pending_aap_tx());
        assert!(m.pop_tx_acl().is_none());

        // Free 1 credit on handle 0x0005 -> AAP immediately takes the freed 7th slot in 1 unfragmented packet!
        let ncp_other = [HCI_EVT_NUM_COMPLETED_PACKETS, 5, 1, 0x05, 0x00, 1, 0x00];
        assert_eq!(
            m.on_hci_event(&ncp_other),
            MitmEventAction::Forward(ncp_other.to_vec())
        );
        assert!(!m.at_classic_credit_cap());
        assert!(m.pop_tx_acl().is_some());
        assert!(!m.next_is_continuation());

        // Disconnecting handle 0x0005 prunes its remaining 3 in-flight slots immediately
        m.on_hci_event(&[HCI_EVT_DISCONN_COMPLETE, 4, 0x00, 0x05, 0x00, 0x13]);
        assert_eq!(m.total_classic_in_flight(), 4);

        // HCI Reset clears everything and resets passive LE scan state
        m.on_hci_command(&[0x42, 0x20, 0x06, 0x01, 0, 0, 0, 0, 0]);
        assert_eq!(m.le_scan_enabled(), Some(true));
        m.on_hci_event(&[HCI_EVT_COMMAND_COMPLETE, 4, 1, 0x03, 0x0C, 0x00]);
        assert_eq!(m.total_classic_in_flight(), 0);
        assert_eq!(m.le_scan_enabled(), Some(false));
    }

    #[test]
    fn tracks_incoming_acl_request_and_disconnect_reason_exclusively_for_target_airpods() {
        let airpods_mac: u64 = 0xAABB_CCDD_EEFF;
        let mut m = L2capMitm::new(airpods_mac);

        // Unrelated BD_ADDR or SCO link_type (0x02) must NOT trigger IncomingAclRequest
        m.on_hci_event(&[
            HCI_EVT_CONN_REQUEST,
            10,
            0,
            1,
            2,
            3,
            4,
            5,
            0x18,
            0x04,
            0x24,
            0x01,
        ]);
        assert!(!m.take_incoming_acl_request());
        m.on_hci_event(&[
            HCI_EVT_CONN_REQUEST,
            10,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x18,
            0x04,
            0x24,
            0x02,
        ]);
        assert!(!m.take_incoming_acl_request());

        // Matching AirPods Classic ACL (link_type=0x01) triggers once
        m.on_hci_event(&[
            HCI_EVT_CONN_REQUEST,
            10,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x18,
            0x04,
            0x24,
            0x01,
        ]);
        assert!(m.take_incoming_acl_request());
        assert!(!m.take_incoming_acl_request());

        // Connect and then disconnect with reason 0x13 -> reason preserved for status broadcast
        m.on_hci_event(&[
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00,
            0x02,
            0x00,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x01,
            0x00,
        ]);
        assert_eq!(m.last_disconnect_reason(), None);
        m.on_hci_event(&[HCI_EVT_DISCONN_COMPLETE, 4, 0x00, 0x02, 0x00, 0x13]);
        assert_eq!(m.last_disconnect_reason(), Some(0x13));
    }

    #[test]
    fn rewrites_airpods_flush_timeout_and_aggressive_ble_scan_params() {
        let mut m = L2capMitm::new(0xAABB_CCDD_EEFF);

        // 1. Disconnected: Windows DeviceWatcher 100% duty-cycle 0x2041 (11.25ms/11.25ms Active)
        //    is softened to 25% duty (15ms/60ms) while preserving Active for OS pairing.
        let mut ext_scan = [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x01, 0x12, 0x00, 0x12, 0x00];
        assert!(m.rewrite_hci_command(&mut ext_scan));
        assert_eq!(ext_scan, [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x01, 0x60, 0x00, 0x18, 0x00]);

        // Already gentle scan (>30ms interval) is untouched.
        let mut gentle_scan = [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x00, 0xA0, 0x00, 0x14, 0x00];
        assert!(!m.rewrite_hci_command(&mut gentle_scan));

        // 2. Connect AirPods ACL handle 0x0005.
        m.on_hci_event(&[
            HCI_EVT_CONN_COMPLETE,
            11,
            0x00,
            0x05,
            0x00,
            0xFF,
            0xEE,
            0xDD,
            0xCC,
            0xBB,
            0xAA,
            0x01,
            0x01,
        ]);

        // Windows' native 95.6ms flush timeout (0x0099) is preserved untouched.
        let mut flush_target = [0x28, 0x0C, 0x04, 0x05, 0x00, 0x99, 0x00];
        assert!(!m.rewrite_hci_command(&mut flush_target));
        assert_eq!(flush_target, [0x28, 0x0C, 0x04, 0x05, 0x00, 0x99, 0x00]);

        // Connected: aggressive 0x2041 and legacy 0x200B become Passive 12.5ms / 100ms (12.5% duty).
        let mut ext_conn = [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x01, 0x12, 0x00, 0x12, 0x00];
        assert!(m.rewrite_hci_command(&mut ext_conn));
        assert_eq!(ext_conn, [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x00, 0xA0, 0x00, 0x14, 0x00]);

        let mut leg_conn = [0x0B, 0x20, 0x07, 0x01, 0x12, 0x00, 0x12, 0x00, 0x00, 0x00];
        assert!(m.rewrite_hci_command(&mut leg_conn));
        assert_eq!(leg_conn, [0x0B, 0x20, 0x07, 0x00, 0xA0, 0x00, 0x14, 0x00, 0x00, 0x00]);

        // Safe Mode disables all rewrites.
        m.set_safe_mode(true);
        let mut flush_safe = [0x28, 0x0C, 0x04, 0x05, 0x00, 0x99, 0x00];
        assert!(!m.rewrite_hci_command(&mut flush_safe));
        let mut ext_safe = [0x41, 0x20, 0x08, 0x00, 0x00, 0x01, 0x01, 0x12, 0x00, 0x12, 0x00];
        assert!(!m.rewrite_hci_command(&mut ext_safe));
    }

    #[test]
    fn delay_reporting_belongs_to_the_accepted_configuration() {
        let mut a = AvdtpMonitor { channel: Some((0x41, 0x55)), ..Default::default() };
        let cfg = [0x10, 3, 4, 12, 1, 0, 7, 8, 0, 2, 0x80, 1, 0x8c, 0x83, 0xe8, 0, 8, 0];
        let report = [0x20, 13, 12, 0x06, 0x73]; // Windows SEID 3, 165.1 ms
        a.observe(true, 0x55, &cfg);
        assert!(a.observe(false, 0x41, &report).is_none());
        a.observe(false, 0x41, &[0x13, 3]);
        assert!(a.accepted.is_none());
        a.observe(true, 0x55, &cfg);
        let accepted = a.observe(false, 0x41, &[0x12, 3]).unwrap();
        assert!(accepted.contains("AAC bitrate=256000 vbr=true delay_reporting=yes"));
        assert!(a.last_delay.is_none());
        assert_eq!(a.observe(false, 0x41, &report).unwrap(), "A2DP AVDTP DELAY_REPORT: 165.1 ms");
        a.observe(true, 0x55, &[0x30, 5, 4, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        a.observe(false, 0x41, &[0x33, 5]);
        assert_eq!(a.last_delay.unwrap().1, 1651);
        a.observe(true, 0x55, &[0x40, 5, 4, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        let accepted = a.observe(false, 0x41, &[0x42, 5]).unwrap();
        assert!(accepted.contains("SBC bitpool=2..35 delay_reporting=yes"));
        assert!(a.last_delay.is_none());
        a.observe(false, 0x41, &report);
        a.observe(true, 0x55, &[0x50, 8, 4]);
        a.observe(false, 0x41, &[0x52, 8]);
        assert!(a.last_delay.is_none() && a.observe(false, 0x41, &report).is_none());
    }

    #[test]
    fn delay_reports_are_directional_and_never_consume_or_inject_traffic() {
        let mut m = connected();
        m.avdtp.channel = Some((0x41, 0x55));
        m.set_safe_mode(true);
        m.tx_queue.clear();
        let incoming = |m: &mut L2capMitm, handle, cid, pdu: &[u8]| {
            assert_eq!(m.on_acl_rx(&make_acl_rx(handle, cid, pdu)), MitmAclRxAction::Forward);
        };
        // Sink initiated the configuration; Windows is still the source.
        incoming(&mut m, 1, 0x41, &[0x10, 3, 12, 4, 8, 0, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        m.begin_windows_tx(&make_acl_rx(1, 0x55, &[0x12, 3]));
        m.complete_avdtp_write();
        m.drain_diag_events();
        let valid = [0x20, 13, 12, 2, 128];
        incoming(&mut m, 2, 0x41, &valid);
        incoming(&mut m, 1, 0x55, &valid);
        m.begin_windows_tx(&make_acl_rx(1, 0x55, &valid));
        for bad in [
            &valid[..4], &[0x20, 13, 12, 2, 128, 0], &[0x20, 13, 4, 2, 128],
            &[0x22, 13, 12, 2, 128], &[0x24, 13, 12, 2, 128], &[0x20, 13, 13, 2, 128],
        ] {
            incoming(&mut m, 1, 0x41, bad);
        }
        assert!(m.avdtp.last_delay.is_none() && m.drain_diag_events().is_empty());
        incoming(&mut m, 1, 0x41, &valid);
        assert_eq!(m.drain_diag_events(), ["A2DP AVDTP DELAY_REPORT: 64.0 ms"]);
        assert_eq!(m.avdtp.last_delay.unwrap().1, 640);
        assert!(m.avdtp.streaming.is_none() && !m.has_pending_aap_tx());
        m.reset_link();
        assert!(m.avdtp.last_delay.is_none());
    }

    #[test]
    fn avdtp_capabilities_are_length_checked_and_distinguish_apple_aac_eld() {
        assert!(Configuration::parse(&[7, 6, 0, 0, 1, 2, 3, 4, 8]).is_none());
        assert!(Configuration::parse(&[8, 1, 0]).is_none());
        assert!(Configuration::parse(&[8, 0, 8, 0]).is_none());
        assert!(Configuration::parse(&[7, 9, 0, 2]).is_none());
        let c = Configuration::parse(&[8, 0, 7, 8, 0, 255, 0x4c, 0, 0, 0, 1, 0x80]).unwrap();
        assert_eq!(c.codec, Codec::AppleAacEld);
        assert_eq!(c.delay_reporting, Some(true));
    }

    #[test]
    fn avdtp_start_uses_only_accepted_configuration_after_media_reset() {
        let mut m = connected();
        let forward = |m: &mut L2capMitm, cid, body: &[u8]| {
            assert_eq!(
                m.on_acl_rx(&make_acl_rx(1, cid, body)),
                MitmAclRxAction::Forward
            );
        };
        // The earbuds initiate signaling (remote 0x55, local 0x41).
        forward(&mut m, 1, &[2, 1, 4, 0, 0x19, 0, 0x55, 0]);
        m.begin_windows_tx(&make_acl_rx(
            1,
            1,
            &[3, 1, 8, 0, 0x41, 0, 0x55, 0, 0, 0, 0, 0],
        ));
        m.complete_avdtp_write();
        let command = |m: &mut L2capMitm, body: &[u8]| {
            assert!(m.begin_windows_tx(&make_acl_rx(1, 0x55, body)));
        };
        command(
            &mut m,
            &[0x10, 3, 4, 4, 7, 8, 0, 2, 0x80, 1, 0x8c, 3, 0x21, 0x45],
        );
        assert!(m.drain_diag_events()[0].contains("requested"));
        // Ignore an unrelated transaction label, a media packet, and a response for another signal.
        forward(&mut m, 0x41, &[0x22, 3]);
        forward(&mut m, 0x55, &[0x12, 3]);
        forward(&mut m, 0x41, &[0x12, 5]);
        assert!(m.drain_diag_events().is_empty());
        forward(&mut m, 0x41, &[0x12, 3]);
        let aac = "AAC bitrate=205125 vbr=false";
        assert_eq!(
            m.drain_diag_events(),
            [format!("A2DP AVDTP configuration accepted: {aac} delay_reporting=no")]
        );

        // Media disconnect has local 0x55, identical to the remote signaling CID.
        forward(&mut m, 1, &[6, 2, 4, 0, 0x55, 0, 0x56, 0]);
        command(&mut m, &[0x20, 5, 4, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        forward(&mut m, 0x41, &[0x23, 5, 7, 0x29]);
        command(&mut m, &[0x30, 7, 4]);
        forward(&mut m, 0x41, &[0x32, 7]);
        assert_eq!(
            m.drain_diag_events(),
            [
                "A2DP AVDTP RECONFIGURE: SBC bitpool=2..35 (requested)",
                "A2DP AVDTP rejected signal=0x05",
                "A2DP AVDTP START accepted: AAC bitrate=205125 vbr=false",
            ]
        );
        command(&mut m, &[0x40, 5, 4, 7, 6, 0, 0, 0x21, 0x15, 2, 35]);
        forward(&mut m, 0x41, &[0x42, 5]);
        command(&mut m, &[0x50, 7, 4]);
        forward(&mut m, 0x41, &[0x52, 7]);
        assert_eq!(
            m.drain_diag_events(),
            [
                "A2DP AVDTP RECONFIGURE: SBC bitpool=2..35 (requested)",
                "A2DP AVDTP configuration accepted: SBC bitpool=2..35 delay_reporting=no",
                "A2DP AVDTP START accepted: SBC bitpool=2..35",
            ]
        );
        forward(&mut m, 1, &[6, 3, 4, 0, 0x41, 0, 0x55, 0]);
        assert!(m.avdtp.channel.is_none() && m.avdtp.accepted.is_none());
    }

    #[test]
    fn logs_avdtp_codec_and_sco_diagnostics_without_pii() {
        let mut m = L2capMitm::new(0xAABB_CCDD_EEFF);
        m.acl_handle = Some(0x0002);

        // Windows opens AVDTP signaling channel (PSM 0x0019, SCID 0x0041) -> remote DCID 0x0055
        let sig_req = make_acl_rx(0x0002, L2CAP_SIGNALING_CID, &[0x02, 0x11, 0x04, 0x00, 0x19, 0x00, 0x41, 0x00]);
        m.begin_windows_tx(&sig_req);
        let sig_rsp = make_acl_rx(0x0002, L2CAP_SIGNALING_CID, &[0x03, 0x11, 0x08, 0x00, 0x55, 0x00, 0x41, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(m.on_acl_rx(&sig_rsp), MitmAclRxAction::Forward);

        // AVDTP SET_CONFIGURATION with SBC bitpool 2..35
        let sbc_cfg = make_acl_rx(0x0002, 0x0055, &[0x00, 0x03, 0x04, 0x04, 0x07, 0x06, 0x00, 0x00, 0x21, 0x15, 0x02, 0x23]);
        m.begin_windows_tx(&sbc_cfg);

        // AVDTP SET_CONFIGURATION with AAC 256000 bps VBR
        let aac_cfg = make_acl_rx(0x0002, 0x0055, &[0x10, 0x03, 0x04, 0x04, 0x07, 0x08, 0x00, 0x02, 0x80, 0x01, 0x8C, 0x83, 0xE8, 0x00]);
        m.begin_windows_tx(&aac_cfg);

        // Disconnect first AVDTP signaling channel and open a new one after A2DP reset.
        let disc = make_acl_rx(0x0002, L2CAP_SIGNALING_CID, &[0x06, 0x12, 0x04, 0x00, 0x55, 0x00, 0x41, 0x00]);
        m.begin_windows_tx(&disc);
        m.complete_avdtp_write();
        let sig_req2 = make_acl_rx(0x0002, L2CAP_SIGNALING_CID, &[0x02, 0x13, 0x04, 0x00, 0x19, 0x00, 0x42, 0x00]);
        m.begin_windows_tx(&sig_req2);
        let sig_rsp2 = make_acl_rx(0x0002, L2CAP_SIGNALING_CID, &[0x03, 0x13, 0x08, 0x00, 0x66, 0x00, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(m.on_acl_rx(&sig_rsp2), MitmAclRxAction::Forward);
        let sbc_cfg2 = make_acl_rx(0x0002, 0x0066, &[0x20, 0x03, 0x04, 0x04, 0x07, 0x06, 0x00, 0x00, 0x21, 0x15, 0x02, 0x35]);
        m.begin_windows_tx(&sbc_cfg2);

        // HCI Synchronous Connection Complete (0x2C) for target BD_ADDR
        let sco = [
            HCI_EVT_SYNC_CONN_COMPLETE, 17, 0x00, 0x09, 0x00,
            0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA,
            0x02, 0x00, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x03,
        ];
        let _ = m.on_hci_event(&sco);

        let diags = m.drain_diag_events();
        assert_eq!(
            diags,
            vec![
                "A2DP AVDTP SET_CONFIGURATION: SBC bitpool=2..35 (requested)",
                "A2DP AVDTP SET_CONFIGURATION: AAC bitrate=256000 vbr=true (requested)",
                "A2DP AVDTP SET_CONFIGURATION: SBC bitpool=2..53 (requested)",
                "HCI SCO 0x2C status=0x00 link_type=2 air_mode=3",
            ]
        );
    }

    fn configured_aac() -> AvdtpMonitor {
        let mut m = AvdtpMonitor { channel: Some((64, 65)), ..Default::default() };
        m.command(true, &[0, AVDTP_SET_CONFIGURATION, 4, 8, 7, 8, 0, 2, 0x80, 1, 0x8c, 3, 0x21, 0x45]);
        m.response(false, &[2, AVDTP_SET_CONFIGURATION]).unwrap();
        m
    }

    #[test]
    fn a_failed_media_connection_reply_can_be_retried() {
        let mut m = test_playback_link();
        m.avdtp.media_channel = None;
        m.on_acl_rx(&make_acl_rx(1, 1, &[2, 4, 4, 0, 0x19, 0, 0x54, 0]));
        let reply = make_acl_rx(1, 1, &[3, 4, 8, 0, 0x44, 0, 0x54, 0, 0, 0, 0, 0]);
        assert!(m.begin_windows_tx(&reply));
        m.abort_tx();
        assert!(!m.awaiting_avdtp_write() && m.avdtp.media_channel.is_none());
        assert!(m.begin_windows_tx(&reply));
        assert!(m.awaiting_avdtp_write() && m.avdtp.media_channel.is_none());
        m.complete_avdtp_write();
        assert_eq!(m.avdtp.media_channel, Some((0x44, 0x54)));
    }

    #[test]
    fn accepted_close_or_abort_retires_old_transactions_in_both_directions() {
        for close in [AVDTP_ABORT, AVDTP_CLOSE] {
            for windows in [false, true] {
                let mut monitor = configured_aac();
                let peer = if windows { 4 } else { 8 };
                let local = if windows { 8 } else { 4 };
                monitor.command(windows, &[0x10, AVDTP_START, peer]);
                monitor.command(windows, &[0x20, AVDTP_RECONFIGURE, peer]);
                monitor.command(!windows, &[0x30, close, local]);
                monitor.response(windows, &[0x32, close]);
                monitor.response(!windows, &[0x12, AVDTP_START]);
                monitor.response(!windows, &[0x22, AVDTP_RECONFIGURE]);
                assert!(monitor.streaming.is_none() && monitor.accepted.is_none());
                assert!(monitor.pending.is_empty());
            }
        }
    }

    #[test]
    fn closing_other_endpoint_keeps_active_codec() {
        let mut m = configured_aac();
        m.command(true, &[0x10, AVDTP_CLOSE, 2 << 2]);
        m.response(false, &[0x12, AVDTP_CLOSE]);
        assert!(m.accepted.is_some());
    }

    #[test]
    fn non_codec_reconfigure_preserves_audio_format() {
        let mut m = configured_aac();
        // Content protection only, no Media Codec capability.
        m.command(true, &[0x10, AVDTP_RECONFIGURE, 4, 4, 2, 2, 0]);
        let status = m.response(false, &[0x12, AVDTP_RECONFIGURE]).unwrap();
        assert!(status.contains("AAC"));
    }

    #[test]
    fn unrelated_start_and_reconfigure_preserve_both_endpoints_and_delay() {
        let mut m = configured_aac();
        m.observe(false, 64, &[0x20, AVDTP_DELAY_REPORT, 8, 2, 128]).unwrap();
        let delay = m.last_delay;
        for from_windows in [true, false] {
            let wrong = if from_windows { 8 } else { 4 };
            for cmd in [
                &[0x30, AVDTP_START, wrong][..],
                &[0x30, AVDTP_RECONFIGURE, wrong, 4, 2, 2, 0],
                &[0x30, AVDTP_RECONFIGURE, wrong, 7, 6, 0, 0, 0x21, 0x15, 2, 35],
            ] {
                m.command(from_windows, cmd);
                assert!(m.response(!from_windows, &[0x32, cmd[1]]).is_none());
                assert!(m.streaming.is_none() && m.pending.is_empty());
                let (pair, cfg) = m.accepted.as_ref().unwrap();
                assert_eq!((pair.windows, pair.airpods), (Some(2), Some(1)));
                assert!(matches!(cfg.codec, Codec::Aac { .. }));
                assert_eq!(m.last_delay, delay);
            }
        }
        m.command(false, &[0x30, AVDTP_START, 8]);
        assert!(m.response(true, &[0x32, AVDTP_START]).unwrap().contains("AAC"));
        assert!(m.streaming.is_some());
    }
}
