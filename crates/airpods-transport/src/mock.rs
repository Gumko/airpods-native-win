use crate::{AapCommand, DeviceTransport, TransportTier};
use airpods_protocol::{
    AirPodsModel, AirPodsSnapshot, BatteryLevel, EarState, ListeningMode, PodBattery,
    TelemetrySource,
};
use std::sync::{Arc, RwLock};

pub struct MockTransport {
    state: Arc<RwLock<AirPodsSnapshot>>,
}

impl MockTransport {
    pub fn demo_airpods_5() -> Self {
        let snap = AirPodsSnapshot {
            container: None,
            device_name: "AirPods 5 (Demo)".to_string(),
            model: AirPodsModel::AirPods5Wireless,
            left: PodBattery {
                level: BatteryLevel::Percent(92),
                charging: false,
                level_cached: false,
                ear_state: EarState::InEar,
            },
            right: PodBattery {
                level: BatteryLevel::Percent(87),
                charging: false,
                level_cached: false,
                ear_state: EarState::InEar,
            },
            case_level: BatteryLevel::Percent(64),
            last_exact_case: None,
            last_wear_signal_at: None,
            last_case_signal_at: None,
            case_charging: true,
            headset_ble_estimate: false,
            case_level_cached: false,
            lid_open: false,
            ble_lid_closed_confirmed: false,
            listening_mode: ListeningMode::Adaptive,
            listening_mode_at: None,
            listening_mode_cycle: Some(0x0E),
            click_speed: Some(airpods_protocol::ClickSpeed::Default),
            hold_duration: Some(airpods_protocol::HoldDuration::Default),
            tone_volume: Some(80),
            case_sounds: Some(true),
            conversation_awareness: Some(true),
            conversation_speaking: false,
            personalized_volume: Some(true),
            adaptive_noise_level: Some(50),
            one_bud_anc: Some(true),
            swipe_volume: Some(true),
            mic_mode: Some(airpods_protocol::MicMode::Auto),
            firmware_version: Some("7B21".to_string()),
            model_number: Some("A3439".to_string()),
            case_serial: Some("DEMO00CASE".to_string()),
            left_serial: Some("DEMO00LEFT00000001".to_string()),
            right_serial: Some("DEMO00RIGHT0000002".to_string()),
            classic_connected: true,
            acl_connected_authoritative: false,
            aap_available: true,
            aap_connected: true,
            safe_mode: false,
            keepalive_suspended: false,
            last_disconnect_reason: None,
            rssi_dbm: Some(-54),
            source: TelemetrySource::AapL2cap,
            ble_packet_count: 42,
            last_ble_age_secs: Some(1),
            audio_endpoint_active: true,
            hfp_guard_blocked_count: 0,
        };
        Self {
            state: Arc::new(RwLock::new(snap)),
        }
    }
}

impl DeviceTransport for MockTransport {
    fn tier(&self) -> TransportTier {
        TransportTier::Mock
    }

    fn shared_state(&self) -> Arc<RwLock<AirPodsSnapshot>> {
        Arc::clone(&self.state)
    }

    fn send_aap_command(&self, cmd: AapCommand) -> Result<(), String> {
        let Ok(mut guard) = self.state.write() else {
            return Err("lock poisoned".to_string());
        };
        match cmd {
            AapCommand::SetListeningMode(m) => {
                guard.listening_mode = m;
                guard.listening_mode_at = Some(std::time::Instant::now());
            }
            AapCommand::SetListeningModeCycle(mask) => guard.listening_mode_cycle = Some(mask),
            AapCommand::SetClickSpeed(speed) => guard.click_speed = Some(speed),
            AapCommand::SetHoldDuration(dur) => guard.hold_duration = Some(dur),
            AapCommand::SetToneVolume(pct) => guard.tone_volume = Some(pct.clamp(15, 100)),
            AapCommand::SetCaseSounds(v) => guard.case_sounds = Some(v),
            AapCommand::RenameDevice(name) => {
                if !name.trim().is_empty() {
                    guard.device_name = name.trim().to_string();
                }
            }
            AapCommand::SetConversationAwareness(v) => guard.conversation_awareness = Some(v),
            AapCommand::SetPersonalizedVolume(v) => guard.personalized_volume = Some(v),
            AapCommand::SetAdaptiveNoiseLevel(v) => guard.adaptive_noise_level = Some(v.min(100)),
            AapCommand::SetOneBudAnc(v) => guard.one_bud_anc = Some(v),
            AapCommand::SetSwipeVolume(v) => guard.swipe_volume = Some(v),
            AapCommand::SetMicMode(m) => guard.mic_mode = Some(m),
            _ => {}
        }
        Ok(())
    }

    fn set_safe_mode(&self, enabled: bool) -> Result<(), String> {
        if let Ok(mut guard) = self.state.write() {
            guard.safe_mode = enabled;
            guard.aap_connected = !enabled;
        }
        Ok(())
    }

    fn is_aap_service_online(&self) -> bool {
        true
    }

    fn set_classic_audio_connected(&self, connect: bool) -> Result<(), String> {
        if let Ok(mut guard) = self.state.write() {
            guard.classic_connected = connect;
            guard.audio_endpoint_active = connect;
        }
        Ok(())
    }

    fn stop(&mut self) {}
}
