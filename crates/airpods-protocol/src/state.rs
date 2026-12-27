use crate::aap::{AapChargeStatus, AapComponent, AapEvent, ClickSpeed, HoldDuration, MicMode};
use crate::ble::ProximityPairingPacket;
use crate::models::AirPodsModel;
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryLevel {
    Percent(u8),
    Unknown,
}

impl BatteryLevel {
    /// Converts a BLE Proximity Pairing 4-bit battery nibble.
    /// `0..=9` => `0..=90%`, `0xA..=0xE` => `100%`, `0xF` => unknown.
    pub const fn from_ble_nibble(nibble: u8) -> Self {
        match nibble & 0x0F {
            v @ 0..=9 => Self::Percent(v * 10),
            0xA..=0xE => Self::Percent(100),
            _ => Self::Unknown,
        }
    }

    pub const fn from_exact_percent(pct: u8) -> Self {
        if pct <= 100 {
            Self::Percent(pct)
        } else {
            Self::Unknown
        }
    }

    pub const fn as_percent(self) -> Option<u8> {
        match self {
            Self::Percent(p) => Some(p),
            Self::Unknown => None,
        }
    }
}

impl fmt::Display for BatteryLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Percent(p) => write!(f, "{p}%"),
            Self::Unknown => write!(f, "--"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarState {
    InEar,
    OutOfEar,
    InCase,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListeningMode {
    Off,
    NoiseCancellation,
    Transparency,
    Adaptive,
    Unknown,
}

impl ListeningMode {
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::NoiseCancellation => "ANC",
            Self::Transparency => "TRN",
            Self::Adaptive => "ADP",
            Self::Unknown => "--",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemetrySource {
    None,
    PnpFallback,
    BleContinuity,
    AapL2cap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PodBattery {
    pub level: BatteryLevel,
    pub charging: bool,
    pub level_cached: bool,
    pub ear_state: EarState,
}

impl Default for PodBattery {
    fn default() -> Self {
        Self {
            level: BatteryLevel::Unknown,
            charging: false,
            level_cached: false,
            ear_state: EarState::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirPodsSnapshot {
    pub container: Option<[u8; 16]>,
    pub device_name: String,
    pub model: AirPodsModel,
    pub left: PodBattery,
    pub right: PodBattery,
    /// Provenance belongs to the sample, not the current connection mode.
    pub headset_ble_estimate: bool,
    pub case_level: BatteryLevel,
    /// Historical AAP sample only. Never infer a live lid or charge state from it.
    pub last_exact_case: Option<(u8, std::time::SystemTime)>,
    /// Arrival of actual case telemetry, independent of worn-bud traffic and history.
    pub last_case_signal_at: Option<Instant>,
    pub last_wear_signal_at: Option<Instant>,
    pub case_charging: bool,
    pub case_level_cached: bool,
    pub lid_open: bool,
    pub ble_lid_closed_confirmed: bool,
    pub listening_mode: ListeningMode,
    /// Receipt of a real 0x0D report, including repeats of the same value.
    pub listening_mode_at: Option<Instant>,
    pub listening_mode_cycle: Option<u8>,
    pub click_speed: Option<ClickSpeed>,
    pub hold_duration: Option<HoldDuration>,
    pub tone_volume: Option<u8>,
    pub case_sounds: Option<bool>,
    pub conversation_awareness: Option<bool>,
    pub conversation_speaking: bool,
    pub personalized_volume: Option<bool>,
    pub adaptive_noise_level: Option<u8>,
    pub one_bud_anc: Option<bool>,
    pub swipe_volume: Option<bool>,
    pub mic_mode: Option<MicMode>,
    pub firmware_version: Option<String>,
    pub model_number: Option<String>,
    pub case_serial: Option<String>,
    pub left_serial: Option<String>,
    pub right_serial: Option<String>,
    pub classic_connected: bool,
    pub acl_connected_authoritative: bool,
    pub aap_available: bool,
    pub aap_connected: bool,
    pub safe_mode: bool,
    pub last_disconnect_reason: Option<u8>,
    pub rssi_dbm: Option<i16>,
    pub source: TelemetrySource,
    pub ble_packet_count: u64,
    pub last_ble_age_secs: Option<u64>,
    pub audio_endpoint_active: bool,
    pub hfp_guard_blocked_count: u32,
}

impl Default for AirPodsSnapshot {
    fn default() -> Self {
        Self {
            container: None,
            device_name: "AirPods".to_string(),
            model: AirPodsModel::Unknown(0),
            left: PodBattery::default(),
            right: PodBattery::default(),
            case_level: BatteryLevel::Unknown,
            last_exact_case: None,
            last_wear_signal_at: None,
            last_case_signal_at: None,
            case_charging: false,
            headset_ble_estimate: false,
            case_level_cached: false,
            lid_open: false,
            ble_lid_closed_confirmed: false,
            listening_mode: ListeningMode::Unknown,
            listening_mode_at: None,
            listening_mode_cycle: None,
            click_speed: None,
            hold_duration: None,
            tone_volume: None,
            case_sounds: None,
            conversation_awareness: None,
            conversation_speaking: false,
            personalized_volume: None,
            adaptive_noise_level: None,
            one_bud_anc: None,
            swipe_volume: None,
            mic_mode: None,
            firmware_version: None,
            model_number: None,
            case_serial: None,
            left_serial: None,
            right_serial: None,
            classic_connected: false,
            acl_connected_authoritative: false,
            aap_available: false,
            aap_connected: false,
            safe_mode: false,
            last_disconnect_reason: None,
            rssi_dbm: None,
            source: TelemetrySource::None,
            ble_packet_count: 0,
            last_ble_age_secs: None,
            audio_endpoint_active: false,
            hfp_guard_blocked_count: 0,
        }
    }
}

impl AirPodsSnapshot {
    fn cache_battery_levels(&mut self) {
        self.lid_open = false;
        self.ble_lid_closed_confirmed = false;
        self.case_charging = false;
        self.case_level_cached = self.case_level != BatteryLevel::Unknown;
        for pod in [&mut self.left, &mut self.right] {
            pod.charging = false;
            pod.level_cached = pod.level != BatteryLevel::Unknown;
        }
    }

    pub fn is_case_closed_away(&self) -> bool {
        self.ble_lid_closed_confirmed
            && self.left.ear_state == EarState::InCase
            && self.right.ear_state == EarState::InCase
    }

    pub fn is_actively_linked(&self) -> bool {
        if self.acl_connected_authoritative {
            self.classic_connected || self.aap_connected
        } else {
            self.classic_connected
                || self.aap_connected
                || self.audio_endpoint_active
                || self.lid_open
        }
    }

    /// Compares all UI-relevant semantic fields while ignoring high-frequency BLE radio counters
    /// (`ble_packet_count`, `rssi_dbm`, `last_ble_age_secs`) to prevent 20-40 Hz repaint storms.
    pub fn semantic_eq(&self, other: &Self) -> bool {
        self.container == other.container
            && self.device_name == other.device_name
            && self.model == other.model
            && self.left == other.left
            && self.right == other.right
            && self.headset_ble_estimate == other.headset_ble_estimate
            && self.case_level == other.case_level
            && self.case_charging == other.case_charging
            && self.case_level_cached == other.case_level_cached
            && self.lid_open == other.lid_open
            && self.ble_lid_closed_confirmed == other.ble_lid_closed_confirmed
            && self.listening_mode == other.listening_mode
            && self.listening_mode_cycle == other.listening_mode_cycle
            && self.click_speed == other.click_speed
            && self.hold_duration == other.hold_duration
            && self.tone_volume == other.tone_volume
            && self.case_sounds == other.case_sounds
            && self.conversation_awareness == other.conversation_awareness
            && self.conversation_speaking == other.conversation_speaking
            && self.personalized_volume == other.personalized_volume
            && self.adaptive_noise_level == other.adaptive_noise_level
            && self.one_bud_anc == other.one_bud_anc
            && self.swipe_volume == other.swipe_volume
            && self.mic_mode == other.mic_mode
            && self.firmware_version == other.firmware_version
            && self.model_number == other.model_number
            && self.case_serial == other.case_serial
            && self.left_serial == other.left_serial
            && self.right_serial == other.right_serial
            && self.classic_connected == other.classic_connected
            && self.acl_connected_authoritative == other.acl_connected_authoritative
            && self.aap_available == other.aap_available
            && self.aap_connected == other.aap_connected
            && self.safe_mode == other.safe_mode
            && self.last_disconnect_reason == other.last_disconnect_reason
            && self.source == other.source
            && self.audio_endpoint_active == other.audio_endpoint_active
            && self.hfp_guard_blocked_count == other.hfp_guard_blocked_count
    }

    pub fn any_in_ear(&self) -> bool {
        self.left.ear_state == EarState::InEar || self.right.ear_state == EarState::InEar
    }

    pub fn both_in_ear(&self) -> bool {
        self.left.ear_state == EarState::InEar && self.right.ear_state == EarState::InEar
    }

    /// Lowest known earbud percentage (prefers live pods outside the case over cached in-case pods).
    pub fn min_pod_percent(&self) -> Option<u8> {
        let l_live = (!self.left.level_cached)
            .then(|| self.left.level.as_percent())
            .flatten();
        let r_live = (!self.right.level_cached)
            .then(|| self.right.level.as_percent())
            .flatten();
        match (l_live, r_live) {
            (Some(l), Some(r)) => Some(l.min(r)),
            (Some(l), None) => Some(l),
            (None, Some(r)) => Some(r),
            (None, None) => match (self.left.level.as_percent(), self.right.level.as_percent()) {
                (Some(l), Some(r)) => Some(l.min(r)),
                (Some(l), None) => Some(l),
                (None, Some(r)) => Some(r),
                (None, None) => None,
            },
        }
    }

    pub fn is_present(&self) -> bool {
        self.classic_connected
            || self.aap_connected
            || self.audio_endpoint_active
            || self.last_ble_age_secs.is_some_and(|age| age <= 45)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirPodsEvent {
    CaseLidClosed,
    CaseLidOpened {
        counter: u8,
    },
    AapReady {
        case_visible: bool,
    },
    WearStateChanged {
        prev_any_in_ear: bool,
        now_any_in_ear: bool,
        prev_both_in_ear: bool,
        now_both_in_ear: bool,
    },
    ConnectionChanged {
        connected: bool,
    },
    ConversationSpeech {
        speaking: bool,
    },
    IncomingAclRequest,
}

#[derive(Debug, Clone)]
pub struct FusionConfig {
    pub min_rssi_dbm: i16,
    pub ble_stale_after: Duration,
    pub battery_cache_ttl: Duration,
    pub wear_debounce_packets: u8,
}

impl Default for FusionConfig {
    fn default() -> Self {
        Self {
            min_rssi_dbm: -82,
            ble_stale_after: Duration::from_secs(45),
            battery_cache_ttl: Duration::from_secs(30 * 60),
            wear_debounce_packets: 1,
        }
    }
}

/// Deterministic state machine that fuses Classic PnP presence, BLE Continuity `0x07`
/// telemetry (handling simultaneous open-case + worn-bud transmitters without ping-pong),
/// per-pod battery caching when placed in the closed case, and Tier 1 AAP telemetry.
#[derive(Debug, Clone)]
pub struct TelemetryFusion {
    cfg: FusionConfig,
    target_address: u64,
    target_pid: Option<u16>,
    aap_device_name: Option<String>,
    snapshot: AirPodsSnapshot,
    pnp_connected: bool,
    ipc_online: bool,
    hci_acl_connected: bool,
    last_ble_at: Option<Instant>,
    last_left_battery_at: Option<Instant>,
    last_right_battery_at: Option<Instant>,
    last_case_battery_at: Option<Instant>,
    last_case_disconnected_at: Option<Instant>,
    last_case_packet_at: Option<Instant>,
    last_worn_bud_packet_at: Option<Instant>,
    last_worn_left_in_ear: bool,
    last_worn_right_in_ear: bool,
    aap_primary_is_left: bool,
    last_aap_ear_raw: Option<(EarState, EarState)>,
    aap_session_announced: bool,
    aap_left_live: bool,
    aap_right_live: bool,
    aap_case_live: bool,
    aap_wear_seen: bool,
    recent_lid_counters: [Option<(u8, Instant)>; 2],
    last_lid_open_event_at: Option<Instant>,
    close_edge: Option<(u8, Instant)>,
    seated_lid: Option<(bool, Instant)>,
    pending_wear: Option<(bool, bool)>,
    pending_wear_hits: u8,
    stable_any_in_ear: bool,
    stable_both_in_ear: bool,
    wear_initialized: bool,
}

impl TelemetryFusion {
    pub fn new(cfg: FusionConfig) -> Self {
        Self {
            cfg,
            target_address: 0,
            target_pid: None,
            aap_device_name: None,
            snapshot: AirPodsSnapshot::default(),
            pnp_connected: false,
            ipc_online: false,
            hci_acl_connected: false,
            last_ble_at: None,
            last_left_battery_at: None,
            last_right_battery_at: None,
            last_case_battery_at: None,
            last_case_disconnected_at: None,
            last_case_packet_at: None,
            last_worn_bud_packet_at: None,
            last_worn_left_in_ear: false,
            last_worn_right_in_ear: false,
            aap_primary_is_left: false,
            last_aap_ear_raw: None,
            aap_session_announced: false,
            aap_left_live: false,
            aap_right_live: false,
            aap_case_live: false,
            aap_wear_seen: false,
            recent_lid_counters: [None, None],
            last_lid_open_event_at: None,
            close_edge: None,
            seated_lid: None,
            pending_wear: None,
            pending_wear_hits: 0,
            stable_any_in_ear: false,
            stable_both_in_ear: false,
            wear_initialized: false,
        }
    }

    fn ble_stale(&self, now: Instant) -> bool {
        self.last_ble_at
            .is_some_and(|t| now.saturating_duration_since(t) > self.cfg.ble_stale_after)
    }

    fn reset_sensor_session(&mut self) {
        if !self.aap_session_announced {
            self.snapshot.cache_battery_levels();
        }
        self.recent_lid_counters = [None, None];
        self.last_lid_open_event_at = None;
        self.close_edge = None;
        self.snapshot.ble_lid_closed_confirmed = false;
        self.last_case_disconnected_at = None;
        self.last_case_packet_at = None;
        self.last_worn_bud_packet_at = None;
        // Never synthesize a removal from signal loss. Once wear detection was initialized,
        // a new insertion can still trigger reconnect even if we missed the removal packet.
        if !self.aap_wear_seen {
            self.snapshot.left.ear_state = EarState::Unknown;
            self.snapshot.right.ear_state = EarState::Unknown;
            self.stable_any_in_ear = false;
            self.stable_both_in_ear = false;
            self.pending_wear = None;
            self.pending_wear_hits = 0;
        }
    }

    pub fn snapshot(&self, now: Instant) -> AirPodsSnapshot {
        let mut s = self.snapshot.clone();
        s.last_ble_age_secs = self
            .last_ble_at
            .map(|t| now.saturating_duration_since(t).as_secs());

        if self.ble_stale(now) {
            s.rssi_dbm = None;
            if !self.aap_case_live {
                s.case_level_cached = s.case_level != BatteryLevel::Unknown;
                s.case_charging = false;
            }
            if !self.aap_left_live {
                s.left.level_cached = s.left.level != BatteryLevel::Unknown;
                s.left.charging = false;
            }
            if !self.aap_right_live {
                s.right.level_cached = s.right.level != BatteryLevel::Unknown;
                s.right.charging = false;
            }
            if !self.aap_session_announced {
                s.cache_battery_levels();
            }
            if !self.aap_wear_seen {
                s.left.ear_state = EarState::Unknown;
                s.right.ear_state = EarState::Unknown;
            }
            if !s.aap_connected {
                s.source = if s.classic_connected {
                    TelemetrySource::PnpFallback
                } else {
                    TelemetrySource::None
                };
            }
        }

        if s.case_level_cached
            && self
                .last_case_battery_at
                .is_none_or(|t| now.saturating_duration_since(t) > self.cfg.battery_cache_ttl)
        {
            s.case_level = BatteryLevel::Unknown;
            s.case_charging = false;
            s.case_level_cached = false;
        }
        if s.left.level_cached
            && self
                .last_left_battery_at
                .is_none_or(|t| now.saturating_duration_since(t) > self.cfg.battery_cache_ttl)
        {
            s.left.level = BatteryLevel::Unknown;
            s.left.level_cached = false;
            s.left.charging = false;
        }
        if s.right.level_cached
            && self
                .last_right_battery_at
                .is_none_or(|t| now.saturating_duration_since(t) > self.cfg.battery_cache_ttl)
        {
            s.right.level = BatteryLevel::Unknown;
            s.right.level_cached = false;
            s.right.charging = false;
        }
        s
    }

    fn refresh_connection(&mut self, events: &mut Vec<AirPodsEvent>) {
        // When HCI IPC is online & not in Safe Mode, the hardware ACL handle is authoritative
        // (< 1 ms on EVT 0x03/0x05) so stale SetupDi PnP polling never delays disconnect.
        let acl_auth = self.ipc_online && !self.snapshot.safe_mode;
        self.snapshot.acl_connected_authoritative = acl_auth;
        let connected = if acl_auth {
            self.hci_acl_connected || self.snapshot.aap_connected
        } else {
            self.pnp_connected || self.snapshot.aap_connected
        };
        if self.snapshot.classic_connected != connected {
            self.snapshot.classic_connected = connected;
            if !connected {
                self.snapshot.ble_lid_closed_confirmed = false;
            }
            events.push(AirPodsEvent::ConnectionChanged { connected });
        }
        self.snapshot.source = if self.snapshot.aap_connected {
            TelemetrySource::AapL2cap
        } else if self.last_ble_at.is_some() {
            TelemetrySource::BleContinuity
        } else if connected {
            TelemetrySource::PnpFallback
        } else {
            TelemetrySource::None
        };
    }

    fn record_lid_counter(&mut self, counter: u8, now: Instant) -> bool {
        // The case may go quiet for several seconds while taking out a bud.
        // A real close already clears lid_open and bypasses this counter guard.
        let recent_window = self.cfg.ble_stale_after;
        let mut seen_recently = false;
        for slot in &mut self.recent_lid_counters {
            if let Some((prev, at)) = *slot
                && prev == counter
            {
                seen_recently = now.saturating_duration_since(at) <= recent_window;
                *slot = Some((counter, now));
                return seen_recently;
            }
        }
        // Replace an empty slot or the oldest slot.
        let target_idx = match (self.recent_lid_counters[0], self.recent_lid_counters[1]) {
            (None, _) => 0,
            (_, None) => 1,
            (Some((_, t0)), Some((_, t1))) => usize::from(t1 < t0),
        };
        self.recent_lid_counters[target_idx] = Some((counter, now));
        seen_recently
    }

    pub fn select_device(&mut self, address: u64, container: Option<[u8; 16]>) {
        if (address != 0 && self.target_address != 0 && address != self.target_address)
            || self
                .snapshot
                .container
                .zip(container)
                .is_some_and(|(a, b)| a != b)
        {
            *self = Self::new(self.cfg.clone());
        }
        if address != 0 {
            self.target_address = address;
        }
        self.snapshot.container = container.or(self.snapshot.container);
    }

    // A provisional BLE model may be corrected after IPC has already connected.
    // Keep the link for this device, but discard measurements from the old model.
    fn reset_model_telemetry(&mut self) {
        let mut fresh = Self::new(self.cfg.clone());
        fresh.select_device(self.target_address, self.snapshot.container);
        fresh.ipc_online = self.ipc_online;
        fresh.hci_acl_connected = self.hci_acl_connected;
        fresh.pnp_connected = self.pnp_connected;
        fresh.snapshot.classic_connected = self.snapshot.classic_connected;
        fresh.snapshot.aap_connected = self.snapshot.aap_connected;
        fresh.snapshot.safe_mode = self.snapshot.safe_mode;
        fresh.snapshot.aap_available = self.snapshot.aap_available;
        fresh.snapshot.audio_endpoint_active = self.snapshot.audio_endpoint_active;
        fresh.snapshot.acl_connected_authoritative = self.snapshot.acl_connected_authoritative;
        *self = fresh;
    }

    pub fn update_pnp(
        &mut self,
        device_name: Option<String>,
        pid: Option<u16>,
        classic_connected: bool,
        aap_service_present: bool,
    ) -> Vec<AirPodsEvent> {
        let mut events = Vec::new();
        if self
            .target_pid
            .or_else(|| self.snapshot.model.is_known().then(|| self.snapshot.model.product_id()))
            .zip(pid)
            .is_some_and(|(a, b)| b != 0 && a != b)
        {
            self.reset_model_telemetry();
        }
        if let Some(name) = device_name
            && !name.is_empty()
            && self.aap_device_name.is_none()
        {
            if self.snapshot.device_name != name {
                self.snapshot.last_exact_case = None;
                self.snapshot.last_case_signal_at = None;
            }
            self.snapshot.device_name = name;
        }
        if let Some(p) = pid
            && p != 0
        {
            if self.snapshot.model.product_id() != p {
                self.snapshot.last_exact_case = None;
                self.snapshot.last_case_signal_at = None;
            }
            self.target_pid = Some(p);
            self.snapshot.model = AirPodsModel::from_product_id(p);
        }

        self.pnp_connected = classic_connected;
        self.snapshot.aap_available = aap_service_present;
        self.refresh_connection(&mut events);

        events
    }

    pub fn set_audio_status(&mut self, endpoint_active: bool, hfp_blocked_count: u32) {
        self.snapshot.audio_endpoint_active = endpoint_active;
        self.snapshot.hfp_guard_blocked_count = hfp_blocked_count;
    }

    /// Processes a decoded Apple Proximity Pairing `0x07` BLE packet.
    /// Returns `None` if rejected as belonging to a different model or too weak RSSI.
    pub fn ingest_ble(
        &mut self,
        pkt: &ProximityPairingPacket,
        rssi_dbm: i16,
        now: Instant,
    ) -> Option<Vec<AirPodsEvent>> {
        if rssi_dbm < self.cfg.min_rssi_dbm {
            return None;
        }

        if let Some(expected_pid) = self.target_pid {
            if pkt.model.product_id() != expected_pid {
                return None;
            }
        } else if !pkt.model.is_known() {
            return None;
        } else if self.snapshot.model.is_known() && self.snapshot.model != pkt.model {
            // Without a PnP PID, keep one model per live BLE session.
            if !self.ble_stale(now) || self.snapshot(now).is_actively_linked() {
                return None;
            }
            self.reset_model_telemetry();
        }

        let mut events = Vec::new();
        if self.ble_stale(now) {
            self.reset_sensor_session();
        }
        self.last_ble_at = Some(now);
        self.snapshot.ble_packet_count = self.snapshot.ble_packet_count.saturating_add(1);
        self.snapshot.rssi_dbm = Some(rssi_dbm);

        if !self.snapshot.model.is_known() {
            self.snapshot.model = pkt.model;
        }

        // Beats Solo 4 advertises Continuity 0x07 for proximity only: its battery nibbles and
        // lid/ear bits are not populated. Never turn those zero nibbles into 0% battery or
        // bogus InCase/OffHead states; authoritative single-unit battery comes from AAP 0x04.
        if !self.snapshot.model.capabilities().has_ble_telemetry {
            self.snapshot.lid_open = false;
            self.snapshot.case_level = BatteryLevel::Unknown;
            self.snapshot.case_level_cached = false;
            self.snapshot.case_charging = false;
            self.snapshot.left.ear_state = EarState::Unknown;
            self.snapshot.right.ear_state = EarState::Unknown;
            if !self.snapshot.aap_connected {
                self.snapshot.source = TelemetrySource::BleContinuity;
            }
            return Some(events);
        }

        // Classify whether this advertisement came from the open case (contains case telemetry)
        // or from an active earbud outside a closed case (case == Unknown).
        let is_case_packet = pkt.case_battery != BatteryLevel::Unknown;
        let recent_case_window = Duration::from_secs(4);
        let case_recently_seen = self
            .last_case_packet_at
            .is_some_and(|t| now.saturating_duration_since(t) <= recent_case_window);
        let worn_bud_recently_seen = self
            .last_worn_bud_packet_at
            .is_some_and(|t| now.saturating_duration_since(t) <= recent_case_window);

        if is_case_packet {
            // The two transmitters have independent counters. A worn bud can
            // echo its old lid state for several seconds after the seated bud
            // closes and goes to sleep (0x13 vs 0x73). Prefer a fresh reading
            // from the bud physically in the case.
            let mixed = pkt.left_in_case != pkt.right_in_case;
            let from_seated = if pkt.utp_flipped { pkt.right_in_case } else { pkt.left_in_case };
            if mixed && !from_seated
                && let Some((open, at)) = self.seated_lid
                && open != pkt.lid_open
                && now.saturating_duration_since(at) < Duration::from_secs(5)
            {
                return Some(events);
            }
            // Short echo protection when the transmitting side is ambiguous.
            // A new counter from the seated bud is accepted immediately.
            if pkt.lid_open && self.snapshot.ble_lid_closed_confirmed
                && let Some((counter, at)) = self.close_edge
                && counter == pkt.lid_open_counter
                && now.saturating_duration_since(at) < Duration::from_millis(150)
            {
                return Some(events);
            }
            if from_seated {
                self.seated_lid = Some((pkt.lid_open, now));
            }
            self.last_case_packet_at = Some(now);
            self.snapshot.last_case_signal_at = Some(now);
            let ble_closed_bit = (pkt.lid_byte & 0x08) != 0;
            let counter_seen_recently = self.record_lid_counter(pkt.lid_open_counter, now);
            let had_any_counter = self.last_lid_open_event_at.is_some();
            let counter_debounced = self
                .last_lid_open_event_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(1500));
            let lid_just_opened = pkt.lid_open
                && (!self.snapshot.lid_open
                    || (had_any_counter && !counter_seen_recently && counter_debounced));
            if lid_just_opened {
                self.last_lid_open_event_at = Some(now);
                events.push(AirPodsEvent::CaseLidOpened {
                    counter: pkt.lid_open_counter,
                });
            }
            if pkt.lid_open {
                self.snapshot.ble_lid_closed_confirmed = false;
            } else if ble_closed_bit {
                // Preserve the physical edge across an immediate ACL teardown:
                // by the time the UI reads the snapshot it may already be reset.
                if !self.snapshot.ble_lid_closed_confirmed {
                    events.push(AirPodsEvent::CaseLidClosed);
                }
                // Rearm after every close, including a close following an echo.
                self.close_edge = Some((pkt.lid_open_counter, now));
                self.snapshot.ble_lid_closed_confirmed = true;
            }
            self.snapshot.lid_open = pkt.lid_open;
        } else {
            // Standalone earbud packet: do NOT flip `lid_open` off while open-case packets are
            // actively arriving on a second RPA transmitter.
            self.last_worn_bud_packet_at = Some(now);
            self.last_worn_left_in_ear = pkt.left_in_ear;
            self.last_worn_right_in_ear = pkt.right_in_ear;
            if !case_recently_seen && !self.aap_session_announced {
                self.snapshot.lid_open = false;
            }
        }

        if !self.snapshot.aap_connected {
            self.snapshot.source = TelemetrySource::BleContinuity;
        }

        // A newly attached IPC client may receive only AAP connection status. Keep BLE
        // for each sensor until its first authoritative notification in this session.
        // AAP may report precise bud levels but Case=Disconnected with one bud seated.
        if !self.aap_case_live {
            if pkt.case_battery != BatteryLevel::Unknown {
                self.snapshot.case_charging = pkt.case_charging;
                let compatible_exact = self.snapshot.last_exact_case.is_some_and(|(pct, _)| {
                    self.snapshot.case_level == BatteryLevel::Percent(pct)
                        && pkt.case_battery == BatteryLevel::Percent(pct / 10 * 10)
                        && self.last_case_battery_at.is_some_and(|at|
                            now.saturating_duration_since(at) <= self.cfg.battery_cache_ttl)
                });
                if compatible_exact {
                    // BLE 0xA uniquely represents 100% (no 101..109 ambiguity), so a live 100%
                    // reading is exact; sub-100% bins keep the historical ones digit marked cached.
                    self.snapshot.case_level_cached =
                        pkt.case_battery != BatteryLevel::Percent(100);
                } else if pkt.case_battery == BatteryLevel::Percent(0) {
                    // BLE's bottom bin included a measured 7%. Keep a recent
                    // compatible AAP reading without extending its lifetime.
                    self.snapshot.case_level = BatteryLevel::Unknown;
                    self.snapshot.case_level_cached = false;
                } else {
                    self.snapshot.case_level = pkt.case_battery;
                    self.snapshot.case_level_cached = false;
                    self.last_case_battery_at = Some(now);
                }
            } else if !case_recently_seen && self.snapshot.case_level != BatteryLevel::Unknown {
                self.snapshot.case_level_cached = true;
                self.snapshot.case_charging = false;
            }
        }
        // Update any pod that AAP is not currently reporting live (e.g. a seated bud waking up
        // on case-open BLE 0x24 several seconds before AAP re-links bud-to-bud).
        if !self.aap_left_live {
            update_pod_battery(
                &mut self.snapshot.left,
                &mut self.last_left_battery_at,
                pkt.left_battery,
                pkt.left_charging,
                case_recently_seen,
                self.aap_session_announced,
                now,
            );
        }
        if !self.aap_right_live {
            update_pod_battery(
                &mut self.snapshot.right,
                &mut self.last_right_battery_at,
                pkt.right_battery,
                pkt.right_charging,
                case_recently_seen,
                self.aap_session_announced,
                now,
            );
        }
        if self.snapshot.model.capabilities().is_over_ear
            && !self.aap_left_live && !self.aap_right_live
            && pkt.left_battery != BatteryLevel::Unknown
        {
            self.snapshot.headset_ble_estimate = true;
        }
        self.unify_over_ear_battery();

        if !self.aap_wear_seen {
            self.snapshot.last_wear_signal_at = Some(now);
            self.snapshot.left.ear_state = ble_ear_state(
                pkt.left_battery,
                pkt.left_charging,
                pkt.left_in_ear,
                pkt.left_in_case,
                is_case_packet,
                worn_bud_recently_seen && self.last_worn_left_in_ear,
            );
            self.snapshot.right.ear_state = ble_ear_state(
                pkt.right_battery,
                pkt.right_charging,
                pkt.right_in_ear,
                pkt.right_in_case,
                is_case_packet,
                worn_bud_recently_seen && self.last_worn_right_in_ear,
            );

            // 3. Debounce wear state transitions using fused ear states (immune to open-case ping-pong!)
            let cur_any = self.snapshot.any_in_ear();
            let cur_both = self.snapshot.both_in_ear();

            if !self.wear_initialized {
                self.stable_any_in_ear = cur_any;
                self.stable_both_in_ear = cur_both;
                self.wear_initialized = true;
                self.pending_wear = None;
                self.pending_wear_hits = 0;
            } else if (cur_any, cur_both) == (self.stable_any_in_ear, self.stable_both_in_ear) {
                self.pending_wear = None;
                self.pending_wear_hits = 0;
            } else {
                if self.pending_wear == Some((cur_any, cur_both)) {
                    self.pending_wear_hits = self.pending_wear_hits.saturating_add(1);
                } else {
                    self.pending_wear = Some((cur_any, cur_both));
                    self.pending_wear_hits = 1;
                }

                if self.pending_wear_hits >= self.cfg.wear_debounce_packets.max(1) {
                    let prev_any = self.stable_any_in_ear;
                    let prev_both = self.stable_both_in_ear;
                    self.stable_any_in_ear = cur_any;
                    self.stable_both_in_ear = cur_both;
                    self.pending_wear = None;
                    self.pending_wear_hits = 0;
                    events.push(AirPodsEvent::WearStateChanged {
                        prev_any_in_ear: prev_any,
                        now_any_in_ear: cur_any,
                        prev_both_in_ear: prev_both,
                        now_both_in_ear: cur_both,
                    });
                }
            }
        }

        Some(events)
    }

    /// Updates AAP connection & Safe/Game Mode state (disconnecting gracefully falls back to Tier 0 BLE).
    pub fn set_aap_status(&mut self, connected: bool, safe_mode: bool) -> Vec<AirPodsEvent> {
        self.snapshot.safe_mode = safe_mode;
        self.update_aap_connection(connected, Instant::now())
    }

    /// Updates full Tier 1 HCI IPC status including authoritative hardware `acl_handle` and
    /// `DisconnComplete` reason (`0x08` RF timeout, `0x13` remote user, `0x16` local host).
    pub fn set_ipc_status(
        &mut self,
        service_online: bool,
        acl_connected: bool,
        aap_connected: bool,
        safe_mode: bool,
        last_disconnect_reason: Option<u8>,
        now: Instant,
    ) -> Vec<AirPodsEvent> {
        self.ipc_online = service_online;
        self.hci_acl_connected = acl_connected;
        self.snapshot.safe_mode = safe_mode;
        self.snapshot.last_disconnect_reason = last_disconnect_reason;
        let mut events = self.update_aap_connection(aap_connected, now);
        self.refresh_connection(&mut events);
        events
    }

    /// Signals an early hardware `HCI_Connection_Request` (`0x04`) from the paired AirPods.
    pub fn on_incoming_acl(&mut self) -> Vec<AirPodsEvent> {
        self.snapshot.ble_lid_closed_confirmed = false;
        vec![AirPodsEvent::IncomingAclRequest]
    }

    fn update_aap_connection(&mut self, connected: bool, now: Instant) -> Vec<AirPodsEvent> {
        let mut events = Vec::new();
        if self.snapshot.aap_connected == connected {
            return events;
        }
        self.snapshot.aap_connected = connected;
        self.refresh_connection(&mut events);
        if !connected {
            // After a local disconnect or handoff to game mode, the first BLE
            // sample of already-worn buds is a baseline, not a reconnect gesture.
            if self.stable_any_in_ear
                && (self.snapshot.safe_mode || self.snapshot.last_disconnect_reason == Some(0x16))
            {
                self.wear_initialized = false;
            }
            self.aap_session_announced = false;
            self.aap_left_live = false;
            self.aap_right_live = false;
            self.aap_case_live = false;
            self.snapshot.last_wear_signal_at = None;
            self.aap_wear_seen = false;
            self.aap_primary_is_left = false;
            self.last_aap_ear_raw = None;
            self.snapshot.listening_mode = ListeningMode::Unknown;
            self.snapshot.listening_mode_at = None;
            self.snapshot.listening_mode_cycle = None;
            self.snapshot.click_speed = None;
            self.snapshot.hold_duration = None;
            self.snapshot.tone_volume = None;
            self.snapshot.case_sounds = None;
            self.snapshot.conversation_awareness = None;
            self.snapshot.personalized_volume = None;
            self.snapshot.adaptive_noise_level = None;
            self.snapshot.one_bud_anc = None;
            self.snapshot.swipe_volume = None;
            self.snapshot.mic_mode = None;
            self.snapshot.firmware_version = None;
            self.snapshot.model_number = None;
            self.snapshot.case_serial = None;
            self.snapshot.left_serial = None;
            self.snapshot.right_serial = None;
            self.snapshot.last_case_signal_at = None;
            self.reset_sensor_session();
            if self.snapshot.conversation_speaking {
                self.snapshot.conversation_speaking = false;
                events.push(AirPodsEvent::ConversationSpeech { speaking: false });
            }
        } else if self.ble_stale(now) {
            // A delayed AAP handshake alone cannot disprove a fresh BLE close.
            self.reset_sensor_session();
        }
        events
    }

    fn unify_over_ear_battery(&mut self) {
        if !self.snapshot.model.capabilities().is_over_ear {
            return;
        }
        let left = self.snapshot.left.level.as_percent();
        let right = self.snapshot.right.level.as_percent();
        let Some(level) = left.into_iter().chain(right).max() else {
            return;
        };
        let charging = self.snapshot.left.charging || self.snapshot.right.charging;
        let cached = self.snapshot.left.level_cached && self.snapshot.right.level_cached;
        for pod in [&mut self.snapshot.left, &mut self.snapshot.right] {
            pod.level = BatteryLevel::Percent(level);
            pod.charging = charging;
            pod.level_cached = cached;
            if matches!(pod.ear_state, EarState::InCase) {
                pod.ear_state = EarState::OutOfEar;
            }
        }
        self.unify_over_ear_wear();
        self.aap_left_live = self.aap_left_live || self.aap_right_live;
        self.aap_right_live = self.aap_left_live;
        self.snapshot.case_level = BatteryLevel::Unknown;
        self.snapshot.case_charging = false;
        self.snapshot.lid_open = false;
    }

    fn unify_over_ear_wear(&mut self) {
        if !self.snapshot.model.capabilities().is_over_ear
            || !self.snapshot.model.capabilities().has_ear_detection
        {
            return;
        }
        let worn = matches!(self.snapshot.left.ear_state, EarState::InEar)
            || matches!(self.snapshot.right.ear_state, EarState::InEar);
        let unified = if worn {
            EarState::InEar
        } else if self.snapshot.left.ear_state == EarState::Unknown
            && self.snapshot.right.ear_state == EarState::Unknown
        {
            EarState::Unknown
        } else {
            EarState::OutOfEar
        };
        self.snapshot.left.ear_state = unified;
        self.snapshot.right.ear_state = unified;
    }

    fn apply_primary_role(&mut self, primary_is_left: bool) {
        let changed = self.aap_primary_is_left != primary_is_left;
        self.aap_primary_is_left = primary_is_left;
        if changed && let Some((primary, secondary)) = self.last_aap_ear_raw {
            let (left_ear, right_ear) = if primary_is_left {
                (primary, secondary)
            } else {
                (secondary, primary)
            };
            self.snapshot.left.ear_state = left_ear;
            self.snapshot.right.ear_state = right_ear;
            self.unify_over_ear_wear();
        }
    }

    /// Processes an authoritative Tier 1 AAP L2CAP (`0x1001`) event with `< 50 ms` latency
    /// and 1% battery precision.
    pub fn ingest_aap_event(&mut self, ev: &AapEvent, now: Instant) -> Vec<AirPodsEvent> {
        // IPC can deliver the first frame just ahead of the connection status.
        let mut events = self.update_aap_connection(true, now);

        match ev {
            AapEvent::PrimaryPod { primary_is_left } => {
                self.apply_primary_role(*primary_is_left);
            }
            AapEvent::Battery(comps) => {
                let prev_case_live = self.aap_case_live;
                let mut now_case_live = false;

                // First component listed in AAP 0x04 battery packet identifies which pod is Primary!
                // If Primary switched roles right before this packet, immediately remap last_aap_ear_raw.
                if let Some(first) = comps.first() {
                    match first.component {
                        AapComponent::Left => self.apply_primary_role(true),
                        AapComponent::Right => self.apply_primary_role(false),
                        _ => {}
                    }
                }
                // A Max has one battery. Never compare a new reading to the previous
                // mirrored half: that would hide discharge on single-sided packets.
                let headset = self.snapshot.model.capabilities().is_over_ear;
                let components = if headset {
                    comps.iter()
                        .filter(|c| matches!(c.component, AapComponent::Single | AapComponent::Left | AapComponent::Right))
                        .max_by_key(|c| (
                            c.status != AapChargeStatus::Disconnected && c.level <= 100,
                            c.component == AapComponent::Single,
                            c.level,
                        ))
                        .map_or(&[][..], std::slice::from_ref)
                } else {
                    comps.as_slice()
                };
                for c in components {
                    let chg = c.status == AapChargeStatus::Charging;
                    let disconnected = c.status == AapChargeStatus::Disconnected;
                    match c.component {
                        AapComponent::Left | AapComponent::Right | AapComponent::Single => {
                            let is_live = !disconnected && c.level <= 100;
                            let update = |pod: &mut PodBattery, at: &mut Option<Instant>| {
                                if is_live {
                                    pod.level = BatteryLevel::from_exact_percent(c.level);
                                    pod.charging = chg;
                                    pod.level_cached = false;
                                    *at = Some(now);
                                } else {
                                    pod.level_cached = pod.level != BatteryLevel::Unknown;
                                    pod.charging = false;
                                }
                            };
                            if headset && is_live {
                                self.snapshot.headset_ble_estimate = false;
                            }
                            if headset || c.component != AapComponent::Right {
                                self.aap_left_live = is_live;
                                update(&mut self.snapshot.left, &mut self.last_left_battery_at);
                            }
                            if headset || c.component != AapComponent::Left {
                                self.aap_right_live = is_live;
                                update(&mut self.snapshot.right, &mut self.last_right_battery_at);
                            }
                        }
                        AapComponent::Case => {
                            self.aap_case_live = !disconnected && c.level <= 100;
                            if self.aap_case_live {
                                self.snapshot.case_level =
                                    BatteryLevel::from_exact_percent(c.level);
                                self.snapshot.last_exact_case = Some((c.level, std::time::SystemTime::now()));
                                self.snapshot.last_case_signal_at = Some(now);
                                self.snapshot.case_charging = chg;
                                self.snapshot.case_level_cached = false;
                                self.last_case_battery_at = Some(now);
                                now_case_live = true;
                            } else {
                                self.snapshot.case_level_cached =
                                    self.snapshot.case_level != BatteryLevel::Unknown;
                                self.snapshot.case_charging = false;
                                self.snapshot.lid_open = false;
                                self.recent_lid_counters = [None, None];
                                self.last_lid_open_event_at = None;
                                self.last_case_disconnected_at = Some(now);
                            }
                        }
                        AapComponent::Unknown(_) => {}
                    }
                }
                self.unify_over_ear_battery();

                if !self.aap_session_announced {
                    self.aap_session_announced = true;
                    let case_visible = now_case_live && !self.snapshot.ble_lid_closed_confirmed;
                    if case_visible {
                        self.snapshot.lid_open = true;
                        self.last_case_disconnected_at = None;
                    }
                    events.push(AirPodsEvent::AapReady { case_visible });
                } else if !prev_case_live && now_case_live && !self.snapshot.lid_open
                    && !self.snapshot.ble_lid_closed_confirmed {
                    // Placing the second bud in the case briefly flips Case 255 -> live % within
                    // ~100-150 ms while both buds are InCase && Charging; suppress that fake open.
                    let both_in_case_charging = self.snapshot.left.ear_state == EarState::InCase
                        && self.snapshot.right.ear_state == EarState::InCase
                        && self.snapshot.left.charging
                        && self.snapshot.right.charging;
                    let rapid_bounce = self
                        .last_case_disconnected_at
                        .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1500));
                    if !(both_in_case_charging && rapid_bounce) {
                        self.last_case_disconnected_at = None;
                        // A BLE advertisement may already have announced this same opening.
                        self.snapshot.lid_open = true;
                        events.push(AirPodsEvent::CaseLidOpened { counter: 0 });
                    }
                }
            }
            AapEvent::EarDetection { primary, secondary } => {
                self.snapshot.last_wear_signal_at = Some(now);
                self.aap_wear_seen = true;
                self.last_aap_ear_raw = Some((*primary, *secondary));
                let (left_ear, right_ear) = if self.aap_primary_is_left {
                    (*primary, *secondary)
                } else {
                    (*secondary, *primary)
                };
                self.snapshot.left.ear_state = left_ear;
                self.snapshot.right.ear_state = right_ear;
                self.unify_over_ear_wear();

                // AAP 0x06 is hardware-authoritative (< 50 ms) — emit WearStateChanged immediately!
                let cur_any = self.snapshot.any_in_ear();
                let cur_both = self.snapshot.both_in_ear();
                if !self.wear_initialized {
                    self.stable_any_in_ear = cur_any;
                    self.stable_both_in_ear = cur_both;
                    self.wear_initialized = true;
                } else if (cur_any, cur_both) != (self.stable_any_in_ear, self.stable_both_in_ear) {
                    let prev_any = self.stable_any_in_ear;
                    let prev_both = self.stable_both_in_ear;
                    self.stable_any_in_ear = cur_any;
                    self.stable_both_in_ear = cur_both;
                    self.pending_wear = None;
                    self.pending_wear_hits = 0;
                    events.push(AirPodsEvent::WearStateChanged {
                        prev_any_in_ear: prev_any,
                        now_any_in_ear: cur_any,
                        prev_both_in_ear: prev_both,
                        now_both_in_ear: cur_both,
                    });
                }
            }
            AapEvent::ListeningMode(mode) => {
                self.snapshot.listening_mode = *mode;
                self.snapshot.listening_mode_at = Some(now);
            }
            AapEvent::ListeningModeCycle(mask) => {
                self.snapshot.listening_mode_cycle = Some(*mask);
            }
            AapEvent::ClickSpeed(speed) => {
                self.snapshot.click_speed = Some(*speed);
            }
            AapEvent::HoldDuration(dur) => {
                self.snapshot.hold_duration = Some(*dur);
            }
            AapEvent::ToneVolume(pct) => {
                self.snapshot.tone_volume = Some((*pct).min(100));
            }
            AapEvent::CaseSoundsConfig(on) => {
                self.snapshot.case_sounds = Some(*on);
            }
            AapEvent::DeviceNameChanged(name) => {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    self.aap_device_name = Some(trimmed.to_string());
                    self.snapshot.device_name = trimmed.to_string();
                }
            }
            AapEvent::ConversationAwarenessConfig(on) => {
                self.snapshot.conversation_awareness = Some(*on);
            }
            AapEvent::ConversationAwarenessSpeech { speaking } => {
                if self.snapshot.conversation_speaking != *speaking {
                    self.snapshot.conversation_speaking = *speaking;
                    events.push(AirPodsEvent::ConversationSpeech {
                        speaking: *speaking,
                    });
                }
            }
            AapEvent::PersonalizedVolumeConfig(on) => {
                self.snapshot.personalized_volume = Some(*on);
            }
            AapEvent::AdaptiveNoiseLevel(lvl) => {
                self.snapshot.adaptive_noise_level = Some(*lvl);
            }
            AapEvent::OneBudAncConfig(on) => {
                self.snapshot.one_bud_anc = Some(*on);
            }
            AapEvent::SwipeVolumeConfig(on) => {
                self.snapshot.swipe_volume = Some(*on);
            }
            AapEvent::MicMode(mode) => {
                self.snapshot.mic_mode = Some(*mode);
            }
            AapEvent::Metadata { strings } => {
                // AirPods 5 / H2 0x1D metadata carries:
                // [0] device name, model number (`A3439`), `Apple Inc.`, Case serial (10-12 chars),
                // firmware version (`91.3431...` or `7B21`), and L/R bud serials (14-20 chars).
                // Serials are kept in RAM only and never written to disk or logs.
                let mut fields = strings.as_slice();
                if let Some(first) = strings.first()
                    && !first.is_empty()
                    && !first.eq_ignore_ascii_case("Apple Inc.")
                    && !(first.len() == 5
                        && first.starts_with('A')
                        && first[1..].chars().all(|c| c.is_ascii_digit()))
                {
                    fields = &fields[1..];
                    self.aap_device_name = Some(first.clone());
                    self.snapshot.device_name = first.clone();
                }

                let strings = fields;
                if let Some(model_num) = strings.iter().find(|s| {
                    s.len() == 5 && s.starts_with('A') && s[1..].chars().all(|c| c.is_ascii_digit())
                }) {
                    self.snapshot.model_number = Some(model_num.clone());
                }

                let is_upper_alnum_serial = |s: &str| {
                    s.chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                        && s.chars().any(|c| c.is_ascii_alphabetic())
                        && s.chars().any(|c| c.is_ascii_digit())
                };
                // Beats Solo 4 0x1D metadata: [name, model A3140, Apple Inc., device serial,
                // build 202.102..., build 202.102..., firmware "1.0.00", updater bundle, ...].
                // There is no case and no per-bud serials; keep the device serial in
                // `case_serial` (rendered as "Serial" for models without a case).
                let valid_numeric_fw = |s: &str| {
                    s.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                };
                let find_build_or_fw = |strings: &[String]| {
                    strings
                        .iter()
                        .find(|s| {
                            let b = s.as_bytes();
                            (4..=9).contains(&b.len())
                                && b[0].is_ascii_digit()
                                && b[1].is_ascii_uppercase()
                                && b[2..].iter().all(u8::is_ascii_digit)
                        })
                        .cloned()
                };
                let beats_metadata = self.snapshot.model == AirPodsModel::BeatsSolo4
                    || strings
                        .iter()
                        .any(|s| s.contains("com.apple.accessory.updater.app"));
                if beats_metadata {
                    if let Some(serial) = strings
                        .iter()
                        .find(|s| (8..=20).contains(&s.len()) && is_upper_alnum_serial(s))
                    {
                        self.snapshot.case_serial = Some(serial.clone());
                    }
                    if let Some(fw) = strings
                        .iter()
                        .find(|s| {
                            s.len() <= 8
                                && s.chars().filter(|&c| c == '.').count() >= 2
                                && valid_numeric_fw(s)
                        })
                        .cloned()
                        .or_else(|| find_build_or_fw(strings))
                    {
                        self.snapshot.firmware_version = Some(fw);
                    }
                } else {
                    if let Some(case_sn) = strings
                        .iter()
                        .find(|s| (10..=12).contains(&s.len()) && is_upper_alnum_serial(s))
                    {
                        self.snapshot.case_serial = Some(case_sn.clone());
                    }
                    let mut bud_serials = strings
                        .iter()
                        .filter(|s| (14..=20).contains(&s.len()) && is_upper_alnum_serial(s));
                    if let Some(left_sn) = bud_serials.next() {
                        self.snapshot.left_serial = Some(left_sn.clone());
                    }
                    if let Some(right_sn) = bud_serials.next() {
                        self.snapshot.right_serial = Some(right_sn.clone());
                    }

                    if let Some(fw) = strings
                        .iter()
                        .find(|s| {
                            s.len() >= 5
                                && *s != "1.0.0"
                                && s.chars().filter(|&c| c == '.').count() >= 2
                                && valid_numeric_fw(s)
                        })
                        .cloned()
                        .or_else(|| find_build_or_fw(strings))
                    {
                        self.snapshot.firmware_version = Some(fw);
                    }
                }
            }
            AapEvent::Unknown { .. } => {}
        }

        events
    }

    pub fn set_listening_mode(&mut self, mode: ListeningMode) {
        self.snapshot.listening_mode = mode;
    }
}

fn update_pod_battery(
    pod: &mut PodBattery,
    last_battery_at: &mut Option<Instant>,
    pkt_level: BatteryLevel,
    pkt_charging: bool,
    case_recently_seen: bool,
    keep_exact_in_bin: bool,
    now: Instant,
) {
    if pkt_level != BatteryLevel::Unknown {
        let same_coarse_bin = keep_exact_in_bin
            && pod
                .level
                .as_percent()
                .is_some_and(|pct| pkt_level == BatteryLevel::Percent(pct / 10 * 10));
        if !same_coarse_bin {
            pod.level = pkt_level;
        }
        pod.charging = pkt_charging;
        pod.level_cached = false;
        *last_battery_at = Some(now);
    } else if !case_recently_seen && pod.level != BatteryLevel::Unknown {
        // Closed-case standalone packet reports `0xF` for the opposite bud sitting inside the case:
        // preserve its last known battery (cached) instead of wiping it to `--`!
        pod.level_cached = true;
        pod.charging = false;
    }
}

fn ble_ear_state(
    pkt_level: BatteryLevel,
    pkt_charging: bool,
    pkt_in_ear: bool,
    pkt_in_case: bool,
    is_case_packet: bool,
    recent_worn_in_ear: bool,
) -> EarState {
    if pkt_charging || pkt_in_case {
        EarState::InCase
    } else if pkt_in_ear || (is_case_packet && recent_worn_in_ear) {
        // Freshly-opened case packets (including initial st=0x24 where the opposite bud is 0xF)
        // have not yet synced with the already-worn bud: trust the worn bud's recent BLE state!
        EarState::InEar
    } else if pkt_level == BatteryLevel::Unknown {
        // A bud reporting 0xF from the opposite bud is sitting inside the closed case.
        EarState::InCase
    } else {
        EarState::OutOfEar
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aap::decode_aap_packet;
    use crate::ble::{parse_apple_manufacturer_data, parse_proximity_pairing};

    #[test]
    fn max_battery_follows_the_live_component_even_when_it_drops() {
        let start = Instant::now();
        for pid in [0x200a, 0x201f, 0x202d] {
            let mut f = TelemetryFusion::new(FusionConfig::default());
            f.update_pnp(None, Some(pid), true, true);
            let report = |records: &[u8]| {
                let mut frame = vec![4, 0, 4, 0, 4, 0, (records.len() / 5) as u8];
                frame.extend_from_slice(records);
                decode_aap_packet(&frame).unwrap()
            };
            for (seconds, records, level, charging) in [
                (0, &[4, 1, 80, 2, 1, 2, 1, 0, 4, 1][..], 80, false),
                (1, &[4, 1, 79, 2, 1, 2, 1, 0, 4, 1], 79, false),
                (2, &[4, 1, 255, 4, 1, 2, 1, 19, 2, 1], 19, false),
                (3, &[2, 1, 9, 2, 1], 9, false),
                (4, &[1, 1, 15, 1, 1], 15, true),
                (5, &[4, 1, 0, 2, 1], 0, false),
            ] {
                let now = start + Duration::from_secs(seconds);
                f.ingest_aap_event(&report(records), now);
                let s = f.snapshot(now);
                assert_eq!(s.left, s.right);
                assert_eq!(s.left.level, BatteryLevel::Percent(level));
                assert_eq!(s.left.charging, charging);
                assert!(!s.left.level_cached);
            }
            let now = start + Duration::from_secs(6);
            f.ingest_aap_event(&report(&[2, 1, 255, 4, 1]), now);
            let cached = f.snapshot(now);
            assert!(cached.left.level_cached && cached.right.level_cached);
            assert_eq!(cached.left.level, BatteryLevel::Percent(0));
            let expired = f.snapshot(now + f.cfg.battery_cache_ttl);
            assert_eq!(expired.left.level, BatteryLevel::Unknown);
            assert_eq!(expired.right.level, BatteryLevel::Unknown);
        }
    }

    #[test]
    fn max_keeps_ble_precision_until_a_real_battery_report() {
        for id in [0x0A, 0x1F, 0x2D] {
            let now = Instant::now();
            let ble = parse_proximity_pairing(&[1, id, 0x20, 2, 0x90, 0, 8, 0]).unwrap();
            let mut f = TelemetryFusion::new(FusionConfig::default());
            f.ingest_ble(&ble, -55, now).unwrap();
            f.set_aap_status(true, false);
            assert!(f.snapshot(now).headset_ble_estimate);
            assert_eq!(f.snapshot(now).min_pod_percent(), Some(90));
            for (component, pct) in [(1, 95), (4, 90), (2, 82), (1, 79)] {
                let packet = decode_aap_packet(&[4, 0, 4, 0, 4, 0, 1, component, 1, pct, 2, 1]).unwrap();
                f.ingest_aap_event(&packet, now);
                f.ingest_ble(&ble, -55, now).unwrap();
                let snap = f.snapshot(now);
                assert!(!snap.headset_ble_estimate);
                assert_eq!(snap.min_pod_percent(), Some(pct));
                assert_eq!(snap.left.level, snap.right.level);
            }
            f.set_aap_status(false, false);
            f.ingest_ble(&ble, -55, now).unwrap();
            assert!(f.snapshot(now).headset_ble_estimate);
        }
    }

    #[test]
    fn airpods_max_ble_and_aap_keep_one_headset_charge() {
        let now = Instant::now();
        let ble = parse_proximity_pairing(&[1, 0x0A, 0x20, 0x02, 0xA0, 0x00, 0x08, 0]).unwrap();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.ingest_ble(&ble, -55, now).unwrap();
        let snap = f.snapshot(now);
        assert_eq!(snap.model, AirPodsModel::AirPodsMaxLightning);
        assert_eq!(snap.left.level, BatteryLevel::Percent(100));
        assert_eq!(snap.right.level, BatteryLevel::Percent(100));
        assert_eq!(snap.min_pod_percent(), Some(100));

        f.update_pnp(Some("AirPods Max".into()), Some(0x200A), true, true);
        f.set_aap_status(true, false);
        let battery = decode_aap_packet(&[4, 0, 4, 0, 4, 0, 2, 4, 1, 100, 2, 1, 2, 1, 0, 4, 1]).unwrap();
        f.ingest_aap_event(&battery, now);
        let snap = f.snapshot(now);
        assert_eq!(snap.left.level, BatteryLevel::Percent(100));
        assert_eq!(snap.right.level, BatteryLevel::Percent(100));

        let ear = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 0, 2]).unwrap();
        f.ingest_aap_event(&ear, now);
        let snap = f.snapshot(now);
        assert_eq!(snap.left.ear_state, snap.right.ear_state);
        assert!(snap.any_in_ear());
        assert!(snap.both_in_ear());
    }

    #[test]
    fn late_ipc_client_uses_ble_until_each_aap_sensor_arrives() {
        let now = Instant::now();
        let worn = parse_proximity_pairing(&[1, 0x30, 0x20, 2, 0xf8, 0x8f, 0x11, 0]).unwrap();
        let removed = parse_proximity_pairing(&[1, 0x30, 0x20, 0, 0xf7, 0x8f, 0x11, 0]).unwrap();
        let battery = decode_aap_packet(&[4, 0, 4, 0, 4, 0, 1, 2, 1, 78, 2, 1]).unwrap();
        let ear = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 0, 2]).unwrap();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.set_aap_status(true, false);
        f.ingest_ble(&worn, -62, now).unwrap();
        assert!(f.snapshot(now).any_in_ear());
        assert_eq!(f.snapshot(now).right.level, BatteryLevel::Percent(80));
        f.ingest_aap_event(&battery, now);
        let events = f.ingest_ble(&removed, -62, now).unwrap();
        assert!(matches!(
            events.as_slice(),
            [AirPodsEvent::WearStateChanged {
                now_any_in_ear: false,
                ..
            }]
        ));
        assert_eq!(f.snapshot(now).right.level, BatteryLevel::Percent(78));
        f.ingest_aap_event(&ear, now);
        assert!(f.ingest_ble(&removed, -62, now).unwrap().is_empty());
        let snap = f.snapshot(now + Duration::from_secs(46));
        assert!(snap.any_in_ear());
        assert_eq!(snap.right.level, BatteryLevel::Percent(78));
        assert!(!snap.right.level_cached);

        // The inverse ordering keeps wear authoritative while BLE batteries can still age out.
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.ingest_aap_event(&ear, now);
        f.ingest_ble(&removed, -62, now).unwrap();
        assert_eq!(f.snapshot(now).right.level, BatteryLevel::Percent(70));
        let snap = f.snapshot(now + Duration::from_secs(46));
        assert!(snap.any_in_ear() && snap.right.level_cached);
    }

    #[test]
    fn aap_and_pnp_contribute_independent_connection_signals() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        let up = AirPodsEvent::ConnectionChanged { connected: true };
        let down = AirPodsEvent::ConnectionChanged { connected: false };
        let speaking = AapEvent::ConversationAwarenessSpeech { speaking: true };
        assert_eq!(
            f.ingest_aap_event(&speaking, now),
            [
                up.clone(),
                AirPodsEvent::ConversationSpeech { speaking: true }
            ]
        );
        assert!(f.update_pnp(None, None, false, false).is_empty());
        assert!(f.set_aap_status(true, false).is_empty());
        assert!(f.snapshot(now).classic_connected);
        assert!(f.update_pnp(None, None, true, true).is_empty());
        assert_eq!(
            f.set_aap_status(false, true),
            [AirPodsEvent::ConversationSpeech { speaking: false }]
        );
        let snap = f.snapshot(now);
        assert!(snap.classic_connected && !snap.aap_connected && snap.safe_mode);
        assert_eq!(snap.source, TelemetrySource::PnpFallback);
        assert_eq!(
            f.update_pnp(None, None, false, false),
            std::slice::from_ref(&down)
        );
        assert_eq!(f.snapshot(now).source, TelemetrySource::None);
        assert_eq!(f.set_aap_status(true, false), [up]);
        assert_eq!(f.set_aap_status(false, false), [down]);
        assert!(!f.snapshot(now).classic_connected);
    }

    #[test]
    fn case_close_rearms_aap_and_ble_without_duplicate_open_events() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        f.set_aap_status(true, false);
        // H2 sends status 4 with a placeholder 0% on close, then the live case on reopen.
        let opened = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 98, 2, 1, 4, 1, 97, 1, 1, 8, 1, 15, 2, 1,
        ])
        .unwrap();
        let closed = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 98, 2, 1, 4, 1, 0, 4, 1, 8, 1, 0, 4, 1,
        ])
        .unwrap();
        let ble = parse_proximity_pairing(&[1, 0x30, 0x20, 0x13, 0x97, 0xa2, 0x11, 0]).unwrap();
        assert_eq!(
            f.ingest_aap_event(&opened, now),
            [AirPodsEvent::AapReady { case_visible: true }]
        );
        assert!(f.snapshot(now).lid_open);
        assert!(f.ingest_ble(&ble, -60, now).unwrap().is_empty());
        assert!(f.ingest_aap_event(&closed, now).is_empty());
        let snap = f.snapshot(now);
        assert!(!snap.lid_open && snap.case_level_cached && snap.left.level_cached);
        assert_eq!(snap.case_level, BatteryLevel::Percent(15));
        assert_eq!(snap.last_exact_case.map(|v| v.0), Some(15));
        assert_eq!(snap.left.level, BatteryLevel::Percent(97));
        assert!(!snap.left.charging);
        assert_eq!(
            f.ingest_ble(&ble, -60, now).unwrap(),
            [AirPodsEvent::CaseLidOpened { counter: 1 }]
        );
        assert!(f.ingest_aap_event(&opened, now).is_empty());
        f.ingest_aap_event(&closed, now);
        assert_eq!(
            f.ingest_aap_event(&opened, now),
            [AirPodsEvent::CaseLidOpened { counter: 0 }]
        );
        assert!(f.ingest_aap_event(&opened, now).is_empty());
        assert!(f.snapshot(now).lid_open);
    }

    #[test]
    fn rapid_case_bounce_while_both_charging_in_case_suppresses_fake_open() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t0 = Instant::now();
        f.set_aap_status(true, false);
        let ear_in_case = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 3, 3]).unwrap();
        let initial = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 1, 1, 4, 1, 100, 1, 1, 8, 1, 11, 2, 1,
        ])
        .unwrap();
        let case_drop = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 1, 1, 4, 1, 100, 1, 1, 8, 1, 255, 4, 1,
        ])
        .unwrap();
        f.ingest_aap_event(&initial, t0);
        f.ingest_aap_event(&ear_in_case, t0);
        // Second bud seated: Case flashes 255 Disconnected -> 11% within 136 ms.
        assert!(f.ingest_aap_event(&case_drop, t0).is_empty());
        assert!(
            f.ingest_aap_event(&initial, t0 + Duration::from_millis(136))
                .is_empty()
        );
        assert!(!f.snapshot(t0 + Duration::from_millis(136)).lid_open);
        // Reopening after > 1.5 s still reports CaseLidOpened normally.
        assert!(f.ingest_aap_event(&case_drop, t0 + Duration::from_secs(2)).is_empty());
        assert_eq!(
            f.ingest_aap_event(&initial, t0 + Duration::from_secs(4)),
            [AirPodsEvent::CaseLidOpened { counter: 0 }]
        );
    }

    #[test]
    fn local_disconnect_and_game_mode_do_not_replay_insertion() {
        let now = Instant::now();
        let worn = parse_proximity_pairing(&[1, 0x30, 0x20, 2, 0xf8, 0x8f, 0x11, 0]).unwrap();
        let removed = parse_proximity_pairing(&[1, 0x30, 0x20, 0, 0xf7, 0x8f, 0x11, 0]).unwrap();
        let ear = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 0, 2]).unwrap();
        for (safe, reason) in [(true, None), (false, Some(0x16))] {
            let mut f = TelemetryFusion::new(FusionConfig::default());
            f.set_ipc_status(true, true, true, false, None, now);
            f.ingest_aap_event(&ear, now);
            f.set_ipc_status(true, safe, false, safe, reason, now);
            let mut changes = |pkt| {
                f.ingest_ble(pkt, -62, now)
                    .unwrap()
                    .into_iter()
                    .find_map(|e| match e {
                        AirPodsEvent::WearStateChanged { now_any_in_ear, .. } => {
                            Some(now_any_in_ear)
                        }
                        _ => None,
                    })
            };
            assert_eq!(changes(&worn), None);
            assert_eq!(changes(&removed), Some(false));
            assert_eq!(changes(&worn), Some(true));
        }
    }

    #[test]
    fn lost_aap_clears_live_sensor_values_and_keeps_reinsertion_trigger() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        let battery = decode_aap_packet(&[4, 0, 4, 0, 4, 0, 1, 2, 1, 98, 2, 1]).unwrap();
        let worn = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 0, 2]).unwrap();
        f.ingest_aap_event(&battery, now);
        f.ingest_aap_event(&worn, now);
        assert!(f.snapshot(now).any_in_ear());
        assert_eq!(
            f.set_aap_status(false, false),
            [AirPodsEvent::ConnectionChanged { connected: false }]
        );
        let snap = f.snapshot(now);
        assert!(!snap.any_in_ear() && !snap.lid_open && snap.right.level_cached);
        assert_eq!(snap.right.level, BatteryLevel::Percent(98));
        assert_eq!(
            f.snapshot(now + Duration::from_secs(1801)).right.level,
            BatteryLevel::Unknown
        );
        f.set_aap_status(true, false);
        assert_eq!(
            f.ingest_aap_event(&battery, now),
            [AirPodsEvent::AapReady {
                case_visible: false
            }]
        );
        assert_eq!(
            f.ingest_aap_event(&worn, now),
            [AirPodsEvent::WearStateChanged {
                prev_any_in_ear: false,
                now_any_in_ear: true,
                prev_both_in_ear: false,
                now_both_in_ear: false,
            }]
        );
    }

    #[test]
    fn stale_ble_case_reopens_with_same_counter_and_expires_cached_batteries() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        let pkt = parse_proximity_pairing(&[1, 0x30, 0x20, 0x13, 0x97, 0xa2, 0x11, 0]).unwrap();
        let opened = AirPodsEvent::CaseLidOpened { counter: 1 };
        assert_eq!(
            f.ingest_ble(&pkt, -60, now).unwrap(),
            std::slice::from_ref(&opened)
        );
        assert!(f.ingest_ble(&pkt, -60, now).unwrap().is_empty());
        let now = now + Duration::from_millis(5786);
        assert!(f.ingest_ble(&pkt, -60, now).unwrap().is_empty());
        let stale = f.snapshot(now + Duration::from_secs(46));
        assert!(!stale.lid_open && !stale.any_in_ear());
        assert!(stale.case_level_cached && stale.left.level_cached);
        assert!(!stale.left.charging && stale.rssi_dbm.is_none());
        let later = now + Duration::from_secs(1801);
        let expired = f.snapshot(later);
        assert_eq!(expired.case_level, BatteryLevel::Unknown);
        assert_eq!(expired.left.level, BatteryLevel::Unknown);
        assert!(f.ingest_ble(&pkt, -60, later).unwrap().contains(&opened));
    }

    #[test]
    fn rejects_neighbor_airpods_4_when_target_is_airpods_5() {
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        fusion.update_pnp(Some("AirPods (Test)".into()), Some(0x2030), true, true);

        let neighbor_raw: [u8; 27] = [
            0x07, 0x19, 0x01, 0x19, 0x20, 0x22, 0xF8, 0x8F, 0x10, 0x00, 0x05, 0x88, 0xA9, 0x82,
            0xCB, 0xE6, 0x54, 0xA0, 0xE7, 0x9B, 0xD2, 0x4D, 0xAF, 0xB0, 0x16, 0x57, 0x4D,
        ];
        let neighbor_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&neighbor_raw)[0].value).unwrap();
        assert!(fusion.ingest_ble(&neighbor_pkt, -60, now).is_none());

        let own_raw: [u8; 27] = [
            0x07, 0x19, 0x01, 0x30, 0x20, 0x02, 0xF8, 0x8F, 0x11, 0x00, 0x05, 0x23, 0xB0, 0x22,
            0xA5, 0xC0, 0xDD, 0xFC, 0xED, 0x96, 0xE9, 0x29, 0x6E, 0xB3, 0xE8, 0xA4, 0x36,
        ];
        let own_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&own_raw)[0].value).unwrap();
        assert!(fusion.ingest_ble(&own_pkt, -65, now).is_some());

        let snap = fusion.snapshot(now);
        assert_eq!(snap.model, AirPodsModel::AirPods5Wireless);
        assert_eq!(snap.right.level, BatteryLevel::Percent(80));
        assert_eq!(snap.right.ear_state, EarState::InEar);
    }

    #[test]
    fn preserves_left_pod_battery_and_prevents_open_case_ping_pong() {
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        fusion.update_pnp(Some("AirPods".into()), Some(0x2030), true, true);

        // 1. Worn Right bud (80%, InEar), Left in closed case (Unknown)
        let worn_raw: [u8; 27] = [
            0x07, 0x19, 0x01, 0x30, 0x20, 0x02, 0xF8, 0x8F, 0x11, 0x00, 0x05, 0x23, 0xB0, 0x22,
            0xA5, 0xC0, 0xDD, 0xFC, 0xED, 0x96, 0xE9, 0x29, 0x6E, 0xB3, 0xE8, 0xA4, 0x36,
        ];
        let worn_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&worn_raw)[0].value).unwrap();
        fusion.ingest_ble(&worn_pkt, -63, now).unwrap();

        // 2a. Initial st=0x24 case-open packet (before case syncs with worn Right bud, so Right=0xF)
        // must NOT drop Right from InEar to InCase or trigger a false WearStateChanged!
        let mut init_case_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x24, 0xFA, 0x92, 0x11, 0x00];
        init_case_raw.resize(27, 0);
        let init_case_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&init_case_raw)[0].value)
                .unwrap();
        let ev_init = fusion
            .ingest_ble(&init_case_pkt, -75, now + Duration::from_millis(250))
            .unwrap();
        assert!(
            !ev_init
                .iter()
                .any(|e| matches!(e, AirPodsEvent::WearStateChanged { .. }))
        );
        let snap_init = fusion.snapshot(now + Duration::from_millis(250));
        assert_eq!(snap_init.right.ear_state, EarState::InEar);
        assert_eq!(snap_init.left.ear_state, EarState::InCase);

        // 2b. Full open case arrives 500ms later: Left=90% charging in case, Right=80%, Case=20%
        let mut case_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x22, 0x89, 0x12, 0x01, 0x00];
        case_raw.resize(27, 0);
        let case_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&case_raw)[0].value).unwrap();
        fusion
            .ingest_ble(&case_pkt, -58, now + Duration::from_millis(500))
            .unwrap();

        let snap_open = fusion.snapshot(now + Duration::from_millis(500));
        // Left is charging -> strictly InCase, NEVER InEar!
        assert_eq!(snap_open.left.level, BatteryLevel::Percent(90));
        assert!(snap_open.left.charging);
        assert_eq!(snap_open.left.ear_state, EarState::InCase);
        // Right remains InEar (trusted from worn bud packet 500ms ago, no flicker to OutOfEar!)
        assert_eq!(snap_open.right.level, BatteryLevel::Percent(80));
        assert_eq!(snap_open.right.ear_state, EarState::InEar);
        assert_eq!(snap_open.case_level, BatteryLevel::Percent(20));

        // 3. Case closes 10s later -> standalone worn Right bud packet arrives with Left=Unknown
        fusion
            .ingest_ble(&worn_pkt, -64, now + Duration::from_secs(10))
            .unwrap();
        let snap_closed = fusion.snapshot(now + Duration::from_secs(10));
        // Left battery (90%) is preserved as cached instead of losing charge to `--`!
        assert_eq!(snap_closed.left.level, BatteryLevel::Percent(90));
        assert!(snap_closed.left.level_cached);
        assert_eq!(snap_closed.left.ear_state, EarState::InCase);
        assert_eq!(snap_closed.right.level, BatteryLevel::Percent(80));
        assert_eq!(snap_closed.right.ear_state, EarState::InEar);
        assert_eq!(snap_closed.case_level, BatteryLevel::Percent(20));
        assert!(snap_closed.case_level_cached);
    }

    #[test]
    fn instant_wear_state_removal_fires_on_first_packet_and_0x73_0x13_never_flicker() {
        let mut fusion = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        fusion.update_pnp(Some("AirPods".into()), Some(0x2030), true, true);

        // Alternating real 0x73 / 0x13 open-case captures must produce ZERO WearStateChanged events!
        let mut a_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x13, 0x97, 0xA2, 0x11, 0x00];
        a_raw.resize(27, 0);
        let mut b_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x73, 0x79, 0x92, 0x31, 0x00];
        b_raw.resize(27, 0);
        let a = parse_proximity_pairing(parse_apple_manufacturer_data(&a_raw)[0].value).unwrap();
        let b = parse_proximity_pairing(parse_apple_manufacturer_data(&b_raw)[0].value).unwrap();

        fusion.ingest_ble(&a, -68, now).unwrap();
        for i in 1..=20 {
            let pkt = if i % 2 == 0 { &a } else { &b };
            let ev = fusion
                .ingest_ble(pkt, -68, now + Duration::from_millis(i * 200))
                .unwrap();
            assert!(
                !ev.iter()
                    .any(|e| matches!(e, AirPodsEvent::WearStateChanged { .. })),
                "spurious wear change at iteration {i}: {ev:?}"
            );
            let snap = fusion.snapshot(now + Duration::from_millis(i * 200));
            assert_eq!(snap.left.ear_state, EarState::InCase);
            assert_eq!(snap.right.ear_state, EarState::InEar);
        }

        // Now user removes Right bud (`st=0x00`) -> fires IMMEDIATELY on 1st packet (< 1s)!
        let mut out_raw = vec![0x07, 0x19, 0x01, 0x30, 0x20, 0x00, 0xF7, 0x8F, 0x11, 0x00];
        out_raw.resize(27, 0);
        let out_pkt =
            parse_proximity_pairing(parse_apple_manufacturer_data(&out_raw)[0].value).unwrap();

        let ev_out = fusion
            .ingest_ble(&out_pkt, -65, now + Duration::from_secs(10))
            .unwrap();
        assert!(ev_out.contains(&AirPodsEvent::WearStateChanged {
            prev_any_in_ear: true,
            now_any_in_ear: false,
            prev_both_in_ear: false,
            now_both_in_ear: false,
        }));
    }

    #[test]
    fn listening_mode_resets_to_unknown_on_aap_disconnect() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let now = Instant::now();
        f.set_aap_status(true, false);
        f.ingest_aap_event(&AapEvent::ListeningMode(ListeningMode::NoiseCancellation), now);
        assert_eq!(f.snapshot(now).listening_mode, ListeningMode::NoiseCancellation);
        f.set_aap_status(false, false);
        assert_eq!(f.snapshot(now).listening_mode, ListeningMode::Unknown);
    }

    #[test]
    fn closed_case_does_not_require_current_draw_from_full_buds() {
        let mut s = AirPodsSnapshot::default();
        s.left.ear_state = EarState::InCase;
        s.right.ear_state = EarState::InCase;
        assert!(!s.is_case_closed_away());
        s.ble_lid_closed_confirmed = true;
        assert!(s.is_case_closed_away());
        s.left.ear_state = EarState::InEar;
        assert!(!s.is_case_closed_away());
    }

    #[test]
    fn case_255_bounce_never_sets_ble_lid_closed_confirmed_and_real_ble_bit3_does() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t0 = Instant::now();
        f.set_aap_status(true, false);
        let ear_in_case = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 3, 3]).unwrap();
        let initial = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 1, 1, 4, 1, 100, 1, 1, 8, 1, 11, 2, 1,
        ])
        .unwrap();
        let case_drop = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 1, 1, 4, 1, 100, 1, 1, 8, 1, 255, 4, 1,
        ])
        .unwrap();
        f.ingest_aap_event(&initial, t0);
        f.ingest_aap_event(&ear_in_case, t0);
        // AAP Case=255 -> 11% seating bounce must NEVER set ble_lid_closed_confirmed or is_case_closed_away!
        f.ingest_aap_event(&case_drop, t0);
        f.ingest_aap_event(&initial, t0 + Duration::from_millis(136));
        let snap_bounce = f.snapshot(t0 + Duration::from_millis(136));
        assert!(!snap_bounce.ble_lid_closed_confirmed);
        assert!(!snap_bounce.is_case_closed_away());

        // Real BLE case packet with lid_byte=0x5A (bit 3 = 1 -> closed) confirms lid closed!
        let ble_closed =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x15, 0xAA, 0xB1, 0x5A, 0]).unwrap();
        f.ingest_ble(&ble_closed, -66, t0 + Duration::from_millis(200))
            .unwrap();
        let snap_closed = f.snapshot(t0 + Duration::from_millis(200));
        assert!(snap_closed.ble_lid_closed_confirmed);
        assert!(snap_closed.is_case_closed_away());

        // Reopening via BLE lid_byte=0x52 (bit 3 = 0) clears ble_lid_closed_confirmed immediately.
        let ble_open =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x15, 0xAA, 0xB1, 0x52, 0]).unwrap();
        let evs = f
            .ingest_ble(&ble_open, -66, t0 + Duration::from_millis(500))
            .unwrap();
        assert!(matches!(
            evs.as_slice(),
            [AirPodsEvent::CaseLidOpened { .. }]
        ));
        let snap_reopen = f.snapshot(t0 + Duration::from_millis(500));
        assert!(!snap_reopen.ble_lid_closed_confirmed);
        assert!(!snap_reopen.is_case_closed_away());

        // A new ACL wakes the device. Ear detection alone says nothing about the lid.
        f.ingest_ble(&ble_closed, -66, t0 + Duration::from_millis(700))
            .unwrap();
        assert!(f.snapshot(t0 + Duration::from_millis(700)).is_case_closed_away());
        assert_eq!(f.on_incoming_acl(), [AirPodsEvent::IncomingAclRequest]);
        assert!(!f.snapshot(t0 + Duration::from_millis(700)).ble_lid_closed_confirmed);

        f.ingest_ble(&ble_closed, -66, t0 + Duration::from_millis(800))
            .unwrap();
        let ear_out = decode_aap_packet(&[4, 0, 4, 0, 6, 0, 1, 3]).unwrap();
        f.ingest_aap_event(&ear_out, t0 + Duration::from_millis(850));
        let worn = f.snapshot(t0 + Duration::from_millis(850));
        assert!(worn.ble_lid_closed_confirmed);
        assert!(!worn.is_case_closed_away());
    }

    #[test]
    fn lid_close_is_delivered_once_and_requires_case_telemetry() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t = Instant::now();
        let mut closes = Vec::new();
        for (ms, status, battery, lid) in [
            (0, 0x24, 0x90, 0x51),
            (500, 0x20, 0x8f, 0x51),
            (7000, 0x0b, 0x8f, 0x13),
            (8000, 0x0b, 0x8f, 0x1b),
            (9000, 0x73, 0x90, 0x59),
            (9050, 0x73, 0x90, 0x59),
        ] {
            let pkt = parse_proximity_pairing(&[1, 0x30, 0x20, status, 0x88, battery, lid, 0]).unwrap();
            let now = t + Duration::from_millis(ms);
            let events = f.ingest_ble(&pkt, -68, now).unwrap();
            if ms < 9000 {
                assert_eq!(f.snapshot(now).last_case_signal_at, Some(t));
            }
            if events.contains(&AirPodsEvent::CaseLidClosed) {
                closes.push(ms);
            }
        }
        assert_eq!(closes, [9000]);
    }

    #[test]
    fn one_bud_close_filters_repeated_echoes_from_live_trace() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t = Instant::now();
        for (ms, status, lid) in [
            (0, 0x13, 0x53), (1000, 0x73, 0x5b), (1051, 0x13, 0x53),
            (1101, 0x73, 0x5b), (1164, 0x13, 0x53), (1201, 0x73, 0x5b),
            (1348, 0x13, 0x53), (1535, 0x73, 0x5b), (1732, 0x13, 0x53),
            (1818, 0x73, 0x5b), (2277, 0x13, 0x53), (2310, 0x13, 0x53), (2364, 0x73, 0x5b),
            (2400, 0x73, 0x54),
        ] {
            let pkt = parse_proximity_pairing(&[1, 0x30, 0x20, status, 0xaa, 0x80, lid, 0]).unwrap();
            let now = t + Duration::from_millis(ms);
            let events = f.ingest_ble(&pkt, -68, now).unwrap();
            let open = ms == 0 || ms == 2400;
            assert_eq!(f.snapshot(now).lid_open, open, "at {ms}");
            assert_eq!(events.iter().any(|e| matches!(e, AirPodsEvent::CaseLidOpened { .. })), open);
        }
    }

    #[test]
    fn independent_counters_do_not_reopen_popup_between_two_physical_opens() {
        let t = Instant::now();
        // 23:49:55–23:50:11. The worn bud retained count 3 while the
        // seated one reported count 1. Replay both left/right orientations.
        for mirror in [false, true] {
            let mut f = TelemetryFusion::new(FusionConfig::default());
            let mut openings = Vec::new();
            for (ms, status, lid) in [
                (0, 0x24, 0x51), (4343, 0x24, 0x59), (4630, 0x24, 0x59),
                (6634, 0x73, 0x59), (6660, 0x13, 0x53), (6845, 0x73, 0x59),
                (6858, 0x13, 0x53), (6993, 0x73, 0x59), (7264, 0x13, 0x53),
                (7400, 0x73, 0x59), (7425, 0x13, 0x53), (7487, 0x73, 0x59),
                (7598, 0x13, 0x53), (7708, 0x73, 0x59), (7966, 0x13, 0x53),
                (8065, 0x73, 0x59), (8152, 0x13, 0x53), (12280, 0x24, 0x51),
                (15505, 0x24, 0x59),
            ] {
                let status = if mirror { status ^ 0x20 } else { status };
                let pkt = parse_proximity_pairing(&[1, 0x30, 0x20, status, 0xaa, 0x80, lid, 0]).unwrap();
                let now = t + Duration::from_millis(ms);
                for ev in f.ingest_ble(&pkt, -68, now).unwrap() {
                    if matches!(ev, AirPodsEvent::CaseLidOpened { .. }) {
                        openings.push(ms);
                    }
                }
                assert_eq!(f.snapshot(now).lid_open, ms == 0 || ms == 12280, "at {ms}");
            }
            assert_eq!(openings, [0, 12280]);
        }
    }

    #[test]
    fn one_seated_bud_reports_ble_case_without_overwriting_aap_buds() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t = Instant::now();
        let battery = |level, status| decode_aap_packet(&[
            4,0,4,0,4,0,3,2,1,81,2,1,4,1,79,1,1,8,1,level,status,1
        ]).unwrap();
        let ble = parse_proximity_pairing(&[1,0x30,0x20,0x73,0x87,0x93,0x53,0]).unwrap();
        f.ingest_aap_event(&battery(255,4), t);
        f.ingest_ble(&ble, -67, t).unwrap();
        let snap = f.snapshot(t);
        assert_eq!(snap.case_level, BatteryLevel::Percent(30));
        assert_eq!(snap.right.level, BatteryLevel::Percent(81));
        assert_eq!(snap.left.level, BatteryLevel::Percent(79));
        f.ingest_aap_event(&battery(37,1), t);
        f.ingest_ble(&ble, -67, t).unwrap();
        assert_eq!(f.snapshot(t).case_level, BatteryLevel::Percent(37));
        assert!(!f.snapshot(t).case_level_cached);
        f.ingest_aap_event(&battery(0,4), t);
        f.ingest_ble(&ble, -67, t).unwrap();
        assert_eq!(f.snapshot(t).case_level, BatteryLevel::Percent(37));
        assert!(f.snapshot(t).case_level_cached);
    }

    #[test]
    fn coarse_ble_zero_does_not_replace_seven_percent_or_extend_cache() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t = Instant::now();
        let pkt = parse_proximity_pairing(&[1, 0x30, 0x20, 0x14, 0xaa, 0xb0, 0x51, 0]).unwrap();
        f.ingest_ble(&pkt, -69, t).unwrap();
        assert_eq!(f.snapshot(t).case_level, BatteryLevel::Unknown);
        assert!(f.snapshot(t).lid_open);
        let exact = decode_aap_packet(&[4,0,4,0,4,0,3,2,1,100,1,1,4,1,100,1,1,8,1,7,2,1]).unwrap();
        f.ingest_aap_event(&exact, t);
        f.set_aap_status(false, false);
        let later = t + Duration::from_secs(60);
        f.ingest_ble(&pkt, -69, later).unwrap();
        assert_eq!(f.snapshot(later).case_level, BatteryLevel::Percent(7));
        assert!(f.snapshot(later).case_level_cached);
        let expired = t + f.cfg.battery_cache_ttl + Duration::from_secs(1);
        f.ingest_ble(&pkt, -69, expired).unwrap();
        assert_eq!(f.snapshot(expired).case_level, BatteryLevel::Unknown);
    }

    #[test]
    fn close_rejects_one_late_echo_but_accepts_a_new_counter_immediately() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t = Instant::now();
        let packet = |lid| {
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x15, 0xAA, 0xB1, lid, 0]).unwrap()
        };
        for (ms, lid, opened) in [
            (0, 0x54, true),
            (1000, 0x5C, false),
            (1111, 0x54, false),
            (1161, 0x5C, false),
            (1300, 0x55, true),
            (1500, 0x5D, false),
            (1550, 0x56, true),
        ] {
            let now = t + Duration::from_millis(ms);
            let events = f.ingest_ble(&packet(lid), -70, now).unwrap();
            assert_eq!(f.snapshot(now).lid_open, opened);
            assert_eq!(
                events.iter().any(|e| matches!(e, AirPodsEvent::CaseLidOpened { .. })),
                opened
            );
        }
    }

    #[test]
    fn initial_aap_battery_does_not_overwrite_confirmed_ble_lid_close() {
        for delay_ms in [150, 3200] {
            check_aap_after_close(Duration::from_millis(delay_ms));
        }
    }

    fn check_aap_after_close(delay: Duration) {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t0 = Instant::now();
        let ble_closed =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x15, 0xAA, 0xB1, 0x5A, 0]).unwrap();
        f.ingest_ble(&ble_closed, -65, t0).unwrap();
        assert!(f.snapshot(t0).ble_lid_closed_confirmed);

        let initial = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 1, 1, 4, 1, 100, 1, 1, 8, 1, 10, 2, 1,
        ])
        .unwrap();
        let evs = f.ingest_aap_event(&initial, t0 + delay);
        assert!(evs.contains(&AirPodsEvent::AapReady {
            case_visible: false
        }));
        let snap = f.snapshot(t0 + delay);
        assert!(!snap.lid_open);
        assert!(snap.ble_lid_closed_confirmed);
    }

    #[test]
    fn dual_bud_lid_counter_desync_does_not_flood_case_lid_opened() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t0 = Instant::now();
        // Left (status 0x75) reports cnt=1, Right (status 0x15) reports cnt=2 while lid_open=true!
        let left_cnt1 =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x75, 0xAA, 0xB1, 0x51, 0]).unwrap();
        let right_cnt2 =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x15, 0xAA, 0xB1, 0x52, 0]).unwrap();

        let first = f.ingest_ble(&left_cnt1, -64, t0).unwrap();
        assert_eq!(first, [AirPodsEvent::CaseLidOpened { counter: 1 }]);

        for i in 1..=20 {
            let pkt = if i % 2 == 1 { &right_cnt2 } else { &left_cnt1 };
            let evs = f
                .ingest_ble(pkt, -64, t0 + Duration::from_millis(i * 100))
                .unwrap();
            assert!(
                !evs.iter()
                    .any(|e| matches!(e, AirPodsEvent::CaseLidOpened { .. })),
                "spurious CaseLidOpened on desync packet {i}: {evs:?}"
            );
        }
    }

    #[test]
    fn authoritative_hci_acl_ignores_stale_pnp_connected_on_disconnect() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let t0 = Instant::now();
        f.update_pnp(Some("AirPods".into()), Some(0x2030), true, true);
        f.set_ipc_status(true, true, true, false, None, t0);
        let up = f.snapshot(t0);
        assert!(up.acl_connected_authoritative);
        assert!(up.classic_connected);
        assert!(up.is_actively_linked());

        // EVT DisconnComplete drops acl_connected & aap_connected while SetupDi PnP still lags true!
        let evs = f.set_ipc_status(
            true,
            false,
            false,
            false,
            Some(0x13),
            t0 + Duration::from_millis(50),
        );
        assert!(evs.contains(&AirPodsEvent::ConnectionChanged { connected: false }));
        let mut down = f.snapshot(t0 + Duration::from_millis(50));
        down.audio_endpoint_active = true; // Stale CoreAudio endpoint must not keep linked!
        assert!(!down.classic_connected);
        assert!(!down.is_actively_linked());
        assert_eq!(down.last_disconnect_reason, Some(0x13));

        // When IPC goes offline, PnP fallback is restored.
        f.set_ipc_status(false, false, false, false, None, t0 + Duration::from_secs(1));
        let fallback = f.snapshot(t0 + Duration::from_secs(1));
        assert!(!fallback.acl_connected_authoritative);
        assert!(fallback.classic_connected);
    }

    #[test]
    fn primary_role_switch_before_battery_remaps_left_right_ear_state() {
        let t0 = Instant::now();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        // 1. Left starts as Primary and enters the case while Right stays in ear.
        let bat_left_primary = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 4, 1, 100, 1, 1, 2, 1, 100, 2, 1, 8, 1, 100, 2, 1,
        ])
        .unwrap();
        f.ingest_aap_event(&bat_left_primary, t0);
        f.ingest_aap_event(
            &AapEvent::EarDetection {
                primary: EarState::InCase,
                secondary: EarState::InEar,
            },
            t0 + Duration::from_millis(50),
        );
        let s1 = f.snapshot(t0 + Duration::from_millis(50));
        assert_eq!(s1.left.ear_state, EarState::InCase);
        assert!(s1.left.charging);
        assert_eq!(s1.right.ear_state, EarState::InEar);

        // 2. Role switch: Right becomes Primary, EarDetection arrives 111 ms BEFORE Battery!
        f.ingest_aap_event(
            &AapEvent::EarDetection {
                primary: EarState::InEar,
                secondary: EarState::InCase,
            },
            t0 + Duration::from_millis(900),
        );
        // Battery arrives listing Right first (new Primary) and Left charging.
        let bat_right_primary = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 2, 1, 4, 1, 100, 1, 1, 8, 1, 100, 2, 1,
        ])
        .unwrap();
        f.ingest_aap_event(&bat_right_primary, t0 + Duration::from_millis(1011));
        let s2 = f.snapshot(t0 + Duration::from_millis(1011));
        assert_eq!(s2.left.ear_state, EarState::InCase);
        assert!(s2.left.charging);
        assert_eq!(s2.right.ear_state, EarState::InEar);
        assert!(!s2.right.charging);

        // 3. Explicit 0x08 PrimaryPod opcode also remaps immediately.
        let pod_left = decode_aap_packet(&[4, 0, 4, 0, 8, 0, 1, 0, 1, 0]).unwrap();
        f.ingest_aap_event(&pod_left, t0 + Duration::from_millis(1200));
        let s3 = f.snapshot(t0 + Duration::from_millis(1200));
        assert_eq!(s3.left.ear_state, EarState::InEar);
        assert_eq!(s3.right.ear_state, EarState::InCase);
    }

    #[test]
    fn ble_case_open_shows_seated_bud_charging_immediately_while_aap_active() {
        let t0 = Instant::now();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        // Initial AAP with all 3 live, then case closes so Left & Case become Disconnected in AAP.
        let aap_open = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 99, 2, 1, 4, 1, 100, 1, 1, 8, 1, 100, 2, 1,
        ])
        .unwrap();
        let aap_closed = decode_aap_packet(&[
            4, 0, 4, 0, 4, 0, 3, 2, 1, 99, 2, 1, 4, 1, 0, 4, 1, 8, 1, 0, 4, 1,
        ])
        .unwrap();
        f.ingest_aap_event(&aap_open, t0);
        f.ingest_aap_event(&aap_closed, t0 + Duration::from_secs(1));
        let closed = f.snapshot(t0 + Duration::from_secs(1));
        assert!(closed.left.level_cached && !closed.left.charging);
        assert!(closed.case_level_cached);

        // User opens case: BLE 0x24 arrives 3-5 s before AAP re-links Left!
        // Left=100% charging, Case=100%, lid=open.
        let ble_open = parse_proximity_pairing(&[1, 0x30, 0x20, 0x24, 0xFA, 0x9A, 0x51, 0]).unwrap();
        let evs = f
            .ingest_ble(&ble_open, -67, t0 + Duration::from_secs(4))
            .unwrap();
        assert!(evs.contains(&AirPodsEvent::CaseLidOpened { counter: 1 }));
        let opened = f.snapshot(t0 + Duration::from_secs(4));
        assert!(opened.left.charging);
        assert!(!opened.left.level_cached);
        assert!(!opened.case_level_cached);
        assert_eq!(opened.right.level, BatteryLevel::Percent(99));
        assert!(!opened.right.level_cached);

        // 300 ms later worn Right bud sends standalone 0x02 (Left=Unknown, Case=Unknown):
        // must NOT flicker Left back to cached/uncharging!
        let ble_worn = parse_proximity_pairing(&[1, 0x30, 0x20, 0x02, 0xFA, 0x8F, 0x13, 0]).unwrap();
        f.ingest_ble(&ble_worn, -68, t0 + Duration::from_millis(4300))
            .unwrap();
        let after_worn = f.snapshot(t0 + Duration::from_millis(4300));
        assert!(after_worn.left.charging);
        assert!(!after_worn.left.level_cached);
        assert_eq!(after_worn.right.level, BatteryLevel::Percent(99));
    }

    #[test]
    fn worn_bud_trailing_open_echo_after_seated_close_never_reopens_popup() {
        // Exact real trace from 15:46:32.998 - 15:46:36.798 where worn Right (0x13) kept
        // echoing lid=open 614 ms and 1197 ms after seated Left (0x73) sent lid=closed.
        let t0 = Instant::now();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        let seated_open =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x73, 0xAA, 0x9A, 0x51, 0]).unwrap();
        let seated_closed =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x73, 0xAA, 0x9A, 0x59, 0]).unwrap();
        let worn_echo =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x13, 0xAA, 0xAA, 0x13, 0]).unwrap();

        assert!(
            f.ingest_ble(&seated_open, -66, t0)
                .unwrap()
                .contains(&AirPodsEvent::CaseLidOpened { counter: 1 })
        );
        assert!(
            f.ingest_ble(&seated_closed, -68, t0 + Duration::from_millis(1000))
                .unwrap()
                .contains(&AirPodsEvent::CaseLidClosed)
        );
        // 614 ms and 1197 ms after seated_closed: stale worn-bud echoes must NOT reopen lid!
        for ms in [1270, 1614, 2197, 3800] {
            let evs = f
                .ingest_ble(&worn_echo, -67, t0 + Duration::from_millis(ms))
                .unwrap();
            assert!(
                !evs.iter()
                    .any(|e| matches!(e, AirPodsEvent::CaseLidOpened { .. })),
                "phantom reopen at {ms}ms: {evs:?}"
            );
            assert!(!f.snapshot(t0 + Duration::from_millis(ms)).lid_open);
        }

        // Physical reopen from seated bud (0x24) is still accepted immediately!
        let real_reopen =
            parse_proximity_pairing(&[1, 0x30, 0x20, 0x24, 0xFA, 0x9A, 0x52, 0]).unwrap();
        let evs = f
            .ingest_ble(&real_reopen, -67, t0 + Duration::from_millis(4000))
            .unwrap();
        assert!(evs.contains(&AirPodsEvent::CaseLidOpened { counter: 2 }));
        assert!(f.snapshot(t0 + Duration::from_millis(4000)).lid_open);
    }

    #[test]
    fn switching_between_identical_models_discards_previous_telemetry() {
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.select_device(1, Some([1; 16]));
        f.update_pnp(None, Some(0x2030), true, true);
        f.ingest_aap_event(
            &AapEvent::Metadata {
                strings: vec!["Old".into(), "A3439".into(), "7B21".into()],
            },
            Instant::now(),
        );
        f.snapshot.case_level = BatteryLevel::Percent(37);
        f.select_device(2, Some([2; 16]));
        f.update_pnp(Some("New".into()), Some(0x2030), true, true);
        assert_eq!(f.snapshot.device_name, "New");
        assert_eq!(f.snapshot.case_level, BatteryLevel::Unknown);
        assert!(f.snapshot.firmware_version.is_none());
    }

    #[test]
    fn metadata_extracts_model_serials_fw_and_rename_beats_stale_pnp() {
        let t0 = Instant::now();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.update_pnp(Some("AirPods Old".to_string()), Some(0x2030), true, true);

        f.ingest_aap_event(
            &AapEvent::Metadata {
                strings: vec![
                    "AirPods Demo".to_string(),
                    "A3439".to_string(),
                    "Apple Inc.".to_string(),
                    "C02CASE123".to_string(),
                    "91.3431046004000000.29".to_string(),
                    "J5MLEFT00000000001".to_string(),
                    "J5MRIGHT0000000002".to_string(),
                ],
            },
            t0,
        );
        f.ingest_aap_event(&AapEvent::ListeningModeCycle(0x0E), t0);
        f.ingest_aap_event(&AapEvent::ToneVolume(80), t0);
        f.ingest_aap_event(&AapEvent::CaseSoundsConfig(false), t0);

        let snap = f.snapshot(t0);
        assert_eq!(snap.device_name, "AirPods Demo");
        assert_eq!(snap.model_number.as_deref(), Some("A3439"));
        assert_eq!(snap.case_serial.as_deref(), Some("C02CASE123"));
        assert_eq!(snap.left_serial.as_deref(), Some("J5MLEFT00000000001"));
        assert_eq!(snap.right_serial.as_deref(), Some("J5MRIGHT0000000002"));
        assert_eq!(
            snap.firmware_version.as_deref(),
            Some("91.3431046004000000.29")
        );
        assert_eq!(snap.listening_mode_cycle, Some(0x0E));
        assert_eq!(snap.tone_volume, Some(80));
        assert_eq!(snap.case_sounds, Some(false));

        // Renaming over AAP updates the displayed name and prevents stale PnP polling from reverting it
        f.ingest_aap_event(&AapEvent::DeviceNameChanged("Studio Pods".to_string()), t0);
        f.update_pnp(Some("AirPods Old".to_string()), Some(0x2030), true, true);
        assert_eq!(f.snapshot(t0).device_name, "Studio Pods");
    }

    #[test]
    fn beats_solo4_single_battery_metadata_and_ble_are_fused_correctly() {
        let now = Instant::now();
        let mut f = TelemetryFusion::new(FusionConfig::default());
        f.update_pnp(
            Some("Beats Solo 4".to_string()),
            Some(0x2025),
            true,
            true,
        );
        f.set_aap_status(true, false);
        let snap = f.snapshot(now);
        assert_eq!(snap.model, AirPodsModel::BeatsSolo4);
        assert!(!snap.model.capabilities().has_case);
        assert!(snap.model.capabilities().is_over_ear);

        // Real Solo 4 battery notification: single component (0x01) 91% discharging.
        let battery =
            decode_aap_packet(&[4, 0, 4, 0, 4, 0, 1, 1, 1, 0x5B, 2, 1]).expect("solo battery");
        let events = f.ingest_aap_event(&battery, now);
        assert_eq!(
            events,
            [AirPodsEvent::AapReady {
                case_visible: false
            }]
        );
        let snap = f.snapshot(now);
        assert_eq!(snap.left.level, BatteryLevel::Percent(91));
        assert_eq!(snap.right.level, BatteryLevel::Percent(91));
        assert!(!snap.left.charging && !snap.right.charging);
        assert_eq!(snap.case_level, BatteryLevel::Unknown);
        assert!(!snap.lid_open);
        // No wear detection: ear state must stay Unknown, never synthesized as "out of ear".
        assert_eq!(snap.left.ear_state, EarState::Unknown);
        assert_eq!(snap.right.ear_state, EarState::Unknown);

        // Solo 4 0x1D metadata string list.
        f.ingest_aap_event(
            &AapEvent::Metadata {
                strings: vec![
                    "Beats Solo 4".into(),
                    "A3140".into(),
                    "Apple Inc.".into(),
                    "TEST1234AB".into(),
                    "202.10200000630000000006".into(),
                    "202.10200000630000000006".into(),
                    "1.0.00".into(),
                    "com.apple.accessory.updater.app.81".into(),
                    "2232080".into(),
                ],
            },
            now,
        );
        let snap = f.snapshot(now);
        assert_eq!(snap.device_name, "Beats Solo 4");
        assert_eq!(snap.model_number.as_deref(), Some("A3140"));
        assert_eq!(snap.case_serial.as_deref(), Some("TEST1234AB"));
        assert_eq!(snap.left_serial, None);
        assert_eq!(snap.right_serial, None);
        assert_eq!(snap.firmware_version.as_deref(), Some("1.0.00"));

        // BLE proximity advert seen on Solo 4 (PID 0x2025) carries zeros; must not overwrite the
        // 91% AAP battery or synthesize a lid/ear/case state.
        let ble = parse_proximity_pairing(&[1, 0x25, 0x20, 0x00, 0x00, 0x00, 0x00, 0]).unwrap();
        assert_eq!(ble.model, AirPodsModel::BeatsSolo4);
        let ev = f.ingest_ble(&ble, -45, now).unwrap();
        assert!(ev.is_empty());
        let snap = f.snapshot(now);
        assert_eq!(snap.left.level, BatteryLevel::Percent(91));
        assert_eq!(snap.right.level, BatteryLevel::Percent(91));
        assert_eq!(snap.case_level, BatteryLevel::Unknown);
        assert!(!snap.lid_open);
        assert_eq!(snap.left.ear_state, EarState::Unknown);
        assert_eq!(snap.right.ear_state, EarState::Unknown);
    }
}

#[cfg(test)]
#[test]
fn max_primary_change_preserves_unified_wear() {
    let now = Instant::now();
    let mut f = TelemetryFusion::new(FusionConfig::default());
    f.update_pnp(None, Some(0x200A), true, true);
    f.ingest_aap_event(&AapEvent::EarDetection {
        primary: EarState::InEar, secondary: EarState::OutOfEar,
    }, now);
    for primary_is_left in [true, false] {
        f.ingest_aap_event(&AapEvent::PrimaryPod { primary_is_left }, now);
        assert!(f.snapshot(now).both_in_ear());
    }
}

#[cfg(test)]
#[test]
fn max_battery_does_not_invent_removal() {
    let now = Instant::now();
    let mut f = TelemetryFusion::new(FusionConfig::default());
    f.update_pnp(None, Some(0x200A), true, true);
    let battery = crate::aap::decode_aap_packet(&[4, 0, 4, 0, 4, 0, 1, 1, 1, 85, 2, 1]).unwrap();
    f.ingest_aap_event(&battery, now);
    assert_eq!(f.snapshot(now).left.ear_state, EarState::Unknown);
}

#[cfg(test)]
#[test]
fn malformed_numeric_firmware_does_not_hide_build() {
    let mut f = TelemetryFusion::new(FusionConfig::default());
    f.ingest_aap_event(&AapEvent::Metadata {
        strings: vec!["Pods".into(), "1..23".into(), "7B21".into()],
    }, Instant::now());
    assert_eq!(f.snapshot.firmware_version.as_deref(), Some("7B21"));
}

#[cfg(test)]
#[test]
fn delayed_pnp_replaces_unrelated_ble_readings() {
    let mut f = TelemetryFusion::new(FusionConfig::default());
    let now = Instant::now();
    let pkt = crate::ble::parse_proximity_pairing(&[1, 0x30, 0x20, 0x73, 0x99, 0x32, 1, 0]).unwrap();
    f.ingest_ble(&pkt, -50, now).unwrap();
    assert!(f.snapshot(now).left.level.as_percent().is_some());
    f.set_ipc_status(true, true, true, false, None, now);
    let events = f.update_pnp(None, Some(0x202d), true, true);
    assert!(events.is_empty(), "Model correction is not a new connection");
    assert!(f.snapshot(now).aap_connected);
    assert_eq!(f.snapshot(now).left.level, BatteryLevel::Unknown);
    assert!(!f.snapshot(now).lid_open);
}

#[cfg(test)]
#[test]
fn ble_models_do_not_share_a_live_session() {
    let mut f = TelemetryFusion::new(FusionConfig::default());
    let now = Instant::now();
    let packet = |lo| crate::ble::parse_proximity_pairing(&[1, lo, 0x20, 2, 0x80, 0, 8, 0]).unwrap();
    f.ingest_ble(&packet(0x30), -50, now).unwrap();
    assert!(f.ingest_ble(&packet(0x2d), -45, now).is_none());
    let later = now + Duration::from_secs(60);
    assert!(f.ingest_ble(&packet(0x2d), -45, later).is_some());
    assert_eq!(f.snapshot(later).model, AirPodsModel::AirPodsMax2);
}
