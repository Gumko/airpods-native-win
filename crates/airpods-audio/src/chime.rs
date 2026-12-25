use crate::coreaudio::{ComGuard, query_audio_status};
use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, DEVICE_STATE_ACTIVE,
    IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::PCWSTR;

const SAMPLE_RATE: u32 = 48_000;
const MAX_CHIME_DURATION: Duration = Duration::from_secs(12);

/// Earbud channel to play the Find My locator chime on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ChimeSide {
    Left = 1,
    Right = 2,
}

impl ChimeSide {
    fn from_atomic(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Left),
            2 => Some(Self::Right),
            _ => None,
        }
    }
}

/// Pure-Rust WASAPI locator chime ("Find My Earbud") routed strictly to the active AirPods
/// stereo A2DP endpoint (never PC speakers), isolated strictly to the Left or Right channel,
/// with a hearing-safe progressive ramp-in and automatic timeout.
pub struct FindBudChime {
    cancel: Arc<AtomicBool>,
    active: Arc<AtomicU8>,
    worker: Option<JoinHandle<Result<(), String>>>,
}

impl Default for FindBudChime {
    fn default() -> Self {
        Self::new()
    }
}

impl FindBudChime {
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicU8::new(0)),
            worker: None,
        }
    }

    pub fn active_side(&self) -> Option<ChimeSide> {
        ChimeSide::from_atomic(self.active.load(Ordering::Acquire))
    }

    pub fn is_playing(&self) -> bool {
        self.active_side().is_some()
    }

    pub fn take_error(&mut self) -> Option<String> {
        if self.worker.as_ref().is_some_and(|h| h.is_finished()) {
            return self
                .worker
                .take()?
                .join()
                .unwrap_or_else(|_| Err("Chime worker failed".into()))
                .err();
        }
        None
    }

    pub fn start(&mut self, side: ChimeSide, valid_until: Instant) -> Result<(), String> {
        self.stop();

        let status = query_audio_status();
        if status.airpods_hfp_render_default {
            return Err("AirPods audio is in Hands-Free mode".to_string());
        }
        let Some(endpoint_id) = status.airpods_render_id else {
            return Err("AirPods audio output is not active".to_string());
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::clone(&self.active);
        active.store(side as u8, Ordering::Release);
        self.cancel = Arc::clone(&cancel);

        let worker = thread::Builder::new()
            .name("airpods-find-chime".to_string())
            .spawn(move || {
                let result = run_chime_session(&endpoint_id, side, &cancel, valid_until);
                active.store(0, Ordering::Release);
                result.map_err(|e| format!("WASAPI: {e}"))
            })
            .map_err(|e| {
                self.active.store(0, Ordering::Release);
                format!("Failed to spawn chime thread: {e}")
            })?;
        self.worker = Some(worker);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.active.store(0, Ordering::Release);
    }
}

impl Drop for FindBudChime {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_chime_session(
    endpoint_id: &str,
    side: ChimeSide,
    cancel: &AtomicBool,
    valid_until: Instant,
) -> windows::core::Result<()> {
    let _com = ComGuard::enter();
    let wide: Vec<u16> = endpoint_id.encode_utf16().chain([0]).collect();

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
        if device.GetState()? != DEVICE_STATE_ACTIVE {
            return Ok(());
        }

        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let pcm = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // 200 ms shared buffer converted automatically to endpoint mix format
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            2_000_000,
            0,
            &pcm,
            None,
        )?;
        let buffer_frames = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;

        let mut sample_cursor: u64 = 0;
        let started_at = Instant::now();

        // Prime the initial buffer before starting playback
        let ptr = render.GetBuffer(buffer_frames)?;
        let dst = std::slice::from_raw_parts_mut(ptr.cast::<i16>(), buffer_frames as usize * 2);
        render_chime_frames(dst, side, &mut sample_cursor);
        render.ReleaseBuffer(buffer_frames, 0)?;

        if cancel.load(Ordering::Acquire) || Instant::now() >= valid_until {
            return Ok(());
        }
        client.Start()?;

        while !cancel.load(Ordering::Acquire)
            && Instant::now() < valid_until
            && started_at.elapsed() < MAX_CHIME_DURATION
        {
            thread::sleep(Duration::from_millis(25));
            if device.GetState().ok() != Some(DEVICE_STATE_ACTIVE) {
                break;
            }
            let padding = client.GetCurrentPadding()?;
            let avail = buffer_frames.saturating_sub(padding);
            if avail > 0 {
                let ptr = render.GetBuffer(avail)?;
                let dst = std::slice::from_raw_parts_mut(ptr.cast::<i16>(), avail as usize * 2);
                render_chime_frames(dst, side, &mut sample_cursor);
                render.ReleaseBuffer(avail, 0)?;
            }
        }

        let _ = client.Stop();
    }
    Ok(())
}

/// Renders interleaved stereo 16-bit PCM frames (`[L, R, L, R, ...]`) for a repeating ascending
/// triple-chirp (`2400 -> 3100 -> 3800 Hz`) isolated strictly to `side`, with gentle ramp-in.
pub(crate) fn render_chime_frames(out_interleaved: &mut [i16], side: ChimeSide, cursor: &mut u64) {
    let sr = SAMPLE_RATE as f32;
    let cycle_samples = (SAMPLE_RATE as u64 * 1200) / 1000; // 1.2 s repeat period
    let note_len = (SAMPLE_RATE as u64 * 90) / 1000; // 90 ms tone
    let note_step = (SAMPLE_RATE as u64 * 140) / 1000; // 90 ms tone + 50 ms gap
    let fade_samples = ((SAMPLE_RATE as u64 * 8) / 1000).max(1) as f32; // 8 ms anti-click fade
    const FREQS: [f32; 3] = [2400.0, 3100.0, 3800.0];

    let (frames, _) = out_interleaved.as_chunks_mut::<2>();
    for frame in frames {
        let idx = *cursor;
        *cursor = idx.wrapping_add(1);

        let cycle_idx = idx / cycle_samples;
        let pos_in_cycle = idx % cycle_samples;

        // Hearing-safe progressive ramp over the first 3 bursts: 0.22 -> 0.50 -> 0.80
        let gain = match cycle_idx {
            0 => 0.22_f32,
            1 => 0.50_f32,
            _ => 0.80_f32,
        };

        let mut sample_f = 0.0_f32;
        let note_idx = (pos_in_cycle / note_step) as usize;
        if note_idx < FREQS.len() {
            let note_pos = pos_in_cycle % note_step;
            if note_pos < note_len {
                let env_in = ((note_pos as f32) / fade_samples).min(1.0);
                let env_out = (((note_len - 1 - note_pos) as f32) / fade_samples).min(1.0);
                let env = env_in.min(env_out);
                let t = (note_pos as f32) / sr;
                // Fundamental + subtle 2nd harmonic for crisp audibility even from across a room
                let wave = (TAU * FREQS[note_idx] * t).sin() * 0.85
                    + (TAU * (FREQS[note_idx] * 2.0) * t).sin() * 0.15;
                sample_f = wave * env * gain;
            }
        }

        let pcm = (sample_f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        match side {
            ChimeSide::Left => {
                frame[0] = pcm;
                frame[1] = 0;
            }
            ChimeSide::Right => {
                frame[0] = 0;
                frame[1] = pcm;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_strictly_isolates_left_and_right_channels_and_ramps_up() {
        // Check Left-only isolation across first 3 cycles (3.6 s)
        let mut cursor = 0u64;
        let mut buf_l = vec![0i16; (SAMPLE_RATE as usize) * 2]; // 1 second
        render_chime_frames(&mut buf_l, ChimeSide::Left, &mut cursor);
        let peak_l_first = buf_l.iter().step_by(2).map(|&s| s.unsigned_abs()).max().unwrap();
        let peak_r_first = buf_l.iter().skip(1).step_by(2).map(|&s| s.unsigned_abs()).max().unwrap();
        assert_eq!(peak_r_first, 0, "Right channel must stay dead silent for Left chime");
        assert!(peak_l_first > 2_000 && peak_l_first < 10_000, "First burst must be gentle: {peak_l_first}");

        // Advance to 3rd burst (cycle 2 at 2.4 s) and verify louder ramp
        let mut cursor_r = (SAMPLE_RATE as u64 * 2400) / 1000;
        let mut buf_r = vec![0i16; (SAMPLE_RATE as usize / 2) * 2];
        render_chime_frames(&mut buf_r, ChimeSide::Right, &mut cursor_r);
        let peak_l_third = buf_r.iter().step_by(2).map(|&s| s.unsigned_abs()).max().unwrap();
        let peak_r_third = buf_r.iter().skip(1).step_by(2).map(|&s| s.unsigned_abs()).max().unwrap();
        assert_eq!(peak_l_third, 0, "Left channel must stay dead silent for Right chime");
        assert!(peak_r_third > peak_l_first * 2, "Third burst must ramp up clearly: {peak_r_third} vs {peak_l_first}");
    }
}
