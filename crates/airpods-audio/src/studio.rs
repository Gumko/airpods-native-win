//! Native Rust AirPods Studio audio engine:
//! - `DriftRingBuffer`: clock-drift-compensated stereo ring buffer
//! - `AacEldDecoder`: pure-Rust `fdk-aac-rs` AAC-ELD decoder + 64->48 kHz cubic resampler
//! - `VoiceProcessor`: 95 Hz Butterworth HPF, adaptive noise gate, soft AGC, `tanh` limiter
//! - `SpatialProcessor`: virtual speakers with ITD, ILD, 1800 Hz head-shadow LPF, smooth yaw slew
//! - Native WASAPI shared-mode render/capture workers (no PortAudio, no Python)
//! - `reset_a2dp_after_mic`: native A2DP cycle restoring secondary earbud stereo after `0x58` stop

use crate::coreaudio::{ComGuard, connect_or_disconnect_airpods_audio, query_audio_status};
use fdk_aac_rs::decoder::{DecodeFlags, Decoder};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE_ACTIVE, EDataFlow, IAudioCaptureClient, IAudioClient, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eCapture, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::PCWSTR;

pub const STUDIO_SAMPLE_RATE: u32 = 48_000;
pub const SPATIAL_TARGET_FILL: usize = 2_880; // 60 ms @ 48 kHz
pub const SPATIAL_CAPACITY: usize = 9_600; // 200 ms @ 48 kHz
pub const VOICE_TARGET_FILL: usize = 3_840; // 80 ms @ 48 kHz
pub const VOICE_CAPACITY: usize = 14_400; // 300 ms @ 48 kHz
const MAX_RATE_DELTA: f64 = 0.005; // ±0.5% (~8.6 cents max)
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const AAC_ELD_ASC: [u8; 4] = [0xF8, 0xE6, 0x30, 0x00];

/// Thread-safe stereo `f32` ring buffer with fractional-rate clock-drift compensation.
pub struct DriftRingBuffer {
    output_muted: AtomicBool,
    capacity: usize,
    target_fill: usize,
    inner: Mutex<RingInner>,
}

struct RingInner {
    buf: Vec<[f32; 2]>,
    read_idx: usize,
    read_frac: f64,
    write_pos: usize,
    avail: usize,
    primed: bool,
    fill_ema: f64,
    drops: u64,
    underruns: u64,
    last_rate: f64,
}

impl DriftRingBuffer {
    pub fn new(capacity: usize, target_fill: usize) -> Self {
        assert!(target_fill > 0 && target_fill < capacity);
        Self {
            capacity,
            target_fill,
            output_muted: AtomicBool::new(false),
            inner: Mutex::new(RingInner {
                buf: vec![[0.0; 2]; capacity],
                read_idx: 0,
                read_frac: 0.0,
                write_pos: 0,
                avail: 0,
                primed: false,
                fill_ema: target_fill as f64,
                drops: 0,
                underruns: 0,
                last_rate: 1.0,
            }),
        }
    }

    pub fn is_muted(&self) -> bool {
        self.output_muted.load(Ordering::Acquire)
    }

    pub fn mute_output(&self, mute: bool) {
        // Close before flushing, open only after all old PCM is discarded.
        if mute {
            self.output_muted.store(true, Ordering::Release);
        }
        self.reset();
        if !mute {
            self.output_muted.store(false, Ordering::Release);
        }
    }

    pub fn reset(&self) {
        if let Ok(mut s) = self.inner.lock() {
            s.buf.fill([0.0; 2]);
            s.read_idx = 0;
            s.read_frac = 0.0;
            s.write_pos = 0;
            s.avail = 0;
            s.primed = false;
            s.fill_ema = self.target_fill as f64;
            s.drops = 0;
            s.underruns = 0;
            s.last_rate = 1.0;
        }
    }

    pub fn stats(&self) -> (usize, u64, u64, f64) {
        self.inner
            .lock()
            .map(|s| (s.avail, s.drops, s.underruns, s.last_rate))
            .unwrap_or((0, 0, 0, 1.0))
    }

    pub fn write(&self, data: &[[f32; 2]]) {
        if data.is_empty() {
            return;
        }
        let chunk = if data.len() > self.capacity {
            &data[data.len() - self.capacity..]
        } else {
            data
        };
        let n = chunk.len();
        let Ok(mut s) = self.inner.lock() else {
            return;
        };
        if data.len() > self.capacity || s.avail + n > self.capacity {
            let overflow = s.avail + n - self.capacity;
            s.read_idx = (s.read_idx + overflow) % self.capacity;
            s.read_frac = 0.0;
            s.avail -= overflow;
            s.drops += 1;
        }
        let wp = s.write_pos;
        let first = n.min(self.capacity - wp);
        s.buf[wp..wp + first].copy_from_slice(&chunk[..first]);
        if first < n {
            s.buf[..n - first].copy_from_slice(&chunk[first..]);
        }
        s.write_pos = (wp + n) % self.capacity;
        s.avail += n;
    }

    pub fn read_into(&self, out: &mut [[f32; 2]], rate_override: Option<f64>) {
        let frames = out.len();
        if frames == 0 {
            return;
        }
        let Ok(mut s) = self.inner.lock() else {
            out.fill([0.0; 2]);
            return;
        };
        if self.is_muted() {
            out.fill([0.; 2]);
            return;
        }
        if !s.primed {
            if s.avail < self.target_fill {
                out.fill([0.0; 2]);
                return;
            }
            s.primed = true;
            s.fill_ema = s.avail as f64;
        }
        let step = match rate_override {
            Some(r) if r.is_finite() && r > 0.0 => r,
            Some(_) => 1.0,
            None => {
                s.fill_ema += 0.02 * (s.avail as f64 - s.fill_ema);
                let err = (s.fill_ema - self.target_fill as f64) / self.target_fill as f64;
                1.0 + (err * 0.008).clamp(-MAX_RATE_DELTA, MAX_RATE_DELTA)
            }
        };
        s.last_rate = step;
        // An integral final position needs no lookahead sample.
        let last = s.read_frac + (frames - 1) as f64 * step;
        let need = (last.ceil() as usize).saturating_add(1);
        let total = s.read_frac + frames as f64 * step;
        let consume = total.floor() as usize;
        if s.avail < need.max(consume) {
            s.primed = false;
            s.underruns += 1;
            out.fill([0.0; 2]);
            return;
        }
        for (i, dst) in out.iter_mut().enumerate() {
            let pos = s.read_frac + i as f64 * step;
            let i0 = pos.floor() as usize;
            let frac = (pos - i0 as f64) as f32;
            let idx0 = (s.read_idx + i0) % self.capacity;
            let idx1 = (idx0 + 1) % self.capacity;
            let a = s.buf[idx0];
            let b = if frac == 0.0 { a } else { s.buf[idx1] };
            let inv = 1.0 - frac;
            dst[0] = a[0] * inv + b[0] * frac;
            dst[1] = a[1] * inv + b[1] * frac;
        }
        s.read_frac = total - consume as f64;
        s.read_idx = (s.read_idx + consume) % self.capacity;
        s.avail -= consume;
    }
}

/// Pure-Rust AAC-ELD (`ASC F8 E6 30 00`, 480 samples @ 64 kHz effective) -> 48 kHz mono resampler.
pub struct AacEldDecoder {
    dec: Decoder,
    pcm_i16: Vec<i16>,
    hist: [f32; 3],
    work: Vec<f32>,
    pub good_frames: u64,
    pub error_frames: u64,
}

impl AacEldDecoder {
    pub fn new() -> Result<Self, String> {
        let dec = Decoder::with_config(&AAC_ELD_ASC)
            .map_err(|e| format!("AAC-ELD decoder init failed: {e:?}"))?;
        Ok(Self {
            dec,
            pcm_i16: vec![0i16; 2048],
            hist: [0.0; 3],
            work: Vec::with_capacity(483),
            good_frames: 0,
            error_frames: 0,
        })
    }

    /// Decodes one raw AAC-ELD access unit and resamples 480 @ 64 kHz -> 360 @ 48 kHz mono `f32`.
    pub fn decode_unit(&mut self, unit: &[u8], out_48k: &mut Vec<f32>) {
        out_48k.clear();
        let mut frame_f32 = [0.0f32; 480];
        let mut decoded_ok = false;

        if self.dec.fill(unit).is_ok()
            && let Ok(frame) = self.dec.decode_frame(&mut self.pcm_i16, DecodeFlags::empty())
        {
            let samples = frame.samples();
            if samples.len() == 480 {
                for (dst, &src) in frame_f32.iter_mut().zip(samples.iter()) {
                    *dst = src as f32 / 32768.0;
                }
                decoded_ok = true;
                self.good_frames += 1;
            }
        }
        if !decoded_ok {
            self.error_frames += 1;
            // Conceal a corrupt unit with a short fade instead of resampling a zero frame
            // against leftover history, which clicks into the HD Mic path.
            let start = self.hist[2];
            for k in 0..360 {
                let gain = 1.0 - (k as f32 / 360.0);
                out_48k.push(start * gain);
            }
            self.hist = [0.0; 3];
            return;
        }

        // Phase-continuous 4:3 Catmull-Rom cubic downsampling (480 @ 64 kHz -> 360 @ 48 kHz).
        self.work.clear();
        self.work.extend_from_slice(&self.hist);
        self.work.extend_from_slice(&frame_f32);
        let ratio = 4.0f64 / 3.0f64;
        for k in 0..360 {
            let pos = 1.0 + k as f64 * ratio;
            let idx = pos.floor() as usize;
            let t = (pos - idx as f64) as f32;
            let p0 = self.work[idx - 1];
            let p1 = self.work[idx];
            let p2 = self.work[idx + 1];
            let p3 = self.work[idx + 2];
            let t2 = t * t;
            let t3 = t2 * t;
            let y = 0.5
                * ((2.0 * p1)
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
            out_48k.push(y);
        }
        self.hist.copy_from_slice(&self.work[480..483]);
    }
}

/// Speech DSP chain for AirPods HD Mic (95 Hz Butterworth HPF, adaptive noise gate, soft AGC, limiter).
pub struct VoiceProcessor {
    clean: bool,
    muted: bool,
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
    noise_floor: f64,
    gate_gain: f64,
    agc_gain: f64,
    peak: f32,
    scratch: Vec<[f32; 2]>,
}

impl VoiceProcessor {
    pub fn new(clean: bool) -> Self {
        let k = (PI * 95.0 / STUDIO_SAMPLE_RATE as f64).tan();
        let sq2 = std::f64::consts::SQRT_2;
        let norm = 1.0 / (1.0 + sq2 * k + k * k);
        Self {
            clean,
            muted: false,
            b0: norm,
            b1: -2.0 * norm,
            b2: norm,
            a1: 2.0 * (k * k - 1.0) * norm,
            a2: (1.0 - sq2 * k + k * k) * norm,
            z1: 0.0,
            z2: 0.0,
            noise_floor: 0.0015,
            gate_gain: 1.0,
            agc_gain: 1.0,
            peak: 0.0,
            scratch: Vec::with_capacity(512),
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        if muted && !self.muted {
            self.z1 = 0.0;
            self.z2 = 0.0;
            self.peak = 0.0;
        }
        self.muted = muted;
    }

    pub fn set_clean(&mut self, clean: bool) {
        if clean != self.clean {
            // A bypassed filter retains the tail of the last syllable.
            self.z1 = 0.0;
            self.z2 = 0.0;
            self.clean = clean;
        }
    }

    pub fn peak(&self) -> f32 {
        self.peak
    }

    pub fn process_into(&mut self, mono_in: &[f32], ring: &DriftRingBuffer) {
        if self.muted {
            self.peak = 0.;
            if ring.stats().0 > 0 {
                ring.reset();
            }
            return;
        }
        if mono_in.is_empty() {
            return;
        }
        self.scratch.clear();
        let mut filtered = Vec::with_capacity(mono_in.len());
        if self.clean {
            let mut sum_sq = 0.0f64;
            for &x in mono_in {
                let xd = if x.is_finite() { x as f64 } else { 0.0 };
                // Direct Form II Transposed 2nd-order Butterworth 95 Hz high-pass
                let y = self.b0 * xd + self.z1;
                self.z1 = self.b1 * xd - self.a1 * y + self.z2;
                self.z2 = self.b2 * xd - self.a2 * y;
                sum_sq += y * y;
                filtered.push(y as f32);
            }
            let rms = (sum_sq / mono_in.len() as f64 + 1e-12).sqrt();
            if rms < self.noise_floor * 2.2 {
                let alpha = if rms < self.noise_floor { 0.12 } else { 0.015 };
                self.noise_floor =
                    (self.noise_floor + (rms - self.noise_floor) * alpha).clamp(0.0002, 0.02);
            }
            let snr = rms / self.noise_floor.max(1e-5);
            let target_gate = if snr >= 3.2 {
                1.0
            } else {
                (snr / 3.2).powf(1.6).max(0.12)
            };
            let gate_speed = if target_gate > self.gate_gain {
                0.55
            } else {
                0.06
            };
            self.gate_gain += (target_gate - self.gate_gain) * gate_speed;
            if snr >= 2.5 {
                let target_agc = (0.16 / rms.max(1e-4)).clamp(1.0, 5.6);
                let agc_speed = if target_agc > self.agc_gain {
                    0.05
                } else {
                    0.25
                };
                self.agc_gain += (target_agc - self.agc_gain) * agc_speed;
            } else {
                self.agc_gain += (1.0 - self.agc_gain) * 0.01;
            }
            let gain = (self.gate_gain * self.agc_gain) as f32;
            for s in &mut filtered {
                *s = (*s * gain).tanh();
            }
        } else {
            filtered.extend_from_slice(mono_in);
        }

        {
            let mut blk_peak = 0.0f32;
            for &s in &filtered {
                let c = s.clamp(-1.0, 1.0);
                blk_peak = blk_peak.max(c.abs());
                self.scratch.push([c, c]);
            }
            self.peak = blk_peak.max(self.peak * 0.95);
        }
        ring.write(&self.scratch);
    }
}

/// Shared atomic parameters for live Spatial DSP updates without locking the audio thread.
pub struct SpatialParams {
    yaw_bits: AtomicU32,
    width_bits: AtomicU32,
}

impl Default for SpatialParams {
    fn default() -> Self {
        Self::new()
    }
}

impl SpatialParams {
    pub fn new() -> Self {
        Self {
            yaw_bits: AtomicU32::new(0.0f32.to_bits()),
            width_bits: AtomicU32::new(1.0f32.to_bits()),
        }
    }

    pub fn set_yaw(&self, yaw_deg: f32) {
        self.yaw_bits.store(yaw_deg.to_bits(), Ordering::Relaxed);
    }

    pub fn yaw(&self) -> f32 {
        f32::from_bits(self.yaw_bits.load(Ordering::Relaxed))
    }

    pub fn set_width(&self, width: f32) {
        let clamped = width.clamp(0.5, 1.5);
        self.width_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    pub fn width(&self) -> f32 {
        f32::from_bits(self.width_bits.load(Ordering::Relaxed))
    }
}

/// Two virtual speakers with fractional ITD (<=0.63 ms), ILD, 1800 Hz head-shadow LPF, and 35 ms yaw slew.
pub struct SpatialProcessor {
    samplerate: f64,
    previous: [[f32; 2]; 32],
    last_yaw: f64,
    lp_alpha: f64,
    lp_state: [[f64; 2]; 2], // [channel][ear]
    joined: Vec<[f32; 2]>,
}

impl SpatialProcessor {
    pub fn new(samplerate: f64) -> Self {
        let lp_alpha = 1.0 - (-2.0 * PI * 1800.0 / samplerate).exp();
        Self {
            samplerate,
            previous: [[0.0; 2]; 32],
            last_yaw: 0.0,
            lp_alpha,
            lp_state: [[0.0; 2]; 2],
            joined: Vec::with_capacity(512 + 32),
        }
    }

    pub fn reset(&mut self, initial_yaw: f64) {
        self.previous = [[0.0; 2]; 32];
        self.lp_state = [[0.0; 2]; 2];
        self.last_yaw = if initial_yaw.is_finite() { initial_yaw } else { 0.0 };
    }

    pub fn render(&mut self, input: &[[f32; 2]], out: &mut [[f32; 2]], target_yaw: f64, width: f64) {
        let n = input.len();
        assert_eq!(out.len(), n);
        if n == 0 {
            return;
        }
        // Ignore a bad tracking sample before it poisons yaw and filter history.
        let target_yaw = if target_yaw.is_finite() { target_yaw } else { self.last_yaw };
        let delta = (target_yaw - self.last_yaw + 180.0).rem_euclid(360.0) - 180.0;
        let step = 1.0 - (-(n as f64) / (0.035 * self.samplerate)).exp();
        let end_yaw = self.last_yaw + delta * step;
        let start_yaw = self.last_yaw;
        self.last_yaw = (end_yaw + 180.0).rem_euclid(360.0) - 180.0;

        self.joined.clear();
        self.joined.extend_from_slice(&self.previous);
        // Keep invalid loopback PCM out of the delay line and recursive filters.
        self.joined.extend(input.iter().map(|frame| {
            frame.map(|v| if v.is_finite() { v } else { 0.0 })
        }));
        self.previous.copy_from_slice(&self.joined[self.joined.len() - 32..]);

        out.fill([0.0; 2]);
        let spkr = 35.0 * if width.is_finite() { width.clamp(0.5, 1.5) } else { 1.0 };
        let alpha = self.lp_alpha;
        let one_minus_alpha = 1.0 - alpha;
        let denom = if n > 1 { (n - 1) as f64 } else { 1.0 };

        for (channel, azimuth) in [(-spkr), spkr].into_iter().enumerate() {
            for (ear, sign) in [-1.0f64, 1.0f64].into_iter().enumerate() {
                let mut lp = self.lp_state[channel][ear];
                for (i, dst) in out.iter_mut().enumerate() {
                    let yaw = start_yaw + (end_yaw - start_yaw) * (i as f64 / denom);
                    let side = (azimuth - yaw).to_radians().sin();
                    let far = (-sign * side).max(0.0);
                    let when = (i + 32) as f64 - 30.0 * far;
                    let idx = when.floor() as usize;
                    let frac = (when - idx as f64) as f32;
                    let x = self.joined[idx][channel];
                    let y = self.joined[(idx + 1).min(n + 31)][channel];
                    let delayed = (x + (y - x) * frac) as f64;
                    lp = alpha * delayed + one_minus_alpha * lp;
                    let shadow = 0.65 * far;
                    let shaded = delayed * (1.0 - shadow) + lp * shadow;
                    dst[ear] += (shaded * (0.5 - 0.33 * far)) as f32;
                }
                self.lp_state[channel][ear] = lp;
            }
        }
        for dst in out.iter_mut() {
            dst[0] = dst[0].clamp(-1.0, 1.0);
            dst[1] = dst[1].clamp(-1.0, 1.0);
        }
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let val = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let text = val.to_string();
        if text.is_empty() { None } else { Some(text) }
    }
}

/// Finds a single active WASAPI endpoint whose friendly name contains `needle` (case-insensitive).
pub fn find_wasapi_endpoint_id(needle: &str, capture: bool) -> Result<(String, String), String> {
    let _com = ComGuard::enter();
    let flow: EDataFlow = if capture { eCapture } else { eRender };
    if !capture && needle == "AirPods" {
        let status = query_audio_status();
        return status
            .airpods_render_id
            .zip(status.airpods_render_name)
            .ok_or_else(|| "Нет активного стереовыхода выбранных AirPods".to_string());
    }
    let needle_low = needle.to_lowercase();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
        let coll = en
            .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
            .map_err(|e| format!("EnumAudioEndpoints failed: {e}"))?;
        let count = coll.GetCount().unwrap_or(0);
        let mut matches = Vec::new();
        for i in 0..count {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(name) = friendly_name(&dev) else {
                continue;
            };
            let low = name.to_lowercase();
            // Skip Hands-Free AG / mono voice endpoints and 16ch virtual endpoints
            if low.contains("hands-free")
                || low.contains("головной телефон")
                || low.contains("16ch")
            {
                continue;
            }
            if low.contains(&needle_low)
                && let Ok(id_pw) = dev.GetId()
                && let Ok(id) = id_pw.to_string()
            {
                matches.push((id, name));
            }
        }
        if matches.len() != 1 {
            return Err(format!("Нужно одно активное устройство {needle} (стерео)"));
        }
        Ok(matches.remove(0))
    }
}

fn stereo_f32_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: 2,
        nSamplesPerSec: STUDIO_SAMPLE_RATE,
        nAvgBytesPerSec: STUDIO_SAMPLE_RATE * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// Native WASAPI shared-mode render stream pulling stereo `f32` audio from a `DriftRingBuffer`
/// (with optional `SpatialProcessor` applied on the render thread).
pub struct WasapiRenderWorker {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WasapiRenderWorker {
    pub fn start(
        endpoint_id: String,
        ring: Arc<DriftRingBuffer>,
        spatial: Option<Arc<SpatialParams>>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let stop_bg = Arc::clone(&stop);
        let alive_bg = Arc::clone(&alive);
        let handle = thread::Builder::new()
            .name("airpods-studio-render".to_string())
            .spawn(move || {
                run_render_thread(endpoint_id, ring, spatial, stop_bg, alive_bg, ready_tx);
            })
            .map_err(|e| format!("Failed to spawn render thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                alive,
                handle: Some(handle),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err("Таймаут запуска WASAPI вывода".to_string())
            }
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WasapiRenderWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

// Spatial applies the latest yaw *after* reading the drift ring. Frames already
// queued in WASAPI cannot follow a new head pose. Keep two 10 ms blocks ready on
// fast shared-mode endpoints, retaining the full allocation for scheduling gaps.
struct RenderQueue {
    capacity: u32,
    target: u32,
}

impl RenderQueue {
    fn new(capacity: u32, spatial_period_100ns: Option<i64>) -> Self {
        let target = match spatial_period_100ns {
            Some(1..=100_000) => capacity.min(STUDIO_SAMPLE_RATE / 50),
            _ => capacity,
        };
        Self { capacity, target }
    }

    fn writable(&mut self, padding: u32) -> usize {
        if padding == 0 {
            // If the audio engine drained the queue, stay conservative until
            // the next stream. Never change formats or restart the endpoint.
            self.target = self.capacity;
        }
        self.target.saturating_sub(padding) as usize
    }
}

fn run_render_thread(
    endpoint_id: String,
    ring: Arc<DriftRingBuffer>,
    spatial: Option<Arc<SpatialParams>>,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let _com = ComGuard::enter();
    let init = (|| -> Result<(IAudioClient, IAudioRenderClient, u32, windows::Win32::Foundation::HANDLE), String> {
        let wide: Vec<u16> = endpoint_id.encode_utf16().chain([0]).collect();
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
            let dev = en
                .GetDevice(PCWSTR(wide.as_ptr()))
                .map_err(|e| format!("GetDevice: {e}"))?;
            let client: IAudioClient = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient: {e}"))?;
            let fmt = stereo_f32_format();
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &fmt, None)
                .map_err(|e| format!("WASAPI render Initialize: {e}"))?;
            let event = CreateEventW(None, false, false, None)
                .map_err(|e| format!("CreateEventW: {e}"))?;
            client
                .SetEventHandle(event)
                .map_err(|e| {
                    let _ = CloseHandle(event);
                    format!("SetEventHandle: {e}")
                })?;
            let buf_frames = client
                .GetBufferSize()
                .map_err(|e| format!("GetBufferSize: {e}"))?;
            let render: IAudioRenderClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioRenderClient: {e}"))?;
            if let Ok(ptr) = render.GetBuffer(buf_frames) {
                std::ptr::write_bytes(ptr, 0, buf_frames as usize * 8);
                let _ = render.ReleaseBuffer(buf_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
            }
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;
            Ok((client, render, buf_frames, event))
        }
    })();

    let (client, render, buf_frames, event) = match init {
        Ok(v) => {
            let _ = ready_tx.send(Ok(()));
            v
        }
        Err(e) => {
            alive.store(false, Ordering::Relaxed);
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let spatial_period = spatial.as_ref().and_then(|_| {
        let mut period = 0;
        unsafe { client.GetDevicePeriod(Some(&mut period), None) }.ok()?;
        Some(period)
    });
    let mut queue = RenderQueue::new(buf_frames, spatial_period);
    let mut dsp = spatial.as_ref().map(|p| {
        let mut s = SpatialProcessor::new(STUDIO_SAMPLE_RATE as f64);
        s.reset(p.yaw() as f64);
        s
    });
    let mut raw_buf = vec![[0.0f32; 2]; buf_frames as usize];
    let mut out_buf = vec![[0.0f32; 2]; buf_frames as usize];

    while !stop.load(Ordering::Relaxed) {
        let wait = unsafe { WaitForSingleObject(event, 40) };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if wait != WAIT_OBJECT_0 {
            // Check if device was invalidated even if event timed out
            let pad = unsafe { client.GetCurrentPadding() };
            if pad.is_err() {
                break;
            }
            continue;
        }
        let Ok(padding) = (unsafe { client.GetCurrentPadding() }) else {
            break;
        };
        let avail = queue.writable(padding);
        if avail == 0 {
            continue;
        }
        let Ok(ptr) = (unsafe { render.GetBuffer(avail as u32) }) else {
            break;
        };
        let slice = &mut raw_buf[..avail];
        ring.read_into(slice, None);
        let src_slice = if let (Some(proc_dsp), Some(params)) = (dsp.as_mut(), spatial.as_ref()) {
            let dst = &mut out_buf[..avail];
            proc_dsp.render(slice, dst, params.yaw() as f64, params.width() as f64);
            dst
        } else {
            slice
        };
        unsafe {
            let dst_f32 = std::slice::from_raw_parts_mut(ptr as *mut [f32; 2], avail);
            if ring.is_muted() {
                dst_f32.fill([0.; 2]);
            } else {
                dst_f32.copy_from_slice(src_slice);
            }
            if render.ReleaseBuffer(avail as u32, 0).is_err() {
                break;
            }
        }
    }

    unsafe {
        let _ = client.Stop();
        let _ = CloseHandle(event);
    }
    alive.store(false, Ordering::Relaxed);
}

/// Native WASAPI shared-mode capture stream feeding stereo `f32` audio into a `DriftRingBuffer`.
pub struct WasapiCaptureWorker {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WasapiCaptureWorker {
    pub fn start(endpoint_id: String, ring: Arc<DriftRingBuffer>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let stop_bg = Arc::clone(&stop);
        let alive_bg = Arc::clone(&alive);
        let handle = thread::Builder::new()
            .name("airpods-studio-capture".to_string())
            .spawn(move || {
                run_capture_thread(endpoint_id, ring, stop_bg, alive_bg, ready_tx);
            })
            .map_err(|e| format!("Failed to spawn capture thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                alive,
                handle: Some(handle),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err("Таймаут запуска WASAPI захвата".to_string())
            }
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WasapiCaptureWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_capture_thread(
    endpoint_id: String,
    ring: Arc<DriftRingBuffer>,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let _com = ComGuard::enter();
    let init = (|| -> Result<(IAudioClient, IAudioCaptureClient, windows::Win32::Foundation::HANDLE), String> {
        let wide: Vec<u16> = endpoint_id.encode_utf16().chain([0]).collect();
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
            let dev = en
                .GetDevice(PCWSTR(wide.as_ptr()))
                .map_err(|e| format!("GetDevice: {e}"))?;
            let client: IAudioClient = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient: {e}"))?;
            let fmt = stereo_f32_format();
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &fmt, None)
                .map_err(|e| format!("WASAPI capture Initialize: {e}"))?;
            let event = CreateEventW(None, false, false, None)
                .map_err(|e| format!("CreateEventW: {e}"))?;
            client
                .SetEventHandle(event)
                .map_err(|e| {
                    let _ = CloseHandle(event);
                    format!("SetEventHandle: {e}")
                })?;
            let cap: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioCaptureClient: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;
            Ok((client, cap, event))
        }
    })();

    let (client, cap, event) = match init {
        Ok(v) => {
            let _ = ready_tx.send(Ok(()));
            v
        }
        Err(e) => {
            alive.store(false, Ordering::Relaxed);
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let mut silence = Vec::<[f32; 2]>::new();
    while !stop.load(Ordering::Relaxed) {
        let _ = unsafe { WaitForSingleObject(event, 40) };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        loop {
            let Ok(pkt_len) = (unsafe { cap.GetNextPacketSize() }) else {
                alive.store(false, Ordering::Relaxed);
                unsafe {
                    let _ = client.Stop();
                    let _ = CloseHandle(event);
                }
                return;
            };
            if pkt_len == 0 {
                break;
            }
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if unsafe { cap.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None) }.is_err() {
                alive.store(false, Ordering::Relaxed);
                unsafe {
                    let _ = client.Stop();
                    let _ = CloseHandle(event);
                }
                return;
            }
            let n = frames as usize;
            if n > 0 {
                if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || ptr.is_null() {
                    silence.clear();
                    silence.resize(n, [0.0; 2]);
                    ring.write(&silence);
                } else {
                    let slice = unsafe { std::slice::from_raw_parts(ptr as *const [f32; 2], n) };
                    ring.write(slice);
                }
            }
            if unsafe { cap.ReleaseBuffer(frames) }.is_err() {
                alive.store(false, Ordering::Relaxed);
                unsafe {
                    let _ = client.Stop();
                    let _ = CloseHandle(event);
                }
                return;
            }
        }
    }

    unsafe {
        let _ = client.Stop();
        let _ = CloseHandle(event);
    }
    alive.store(false, Ordering::Relaxed);
}

/// Restores stereo A2DP on both AirPods earbuds after `0x58` AAC-ELD mic stops.
///
/// Must be called strictly AFTER all WASAPI streams are dropped. No-op if AirPods audio is
/// already disconnected (e.g. user put earbuds in case).
pub fn reset_a2dp_after_mic() -> bool {
    thread::sleep(Duration::from_millis(350));
    if query_audio_status().airpods_render_id.is_none() {
        return false;
    }
    if connect_or_disconnect_airpods_audio(false).is_err() {
        return false;
    }
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(3) {
        if query_audio_status().airpods_render_id.is_none() {
            break;
        }
        thread::sleep(Duration::from_millis(120));
    }
    if query_audio_status().airpods_render_id.is_some() {
        return false;
    }
    thread::sleep(Duration::from_millis(600));
    if connect_or_disconnect_airpods_audio(true).is_err() {
        return false;
    }
    let t1 = Instant::now();
    while t1.elapsed() < Duration::from_secs(6) {
        if query_audio_status().airpods_render_id.is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(180));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_queues_two_blocks_then_returns_to_full_depth_after_a_drain() {
        let mut queue = RenderQueue::new(1920, Some(100_000));
        // The initial silent prefill must drain to the target before writing.
        assert_eq!(queue.writable(1440), 0);
        assert_eq!(queue.writable(960), 0);
        assert_eq!(queue.writable(480), 480);
        assert_eq!(queue.writable(0), 1920);
        assert_eq!(queue.writable(480), 1440);
    }

    #[test]
    fn render_queue_respects_capacity_and_preserves_voice_or_slow_endpoints() {
        for period in [None, Some(0), Some(-1), Some(150_000)] {
            assert_eq!(RenderQueue::new(1920, period).writable(480), 1440);
        }
        assert_eq!(RenderQueue::new(720, Some(50_000)).writable(240), 480);
        assert_eq!(RenderQueue::new(720, Some(50_000)).writable(800), 0);
    }

    #[test]
    fn ring_buffer_drift_compensation_survives_minus_109_ppm() {
        let ring = DriftRingBuffer::new(VOICE_CAPACITY, VOICE_TARGET_FILL);
        let mut out = vec![[0.0f32; 2]; 480];
        let mut src_acc = 0.0f64;
        for _ in 0..800 {
            src_acc += 480.0 * (1.0 - 0.000109);
            let n = src_acc.floor() as usize;
            src_acc -= n as f64;
            ring.write(&vec![[0.1, 0.1]; n]);
            ring.read_into(&mut out, None);
        }
        let (avail, drops, underruns, _rate) = ring.stats();
        assert_eq!(drops, 0);
        assert_eq!(underruns, 0);
        assert!((2400..=5200).contains(&avail));
    }

    #[test]
    fn aac_eld_decoder_initializes_and_survives_corrupt_unit() {
        let mut dec = AacEldDecoder::new().expect("ASC F8 E6 30 00 valid");
        let mut out = Vec::new();
        dec.decode_unit(&[0xFF, 0x00, 0xAB], &mut out);
        assert_eq!(out.len(), 360);
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn voice_processor_highpass_gate_agc_and_mute() {
        let mut v = VoiceProcessor::new(true);
        let ring = DriftRingBuffer::new(VOICE_CAPACITY, VOICE_TARGET_FILL);
        // Feed quiet background noise -> gate settles low
        let quiet: Vec<f32> = (0..480)
            .map(|i| 0.001 * (2.0 * PI * 500.0 * i as f64 / 48000.0).sin() as f32)
            .collect();
        for _ in 0..30 {
            v.process_into(&quiet, &ring);
        }
        let quiet_peak = v.peak();
        // Feed speech-level 1 kHz tone -> AGC boosts toward target and gate opens
        let speech: Vec<f32> = (0..480)
            .map(|i| 0.05 * (2.0 * PI * 1000.0 * i as f64 / 48000.0).sin() as f32)
            .collect();
        for _ in 0..25 {
            v.process_into(&speech, &ring);
        }
        assert!(v.peak() > quiet_peak * 10.0);

        v.set_muted(true);
        for _ in 0..10 {
            v.process_into(&speech, &ring);
        }
        let mut out = vec![[1.0f32; 2]; 480];
        ring.read_into(&mut out, None);
        assert!(out.iter().all(|f| f[0] == 0.0 && f[1] == 0.0));
    }

    #[test]
    fn spatial_processor_produces_ild_and_scales_with_width() {
        let tone: Vec<[f32; 2]> = (0..480)
            .map(|i| {
                let s = 0.3 * (2.0 * PI * 800.0 * i as f64 / 48000.0).sin() as f32;
                [s, s]
            })
            .collect();

        let mut sp = SpatialProcessor::new(48000.0);
        let mut out = vec![[0.0f32; 2]; 480];
        // Turn head right (+55 deg): fixed speakers shift left -> Left ear louder than Right ear
        for _ in 0..10 {
            sp.render(&tone, &mut out, 55.0, 1.0);
        }
        let rms_l = (out.iter().map(|f| f[0] * f[0]).sum::<f32>() / 480.0).sqrt();
        let rms_r = (out.iter().map(|f| f[1] * f[1]).sum::<f32>() / 480.0).sqrt();
        assert!(rms_l > rms_r * 1.4, "rms_l={rms_l} rms_r={rms_r}");
    }
}

#[cfg(test)]
#[test]
fn ring_plays_exact_fill_without_lookahead() {
    let ring = DriftRingBuffer::new(8, 4);
    ring.write(&[[0.25; 2]; 4]);
    let mut out = [[0.; 2]; 4];
    ring.read_into(&mut out, None);
    assert_eq!(out, [[0.25; 2]; 4]);
    assert_eq!(ring.stats().2, 0);
}

#[cfg(test)]
#[test]
fn ring_counts_oversize_write_once() {
    let ring = DriftRingBuffer::new(4, 2);
    ring.write(&[[0.25; 2]; 6]);
    assert_eq!(ring.stats().0, 4);
    assert_eq!(ring.stats().1, 1);
}

#[cfg(test)]
#[test]
fn voice_filter_recovers_after_nonfinite_sample() {
    let ring = DriftRingBuffer::new(128, 16);
    let mut voice = VoiceProcessor::new(true);
    voice.process_into(&[f32::NAN, 0.1], &ring);
    voice.process_into(&[0.2; 48], &ring);
    let mut out = [[0.; 2]; 32];
    ring.read_into(&mut out, None);
    assert!(out.iter().flatten().all(|v| v.is_finite()));
}

#[cfg(test)]
#[test]
fn spatial_tracking_recovers_after_invalid_yaw() {
    let mut spatial = SpatialProcessor::new(48000.);
    let mut out = [[0.; 2]; 128];
    for yaw in [f64::NAN, 12.] {
        spatial.render(&[[0.1; 2]; 128], &mut out, yaw, 1.);
    }
    assert!(spatial.last_yaw > 0. && spatial.last_yaw.is_finite());
    assert!(out.iter().flatten().all(|v| v.is_finite()));
}

#[cfg(test)]
#[test]
fn bypassed_voice_filter_has_no_old_tail() {
    let mut voice = VoiceProcessor::new(true);
    let ring = DriftRingBuffer::new(1024, 32);
    voice.process_into(&[0.4; 128], &ring);
    voice.set_clean(false);
    voice.process_into(&[0.; 128], &ring);
    voice.set_clean(true);
    ring.reset();
    voice.process_into(&[0.; 128], &ring);
    let mut out = [[0.; 2]; 64];
    ring.read_into(&mut out, None);
    assert_eq!(out, [[0.; 2]; 64]);
}

#[cfg(test)]
#[test]
fn spatial_filters_recover_from_bad_pcm() {
    let mut dsp = SpatialProcessor::new(48_000.);
    let mut out = [[0.; 2]; 128];
    dsp.render(&[[f32::NAN; 2]; 128], &mut out, 0., 1.);
    for _ in 0..3 {
        dsp.render(&[[0.25; 2]; 128], &mut out, 0., 1.);
    }
    assert!(out.iter().flatten().all(|v| v.is_finite() && *v > 0.));
}
