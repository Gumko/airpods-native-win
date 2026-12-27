use crate::coreaudio::query_audio_status;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENDPOINT_CREATE_FAILED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::PCWSTR;

/// Optional WASAPI silent stream that keeps the Bluetooth A2DP link awake while AirPods are
/// actively connected and worn, preventing wake-up pops and notification clipping.
///
/// Immediately releases `IAudioClient` when AirPods disconnect or go into the case so Windows
/// can tear down and cleanly rebuild the A2DP AVDTP stream with zero reconnect delay.
pub struct KeepAliveStream {
    enabled: Arc<AtomicBool>,
    allow_active: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl KeepAliveStream {
    pub fn new(initial_enabled: bool) -> Self {
        let enabled = Arc::new(AtomicBool::new(initial_enabled));
        let allow_active = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));

        let en_bg = Arc::clone(&enabled);
        let allow_bg = Arc::clone(&allow_active);
        let run_bg = Arc::clone(&running);
        let worker = thread::Builder::new()
            .name("airpods-keepalive".to_string())
            .spawn(move || keepalive_loop(en_bg, allow_bg, run_bg))
            .ok();

        Self {
            enabled,
            allow_active,
            running,
            worker,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Gates keep-alive on live AirPods wear/connection state so the WASAPI handle is dropped
    /// immediately when buds enter the case or disconnect.
    pub fn set_device_ready(&self, ready: bool) {
        self.allow_active.store(ready, Ordering::Relaxed);
    }

    pub fn stop(&mut self) {
        self.enabled.store(false, Ordering::SeqCst);
        self.allow_active.store(false, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for KeepAliveStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn keepalive_loop(
    enabled: Arc<AtomicBool>,
    allow_active: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
) {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };

    while running.load(Ordering::Relaxed) {
        if !enabled.load(Ordering::Relaxed) || !allow_active.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(250));
            continue;
        }

        let status = query_audio_status();
        let Some(endpoint_id) = status
            .airpods_render_id
            .filter(|_| status.airpods_is_default_render && !status.airpods_hfp_render_default)
        else {
            thread::sleep(Duration::from_millis(600));
            continue;
        };

        run_silent_session(&endpoint_id, &enabled, &allow_active, &running);
        thread::sleep(Duration::from_millis(400));
    }

    if com_ok {
        unsafe { CoUninitialize() };
    }
}

struct SilentStream {
    render: IAudioRenderClient,
    client: IAudioClient,
    device: IMMDevice,
    frames: u32,
}

fn mix_format_ready(mix: *const WAVEFORMATEX) -> bool {
    if mix.is_null() {
        return false;
    }
    let format = unsafe { std::ptr::read_unaligned(mix) };
    let channels = format.nChannels;
    let rate = format.nSamplesPerSec;
    channels > 0 && rate > 0 && format.nBlockAlign > 0 && format.nAvgBytesPerSec > 0
}

impl SilentStream {
    fn start(endpoint_id: &str) -> windows::core::Result<Self> {
        let mut last_err = None;
        for attempt in 0..8 {
            match Self::try_start(endpoint_id) {
                Ok(stream) => return Ok(stream),
                Err(err)
                    if err.code() == AUDCLNT_E_UNSUPPORTED_FORMAT
                        || err.code() == AUDCLNT_E_DEVICE_INVALIDATED =>
                {
                    last_err = Some(err);
                    if attempt + 1 < 8 {
                        thread::sleep(Duration::from_millis(120));
                    }
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap_or_else(|| AUDCLNT_E_UNSUPPORTED_FORMAT.into()))
    }

    fn try_start(endpoint_id: &str) -> windows::core::Result<Self> {
        let wide: Vec<u16> = endpoint_id.encode_utf16().chain([0]).collect();
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = en.GetDevice(PCWSTR(wide.as_ptr()))?;
            if device.GetState()? != DEVICE_STATE_ACTIVE {
                return Err(AUDCLNT_E_DEVICE_INVALIDATED.into());
            }
            let mut client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let mix_ready = mix_format_ready(mix);
            let result = if mix_ready {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 5_000_000, 0, mix, None)
            } else {
                Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into())
            };
            CoTaskMemFree(Some(mix.cast()));
            if result
                .as_ref()
                .is_err_and(|e| e.code() == AUDCLNT_E_UNSUPPORTED_FORMAT)
            {
                // A freshly enumerated Bluetooth endpoint can advertise a mix
                // the engine is not ready to open yet. Retry PCM shared mode
                // with the Windows converter before giving up on this attempt.
                client = device.Activate(CLSCTX_ALL, None)?;
                let pcm = WAVEFORMATEX {
                    wFormatTag: 1,
                    nChannels: 2,
                    nSamplesPerSec: 48_000,
                    nAvgBytesPerSec: 192_000,
                    nBlockAlign: 4,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                    0,
                    0,
                    &pcm,
                    None,
                )?;
            } else {
                result?;
            }
            let frames = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            render.GetBuffer(frames)?;
            render.ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            client.Start()?;
            Ok(Self {
                render,
                client,
                device,
                frames,
            })
        }
    }

    fn refill(&self) -> windows::core::Result<()> {
        unsafe {
            let avail = self.frames.saturating_sub(self.client.GetCurrentPadding()?);
            if avail > 0 {
                self.render.GetBuffer(avail)?;
                self.render
                    .ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
        }
        Ok(())
    }
}

impl Drop for SilentStream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[derive(Debug)]
pub struct RenderFailure {
    pub message: String,
    pub reconnectable: bool,
}

impl From<windows::core::Error> for RenderFailure {
    fn from(err: windows::core::Error) -> Self {
        // Never tear down another application's exclusive session or try to
        // repair a stopped Windows audio service by reconnecting Bluetooth.
        Self {
            reconnectable: matches!(
                err.code(),
                AUDCLNT_E_DEVICE_INVALIDATED
                    | AUDCLNT_E_UNSUPPORTED_FORMAT
                    | AUDCLNT_E_ENDPOINT_CREATE_FAILED
                    | AUDCLNT_E_RESOURCES_INVALIDATED
            ),
            message: format!("WASAPI: {err}"),
        }
    }
}

/// Call off the UI thread. ACTIVE is published before Windows can necessarily
/// start the stream. Verify that the shared engine consumes actual buffer frames.
pub fn probe_render(endpoint_id: &str) -> Result<(), RenderFailure> {
    let _com = crate::coreaudio::ComGuard::enter();
    let stream = SilentStream::start(endpoint_id)?;
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(30));
        if unsafe { stream.client.GetCurrentPadding()? } < stream.frames {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_millis(800) {
            return Err(RenderFailure {
                message: "WASAPI: playback buffer stalled".to_string(),
                reconnectable: true,
            });
        }
    }
}

fn run_silent_session(
    endpoint_id: &str,
    enabled: &AtomicBool,
    allow_active: &AtomicBool,
    running: &AtomicBool,
) {
    let Ok(stream) = SilentStream::start(endpoint_id) else {
        return;
    };
    while running.load(Ordering::Relaxed)
        && enabled.load(Ordering::Relaxed)
        && allow_active.load(Ordering::Relaxed)
    {
        thread::sleep(Duration::from_millis(120));
        if unsafe { stream.device.GetState() }.ok() != Some(DEVICE_STATE_ACTIVE)
            || stream.refill().is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_SERVICE_NOT_RUNNING};

    #[test]
    fn failed_mix_and_pcm_can_recover_after_reconnecting_the_endpoint() {
        assert!(
            RenderFailure::from(windows::core::Error::from(AUDCLNT_E_UNSUPPORTED_FORMAT))
                .reconnectable
        );
    }

    #[test]
    fn empty_mix_format_is_not_ready() {
        assert!(!mix_format_ready(std::ptr::null()));
        let empty = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 0,
            nSamplesPerSec: 0,
            nAvgBytesPerSec: 0,
            nBlockAlign: 0,
            wBitsPerSample: 0,
            cbSize: 0,
        };
        assert!(!mix_format_ready(&empty));
        let ready = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 192_000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        assert!(mix_format_ready(&ready));
    }

    #[test]
    fn exclusive_mode_and_system_errors_must_not_cycle_bluetooth() {
        for code in [AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_SERVICE_NOT_RUNNING] {
            assert!(!RenderFailure::from(windows::core::Error::from(code)).reconnectable);
        }
        assert!(
            RenderFailure::from(windows::core::Error::from(AUDCLNT_E_ENDPOINT_CREATE_FAILED))
                .reconnectable
        );
    }
}

#[cfg(test)]
#[test]
fn rejects_unusable_mix_alignment() {
    let mut format = WAVEFORMATEX {
        wFormatTag: 1, nChannels: 2, nSamplesPerSec: 48000,
        nAvgBytesPerSec: 192000, nBlockAlign: 0, wBitsPerSample: 16, cbSize: 0,
    };
    assert!(!mix_format_ready(&format));
    format.nBlockAlign = 4;
    assert!(mix_format_ready(&format));
}
