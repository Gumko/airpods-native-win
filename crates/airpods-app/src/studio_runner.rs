//! Native Rust AirPods Studio runtime (runs inside `airpods.exe` with zero Python/Tkinter).
//!
//! Master-switch architecture:
//! - When Studio is OFF (`StudioPhase::Idle`), no pipe or audio handles exist and UI controls stay locked.
//! - When Studio is ON (`StudioPhase::Running`), individual features (`HD Mic`, `Head Tracking`,
//!   `OpenTrack`, `OSC`, `Spatial`, `Noise Gate + AGC`, `Mute`, `Spatial Width`) toggle live in real time.
//! - `HD Mic` is completely optional and OFF by default so users with an external PC microphone
//!   spend 0% extra AirPods battery on `0x58` uplink.

use airpods_audio::studio::{
    AacEldDecoder, DriftRingBuffer, SPATIAL_CAPACITY, SPATIAL_TARGET_FILL, SpatialParams,
    VOICE_CAPACITY, VOICE_TARGET_FILL, VoiceProcessor, WasapiCaptureWorker, WasapiRenderWorker,
    find_wasapi_endpoint_id, reset_a2dp_after_mic,
};
use airpods_audio::{enforce_hd_mic_route, query_audio_status};
use airpods_protocol::studio::{
    AAP_MIC_HEADER, HeadPose, HeadTracker, MotionRecord, OPENTRACK_DEFAULT_ADDR, OSC_DEFAULT_ADDR,
    encode_opentrack_udp, encode_osc_ypr, parse_aac_eld_access_units, parse_rtbuddy_motion_records,
};
use airpods_protocol::{AirPodsSnapshot, ServiceToClient, decode_hex};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioDesired {
    pub mic: bool,
    pub clean: bool,
    pub tracking: bool,
    pub opentrack: bool,
    pub osc: bool,
    pub spatial: bool,
    pub spatial_width_pct: u8,
}

impl Default for StudioDesired {
    fn default() -> Self {
        Self {
            mic: false,
            clean: true,
            tracking: false,
            opentrack: false,
            osc: false,
            spatial: false,
            spatial_width_pct: 100,
        }
    }
}

impl StudioDesired {
    pub fn stop_tracking(&mut self) {
        self.tracking = false;
        self.opentrack = false;
        self.osc = false;
        self.spatial = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StudioPhase {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
}

#[derive(Debug, Clone, Default)]
pub struct StudioSnapshot {
    pub phase: StudioPhase,
    pub active_mic: bool,
    pub active_clean: bool,
    pub active_tracking: bool,
    pub active_spatial: bool,
    pub active_opentrack: bool,
    pub active_osc: bool,
    pub mic_muted: bool,
    pub mic_peak: f32,
    pub angles_deg: Option<[f32; 3]>,
    pub sensor_id: Option<u8>,
    pub last_error: Option<String>,
}

pub struct StudioController {
    snapshot: Arc<Mutex<StudioSnapshot>>,
    desired: Arc<Mutex<StudioDesired>>,
    stop: Arc<AtomicBool>,
    recenter: Arc<AtomicBool>,
    voice_ring: Arc<DriftRingBuffer>,
    spatial_params: Arc<SpatialParams>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    worker: Option<JoinHandle<()>>,
}

impl StudioController {
    pub fn new(on_update: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(StudioSnapshot::default())),
            desired: Arc::new(Mutex::new(StudioDesired::default())),
            stop: Arc::new(AtomicBool::new(false)),
            recenter: Arc::new(AtomicBool::new(false)),
            voice_ring: Arc::new(DriftRingBuffer::new(VOICE_CAPACITY, VOICE_TARGET_FILL)),
            spatial_params: Arc::new(SpatialParams::new()),
            on_update,
            worker: None,
        }
    }

    pub fn snapshot(&self) -> StudioSnapshot {
        self.snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn is_active(&self) -> bool {
        self.snapshot
            .lock()
            .is_ok_and(|s| s.phase != StudioPhase::Idle)
    }

    pub fn is_running(&self) -> bool {
        self.snapshot
            .lock()
            .is_ok_and(|s| s.phase == StudioPhase::Running)
    }

    pub fn update_desired(&self, f: impl FnOnce(&mut StudioDesired)) {
        if let Ok(mut d) = self.desired.lock() {
            f(&mut d);
            // Enforce invariants:
            // - Mic and Spatial share VB-CABLE -> mutually exclusive.
            // - Both pose outputs and Spatial require Head Tracking.
            if d.mic && d.spatial {
                d.spatial = false;
            }
            if d.opentrack || d.osc || d.spatial {
                d.tracking = true;
            }
            self.spatial_params
                .set_width((d.spatial_width_pct.clamp(50, 150) as f32) / 100.0);
        }
        if let Ok(mut s) = self.snapshot.lock() {
            s.last_error = None;
        }
        (self.on_update)();
    }

    pub fn set_spatial_width_pct(&self, pct: u8) {
        let clamped = pct.clamp(50, 150);
        self.spatial_params.set_width(clamped as f32 / 100.0);
        if let Ok(mut d) = self.desired.lock() {
            d.spatial_width_pct = clamped;
        }
    }

    pub fn toggle_mute(&self) {
        if let Ok(mut s) = self.snapshot.lock() {
            if s.phase != StudioPhase::Running || !s.active_mic {
                return;
            }
            self.voice_ring.mute_output(!self.voice_ring.is_muted());
            s.mic_muted = self.voice_ring.is_muted();
        }
        (self.on_update)();
    }

    pub fn request_recenter(&self) {
        if self.is_running() {
            self.recenter.store(true, Ordering::Relaxed);
        }
    }

    /// Powers Studio ON (connects IPC, keeps all streams OFF until user explicitly toggles them).
    pub fn start(
        &mut self,
        initial_clean: bool,
        spatial_width_pct: u8,
        telemetry: Arc<RwLock<AirPodsSnapshot>>,
    ) {
        if self.is_running() {
            return;
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.stop.store(false, Ordering::SeqCst);
        self.recenter.store(false, Ordering::SeqCst);
        self.voice_ring.mute_output(false);
        let width = spatial_width_pct.clamp(50, 150);
        self.spatial_params.set_width(width as f32 / 100.0);

        // Start cleanly with mic=false & tracking=false (0% extra battery until toggled!)
        if let Ok(mut d) = self.desired.lock() {
            *d = StudioDesired {
                clean: initial_clean,
                spatial_width_pct: width,
                ..StudioDesired::default()
            };
        }
        if let Ok(mut s) = self.snapshot.lock() {
            *s = StudioSnapshot {
                phase: StudioPhase::Starting,
                active_clean: initial_clean,
                ..Default::default()
            };
        }
        (self.on_update)();

        let snap = Arc::clone(&self.snapshot);
        let desired = Arc::clone(&self.desired);
        let stop = Arc::clone(&self.stop);
        let recenter = Arc::clone(&self.recenter);
        let voice_ring = Arc::clone(&self.voice_ring);
        let spatial_params = Arc::clone(&self.spatial_params);
        let on_update = Arc::clone(&self.on_update);

        self.worker = thread::Builder::new()
            .name("airpods-studio-main".to_string())
            .spawn(move || {
                let res = run_studio_session(
                    &snap,
                    &desired,
                    &stop,
                    &recenter,
                    &voice_ring,
                    &spatial_params,
                    &telemetry,
                    &on_update,
                );
                if let Ok(mut d) = desired.lock() {
                    d.mic = false;
                    d.stop_tracking();
                }
                if let Ok(mut s) = snap.lock() {
                    *s = StudioSnapshot {
                        phase: StudioPhase::Idle,
                        last_error: res.err(),
                        ..Default::default()
                    };
                }
                (on_update)();
            })
            .map_err(|err| {
                if let Ok(mut s) = self.snapshot.lock() {
                    s.phase = StudioPhase::Idle;
                    s.last_error = Some(err.to_string());
                }
                (self.on_update)();
            })
            .ok();
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut s) = self.snapshot.lock()
            && matches!(s.phase, StudioPhase::Starting | StudioPhase::Running)
        {
            s.phase = StudioPhase::Stopping;
        }
        (self.on_update)();
    }

    pub fn stop_blocking(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for StudioController {
    fn drop(&mut self) {
        self.stop_blocking();
    }
}

#[derive(Default)]
struct PoseOutputs {
    opentrack: Option<UdpSocket>,
    osc: Option<UdpSocket>,
}

impl PoseOutputs {
    // Independent loopback sockets keep a missing listener on one port from
    // interfering with the other. Never wait on the audio / motion worker.
    fn set(socket: &mut Option<UdpSocket>, enabled: bool, addr: &str) -> std::io::Result<()> {
        if !enabled {
            *socket = None;
        } else if socket.is_none() {
            let sender = UdpSocket::bind("127.0.0.1:0")?;
            sender.connect(addr)?;
            sender.set_nonblocking(true)?;
            *socket = Some(sender);
        }
        Ok(())
    }

    fn send(&self, pose: HeadPose) {
        if let (Some(socket), Some(ypr)) = (&self.osc, pose.osc_ypr) {
            let _ = socket.send(&encode_osc_ypr(ypr));
        }
        if let Some(socket) = &self.opentrack {
            let _ = socket.send(&encode_opentrack_udp(pose.angles_deg));
        }
    }
}

struct PipeGuard(windows::Win32::Foundation::HANDLE);

impl PipeGuard {
    fn open() -> Result<Self, String> {
        use airpods_protocol::AAP_IPC_PIPE_NAME;
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
        };
        use windows::core::PCWSTR;
        let wide: Vec<u16> = AAP_IPC_PIPE_NAME.encode_utf16().chain([0]).collect();
        let h = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map_err(|_| "Служба AirPodsHci не запущена".to_string())?;
        if h.is_invalid() {
            return Err("Служба AirPodsHci не запущена".to_string());
        }
        Ok(Self(h))
    }

    fn send_studio(&self, mic: bool, motion: u8) -> Result<(), String> {
        use airpods_protocol::ClientToService;
        use windows::Win32::Storage::FileSystem::WriteFile;
        let mut line = serde_json::to_string(&ClientToService::Studio { mic, motion })
            .map_err(|e| format!("IPC serialize: {e}"))?;
        line.push('\n');
        let mut written = 0u32;
        unsafe { WriteFile(self.0, Some(line.as_bytes()), Some(&mut written), None) }
            .map_err(|_| "Соединение со службой AirPodsHci прервано".to_string())?;
        if written as usize != line.len() {
            return Err("Соединение со службой AirPodsHci прервано".to_string());
        }
        Ok(())
    }

    fn poll_lines(&self, buf: &mut Vec<u8>) -> Result<Vec<ServiceToClient>, String> {
        use windows::Win32::Storage::FileSystem::ReadFile;
        use windows::Win32::System::Pipes::PeekNamedPipe;
        let mut avail = 0u32;
        unsafe { PeekNamedPipe(self.0, None, 0, None, Some(&mut avail), None) }
            .map_err(|_| "Соединение со службой AirPodsHci прервано".to_string())?;
        if avail == 0 {
            return Ok(Vec::new());
        }
        let mut tmp = [0u8; 4096];
        let to_read = (avail as usize).min(tmp.len());
        let mut got = 0u32;
        unsafe { ReadFile(self.0, Some(&mut tmp[..to_read]), Some(&mut got), None) }
            .map_err(|_| "Соединение со службой AirPodsHci прервано".to_string())?;
        if got == 0 {
            return Err("Соединение со службой AirPodsHci прервано".to_string());
        }
        buf.extend_from_slice(&tmp[..got as usize]);
        if buf.len() > 65_536 {
            return Err("Слишком большой кадр IPC".to_string());
        }
        let mut out = Vec::new();
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            if let Ok(s) = std::str::from_utf8(&line)
                && let Ok(msg) = serde_json::from_str::<ServiceToClient>(s.trim())
            {
                out.push(msg);
            }
        }
        Ok(out)
    }
}

impl Drop for PipeGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        let _ = self.send_studio(false, 0);
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn begin_audio_repair() -> Result<thread::JoinHandle<bool>, String> {
    thread::Builder::new()
        .name("studio-a2dp".into())
        .spawn(restore_stereo_after_stop)
        .map_err(|e| e.to_string())
}

// Keep the Windows mix format separate from the negotiated Bluetooth codec.
// Neither the endpoint names/IDs nor any voice samples belong in the log.
fn describe_mic_route(status: &airpods_audio::AudioStatusSnapshot) -> String {
    let mix = status.airpods_render_mix.map_or_else(
        || "unknown".to_string(),
        |(channels, hz)| format!("{channels}ch/{hz}Hz"),
    );
    format!(
        "mix={mix} render_default={} hfp_render={} hfp_capture={} cable_default={}",
        status.airpods_is_default_render,
        status.airpods_hfp_render_default,
        status.airpods_hfp_capture_default,
        status.cable_is_default_capture_all_roles,
    )
}

fn restore_stereo_after_stop() -> bool {
    let ok = reset_a2dp_after_mic();
    crate::log_line(&format!(
        "Studio HD Mic: A2DP reset after 0x58 stop -> {ok}, {}",
        describe_mic_route(&query_audio_status())
    ));
    ok
}

const A2DP_START_RESET_WAIT: Duration = Duration::from_millis(450);

// Pro 3 can publish the directory late while Windows is bringing up A2DP.
// Keep the same pipe owner and give one more request a chance to complete.
const CATALOG_WAIT: Duration = Duration::from_millis(2500);

struct MotionDiscovery {
    started: Instant,
    retried: bool,
}

impl MotionDiscovery {
    fn retry_due(&mut self, now: Instant) -> bool {
        if !self.retried && now >= self.started + CATALOG_WAIT && !self.expired(now) {
            self.retried = true;
            return true;
        }
        false
    }

    fn expired(&self, now: Instant) -> bool {
        now >= self.started + 2 * CATALOG_WAIT
    }
}

type StartRepair = (Arc<AtomicBool>, thread::JoinHandle<bool>);

fn begin_start_audio_repair(cancel: Arc<AtomicBool>) -> Result<thread::JoinHandle<bool>, String> {
    thread::Builder::new()
        .name("studio-a2dp-start".into())
        .spawn(move || {
            let deadline = Instant::now() + A2DP_START_RESET_WAIT;
            while Instant::now() < deadline {
                if cancel.load(Ordering::Relaxed) {
                    return true;
                }
                thread::sleep(Duration::from_millis(25));
            }
            if cancel.load(Ordering::Relaxed) {
                return true;
            }
            let ok = reset_a2dp_after_mic();
            crate::log_line(&format!(
                "Studio HD Mic: A2DP reset after 0x58 start -> {ok}, {}",
                describe_mic_route(&query_audio_status())
            ));
            ok
        })
        .map_err(|e| e.to_string())
}

fn begin_audio_repair_after(prev: Option<StartRepair>) -> Result<thread::JoinHandle<bool>, String> {
    let Some((cancel, handle)) = prev else {
        return begin_audio_repair();
    };
    cancel.store(true, Ordering::SeqCst);
    thread::Builder::new()
        .name("studio-a2dp".into())
        .spawn(move || {
            let _ = handle.join();
            restore_stereo_after_stop()
        })
        .map_err(|e| e.to_string())
}

// The regular AAP client can receive the primary report before Studio opens
// its own pipe. Never wait on telemetry in the motion loop or borrow a role
// from another pair while the two pipes are catching up after a switch.
fn primary_for_studio(
    telemetry: &RwLock<AirPodsSnapshot>,
    container: [u8; 16],
) -> Option<bool> {
    let snap = telemetry.try_read().ok()?;
    if snap.aap_connected && snap.container == Some(container) {
        snap.aap_primary_is_left
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn run_studio_session(
    snap: &Arc<Mutex<StudioSnapshot>>,
    desired: &Arc<Mutex<StudioDesired>>,
    stop: &Arc<AtomicBool>,
    recenter: &Arc<AtomicBool>,
    voice_ring: &Arc<DriftRingBuffer>,
    spatial_params: &Arc<SpatialParams>,
    telemetry: &RwLock<AirPodsSnapshot>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    let mut active_mic = false;
    let mut discovery: Option<MotionDiscovery> = None;
    let mut start_repair: Option<StartRepair> = None;
    let mut repair: Option<thread::JoinHandle<bool>> = None;

    let session_result = (|| -> Result<(), String> {
        let pipe = PipeGuard::open()?;
        let mut read_buf = Vec::<u8>::with_capacity(8192);

        // 1. Verify AAP is connected and Safe Mode is off
        let status_deadline = Instant::now() + Duration::from_secs(2);
        let mut got_status = false;
        let mut studio_product_id = None;
        let mut studio_container = None;
        while !stop.load(Ordering::Relaxed) && !got_status {
            if Instant::now() > status_deadline {
                return Err("Нет ответа службы AirPodsHci".to_string());
            }
            for msg in pipe.poll_lines(&mut read_buf)? {
                if let ServiceToClient::Status {
                    container,
                    product_id,
                    aap_connected,
                    safe_mode,
                    ..
                } = msg
                {
                    if !aap_connected || safe_mode {
                        return Err("Подключите AirPods и выключите игровой режим".to_string());
                    }
                    studio_product_id = product_id;
                    studio_container = container;
                    got_status = true;
                    break;
                }
            }
            if !got_status {
                thread::sleep(Duration::from_millis(5));
            }
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        if let Ok(mut s) = snap.lock() {
            s.phase = StudioPhase::Running;
        }
        (on_update)();

        let spatial_ring = Arc::new(DriftRingBuffer::new(SPATIAL_CAPACITY, SPATIAL_TARGET_FILL));
        let mut voice_worker: Option<WasapiRenderWorker> = None;
        let mut decoder: Option<AacEldDecoder> = None;
        let mut voice_dsp = VoiceProcessor::new(true);
        let mut spatial_cap: Option<WasapiCaptureWorker> = None;
        let mut spatial_out: Option<WasapiRenderWorker> = None;
        let mut outputs = PoseOutputs::default();

        let mut active_motion: u8 = 0;
        let mut known_sensor_id: u8 = 0;
        let mut tracker = HeadTracker::for_product_id(studio_product_id);
        let mut angles: Option<[f32; 3]> = None;
        let mut pcm_48k = Vec::<f32>::with_capacity(360);
        let mut last_sound = Instant::now();
        let mut last_motion_sample = Instant::now();
        let mut last_ui = Instant::now();

        let publish_state = |snap: &Arc<Mutex<StudioSnapshot>>,
                             active_mic: bool,
                             active_clean: bool,
                             active_motion: u8,
                             active_spatial: bool,
                             outputs: &PoseOutputs,
                             mic_peak: f32,
                             angles: Option<[f32; 3]>,
                             err: Option<String>| {
            if let Ok(mut s) = snap.lock() {
                s.active_mic = active_mic;
                s.mic_muted = voice_ring.is_muted();
                s.active_clean = active_clean;
                s.active_tracking = active_motion != 0;
                s.active_spatial = active_spatial;
                s.active_opentrack = outputs.opentrack.is_some();
                s.active_osc = outputs.osc.is_some();
                s.sensor_id = (active_motion != 0).then_some(active_motion);
                s.mic_peak = if active_mic { mic_peak } else { 0.0 };
                s.angles_deg = if active_motion != 0 { angles } else { None };
                if err.is_some() {
                    s.last_error = err;
                }
            }
            (on_update)();
        };

        while !stop.load(Ordering::Relaxed) {
            let want = desired.lock().map(|d| *d).unwrap_or_default();
            voice_dsp.set_muted(voice_ring.is_muted());
            voice_dsp.set_clean(want.clean);

            // Reap finished post-start A2DP reset cleanly
            if start_repair
                .as_ref()
                .is_some_and(|(_, job)| job.is_finished())
                && let Some((_, job)) = start_repair.take()
            {
                let _ = job.join();
            }

            // Reconcile Spatial OFF first if turning Mic ON or Tracking OFF
            if repair.as_ref().is_some_and(|job| job.is_finished())
                && let Some(job) = repair.take()
                && !job.join().unwrap_or(false)
            {
                publish_state(
                    snap,
                    active_mic,
                    want.clean,
                    active_motion,
                    false,
                    &outputs,
                    0.0,
                    angles,
                    Some("Не удалось восстановить A2DP".into()),
                );
            }
            let want_spatial = repair.is_none() && want.spatial && want.tracking && !want.mic;
            if !want_spatial && (spatial_cap.is_some() || spatial_out.is_some()) {
                drop(spatial_out.take());
                drop(spatial_cap.take());
                spatial_ring.reset();
                publish_state(
                    snap,
                    active_mic,
                    want.clean,
                    active_motion,
                    false,
                    &outputs,
                    voice_dsp.peak(),
                    angles,
                    None,
                );
            }

            // Reconcile HD Mic ON / OFF
            if want.mic != active_mic && repair.is_none() {
                discovery = None;
                if want.mic {
                    match (|| -> Result<(), String> {
                        let (cable_in_id, _) = find_wasapi_endpoint_id("CABLE Input (", false)?;
                        let dec = AacEldDecoder::new()?;
                        voice_ring.reset();
                        let w =
                            WasapiRenderWorker::start(cable_in_id, Arc::clone(voice_ring), None)?;
                        pipe.send_studio(true, active_motion)?;
                        decoder = Some(dec);
                        voice_worker = Some(w);
                        Ok(())
                    })() {
                        Ok(()) => {
                            active_mic = true;
                            let status = query_audio_status();
                            crate::log_line(&format!(
                                "Studio HD Mic requested (0x58, CABLE Input open), {}",
                                describe_mic_route(&status)
                            ));
                            let _ = enforce_hd_mic_route(&status);

                            let cancel = Arc::new(AtomicBool::new(false));
                            start_repair = Some((
                                Arc::clone(&cancel),
                                begin_start_audio_repair(cancel)?,
                            ));
                            last_sound = Instant::now();
                            publish_state(
                                snap,
                                active_mic,
                                want.clean,
                                active_motion,
                                spatial_out.is_some(),
                                &outputs,
                                0.0,
                                angles,
                                None,
                            );
                        }
                        Err(e) => {
                            if let Ok(mut d) = desired.lock() {
                                d.mic = false;
                            }
                            publish_state(
                                snap,
                                false,
                                want.clean,
                                active_motion,
                                spatial_out.is_some(),
                                &outputs,
                                0.0,
                                angles,
                                Some(e),
                            );
                        }
                    }
                } else {
                    let _ = pipe.send_studio(false, active_motion);
                    drop(voice_worker.take());
                    decoder = None;
                    voice_ring.reset();
                    active_mic = false;
                    crate::log_line("Studio HD Mic stopped");

                    // Restore secondary bud A2DP stereo right after 0x58 mic stops
                    repair = Some(begin_audio_repair_after(start_repair.take())?);
                    publish_state(
                        snap,
                        false,
                        want.clean,
                        active_motion,
                        spatial_out.is_some(),
                        &outputs,
                        0.0,
                        angles,
                        None,
                    );
                }
            }

            // Reconcile Head Tracking ON / OFF
            if !want.tracking && discovery.take().is_some() {
                pipe.send_studio(active_mic, 0)?;
            }
            if want.tracking && known_sensor_id == 0 && discovery.is_none() {
                pipe.send_studio(active_mic, 255)?;
                discovery = Some(MotionDiscovery {
                    started: Instant::now(),
                    retried: false,
                });
            }
            if want.tracking != (active_motion != 0) {
                if want.tracking {
                    let now = Instant::now();
                    let sid_res = if known_sensor_id != 0 {
                        Ok(known_sensor_id)
                    } else if discovery.as_ref().is_some_and(|d| d.expired(now)) {
                        discovery = None;
                        pipe.send_studio(active_mic, 0)?;
                        Err("Датчик devmotion6 не найден или канал занят".to_string())
                    } else {
                        if discovery.as_mut().is_some_and(|d| d.retry_due(now)) {
                            crate::log_line("Studio: retrying RTBuddy discovery");
                            pipe.send_studio(active_mic, 255)?;
                        }
                        Ok(0)
                    };
                    match sid_res.and_then(|sid| {
                        if sid == 0 {
                            return Ok(0);
                        }
                        pipe.send_studio(active_mic, sid)?;
                        Ok(sid)
                    }) {
                        Ok(sid) if sid != 0 => {
                            known_sensor_id = sid;
                            active_motion = sid;
                            tracker.reset();
                            angles = None;
                            spatial_params.set_yaw(0.0);
                            last_motion_sample = Instant::now();
                            publish_state(
                                snap,
                                active_mic,
                                want.clean,
                                active_motion,
                                spatial_out.is_some(),
                                &outputs,
                                voice_dsp.peak(),
                                angles,
                                None,
                            );
                        }
                        Ok(_) => {}
                        Err(e) => {
                            if let Ok(mut d) = desired.lock() {
                                d.stop_tracking();
                            }
                            publish_state(
                                snap,
                                active_mic,
                                want.clean,
                                0,
                                false,
                                &outputs,
                                voice_dsp.peak(),
                                None,
                                Some(e),
                            );
                        }
                    }
                } else {
                    drop(spatial_out.take());
                    drop(spatial_cap.take());
                    outputs = PoseOutputs::default();
                    let _ = pipe.send_studio(active_mic, 0);
                    active_motion = 0;
                    angles = None;
                    spatial_params.set_yaw(0.0);
                    publish_state(
                        snap,
                        active_mic,
                        want.clean,
                        0,
                        false,
                        &outputs,
                        voice_dsp.peak(),
                        None,
                        None,
                    );
                }
            }

            // Toggling an output keeps the same sensor subscription and calibration.
            if active_motion != 0
                && (want.opentrack != outputs.opentrack.is_some()
                    || want.osc != outputs.osc.is_some())
            {
                let mut error = None;
                if let Err(e) =
                    PoseOutputs::set(&mut outputs.opentrack, want.opentrack, OPENTRACK_DEFAULT_ADDR)
                {
                    if let Ok(mut d) = desired.lock() {
                        d.opentrack = false;
                    }
                    error = Some(format!("UDP OpenTrack: {e}"));
                }
                if let Err(e) = PoseOutputs::set(&mut outputs.osc, want.osc, OSC_DEFAULT_ADDR) {
                    if let Ok(mut d) = desired.lock() {
                        d.osc = false;
                    }
                    error = Some(format!("UDP OSC: {e}"));
                }
                publish_state(
                    snap,
                    active_mic,
                    want.clean,
                    active_motion,
                    spatial_out.is_some(),
                    &outputs,
                    voice_dsp.peak(),
                    angles,
                    error,
                );
            }

            // Reconcile Spatial ON (after tracking is up & mic is off)
            if want_spatial && active_motion != 0 && spatial_out.is_none() {
                match (|| -> Result<(WasapiCaptureWorker, WasapiRenderWorker), String> {
                    let (src_id, _) = find_wasapi_endpoint_id("CABLE Output (", true)?;
                    let (dst_id, dst_name) = find_wasapi_endpoint_id("AirPods", false)?;
                    if src_id == dst_id || dst_name.to_lowercase().contains("cable input") {
                        return Err("Обнаружена аудиопетля VB-CABLE -> VB-CABLE".to_string());
                    }
                    spatial_ring.reset();
                    spatial_params.set_yaw(angles.map_or(0.0, |a| a[0]));
                    let cap = WasapiCaptureWorker::start(src_id, Arc::clone(&spatial_ring))?;
                    let out = WasapiRenderWorker::start(
                        dst_id,
                        Arc::clone(&spatial_ring),
                        Some(Arc::clone(spatial_params)),
                    )?;
                    Ok((cap, out))
                })() {
                    Ok((cap, out)) => {
                        spatial_cap = Some(cap);
                        spatial_out = Some(out);
                        publish_state(
                            snap,
                            active_mic,
                            want.clean,
                            active_motion,
                            true,
                            &outputs,
                            voice_dsp.peak(),
                            angles,
                            None,
                        );
                    }
                    Err(e) => {
                        if let Ok(mut d) = desired.lock() {
                            d.spatial = false;
                        }
                        publish_state(
                            snap,
                            active_mic,
                            want.clean,
                            active_motion,
                            false,
                            &outputs,
                            voice_dsp.peak(),
                            angles,
                            Some(e),
                        );
                    }
                }
            }

            if recenter.swap(false, Ordering::Relaxed) && active_motion != 0 {
                tracker.reset();
                angles = None;
                spatial_params.set_yaw(0.0);
            }

            let msgs = pipe.poll_lines(&mut read_buf)?;
            if msgs.is_empty() {
                thread::sleep(Duration::from_millis(if active_mic || active_motion != 0 {
                    2
                } else {
                    15
                }));
            } else {
                // The calibration is shared, even if OSC is enabled later.
                if active_motion != 0
                    && tracker.osc_uses_primary_pod()
                    && let Some(container) = studio_container
                    && let Some(left) = primary_for_studio(telemetry, container)
                    && tracker.set_primary_pod(left)
                {
                    crate::log_line(if left {
                        "Studio: AAP primary left"
                    } else {
                        "Studio: AAP primary right"
                    });
                }
                for msg in msgs {
                    match msg {
                        ServiceToClient::Status {
                            aap_connected,
                            safe_mode,
                            ..
                        } if !aap_connected || safe_mode => {
                            return Err("Связь AAP потеряна".to_string());
                        }
                        ServiceToClient::AapFrame { hex, max2_motion } => {
                            let Some(raw) = decode_hex(&hex) else {
                                continue;
                            };
                            if active_mic
                                && raw.starts_with(&AAP_MIC_HEADER)
                                && let Some(dec) = decoder.as_mut()
                                && let Ok(units) = parse_aac_eld_access_units(&raw)
                            {
                                let before = dec.good_frames;
                                for unit in units {
                                    dec.decode_unit(unit, &mut pcm_48k);
                                    voice_dsp.process_into(&pcm_48k, voice_ring);
                                }
                                if dec.good_frames > before {
                                    if before == 0 {
                                        crate::log_line(
                                            "Studio HD Mic started (first decoded AAC-ELD frame)",
                                        );
                                    }
                                    last_sound = Instant::now();
                                }
                            }
                            if active_motion != 0 || discovery.is_some() {
                                let records = parse_rtbuddy_motion_records(&raw);
                                if discovery.is_some()
                                    && let Some(id) = MotionRecord::preferred_catalog(&records, max2_motion)
                                {
                                    known_sensor_id = id;
                                    discovery = None;
                                }
                                for rec in records {
                                    if let MotionRecord::Sample { service, xyz }
                                        | MotionRecord::CompactSample { service, xyz } = rec
                                        && active_motion != 0
                                        && service == active_motion
                                    {
                                        // Valid samples keep a slow stream alive during calibration.
                                        last_motion_sample = Instant::now();
                                        let osc_service = outputs.osc.is_some().then_some(service);
                                        let Some(pose) = tracker.update_pose(xyz, osc_service) else {
                                            continue;
                                        };
                                        angles = Some(pose.angles_deg.map(|v| v as f32));
                                        spatial_params.set_yaw(pose.angles_deg[0] as f32);
                                        outputs.send(pose);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            let now = Instant::now();
            if active_mic && start_repair.is_some() {
                // Pause the 3 s stall timeout while post-start A2DP renegotiates.
                last_sound = now;
            }
            if active_mic && now.duration_since(last_sound) > Duration::from_secs(3) {
                let _ = pipe.send_studio(false, active_motion);
                drop(voice_worker.take());
                decoder = None;
                active_mic = false;
                if let Ok(mut d) = desired.lock() {
                    d.mic = false;
                }
                repair = Some(begin_audio_repair_after(start_repair.take())?);
                publish_state(
                    snap,
                    false,
                    want.clean,
                    active_motion,
                    spatial_out.is_some(),
                    &outputs,
                    0.0,
                    angles,
                    Some("Нет сигнала микрофона. Проверьте AirPods.".to_string()),
                );
            }
            if active_motion != 0 && now.duration_since(last_motion_sample) > Duration::from_secs(3)
            {
                drop(spatial_out.take());
                drop(spatial_cap.take());
                outputs = PoseOutputs::default();
                let _ = pipe.send_studio(active_mic, 0);
                active_motion = 0;
                angles = None;
                if let Ok(mut d) = desired.lock() {
                    d.stop_tracking();
                }
                publish_state(
                    snap,
                    active_mic,
                    want.clean,
                    0,
                    false,
                    &outputs,
                    voice_dsp.peak(),
                    None,
                    Some("Нет данных движения. Наденьте наушники.".to_string()),
                );
            }
            if voice_worker.as_ref().is_some_and(|w| !w.is_alive()) {
                let _ = pipe.send_studio(false, active_motion);
                drop(voice_worker.take());
                decoder = None;
                active_mic = false;
                if let Ok(mut d) = desired.lock() {
                    d.mic = false;
                }
                repair = Some(begin_audio_repair_after(start_repair.take())?);
                publish_state(
                    snap,
                    false,
                    want.clean,
                    active_motion,
                    spatial_out.is_some(),
                    &outputs,
                    0.0,
                    angles,
                    Some("Устройство CABLE Input отключено".to_string()),
                );
            }
            if spatial_cap.as_ref().is_some_and(|w| !w.is_alive())
                || spatial_out.as_ref().is_some_and(|w| !w.is_alive())
            {
                drop(spatial_out.take());
                drop(spatial_cap.take());
                if let Ok(mut d) = desired.lock() {
                    d.spatial = false;
                }
                publish_state(
                    snap,
                    active_mic,
                    want.clean,
                    active_motion,
                    false,
                    &outputs,
                    voice_dsp.peak(),
                    angles,
                    Some("Аудиоустройство Spatial отключено".to_string()),
                );
            }
            if (active_mic || active_motion != 0)
                && now.duration_since(last_ui) >= Duration::from_millis(75)
            {
                if let Ok(mut s) = snap.lock() {
                    s.mic_peak = if active_mic { voice_dsp.peak() } else { 0.0 };
                    s.angles_deg = if active_motion != 0 { angles } else { None };
                    s.active_clean = want.clean;
                }
                (on_update)();
                last_ui = now;
            }
        }

        drop(voice_worker);
        drop(spatial_out);
        drop(spatial_cap);
        drop(pipe);
        Ok(())
    })();

    if let Some((cancel, job)) = start_repair.take() {
        cancel.store(true, Ordering::SeqCst);
        let _ = job.join();
    }
    if let Some(job) = repair {
        let _ = job.join();
    }
    if active_mic {
        let _ = restore_stereo_after_stop();
    }

    session_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_uses_the_current_pairs_role_even_when_the_report_precedes_start() {
        let pair = [1; 16];
        let telemetry = RwLock::new(AirPodsSnapshot {
            container: Some(pair),
            aap_connected: true,
            aap_primary_is_left: Some(false),
            ..Default::default()
        });
        assert_eq!(primary_for_studio(&telemetry, pair), Some(false));
        assert_eq!(primary_for_studio(&telemetry, [2; 16]), None);
        {
            let mut snap = telemetry.write().unwrap();
            assert_eq!(primary_for_studio(&telemetry, pair), None);
            snap.aap_primary_is_left = Some(true);
        }
        assert_eq!(primary_for_studio(&telemetry, pair), Some(true));
        telemetry.write().unwrap().aap_connected = false;
        assert_eq!(primary_for_studio(&telemetry, pair), None);
    }

    #[test]
    fn osc_requests_tracking_and_leaves_other_outputs_alone() {
        let controller = StudioController::new(Arc::new(|| {}));
        assert!(!controller.desired.lock().unwrap().osc);
        controller.update_desired(|d| d.osc = true);
        let state = *controller.desired.lock().unwrap();
        assert!(state.osc && state.tracking);
        assert!(!state.mic && !state.spatial && !state.opentrack);
        controller.update_desired(|d| d.opentrack = true);
        controller.update_desired(|d| d.osc = false);
        let state = *controller.desired.lock().unwrap();
        assert!(state.tracking && state.opentrack && !state.osc);
        controller.update_desired(|d| d.osc = true);
        controller.update_desired(StudioDesired::stop_tracking);
        let state = *controller.desired.lock().unwrap();
        assert!(!state.tracking && !state.opentrack && !state.osc);
    }

    #[test]
    fn loopback_outputs_can_be_toggled_and_use_independent_wire_formats() {
        let local = || {
            let s = UdpSocket::bind("127.0.0.1:0").unwrap();
            s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            s
        };
        let osc = local();
        let open = local();
        let osc_addr = osc.local_addr().unwrap().to_string();
        let open_addr = open.local_addr().unwrap().to_string();
        let pose = HeadPose {
            angles_deg: [-9.0, 3.0, 5.0],
            osc_ypr: Some([11.0, -4.0, 6.0]),
        };
        let mut outputs = PoseOutputs::default();
        PoseOutputs::set(&mut outputs.osc, true, &osc_addr).unwrap();
        PoseOutputs::set(&mut outputs.opentrack, true, &open_addr).unwrap();
        outputs.send(pose);
        let mut buf = [0u8; 64];
        let (n, src) = osc.recv_from(&mut buf).unwrap();
        assert!(src.ip().is_loopback());
        assert_eq!(&buf[..n], encode_osc_ypr(pose.osc_ypr.unwrap()));
        let (n, first) = open.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], encode_opentrack_udp(pose.angles_deg));

        PoseOutputs::set(&mut outputs.osc, false, &osc_addr).unwrap();
        PoseOutputs::set(&mut outputs.opentrack, true, &open_addr).unwrap();
        outputs.send(pose);
        assert_eq!(open.recv_from(&mut buf).unwrap(), (48, first));
        osc.set_nonblocking(true).unwrap();
        assert_eq!(osc.recv(&mut buf).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        PoseOutputs::set(&mut outputs.opentrack, false, &open_addr).unwrap();
        assert!(outputs.osc.is_none() && outputs.opentrack.is_none());
    }

    #[test]
    fn late_directory_gets_one_retry_and_a_fixed_deadline() {
        let started = Instant::now();
        let mut discovery = MotionDiscovery { started, retried: false };
        assert!(!discovery.retry_due(started + CATALOG_WAIT - Duration::from_millis(1)));
        assert!(discovery.retry_due(started + CATALOG_WAIT));
        assert!(!discovery.retry_due(started + CATALOG_WAIT));
        assert!(!discovery.expired(started + Duration::from_millis(4900)));
        assert!(discovery.expired(started + 2 * CATALOG_WAIT));
        let mut stalled = MotionDiscovery { started, retried: false };
        assert!(!stalled.retry_due(started + 2 * CATALOG_WAIT));
    }

    #[test]
    fn hd_mic_route_summary_excludes_endpoint_names_and_ids() {
        let status = airpods_audio::AudioStatusSnapshot {
            airpods_render_name: Some("private device name".into()),
            airpods_render_id: Some("private ID".into()),
            airpods_render_mix: Some((2, 48_000)),
            airpods_is_default_render: true,
            airpods_hfp_capture_default: true,
            ..Default::default()
        };
        assert_eq!(
            describe_mic_route(&status),
            "mix=2ch/48000Hz render_default=true hfp_render=false hfp_capture=true cable_default=false"
        );
    }

    #[test]
    fn start_audio_repair_cancels_promptly_before_reset() {
        let cancel = Arc::new(AtomicBool::new(false));
        let t0 = Instant::now();
        let job = begin_start_audio_repair(Arc::clone(&cancel)).expect("spawn start repair");
        thread::sleep(Duration::from_millis(30));
        cancel.store(true, Ordering::SeqCst);
        assert!(job.join().expect("join start repair"));
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "start repair did not cancel promptly: {:?}",
            t0.elapsed()
        );
    }
}
