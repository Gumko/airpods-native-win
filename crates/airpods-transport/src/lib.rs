mod ble_fallback;
pub mod ble_watcher;
pub mod ipc_client;
pub mod mock;
pub mod pnp;

use airpods_protocol::{
    AirPodsEvent, AirPodsSnapshot, ClickSpeed, HoldDuration, ListeningMode, MicMode,
};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportTier {
    /// Pure user-mode BLE Continuity + Windows PnP (zero drivers, Secure Boot & anti-cheat safe).
    BleOnly,
    /// Phase 2: WinUSB + Microsoft-signed usbip-win2 HCI proxy service over Named Pipe IPC.
    UsbIpHci,
    /// Optional Phase 6: Kernel KMDF L2CAP bridge driver.
    KernelBridge,
    /// Deterministic mock backend for UI testing.
    Mock,
}

/// Outbound AAP control commands (wired to Tier 1 HCI service in Phase 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AapCommand {
    SetListeningMode(ListeningMode),
    SetListeningModeCycle(u8),
    SetClickSpeed(ClickSpeed),
    SetHoldDuration(HoldDuration),
    SetToneVolume(u8),
    SetConversationAwareness(bool),
    SetPersonalizedVolume(bool),
    SetAdaptiveNoiseLevel(u8),
    SetOneBudAnc(bool),
    SetSwipeVolume(bool),
    SetMicMode(MicMode),
    SetCaseSounds(bool),
    SetHeadGestures(bool),
    RenameDevice(String),
}

pub type SnapshotCallback = Arc<dyn Fn() + Send + Sync>;
pub type EventCallback = Arc<dyn Fn(AirPodsEvent) + Send + Sync>;
pub type LogCallback = Arc<dyn Fn(String) + Send + Sync>;

pub trait DeviceTransport: Send {
    fn tier(&self) -> TransportTier;
    fn shared_state(&self) -> Arc<RwLock<AirPodsSnapshot>>;
    fn send_aap_command(&self, cmd: AapCommand) -> Result<(), String>;
    fn set_safe_mode(&self, enabled: bool) -> Result<(), String>;
    fn is_aap_service_online(&self) -> bool;
    fn can_switch_device(&self) -> bool { false }
    /// Pin the selected device for local discovery. An online proxy must
    /// acknowledge its own selection before this can succeed.
    fn adopt_device(&self, _pair: &pnp::PairedAirPodsInfo, _via_proxy: bool) -> bool {
        false
    }
    fn set_classic_audio_connected(&self, connect: bool) -> Result<(), String>;
    fn stop(&mut self);
}
