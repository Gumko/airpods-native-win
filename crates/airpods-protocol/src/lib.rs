pub mod aap;
pub mod ble;
pub mod ipc;
pub mod models;
pub mod remotehid;
pub mod state;
pub mod studio;

pub use aap::{
    AAP_HEADER, AAP_L2CAP_PSM, AapBatteryComponent, AapChargeStatus, AapComponent, AapEvent,
    ClickSpeed, HoldDuration, MicMode, decode_aap_packet,
};
pub use ble::{
    APPLE_COMPANY_ID, ContinuityTlv, ProximityPairingPacket, parse_apple_manufacturer_data,
    parse_proximity_pairing,
};
pub use ipc::{AAP_IPC_PIPE_NAME, ClientToService, ServiceToClient, decode_hex, encode_hex_compact};
pub use models::{AirPodsCapabilities, AirPodsModel, MotionTransport};
pub use state::{
    AirPodsEvent, AirPodsSnapshot, BatteryLevel, EarState, FusionConfig, ListeningMode, PodBattery,
    TelemetryFusion, TelemetrySource,
};
