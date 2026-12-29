use crate::ipc_client::{AapIpcClient, BleCallback, IpcServiceStatus};
use crate::pnp::{PairedAirPodsInfo, SERVICE_CONTAINER, discover_for_telemetry};
use crate::{
    AapCommand, DeviceTransport, EventCallback, LogCallback, SnapshotCallback, TransportTier,
};
use airpods_protocol::ble::{
    APPLE_COMPANY_ID, CONTINUITY_TYPE_PROXIMITY_PAIRING, parse_apple_manufacturer_data,
    parse_proximity_pairing,
};
use airpods_protocol::{AirPodsEvent, AirPodsSnapshot, FusionConfig, TelemetryFusion};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

pub struct BleWatcherTransport {
    state: Arc<RwLock<AirPodsSnapshot>>,
    fusion: Arc<Mutex<TelemetryFusion>>,
    last_ui_notify: Arc<Mutex<Instant>>,
    on_update: SnapshotCallback,
    on_event: EventCallback,
    on_log: Option<LogCallback>,
    ipc: AapIpcClient,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl BleWatcherTransport {
    pub fn start(
        fusion_cfg: FusionConfig,
        on_update: SnapshotCallback,
        on_event: EventCallback,
        on_log: Option<LogCallback>,
    ) -> Self {
        let state = Arc::new(RwLock::new(AirPodsSnapshot::default()));
        let running = Arc::new(AtomicBool::new(true));
        let fusion = Arc::new(Mutex::new(TelemetryFusion::new(fusion_cfg)));
        let last_ui_notify = Arc::new(Mutex::new(
            Instant::now()
                .checked_sub(Duration::from_secs(5))
                .unwrap_or_else(Instant::now),
        ));

        // Connect Tier 1 Named Pipe IPC into the exact same TelemetryFusion state machine!
        let fusion_ipc = Arc::clone(&fusion);
        let shared_ipc = Arc::clone(&state);
        let on_upd_ipc = Arc::clone(&on_update);
        let on_ev_ipc = Arc::clone(&on_event);
        let notify_ipc = Arc::clone(&last_ui_notify);

        let fusion_st = Arc::clone(&fusion);
        let shared_st = Arc::clone(&state);
        let on_upd_st = Arc::clone(&on_update);
        let on_ev_st = Arc::clone(&on_event);
        let notify_st = Arc::clone(&last_ui_notify);

        let fusion_acl = Arc::clone(&fusion);
        let shared_acl = Arc::clone(&state);
        let on_upd_acl = Arc::clone(&on_update);
        let on_ev_acl = Arc::clone(&on_event);
        let notify_acl = Arc::clone(&last_ui_notify);

        let fusion_ble = Arc::clone(&fusion);
        let shared_ble = Arc::clone(&state);
        let on_upd_ble = Arc::clone(&on_update);
        let on_ev_ble = Arc::clone(&on_event);
        let notify_ble = Arc::clone(&last_ui_notify);
        let on_log_ble = on_log.clone();
        // WinRT asks Windows to scan. The proxy may see the same radio report
        // before WinRT delivers it, so feed both paths into one decoder.
        let last_sig = Mutex::new(None);
        // 2-slot dedup handles alternating Left (0x75) and Right (0x15) transmitters cleanly.
        let last_packets = Mutex::new([None::<(Vec<u8>, Instant)>, None::<(Vec<u8>, Instant)>]);
        let inventory_ready = Arc::new(AtomicBool::new(false));
        let ready = Arc::clone(&inventory_ready);
        let on_ble: BleCallback = Arc::new(move |rssi, bytes| {
            if !ready.load(Ordering::Acquire) {
                return;
            }
            let now = Instant::now();
            for tlv in parse_apple_manufacturer_data(bytes) {
                if tlv.msg_type != CONTINUITY_TYPE_PROXIMITY_PAIRING {
                    continue;
                }
                let Some(pkt) = parse_proximity_pairing(tlv.value) else {
                    continue;
                };
                if let Ok(mut f) = fusion_ble.lock() {
                    if let Ok(mut slots) = last_packets.lock() {
                        if slots.iter().any(|slot| {
                            slot.as_ref().is_some_and(|(prev, when)| {
                                prev.as_slice() == tlv.value
                                    && now.saturating_duration_since(*when)
                                        < Duration::from_millis(80)
                            })
                        }) {
                            continue;
                        }
                        let target_idx = if let Some(idx) = slots.iter().position(|slot| {
                            slot.as_ref()
                                .is_some_and(|(prev, _)| prev.as_slice() == tlv.value)
                        }) {
                            idx
                        } else {
                            match (&slots[0], &slots[1]) {
                                (None, _) => 0,
                                (_, None) => 1,
                                (Some((_, t0)), Some((_, t1))) => usize::from(*t1 < *t0),
                            }
                        };
                        slots[target_idx] = Some((tlv.value.to_vec(), now));
                    }
                    if let Some(events) = f.ingest_ble(&pkt, rssi, now) {
                        if let Some(log_fn) = on_log_ble.as_ref()
                            && let Ok(mut prev) = last_sig.lock()
                        {
                            // Normalize away Left (0x75) vs Right (0x15) transmitter alternation.
                            let sig = (
                                pkt.model.product_id(),
                                (pkt.case_battery != airpods_protocol::BatteryLevel::Unknown)
                                    .then_some(pkt.lid_open),
                                (pkt.lid_byte & 0x08) != 0,
                                pkt.left_in_ear,
                                pkt.right_in_ear,
                                pkt.left_in_case,
                                pkt.right_in_case,
                                pkt.left_charging,
                                pkt.right_charging,
                            );
                            if *prev != Some(sig) {
                                *prev = Some(sig);
                                let lid = match sig.1 {
                                    Some(true) => "open",
                                    Some(false) => "closed",
                                    None => "unknown",
                                };
                                log_fn(format!(
                                    "BLE 0x{:04X} rssi={rssi} lid={lid} cnt={} status=0x{:02X}",
                                    pkt.model.product_id(),
                                    pkt.lid_open_counter,
                                    pkt.status_byte
                                ));
                            }
                        }
                        publish(
                            &f,
                            &shared_ble,
                            &notify_ble,
                            &on_upd_ble,
                            &on_ev_ble,
                            events,
                        );
                    }
                }
            }
        });

        let forwards_ble = Arc::new(AtomicBool::new(false));
        let supports_ble = Arc::clone(&forwards_ble);
        // Encodes Option<bool>: 0 = None, 1 = Some(false), 2 = Some(true).
        let le_scan_state = Arc::new(AtomicU8::new(0));
        let le_scan_st = Arc::clone(&le_scan_state);
        let ipc = AapIpcClient::start(
            Arc::new(move |aap_ev| {
                if let Ok(mut f) = fusion_ipc.lock() {
                    let events = f.ingest_aap_event(&aap_ev, Instant::now());
                    publish(
                        &f,
                        &shared_ipc,
                        &notify_ipc,
                        &on_upd_ipc,
                        &on_ev_ipc,
                        events,
                    );
                }
            }),
            Arc::new(move |st: IpcServiceStatus| {
                supports_ble.store(st.forwards_ble, Ordering::Relaxed);
                le_scan_st.store(encode_opt_bool(st.le_scan_enabled), Ordering::Relaxed);
                if let Ok(mut f) = fusion_st.lock() {
                    if st.service_online {
                        *SERVICE_CONTAINER.lock().unwrap() = st.container;
                        if let Some(id) = st.container {
                            f.select_container(id, st.product_id);
                        }
                    }
                    let events = f.set_ipc_status(
                        st.service_online,
                        st.acl_connected,
                        st.aap_connected,
                        st.safe_mode,
                        st.last_disconnect_reason,
                        Instant::now(),
                    );
                    publish(&f, &shared_st, &notify_st, &on_upd_st, &on_ev_st, events);
                }
            }),
            Arc::clone(&on_ble),
            Arc::new(move || {
                if let Ok(mut f) = fusion_acl.lock() {
                    let events = f.on_incoming_acl();
                    publish(
                        &f,
                        &shared_acl,
                        &notify_acl,
                        &on_upd_acl,
                        &on_ev_acl,
                        events,
                    );
                }
            }),
            on_log.clone(),
        );

        let state_bg = Arc::clone(&state);
        let fusion_bg = Arc::clone(&fusion);
        let notify_bg = Arc::clone(&last_ui_notify);
        let upd_bg = Arc::clone(&on_update);
        let ev_bg = Arc::clone(&on_event);
        let log_bg = on_log.clone();
        let running_bg = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("airpods-ble-transport".to_string())
            .spawn(move || {
                run_ble_loop(
                    fusion_bg,
                    inventory_ready,
                    state_bg,
                    notify_bg,
                    running_bg,
                    forwards_ble,
                    le_scan_state,
                    on_ble,
                    upd_bg,
                    ev_bg,
                    log_bg,
                );
            })
            .ok();

        Self {
            state,
            fusion,
            last_ui_notify,
            on_update,
            on_event,
            on_log,
            ipc,
            running,
            worker,
        }
    }
}

impl DeviceTransport for BleWatcherTransport {
    fn tier(&self) -> TransportTier {
        if self.ipc.is_aap_connected() {
            TransportTier::UsbIpHci
        } else {
            TransportTier::BleOnly
        }
    }

    fn shared_state(&self) -> Arc<RwLock<AirPodsSnapshot>> {
        Arc::clone(&self.state)
    }

    fn send_aap_command(&self, cmd: AapCommand) -> Result<(), String> {
        let optimistic = optimistic_aap_event(&cmd);
        let log_tx = optimistic.is_some();
        let label = log_tx.then(|| match &cmd {
            AapCommand::RenameDevice(_) => "AAP TX: RenameDevice".to_string(),
            _ => format!("AAP TX: {cmd:?}"),
        });
        self.ipc.send_aap_command(cmd)?;
        if let Some(msg) = label
            && let Some(log) = self.on_log.as_ref()
        {
            log(msg);
        }
        // AirPods H2 apply 0x09 config writes silently without echoing a notification back until
        // the next AAP subscription; mirror accepted writes into local fusion state immediately.
        if let Some(ev) = optimistic
            && let Ok(mut f) = self.fusion.lock()
        {
            let events = f.ingest_aap_event(&ev, Instant::now());
            publish(
                &f,
                &self.state,
                &self.last_ui_notify,
                &self.on_update,
                &self.on_event,
                events,
            );
        }
        Ok(())
    }

    fn set_safe_mode(&self, enabled: bool) -> Result<(), String> {
        self.ipc.set_safe_mode(enabled)
    }

    fn is_aap_service_online(&self) -> bool {
        self.ipc.is_service_online()
    }

    fn can_switch_device(&self) -> bool {
        self.ipc.can_switch_device()
    }

    fn adopt_device(&self, pair: &PairedAirPodsInfo, via_proxy: bool) -> bool {
        let Some(id) = pair.container else { return false };
        let Ok(mut f) = self.fusion.lock() else { return false };
        {
            let mut pinned = SERVICE_CONTAINER.lock().unwrap();
            if (via_proxy || self.ipc.is_service_online()) && *pinned != Some(id) {
                return false;
            }
            *pinned = Some(id);
        }
        f.select_container(id, pair.link_product_id());
        f.select_device(pair.bt_address, Some(id));
        let events = f.update_pnp(
            Some(pair.name.clone()), pair.product_id, pair.classic_connected, pair.aap_service_present,
        );
        publish(&f, &self.state, &self.last_ui_notify, &self.on_update, &self.on_event, events);
        true
    }

    fn set_classic_audio_connected(&self, _connect: bool) -> Result<(), String> {
        Err("Use airpods_audio::connect_or_disconnect_airpods_audio".to_string())
    }

    fn stop(&mut self) {
        self.ipc.stop();
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BleWatcherTransport {
    fn drop(&mut self) {
        self.stop();
    }
}

fn optimistic_aap_event(cmd: &AapCommand) -> Option<airpods_protocol::AapEvent> {
    use airpods_protocol::AapEvent;
    match cmd {
        AapCommand::SetListeningModeCycle(mask) => {
            let clean = *mask & airpods_protocol::aap::CYCLE_ALL_MASK;
            (clean.count_ones() >= 2).then_some(AapEvent::ListeningModeCycle(clean))
        }
        AapCommand::SetClickSpeed(speed) => Some(AapEvent::ClickSpeed(*speed)),
        AapCommand::SetHoldDuration(dur) => Some(AapEvent::HoldDuration(*dur)),
        AapCommand::SetToneVolume(pct) => Some(AapEvent::ToneVolume((*pct).clamp(15, 100))),
        AapCommand::SetCaseSounds(on) => Some(AapEvent::CaseSoundsConfig(*on)),
        AapCommand::RenameDevice(name) => {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then(|| AapEvent::DeviceNameChanged(trimmed.to_string()))
        }
        AapCommand::SetConversationAwareness(on) => Some(AapEvent::ConversationAwarenessConfig(*on)),
        AapCommand::SetPersonalizedVolume(on) => Some(AapEvent::PersonalizedVolumeConfig(*on)),
        AapCommand::SetAdaptiveNoiseLevel(lvl) => Some(AapEvent::AdaptiveNoiseLevel((*lvl).min(100))),
        AapCommand::SetOneBudAnc(on) => Some(AapEvent::OneBudAncConfig(*on)),
        AapCommand::SetSwipeVolume(on) => Some(AapEvent::SwipeVolumeConfig(*on)),
        AapCommand::SetMicMode(mode) => Some(AapEvent::MicMode(*mode)),
        AapCommand::SetListeningMode(_) | AapCommand::SetHeadGestures(_) => None,
    }
}

fn encode_opt_bool(v: Option<bool>) -> u8 {
    match v {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

fn decode_opt_bool(v: u8) -> Option<bool> {
    match v {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

pub(crate) fn compute_need_ble_fallback(
    s: &AirPodsSnapshot,
    forwards_ble: bool,
    winrt_scanning: bool,
) -> bool {
    // Pause active OS BLE device discovery while both buds are worn in ears (empty case)
    // so 100% of 2.4 GHz radio airtime goes to A2DP audio. Keep running when disconnected,
    // both in case, or wearing 1 bud (to detect case lid open/close).
    forwards_ble && !winrt_scanning && !s.safe_mode && !(s.aap_connected && s.both_in_ear())
}

fn publish(
    fusion: &TelemetryFusion,
    shared: &Arc<RwLock<AirPodsSnapshot>>,
    last_ui_notify: &Mutex<Instant>,
    on_update: &SnapshotCallback,
    on_event: &EventCallback,
    events: Vec<AirPodsEvent>,
) {
    let now = Instant::now();
    let snap = fusion.snapshot(now);
    let (semantic_changed, telemetry_changed, idle_stale) = if let Ok(mut guard) = shared.write() {
        let sem = !guard.semantic_eq(&snap);
        let tel = *guard != snap;
        let idle = !snap.is_actively_linked()
            && snap.last_ble_age_secs.is_some_and(|age| age > 45);
        *guard = snap;
        (sem, tel, idle)
    } else {
        (false, false, false)
    };

    for ev in events {
        on_event(ev);
    }

    let should_notify = if semantic_changed {
        if let Ok(mut last) = last_ui_notify.lock() {
            *last = now;
        }
        true
    } else if telemetry_changed && !idle_stale {
        if let Ok(mut last) = last_ui_notify.lock() {
            if now.saturating_duration_since(*last) >= Duration::from_secs(1) {
                *last = now;
                true
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    };

    if should_notify {
        on_update();
    }
}

fn create_and_start_ble_watcher(
    on_ble: &BleCallback,
) -> Option<(BluetoothLEAdvertisementWatcher, EventRegistrationToken)> {
    let w = BluetoothLEAdvertisementWatcher::new().ok()?;
    // Passive mode + 0ms SamplingInterval avoids SCAN_REQ round-trip throttling on Qualcomm BT
    // because Apple Continuity 0x004C Proximity Pairing lives in the primary ADV PDU.
    let _ = w.SetScanningMode(BluetoothLEScanningMode::Passive);
    if let Ok(sig) = w.SignalStrengthFilter() {
        // None disables Windows BLE sampling throttling so every advertisement is delivered immediately.
        let _ = sig.SetSamplingInterval(None);
    }
    let on_ble = Arc::clone(on_ble);
    let tok = w
        .Received(&TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_sender, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };
            let Ok(mfg_list) = adv.ManufacturerData() else {
                return Ok(());
            };
            let count = mfg_list.Size().unwrap_or(0);
            for i in 0..count {
                let Ok(item) = mfg_list.GetAt(i) else {
                    continue;
                };
                if item.CompanyId().unwrap_or(0) != APPLE_COMPANY_ID {
                    continue;
                }
                let Ok(buf) = item.Data() else {
                    continue;
                };
                let len = buf.Length().unwrap_or(0) as usize;
                if len < 10 {
                    continue;
                }
                let Ok(reader) = DataReader::FromBuffer(&buf) else {
                    continue;
                };
                let mut bytes = vec![0u8; len];
                if reader.ReadBytes(&mut bytes).is_err() {
                    continue;
                }

                on_ble(rssi, &bytes);
            }
            Ok(())
        }))
        .ok()?;

    if w.Start().is_err() {
        let _ = w.RemoveReceived(tok);
        return None;
    }
    Some((w, tok))
}

fn stop_ble_watcher(slot: &mut Option<(BluetoothLEAdvertisementWatcher, EventRegistrationToken)>) {
    if let Some((w, tok)) = slot.take() {
        let _ = w.Stop();
        let _ = w.RemoveReceived(tok);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ble_loop(
    fusion: Arc<Mutex<TelemetryFusion>>,
    inventory_ready: Arc<AtomicBool>,
    shared: Arc<RwLock<AirPodsSnapshot>>,
    last_ui_notify: Arc<Mutex<Instant>>,
    running: Arc<AtomicBool>,
    forwards_ble: Arc<AtomicBool>,
    le_scan_state: Arc<AtomicU8>,
    on_ble: BleCallback,
    on_update: SnapshotCallback,
    on_event: EventCallback,
    on_log: Option<LogCallback>,
) {
    let runtime = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(err) = &runtime
        && let Some(log) = &on_log
    {
        log(format!("BLE WinRT initialization failed: {err}"));
    }

    // IPC can already forward advertisements while the initial inventory runs.
    let refresh_pair = || {
        let (pair, models) = discover_for_telemetry();
        let Ok(mut f) = fusion.lock() else { return };
        for (pid, container) in models {
            f.note_paired_model(pid, container);
        }
        let events = if let Some(info) = pair {
            // A switch may have completed while SetupDi was enumerating.
            if SERVICE_CONTAINER.lock().unwrap().is_some_and(|id| Some(id) != info.container) {
                return;
            }
            f.select_device(info.bt_address, info.container);
            f.update_pnp(Some(info.name), info.product_id, info.classic_connected, info.aap_service_present)
        } else {
            f.update_pnp(None, None, false, false)
        };
        publish(&f, &shared, &last_ui_notify, &on_update, &on_event, events);
    };
    refresh_pair();
    inventory_ready.store(true, Ordering::Release);

    let mut watcher = create_and_start_ble_watcher(&on_ble);
    let mut fallback = crate::ble_fallback::BleFallback::default();
    let mut last_recreate_at = Instant::now();
    let mut backoff = Duration::from_secs(2);
    let mut previous_status = None;
    let mut last_started = false;
    let mut ticks = 0u32;
    while running.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(50));
        ticks = ticks.wrapping_add(1);
        let fwd_ble = forwards_ble.load(Ordering::Relaxed);
        if ticks.is_multiple_of(40) {
            let status = watcher.as_ref().and_then(|(w, _)| w.Status().ok());
            last_started = status == Some(BluetoothLEAdvertisementWatcherStatus::Started);
            if previous_status != Some(status) {
                if let Some(log) = &on_log {
                    log(format!(
                        "BLE watcher status={status:?}, scanning={last_started}"
                    ));
                }
                previous_status = Some(status);
            }
            if last_started {
                backoff = Duration::from_secs(2);
            } else if last_recreate_at.elapsed() >= backoff {
                // A connected IPC client doesn't imply LE scanning. The HCI proxy
                // only sees advertisements when Windows enables scanning.
                stop_ble_watcher(&mut watcher);
                watcher = create_and_start_ble_watcher(&on_ble);
                last_recreate_at = Instant::now();
                let max_backoff = if fwd_ble {
                    Duration::from_secs(60)
                } else {
                    Duration::from_secs(12)
                };
                backoff = (backoff * 2).min(max_backoff);
            }
        }

        // Poll PnP every 500 ms during teardown (classic_connected=true while aap_connected=false)
        // so Tier 0 disconnect doesn't lag up to 2 s behind AAP closing.
        let fast_pnp = shared
            .read()
            .is_ok_and(|s| s.classic_connected && !s.aap_connected);
        if ticks.is_multiple_of(40) || (fast_pnp && ticks.is_multiple_of(10)) {
            refresh_pair();
        }

        // Listen through teardown and as soon as neither bud is worn.
        // BleFallback handles hysteresis and LE scan recycling.
        let need_ble_fallback = shared
            .read()
            .is_ok_and(|s| compute_need_ble_fallback(&s, fwd_ble, last_started));
        let le_scan_enabled = decode_opt_bool(le_scan_state.load(Ordering::Relaxed));
        fallback.update(need_ble_fallback, le_scan_enabled, on_log.as_ref());
    }

    drop(fallback);
    stop_ble_watcher(&mut watcher);
    if runtime.is_ok() {
        unsafe { RoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use airpods_protocol::EarState;
    use super::*;

    #[test]
    fn ble_fallback_stays_on_during_teardown_even_if_pnp_lags() {
        // Teardown state: aap_connected just dropped false, reset_sensor_session cleared charging,
        // while SetupDi PnP still reports classic_connected = true!
        let mut s = AirPodsSnapshot {
            classic_connected: true,
            aap_connected: false,
            ..Default::default()
        };
        assert!(compute_need_ble_fallback(&s, true, false));

        // Keep receiving lid edges when wearing 1 bud, but pause while wearing both buds
        // so active BLE discovery never competes with stereo A2DP playback.
        s.aap_connected = true;
        s.left.ear_state = EarState::InEar;
        assert!(compute_need_ble_fallback(&s, true, false));
        s.right.ear_state = EarState::InEar;
        assert!(!compute_need_ble_fallback(&s, true, false));

        // Connected with both buds charging in case -> fallback needed for lid-close BLE.
        s.left.ear_state = EarState::InCase;
        s.right.ear_state = EarState::InCase;
        assert!(compute_need_ble_fallback(&s, true, false));
        s.left.charging = true;
        s.right.charging = true;
        assert!(compute_need_ble_fallback(&s, true, false));

        // Safe Mode or active WinRT scanner disables fallback.
        s.safe_mode = true;
        assert!(!compute_need_ble_fallback(&s, true, false));
        s.safe_mode = false;
        assert!(!compute_need_ble_fallback(&s, true, true));
    }

    #[test]
    fn optimistic_aap_event_mirrors_non_echoing_h2_config_writes() {
        use airpods_protocol::{AapEvent, ListeningMode, MicMode};
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetOneBudAnc(true)),
            Some(AapEvent::OneBudAncConfig(true))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetConversationAwareness(false)),
            Some(AapEvent::ConversationAwarenessConfig(false))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetPersonalizedVolume(true)),
            Some(AapEvent::PersonalizedVolumeConfig(true))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetSwipeVolume(false)),
            Some(AapEvent::SwipeVolumeConfig(false))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetAdaptiveNoiseLevel(75)),
            Some(AapEvent::AdaptiveNoiseLevel(75))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetMicMode(MicMode::AlwaysLeft)),
            Some(AapEvent::MicMode(MicMode::AlwaysLeft))
        );
        assert_eq!(
            optimistic_aap_event(&AapCommand::SetListeningMode(ListeningMode::Adaptive)),
            None
        );
    }
}
