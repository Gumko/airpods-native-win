use std::fmt;

/// Apple Inc. Bluetooth SIG Company Identifier (`0x004C`).
pub const APPLE_VENDOR_ID: u16 = 0x004C;

/// Apple Accessory Protocol (AAP) Bluetooth Classic SDP Service UUID (L2CAP PSM `0x1001`).
pub const AAP_SERVICE_UUID: &str = "74EC2172-0BAD-4D01-8F77-997B2BE0722A";

/// Apple Unified Accessory Restore Protocol Service UUID.
pub const UARPS_SERVICE_UUID: &str = "4715650B-5E9D-4AC2-B898-A4FC0AA5DF78";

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
}

impl AirPodsModel {
    /// Resolves a Bluetooth Product ID (or little-endian BLE Proximity Pairing model ID)
    /// into a known Apple AirPods model.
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
