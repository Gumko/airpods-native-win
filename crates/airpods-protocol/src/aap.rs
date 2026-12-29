use crate::state::{EarState, ListeningMode};

/// Fixed 4-byte AAP (Apple Accessory Protocol) control/notification frame prefix.
pub const AAP_HEADER: [u8; 4] = [0x04, 0x00, 0x04, 0x00];

/// Bluetooth Classic L2CAP PSM for Apple Accessory Protocol (`4097`).
pub const AAP_L2CAP_PSM: u16 = 0x1001;

// AAP Opcodes (little-endian u16 at bytes 4..6)
pub const OPCODE_BATTERY: u16 = 0x0004;
pub const OPCODE_EAR_DETECTION: u16 = 0x0006;
pub const OPCODE_PRIMARY_POD: u16 = 0x0008;
pub const OPCODE_CONTROL_COMMAND: u16 = 0x0009;
pub const OPCODE_NOTIFICATIONS: u16 = 0x000F;
pub const OPCODE_RENAME: u16 = 0x001A;
pub const OPCODE_METADATA: u16 = 0x001D;
pub const OPCODE_CONVERSATION_AWARENESS_EVENT: u16 = 0x004B;
pub const OPCODE_SET_FEATURES: u16 = 0x004D;

// Control Command (`0x0009`) Identifiers (byte 6)
pub const CTRL_MIC_MODE: u8 = 0x01;
pub const CTRL_OWNS_CONNECTION: u8 = 0x06;
pub const CTRL_JITTER_BUFFER: u8 = 0x0B;
pub const CTRL_LISTENING_MODE: u8 = 0x0D;
pub const CTRL_CLICK_SPEED: u8 = 0x17;
pub const CTRL_HOLD_DURATION: u8 = 0x18;
pub const CTRL_LISTENING_MODE_CYCLE: u8 = 0x1A;
pub const CTRL_ONE_BUD_ANC: u8 = 0x1B;
pub const CTRL_TONE_VOLUME: u8 = 0x1F;
pub const CTRL_SWIPE_VOLUME: u8 = 0x25;
pub const CTRL_PERSONALIZED_VOLUME: u8 = 0x26;
pub const CTRL_CONVERSATION_AWARENESS: u8 = 0x28;
pub const CTRL_ADAPTIVE_NOISE_LEVEL: u8 = 0x2E;
pub const CTRL_CASE_SOUNDS: u8 = 0x31;

// Listening Mode Cycle (`CTRL_LISTENING_MODE_CYCLE = 0x1A`) bitmask flags
pub const CYCLE_OFF: u8 = 0x01;
pub const CYCLE_ANC: u8 = 0x02;
pub const CYCLE_TRANSPARENCY: u8 = 0x04;
pub const CYCLE_ADAPTIVE: u8 = 0x08;
pub const CYCLE_ALL_MASK: u8 = CYCLE_OFF | CYCLE_ANC | CYCLE_TRANSPARENCY | CYCLE_ADAPTIVE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AapComponent {
    Right,
    Left,
    Case,
    Single,
    Unknown(u8),
}

impl AapComponent {
    pub const fn from_byte(b: u8) -> Self {
        match b {
            0x02 => Self::Right,
            0x04 => Self::Left,
            0x08 => Self::Case,
            0x01 => Self::Single,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AapChargeStatus {
    Unknown,
    Charging,
    Discharging,
    Disconnected,
}

impl AapChargeStatus {
    pub const fn from_byte(b: u8) -> Self {
        match b {
            0x01 => Self::Charging,
            0x02 => Self::Discharging,
            0x04 => Self::Disconnected,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AapBatteryComponent {
    pub component: AapComponent,
    pub level: u8,
    pub status: AapChargeStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicMode {
    Auto,
    AlwaysRight,
    AlwaysLeft,
}

impl MicMode {
    pub const fn to_aap_byte(self) -> u8 {
        match self {
            Self::Auto => 0x00,
            Self::AlwaysRight => 0x01,
            Self::AlwaysLeft => 0x02,
        }
    }

    pub const fn from_aap_byte(b: u8) -> Option<Self> {
        match b {
            0x00 => Some(Self::Auto),
            0x01 => Some(Self::AlwaysRight),
            0x02 => Some(Self::AlwaysLeft),
            _ => None,
        }
    }
}

/// Stem double/triple-click speed (`CTRL_CLICK_SPEED = 0x17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickSpeed {
    Default,
    Slower,
    Slowest,
}

impl ClickSpeed {
    pub const fn to_aap_byte(self) -> u8 {
        match self {
            Self::Default => 0x00,
            Self::Slower => 0x01,
            Self::Slowest => 0x02,
        }
    }

    pub const fn from_aap_byte(b: u8) -> Option<Self> {
        match b {
            0x00 => Some(Self::Default),
            0x01 => Some(Self::Slower),
            0x02 => Some(Self::Slowest),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Default => Self::Slower,
            Self::Slower => Self::Slowest,
            Self::Slowest => Self::Default,
        }
    }
}

/// Stem press-and-hold duration (`CTRL_HOLD_DURATION = 0x18`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldDuration {
    Default,
    Shorter,
    Shortest,
}

impl HoldDuration {
    pub const fn to_aap_byte(self) -> u8 {
        match self {
            Self::Default => 0x00,
            Self::Shorter => 0x01,
            Self::Shortest => 0x02,
        }
    }

    pub const fn from_aap_byte(b: u8) -> Option<Self> {
        match b {
            0x00 => Some(Self::Default),
            0x01 => Some(Self::Shorter),
            0x02 => Some(Self::Shortest),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Default => Self::Shorter,
            Self::Shorter => Self::Shortest,
            Self::Shortest => Self::Default,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AapEvent {
    Battery(Vec<AapBatteryComponent>),
    EarDetection {
        primary: EarState,
        secondary: EarState,
    },
    PrimaryPod {
        primary_is_left: bool,
    },
    ListeningMode(ListeningMode),
    ListeningModeCycle(u8),
    ClickSpeed(ClickSpeed),
    HoldDuration(HoldDuration),
    ToneVolume(u8),
    CaseSoundsConfig(bool),
    DeviceNameChanged(String),
    ConversationAwarenessConfig(bool),
    ConversationAwarenessSpeech {
        speaking: bool,
    },
    PersonalizedVolumeConfig(bool),
    AdaptiveNoiseLevel(u8),
    OneBudAncConfig(bool),
    SwipeVolumeConfig(bool),
    MicMode(MicMode),
    Metadata {
        strings: Vec<String>,
    },
    Unknown {
        opcode: u16,
        raw: Vec<u8>,
    },
}

// ---------- Outbound Packet Encoders ----------

/// Initial AAP handshake sent immediately after L2CAP PSM `0x1001` enters OPEN state.
pub fn encode_handshake() -> Vec<u8> {
    vec![
        0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ]
}

/// Unlocks H2 extended features (Adaptive Audio, Conversation Awareness, Personalized Volume, Head Gestures).
pub fn encode_enable_features() -> Vec<u8> {
    vec![
        0x04, 0x00, 0x04, 0x00, 0x4D, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
}

/// Subscribes to asynchronous battery, ear detection, control state, and conversation awareness notifications.
pub fn encode_subscribe_notifications() -> Vec<u8> {
    vec![0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]
}

/// Generic 11-byte AAP Control Command (`04 00 04 00 09 00 <id> <d1> <d2> <d3> <d4>`).
pub fn encode_control_command(id: u8, d1: u8, d2: u8, d3: u8, d4: u8) -> Vec<u8> {
    vec![0x04, 0x00, 0x04, 0x00, 0x09, 0x00, id, d1, d2, d3, d4]
}

/// A2DP jitter-buffer requests. These are policy values in milliseconds,
/// not measurements of the time from the application to the listener.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum JitterBuffer {
    Ms30 = 30,
    Ms40 = 40,
    LowLatency = 60,
    Balanced = 80,
    #[default]
    Standard = 150,
}

impl JitterBuffer {
    pub fn encode(self) -> Vec<u8> {
        let [a, b, c, d] = (self as u32).to_le_bytes();
        encode_control_command(CTRL_JITTER_BUFFER, a, b, c, d)
    }
}

pub fn is_jitter_buffer_control(raw: &[u8]) -> bool {
    raw.starts_with(&[4, 0, 4, 0, 9, 0, CTRL_JITTER_BUFFER])
}

pub fn encode_set_listening_mode(mode: ListeningMode) -> Option<Vec<u8>> {
    let code = match mode {
        ListeningMode::Off => 0x01,
        ListeningMode::NoiseCancellation => 0x02,
        ListeningMode::Transparency => 0x03,
        ListeningMode::Adaptive => 0x04,
        ListeningMode::Unknown => return None,
    };
    Some(encode_control_command(
        CTRL_LISTENING_MODE,
        code,
        0x00,
        0x00,
        0x00,
    ))
}

pub fn encode_set_conversation_awareness(enabled: bool) -> Vec<u8> {
    encode_control_command(
        CTRL_CONVERSATION_AWARENESS,
        if enabled { 0x01 } else { 0x02 },
        0x00,
        0x00,
        0x00,
    )
}

pub fn encode_set_personalized_volume(enabled: bool) -> Vec<u8> {
    encode_control_command(
        CTRL_PERSONALIZED_VOLUME,
        if enabled { 0x01 } else { 0x02 },
        0x00,
        0x00,
        0x00,
    )
}

pub fn encode_set_adaptive_noise_level(level: u8) -> Vec<u8> {
    encode_control_command(CTRL_ADAPTIVE_NOISE_LEVEL, level.min(100), 0x00, 0x00, 0x00)
}

pub fn encode_set_one_bud_anc(enabled: bool) -> Vec<u8> {
    encode_control_command(
        CTRL_ONE_BUD_ANC,
        if enabled { 0x01 } else { 0x02 },
        0x00,
        0x00,
        0x00,
    )
}

pub fn encode_set_swipe_volume(enabled: bool) -> Vec<u8> {
    encode_control_command(
        CTRL_SWIPE_VOLUME,
        if enabled { 0x01 } else { 0x02 },
        0x00,
        0x00,
        0x00,
    )
}

pub fn encode_set_mic_mode(mode: MicMode) -> Vec<u8> {
    encode_control_command(CTRL_MIC_MODE, mode.to_aap_byte(), 0x00, 0x00, 0x00)
}

/// Sets AirPods stem multi-click speed (`0x17`: `0x00=Default, 0x01=Slower, 0x02=Slowest`).
pub fn encode_set_click_speed(speed: ClickSpeed) -> Vec<u8> {
    encode_control_command(CTRL_CLICK_SPEED, speed.to_aap_byte(), 0x00, 0x00, 0x00)
}

/// Sets AirPods stem press-and-hold duration (`0x18`: `0x00=Default, 0x01=Shorter, 0x02=Shortest`).
pub fn encode_set_hold_duration(duration: HoldDuration) -> Vec<u8> {
    encode_control_command(CTRL_HOLD_DURATION, duration.to_aap_byte(), 0x00, 0x00, 0x00)
}

/// Configures which listening modes are cycled when pressing and holding the earbud stem.
/// Apple H2 requires at least 2 active modes in the bitmask (`0x01=Off, 0x02=ANC, 0x04=Trans, 0x08=Adaptive`).
pub fn encode_set_listening_mode_cycle(mask: u8) -> Option<Vec<u8>> {
    let clean = mask & CYCLE_ALL_MASK;
    if clean.count_ones() < 2 {
        return None;
    }
    Some(encode_control_command(
        CTRL_LISTENING_MODE_CYCLE,
        clean,
        0x00,
        0x00,
        0x00,
    ))
}

/// Adjusts AirPods system chime / tone volume (`15..=100%`, matching live AirPods 5 `09 00 1F <pct> <pct> 00 00`).
pub fn encode_set_tone_volume(percent: u8) -> Vec<u8> {
    let clamped = percent.clamp(15, 100);
    encode_control_command(CTRL_TONE_VOLUME, clamped, clamped, 0x00, 0x00)
}

/// Enables or disables Charging Case system sounds (`09 00 31 <01=On | 02=Off> 00 00 00`).
pub fn encode_set_case_sounds(enabled: bool) -> Vec<u8> {
    encode_control_command(
        CTRL_CASE_SOUNDS,
        if enabled { 0x01 } else { 0x02 },
        0x00,
        0x00,
        0x00,
    )
}

/// Renames AirPods stored name in flash (`04 00 04 00 1A 00 01 <len_u16_le> <utf8_bytes>`).
pub fn encode_rename_device(name: &str) -> Option<Vec<u8>> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 60 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let len_le = (trimmed.len() as u16).to_le_bytes();
    let mut frame = Vec::with_capacity(9 + trimmed.len());
    frame.extend_from_slice(&AAP_HEADER);
    frame.extend_from_slice(&OPCODE_RENAME.to_le_bytes());
    frame.push(0x01);
    frame.extend_from_slice(&len_le);
    frame.extend_from_slice(trimmed.as_bytes());
    Some(frame)
}

pub fn encode_claim_connection() -> Vec<u8> {
    encode_control_command(CTRL_OWNS_CONNECTION, 0x01, 0x00, 0x00, 0x00)
}

// ---------- Inbound Packet Decoder ----------

fn decode_ear_byte(b: u8) -> EarState {
    match b {
        0x00 => EarState::InEar,
        0x01 => EarState::OutOfEar,
        // 0x02 = inside open case, 0x03 = inside closed/disconnected case (verified on AirPods 5 0x2030)
        0x02 | 0x03 => EarState::InCase,
        _ => EarState::Unknown,
    }
}

/// Decodes a single inbound AAP frame received over L2CAP PSM `0x1001`.
pub fn decode_aap_packet(raw: &[u8]) -> Option<AapEvent> {
    if raw.len() < 6 {
        return None;
    }
    if raw[0..4] != AAP_HEADER {
        return None;
    }

    let opcode = u16::from_le_bytes([raw[4], raw[5]]);
    let payload = &raw[6..];

    match opcode {
        OPCODE_BATTERY => {
            let (&count, records) = payload.split_first()?;
            let count = usize::from(count);
            // A partial battery list must not announce AAP readiness or change the primary pod.
            if count == 0 {
                return None;
            }
            let (records, _) = records.as_chunks::<5>();
            let mut comps = Vec::with_capacity(count);
            for record in records.get(..count)? {
                comps.push(AapBatteryComponent {
                    component: AapComponent::from_byte(record[0]),
                    level: record[2],
                    status: AapChargeStatus::from_byte(record[3]),
                });
            }
            // An unrecognized accessory alone is not a headset battery handshake.
            comps.retain(|c| !matches!(c.component, AapComponent::Unknown(_)));
            (!comps.is_empty()).then_some(AapEvent::Battery(comps))
        }
        OPCODE_EAR_DETECTION => {
            if payload.len() < 2 {
                return None;
            }
            let primary = decode_ear_byte(payload[0]);
            let secondary = decode_ear_byte(payload[1]);
            if primary == EarState::Unknown && secondary == EarState::Unknown {
                return None;
            }
            Some(AapEvent::EarDetection { primary, secondary })
        }
        OPCODE_PRIMARY_POD => {
            // Format: 04 00 04 00 08 00 <01=Left | 02=Right> 00 <secondary_connected> 00
            match payload.first().copied() {
                Some(0x01) => Some(AapEvent::PrimaryPod {
                    primary_is_left: true,
                }),
                Some(0x02) => Some(AapEvent::PrimaryPod {
                    primary_is_left: false,
                }),
                _ => None,
            }
        }
        OPCODE_CONTROL_COMMAND => {
            if payload.len() < 2 {
                return None;
            }
            let id = payload[0];
            let val = payload[1];
            match id {
                CTRL_CASE_SOUNDS | CTRL_CONVERSATION_AWARENESS | CTRL_PERSONALIZED_VOLUME
                | CTRL_ONE_BUD_ANC | CTRL_SWIPE_VOLUME if !matches!(val, 1 | 2) => None,
                CTRL_LISTENING_MODE => {
                    let mode = match val {
                        0x01 => ListeningMode::Off,
                        0x02 => ListeningMode::NoiseCancellation,
                        0x03 => ListeningMode::Transparency,
                        0x04 => ListeningMode::Adaptive,
                        _ => return None,
                    };
                    Some(AapEvent::ListeningMode(mode))
                }
                CTRL_CLICK_SPEED => ClickSpeed::from_aap_byte(val).map(AapEvent::ClickSpeed),
                CTRL_HOLD_DURATION => HoldDuration::from_aap_byte(val).map(AapEvent::HoldDuration),
                CTRL_LISTENING_MODE_CYCLE => {
                    let mask = val & CYCLE_ALL_MASK;
                    (mask.count_ones() >= 2).then_some(AapEvent::ListeningModeCycle(mask))
                }
                CTRL_TONE_VOLUME | CTRL_ADAPTIVE_NOISE_LEVEL if val > 100 => None,
                CTRL_TONE_VOLUME => Some(AapEvent::ToneVolume(val)),
                CTRL_CASE_SOUNDS => Some(AapEvent::CaseSoundsConfig(val == 0x01)),
                CTRL_CONVERSATION_AWARENESS => {
                    Some(AapEvent::ConversationAwarenessConfig(val == 0x01))
                }
                CTRL_PERSONALIZED_VOLUME => Some(AapEvent::PersonalizedVolumeConfig(val == 0x01)),
                CTRL_ADAPTIVE_NOISE_LEVEL => Some(AapEvent::AdaptiveNoiseLevel(val)),
                CTRL_ONE_BUD_ANC => Some(AapEvent::OneBudAncConfig(val == 0x01)),
                CTRL_SWIPE_VOLUME => Some(AapEvent::SwipeVolumeConfig(val == 0x01)),
                CTRL_MIC_MODE => MicMode::from_aap_byte(val).map(AapEvent::MicMode),
                _ => Some(AapEvent::Unknown {
                    opcode,
                    raw: raw.to_vec(),
                }),
            }
        }
        OPCODE_CONVERSATION_AWARENESS_EVENT => {
            // Format: 04 00 04 00 4B 00 02 00 01 <state>
            // state 0x01/0x02 => user started speaking (duck audio)
            // state 0x08/0x09 => user stopped speaking (restore audio)
            let state_byte = payload.get(3).copied()?;
            let speaking = match state_byte {
                0x01 | 0x02 => true,
                0x08 | 0x09 => false,
                _ => return None,
            };
            Some(AapEvent::ConversationAwarenessSpeech { speaking })
        }
        OPCODE_RENAME => {
            if payload.len() < 4 || payload[0] != 0x01 {
                return None;
            }
            let len = usize::from(u16::from_le_bytes([payload[1], payload[2]]));
            let name_bytes = payload.get(3..3 + len)?;
            let name = std::str::from_utf8(name_bytes).ok()?.trim();
            if name.is_empty() || name.chars().any(char::is_control) {
                return None;
            }
            Some(AapEvent::DeviceNameChanged(name.to_string()))
        }
        OPCODE_METADATA => {
            // Extract NUL-delimited printable UTF-8 strings (device name, model, serials, FW version).
            let strings = payload
                .split(|&b| b == 0)
                .filter_map(|chunk| std::str::from_utf8(chunk).ok())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().all(|c| !c.is_control()))
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            // Empty metadata must not evict the last usable frame on service replay.
            (!strings.is_empty()).then_some(AapEvent::Metadata { strings })
        }
        _ => Some(AapEvent::Unknown {
            opcode,
            raw: raw.to_vec(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_studio_targets_round_trip_on_the_pipe() {
        for mode in [JitterBuffer::Ms30, JitterBuffer::Ms40, JitterBuffer::LowLatency,
            JitterBuffer::Balanced, JitterBuffer::Standard] {
            let payload = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<JitterBuffer>(&payload).unwrap(), mode);
        }
        assert!(serde_json::from_str::<JitterBuffer>(r#""ms50""#).is_err());
    }

    #[test]
    fn pro3_jitter_buffer_uses_control_0b_and_little_endian_milliseconds() {
        // AirPods Pro 3 (9B47), macOS spatial playback and return to idle.
        for (setting, ms) in [
            (JitterBuffer::Ms30, 30),
            (JitterBuffer::Ms40, 40),
            (JitterBuffer::LowLatency, 0x3c),
            (JitterBuffer::Balanced, 0x50),
            (JitterBuffer::Standard, 0x96),
        ] {
            let packet = setting.encode();
            assert_eq!(packet, [4, 0, 4, 0, 9, 0, 0x0b, ms, 0, 0, 0]);
            assert!(is_jitter_buffer_control(&packet));
            assert!(!is_jitter_buffer_control(&packet[..6]));
        }
        assert!(!is_jitter_buffer_control(&encode_claim_connection()));
        assert!(!is_jitter_buffer_control(&[4, 0, 4, 0, 0x0b, 0, 0x3c]));
    }

    #[test]
    fn ignores_empty_or_truncated_battery_lists() {
        let frame = [4, 0, 4, 0, 4, 0, 2, 2, 1, 98, 2, 1, 4, 1, 97, 1, 1];
        assert!(decode_aap_packet(&frame).is_some());
        for len in 6..frame.len() {
            assert_eq!(decode_aap_packet(&frame[..len]), None);
        }
        assert_eq!(decode_aap_packet(&[4, 0, 4, 0, 4, 0, 0]), None);
    }

    #[test]
    fn decodes_aap_battery_packet_with_1_percent_precision() {
        // Real AirPods Pro 2 / H2 battery notification format:
        // Right=100% discharging, Left=99% charging, Case=17% discharging
        let raw = [
            0x04, 0x00, 0x04, 0x00, 0x04, 0x00, 0x03, 0x02, 0x01, 0x64, 0x02, 0x01, 0x04, 0x01,
            0x63, 0x01, 0x01, 0x08, 0x01, 0x11, 0x02, 0x01,
        ];
        let ev = decode_aap_packet(&raw).expect("decoded battery packet");
        let AapEvent::Battery(comps) = ev else {
            panic!("expected Battery event");
        };
        assert_eq!(comps.len(), 3);
        assert_eq!(comps[0].component, AapComponent::Right);
        assert_eq!(comps[0].level, 100);
        assert_eq!(comps[0].status, AapChargeStatus::Discharging);
        assert_eq!(comps[1].component, AapComponent::Left);
        assert_eq!(comps[1].level, 99);
        assert_eq!(comps[1].status, AapChargeStatus::Charging);
        assert_eq!(comps[2].component, AapComponent::Case);
        assert_eq!(comps[2].level, 17);
        assert_eq!(comps[2].status, AapChargeStatus::Discharging);
    }

    #[test]
    fn decodes_ear_detection_and_listening_mode() {
        let ear_raw = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x02];
        assert_eq!(
            decode_aap_packet(&ear_raw),
            Some(AapEvent::EarDetection {
                primary: EarState::InEar,
                secondary: EarState::InCase,
            })
        );

        // AirPods 5 (0x2030) reports 0x03 when the secondary bud is inside the closed case
        let ear_closed_case = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x01, 0x03];
        assert_eq!(
            decode_aap_packet(&ear_closed_case),
            Some(AapEvent::EarDetection {
                primary: EarState::OutOfEar,
                secondary: EarState::InCase,
            })
        );

        let anc_cmd = encode_set_listening_mode(ListeningMode::Adaptive).unwrap();
        assert_eq!(
            anc_cmd,
            vec![
                0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x0D, 0x04, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(
            decode_aap_packet(&anc_cmd),
            Some(AapEvent::ListeningMode(ListeningMode::Adaptive))
        );
    }

    #[test]
    fn decodes_conversation_awareness_speech_events() {
        let speaking = [0x04, 0x00, 0x04, 0x00, 0x4B, 0x00, 0x02, 0x00, 0x01, 0x01];
        let silent = [0x04, 0x00, 0x04, 0x00, 0x4B, 0x00, 0x02, 0x00, 0x01, 0x09];
        assert_eq!(
            decode_aap_packet(&speaking),
            Some(AapEvent::ConversationAwarenessSpeech { speaking: true })
        );
        assert_eq!(
            decode_aap_packet(&silent),
            Some(AapEvent::ConversationAwarenessSpeech { speaking: false })
        );
    }

    #[test]
    fn encodes_and_decodes_cycle_tone_case_sounds_and_rename() {
        // Listening mode cycle requires >= 2 active modes
        assert_eq!(encode_set_listening_mode_cycle(CYCLE_ANC), None);
        assert_eq!(encode_set_listening_mode_cycle(0), None);
        let cycle = encode_set_listening_mode_cycle(CYCLE_ANC | CYCLE_TRANSPARENCY | CYCLE_ADAPTIVE)
            .expect("valid cycle mask");
        assert_eq!(
            cycle,
            vec![0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x1A, 0x0E, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            decode_aap_packet(&cycle),
            Some(AapEvent::ListeningModeCycle(0x0E))
        );

        // Tone volume matches live AirPods 5 capture `04 00 04 00 09 00 1F 50 50 00 00`
        let tone = encode_set_tone_volume(80);
        assert_eq!(
            tone,
            vec![0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x1F, 0x50, 0x50, 0x00, 0x00]
        );
        assert_eq!(decode_aap_packet(&tone), Some(AapEvent::ToneVolume(80)));
        assert_eq!(encode_set_tone_volume(5)[7], 15);
        assert_eq!(encode_set_tone_volume(150)[7], 100);

        // Case sounds
        let cs_on = encode_set_case_sounds(true);
        let cs_off = encode_set_case_sounds(false);
        assert_eq!(
            decode_aap_packet(&cs_on),
            Some(AapEvent::CaseSoundsConfig(true))
        );
        assert_eq!(
            decode_aap_packet(&cs_off),
            Some(AapEvent::CaseSoundsConfig(false))
        );

        // Rename
        assert_eq!(encode_rename_device("   "), None);
        assert_eq!(encode_rename_device("Bad\nName"), None);
        let renamed = encode_rename_device("AirPods Pro").expect("valid rename");
        assert_eq!(&renamed[..9], &[0x04, 0x00, 0x04, 0x00, 0x1A, 0x00, 0x01, 11, 0]);
        assert_eq!(
            decode_aap_packet(&renamed),
            Some(AapEvent::DeviceNameChanged("AirPods Pro".to_string()))
        );

        // Stem click speed (0x17) & hold duration (0x18)
        let cs = encode_set_click_speed(ClickSpeed::Slower);
        assert_eq!(
            cs,
            vec![0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x17, 0x01, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            decode_aap_packet(&cs),
            Some(AapEvent::ClickSpeed(ClickSpeed::Slower))
        );
        let hd = encode_set_hold_duration(HoldDuration::Shortest);
        assert_eq!(
            hd,
            vec![0x04, 0x00, 0x04, 0x00, 0x09, 0x00, 0x18, 0x02, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            decode_aap_packet(&hd),
            Some(AapEvent::HoldDuration(HoldDuration::Shortest))
        );
    }
}

#[cfg(test)]
#[test]
fn unknown_speech_event_does_not_restore_volume() {
    let unknown = [4, 0, 4, 0, 0x4B, 0, 2, 0, 1, 0xFF];
    assert!(decode_aap_packet(&unknown).is_none());
}

#[cfg(test)]
#[test]
fn invalid_mode_cannot_replace_known_anc() {
    let invalid = encode_control_command(CTRL_LISTENING_MODE, 0xff, 0, 0, 0);
    assert!(decode_aap_packet(&invalid).is_none());
}

#[cfg(test)]
#[test]
fn unknown_boolean_does_not_disable_h2() {
    for id in [CTRL_CASE_SOUNDS, CTRL_CONVERSATION_AWARENESS, CTRL_PERSONALIZED_VOLUME,
               CTRL_ONE_BUD_ANC, CTRL_SWIPE_VOLUME] {
        assert!(decode_aap_packet(&encode_control_command(id, 255, 0, 0, 0)).is_none());
        assert!(decode_aap_packet(&encode_control_command(id, 2, 0, 0, 0)).is_some());
    }
}

#[cfg(test)]
#[test]
fn invalid_percent_is_not_full_scale() {
    for id in [CTRL_ADAPTIVE_NOISE_LEVEL, CTRL_TONE_VOLUME] {
        assert!(decode_aap_packet(&encode_control_command(id, 255, 0, 0, 0)).is_none());
        assert!(decode_aap_packet(&encode_control_command(id, 100, 0, 0, 0)).is_some());
    }
}

#[cfg(test)]
#[test]
fn metadata_keeps_single_letter_name() {
    let raw = b"\x04\0\x04\0\x1d\0X\0A3439\0";
    let Some(AapEvent::Metadata { strings }) = decode_aap_packet(raw) else { panic!() };
    assert_eq!(strings, ["X", "A3439"]);
}

#[cfg(test)]
#[test]
fn empty_metadata_cannot_evict_cached_frame() {
    assert!(decode_aap_packet(&[4, 0, 4, 0, 0x1d, 0, 0, 255, 0]).is_none());
}

#[cfg(test)]
#[test]
fn cycle_requires_two_known_modes() {
    for mask in [0, 1, 2, 4, 8, 0x81] {
        let raw = encode_control_command(CTRL_LISTENING_MODE_CYCLE, mask, 0, 0, 0);
        assert!(decode_aap_packet(&raw).is_none());
    }
}

#[cfg(test)]
#[test]
fn unknown_ear_pair_is_not_removal() {
    let invalid = [4, 0, 4, 0, 6, 0, 255, 255];
    assert!(decode_aap_packet(&invalid).is_none());
    let partial = [4, 0, 4, 0, 6, 0, 0, 255];
    assert!(decode_aap_packet(&partial).is_some());
}

#[cfg(test)]
#[test]
fn unknown_battery_component_is_not_ready() {
    let raw = [4, 0, 4, 0, 4, 0, 1, 0xee, 1, 99, 2, 1];
    assert!(decode_aap_packet(&raw).is_none());
}
