use std::fmt;

/// Apple Inc. Bluetooth SIG Company Identifier (`0x004C`).
pub const APPLE_VENDOR_ID: u16 = 0x004C;

/// Apple Accessory Protocol (AAP) Bluetooth Classic SDP Service UUID (L2CAP PSM `0x1001`).
pub const AAP_SERVICE_UUID: &str = "74EC2172-0BAD-4D01-8F77-997B2BE0722A";

/// Apple Unified Accessory Restore Protocol Service UUID.
pub const UARPS_SERVICE_UUID: &str = "4715650B-5E9D-4AC2-B898-A4FC0AA5DF78";

/// How the accessory exposes its RTBuddy/IMU fused-motion sensor stream over AAP `0x17`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionTransport {
    /// Newer AirPods (AirPods 4/5, Pro 2/Pro 3): protobuf SensorDataWX frames on descriptor `0x1000`.
    SensorDataWx,
    /// Legacy RemoteHID (Beats Solo 4, AirPods 3 family): HID-over-AACP frames on descriptor `0x0800`.
    RemoteHid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AirPodsModel {
    AirPods1,
    AirPods2,
    AirPods3,
    AirPods4,
    AirPods4Anc,
    AirPods5,
    AirPods5Wireless,
    AirPodsPro1,
    AirPodsPro2Lightning,
    AirPodsPro2UsbC,
    AirPodsPro3,
    AirPodsMaxLightning,
    AirPodsMaxUsbC,
    AirPodsMax2,
    /// Beats Solo 4 on-ear headphones (Apple H2/Beats accessory, Bluetooth PID `0x2025`).
    BeatsSolo4,
    Unknown(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AirPodsCapabilities {
    pub has_case: bool,
    pub has_case_speaker: bool,
    pub is_over_ear: bool,
    pub has_anc: bool,
    pub has_transparency: bool,
    pub has_adaptive_audio: bool,
    pub has_conversation_awareness: bool,
    pub has_personalized_volume: bool,
    pub has_swipe_volume: bool,
    pub has_head_gestures: bool,
    /// Ear/head wear detection (AirPods in-ear sensors or AirPods Max head detection).
    pub has_ear_detection: bool,
    /// Native AAC-ELD stereo `0x58` microphone stream.
    pub has_hd_mic: bool,
    /// BLE Continuity `0x07` proximity adverts carry battery/lid/wear telemetry.
    pub has_ble_telemetry: bool,
    /// Accessory exposes a fused-motion sensor usable by Studio.
    pub has_head_tracking: bool,
    /// Stem click-speed / hold-duration / mode-cycle controls (AAP `0x17`/`0x18`/`0x1A`).
    pub has_stem_controls: bool,
    /// System chime / tone loudness control (AAP `0x1F`).
    pub has_tone_volume: bool,
    pub motion_transport: MotionTransport,
}

impl AirPodsModel {
    /// Resolves a Bluetooth Product ID (or little-endian BLE Proximity Pairing model ID)
    /// into a known Apple AirPods/Beats model.
    pub const fn from_product_id(pid: u16) -> Self {
        match pid {
            0x2002 => Self::AirPods1,
            0x200F => Self::AirPods2,
            0x2013 => Self::AirPods3,
            0x2019 => Self::AirPods4,
            0x201B => Self::AirPods4Anc,
            0x2036 => Self::AirPods5,
            0x2030 => Self::AirPods5Wireless,
            0x200E => Self::AirPodsPro1,
            0x2014 => Self::AirPodsPro2Lightning,
            0x2024 => Self::AirPodsPro2UsbC,
            0x2027 => Self::AirPodsPro3,
            0x200A => Self::AirPodsMaxLightning,
            0x201F => Self::AirPodsMaxUsbC,
            0x202D => Self::AirPodsMax2,
            0x2025 => Self::BeatsSolo4,
            other => Self::Unknown(other),
        }
    }

    pub const fn product_id(self) -> u16 {
        match self {
            Self::AirPods1 => 0x2002,
            Self::AirPods2 => 0x200F,
            Self::AirPods3 => 0x2013,
            Self::AirPods4 => 0x2019,
            Self::AirPods4Anc => 0x201B,
            Self::AirPods5 => 0x2036,
            Self::AirPods5Wireless => 0x2030,
            Self::AirPodsPro1 => 0x200E,
            Self::AirPodsPro2Lightning => 0x2014,
            Self::AirPodsPro2UsbC => 0x2024,
            Self::AirPodsPro3 => 0x2027,
            Self::AirPodsMaxLightning => 0x200A,
            Self::AirPodsMaxUsbC => 0x201F,
            Self::AirPodsMax2 => 0x202D,
            Self::BeatsSolo4 => 0x2025,
            Self::Unknown(pid) => pid,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AirPods1 => "AirPods (1st gen)",
            Self::AirPods2 => "AirPods (2nd gen)",
            Self::AirPods3 => "AirPods (3rd gen)",
            Self::AirPods4 => "AirPods 4",
            Self::AirPods4Anc => "AirPods 4 (ANC)",
            Self::AirPods5 => "AirPods 5",
            Self::AirPods5Wireless => "AirPods 5 (Wireless Case)",
            Self::AirPodsPro1 => "AirPods Pro",
            Self::AirPodsPro2Lightning => "AirPods Pro 2 (Lightning)",
            Self::AirPodsPro2UsbC => "AirPods Pro 2 (USB-C)",
            Self::AirPodsPro3 => "AirPods Pro 3",
            Self::AirPodsMaxLightning => "AirPods Max (Lightning)",
            Self::AirPodsMaxUsbC => "AirPods Max (USB-C)",
            Self::AirPodsMax2 => "AirPods Max 2",
            Self::BeatsSolo4 => "Beats Solo 4",
            Self::Unknown(_) => "Unknown Apple Audio",
        }
    }

    pub const fn is_known(self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    pub const fn capabilities(self) -> AirPodsCapabilities {
        match self {
            Self::AirPods1 | Self::AirPods2 | Self::AirPods3 | Self::AirPods4 => {
                AirPodsCapabilities {
                    has_case: true,
                    has_case_speaker: false,
                    is_over_ear: false,
                    has_anc: false,
                    has_transparency: false,
                    has_adaptive_audio: false,
                    has_conversation_awareness: false,
                    has_personalized_volume: false,
                    has_swipe_volume: false,
                    has_head_gestures: matches!(self, Self::AirPods4),
                    has_ear_detection: true,
                    has_hd_mic: true,
                    has_ble_telemetry: true,
                    has_head_tracking: true,
                    has_stem_controls: true,
                    has_tone_volume: true,
                    motion_transport: MotionTransport::SensorDataWx,
                }
            }
            Self::AirPods4Anc => AirPodsCapabilities {
                has_case: true,
                has_case_speaker: true,
                is_over_ear: false,
                has_anc: true,
                has_transparency: true,
                has_adaptive_audio: true,
                has_conversation_awareness: true,
                has_personalized_volume: true,
                has_swipe_volume: false,
                has_head_gestures: true,
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
            Self::AirPods5 => AirPodsCapabilities {
                has_case: true,
                has_case_speaker: false,
                is_over_ear: false,
                has_anc: true,
                has_transparency: true,
                has_adaptive_audio: true,
                has_conversation_awareness: true,
                has_personalized_volume: true,
                has_swipe_volume: false,
                has_head_gestures: true,
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
            Self::AirPods5Wireless => AirPodsCapabilities {
                has_case: true,
                has_case_speaker: true,
                is_over_ear: false,
                has_anc: true,
                has_transparency: true,
                has_adaptive_audio: true,
                has_conversation_awareness: true,
                has_personalized_volume: true,
                has_swipe_volume: true,
                has_head_gestures: true,
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
            Self::AirPodsPro1 => AirPodsCapabilities {
                has_case: true,
                has_case_speaker: false,
                is_over_ear: false,
                has_anc: true,
                has_transparency: true,
                has_adaptive_audio: false,
                has_conversation_awareness: false,
                has_personalized_volume: false,
                has_swipe_volume: false,
                has_head_gestures: false,
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
            Self::AirPodsPro2Lightning | Self::AirPodsPro2UsbC | Self::AirPodsPro3 => {
                AirPodsCapabilities {
                    has_case: true,
                    has_case_speaker: true,
                    is_over_ear: false,
                    has_anc: true,
                    has_transparency: true,
                    has_adaptive_audio: true,
                    has_conversation_awareness: true,
                    has_personalized_volume: true,
                    has_swipe_volume: true,
                    has_head_gestures: true,
                    has_ear_detection: true,
                    has_hd_mic: true,
                    has_ble_telemetry: true,
                    has_head_tracking: true,
                    has_stem_controls: true,
                    has_tone_volume: true,
                    motion_transport: MotionTransport::SensorDataWx,
                }
            }
            Self::AirPodsMaxLightning | Self::AirPodsMaxUsbC | Self::AirPodsMax2 => AirPodsCapabilities {
                has_case: false,
                has_case_speaker: false,
                is_over_ear: true,
                has_anc: true,
                has_transparency: true,
                has_adaptive_audio: matches!(self, Self::AirPodsMax2),
                has_conversation_awareness: matches!(self, Self::AirPodsMax2),
                has_personalized_volume: matches!(self, Self::AirPodsMax2),
                has_swipe_volume: false,
                has_head_gestures: matches!(self, Self::AirPodsMax2),
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
            Self::BeatsSolo4 => AirPodsCapabilities {
                has_case: false,
                has_case_speaker: false,
                is_over_ear: true,
                has_anc: false,
                has_transparency: false,
                has_adaptive_audio: false,
                has_conversation_awareness: false,
                has_personalized_volume: false,
                has_swipe_volume: false,
                has_head_gestures: false,
                has_ear_detection: false,
                has_hd_mic: false,
                has_ble_telemetry: false,
                has_head_tracking: true,
                has_stem_controls: false,
                has_tone_volume: false,
                motion_transport: MotionTransport::RemoteHid,
            },
            Self::Unknown(_) => AirPodsCapabilities {
                has_case: true,
                has_case_speaker: false,
                is_over_ear: false,
                has_anc: false,
                has_transparency: false,
                has_adaptive_audio: false,
                has_conversation_awareness: false,
                has_personalized_volume: false,
                has_swipe_volume: false,
                has_head_gestures: false,
                has_ear_detection: true,
                has_hd_mic: true,
                has_ble_telemetry: true,
                has_head_tracking: true,
                has_stem_controls: true,
                has_tone_volume: true,
                motion_transport: MotionTransport::SensorDataWx,
            },
        }
    }
}

impl fmt::Display for AirPodsModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(pid) => write!(f, "Unknown Apple Audio (0x{pid:04X})"),
            _ => write!(f, "{} (0x{:04X})", self.display_name(), self.product_id()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_solo4_pid_and_capabilities() {
        let m = AirPodsModel::from_product_id(0x2025);
        assert_eq!(m, AirPodsModel::BeatsSolo4);
        assert_eq!(m.product_id(), 0x2025);
        assert_eq!(m.display_name(), "Beats Solo 4");
        assert!(m.is_known());
        let caps = m.capabilities();
        assert!(!caps.has_case);
        assert!(caps.is_over_ear);
        assert!(!caps.has_anc);
        assert!(!caps.has_ear_detection);
        assert!(!caps.has_hd_mic);
        assert!(!caps.has_ble_telemetry);
        assert!(caps.has_head_tracking);
        assert_eq!(caps.motion_transport, MotionTransport::RemoteHid);
        assert!(!caps.has_stem_controls);
        assert!(!caps.has_tone_volume);
    }
}
