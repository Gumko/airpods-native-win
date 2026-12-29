use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED, EDataFlow, ERole, IAudioClient,
    IDeviceTopology, IMMDevice, IMMDeviceEnumerator, IPart, MMDeviceEnumerator, WAVEFORMATEX,
    eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, interface};

/// Undocumented-but-standard Windows Vista..11 COM `IPolicyConfig` CLSID for default endpoint switching.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Windows Bluetooth Audio KS Property Set (`KSPROPSETID_BtAudio`).
const KSPROPSETID_BT_AUDIO: GUID = GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d);
const KSPROPERTY_ONESHOT_RECONNECT: u32 = 0;
const KSPROPERTY_ONESHOT_DISCONNECT: u32 = 1;
const KSPROPERTY_TYPE_GET: u32 = 0x0000_0001;

#[repr(C)]
struct KsProperty {
    set: GUID,
    id: u32,
    flags: u32,
}

#[interface("28F54685-06FD-11D2-B27A-00A0C9223196")]
unsafe trait IKsControl: IUnknown {
    fn ks_property(
        &self,
        property: *const KsProperty,
        property_length: u32,
        property_data: *mut c_void,
        data_length: u32,
        bytes_returned: *mut u32,
    ) -> HRESULT;
    fn ks_method(
        &self,
        method: *const KsProperty,
        method_length: u32,
        method_data: *mut c_void,
        data_length: u32,
        bytes_returned: *mut u32,
    ) -> HRESULT;
    fn ks_event(
        &self,
        event: *const KsProperty,
        event_length: u32,
        event_data: *mut c_void,
        data_length: u32,
        bytes_returned: *mut u32,
    ) -> HRESULT;
}

#[interface("F8679F50-850A-41CF-9C72-430F290290C8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self, device_id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    fn get_device_format(
        &self,
        device_id: PCWSTR,
        default_flag: i32,
        format: *mut *mut c_void,
    ) -> HRESULT;
    fn reset_device_format(&self, device_id: PCWSTR) -> HRESULT;
    fn set_device_format(
        &self,
        device_id: PCWSTR,
        endpoint_format: *mut c_void,
        mix_format: *mut c_void,
    ) -> HRESULT;
    fn get_processing_period(
        &self,
        device_id: PCWSTR,
        default_flag: i32,
        default_period: *mut i64,
        min_period: *mut i64,
    ) -> HRESULT;
    fn set_processing_period(&self, device_id: PCWSTR, period: *mut i64) -> HRESULT;
    fn get_share_mode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn set_share_mode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn get_property_value(
        &self,
        device_id: PCWSTR,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    fn set_property_value(
        &self,
        device_id: PCWSTR,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    fn set_default_endpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    fn set_endpoint_visibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioStatusSnapshot {
    pub airpods_render_id: Option<String>,
    pub airpods_render_name: Option<String>,
    pub airpods_render_mix: Option<(u16, u32)>,
    pub airpods_has_distinct_stereo: bool,
    pub airpods_is_default_render: bool,
    /// Explicit selection also owns the console and communications roles.
    pub airpods_is_default_render_all_roles: bool,
    pub airpods_hfp_render_default: bool,
    pub airpods_hfp_capture_default: bool,
    pub fallback_mic_id: Option<String>,
    pub fallback_mic_name: Option<String>,
    pub cable_capture_id: Option<String>,
    pub cable_is_default_capture_all_roles: bool,
    pub default_capture_id: Option<String>,
    pub airpods_capture_id: Option<String>,
    pub volume_pct: Option<u8>,
    pub muted: bool,
}

pub(crate) struct ComGuard(bool);

impl ComGuard {
    pub(crate) fn enter() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        Self(ok)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

static TARGET: std::sync::Mutex<Option<GUID>> = std::sync::Mutex::new(None);

fn container_guid(bytes: [u8; 16]) -> GUID {
    GUID::from_values(
        u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
        u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
        bytes[8..].try_into().unwrap(),
    )
}

pub fn set_airpods_container(container: Option<[u8; 16]>) {
    if let Ok(mut target) = TARGET.lock() {
        *target = container.map(container_guid);
    }
}

fn matches_target(dev: &IMMDevice, lower: &str, target: Option<GUID>) -> bool {
    use windows::Win32::{
        Devices::FunctionDiscovery::PKEY_Device_ContainerId,
        System::Com::StructuredStorage::PropVariantToGUID,
    };
    let Some(target) = target else {
        return is_airpods_name(lower);
    };
    unsafe {
        dev.OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_ContainerId))
            .and_then(|prop| PropVariantToGUID(&prop))
            .ok()
            == Some(target)
    }
}

fn is_airpods_name(name_lower: &str) -> bool {
    name_lower.contains("airpods")
}

fn is_hfp_name(name_lower: &str) -> bool {
    [
        "hands-free",
        "handsfree",
        "hands‑free",
        "hands‐free",
        "hands free",
        "головной телефон",
        "громкая связь",
        "ag audio",
        "headset earphone",
    ]
    .iter()
    .any(|label| name_lower.contains(label))
}

fn mix_looks_like_hfp(channels: u16, rate: u32) -> bool {
    channels == 1 || (rate > 0 && rate <= 16_000)
}

struct MixCacheEntry {
    at: Instant,
    channels: u16,
    rate: u32,
}

static MIX_CACHE: Mutex<Option<HashMap<String, MixCacheEntry>>> = Mutex::new(None);
static LAST_HFP_RECONNECT: Mutex<Option<Instant>> = Mutex::new(None);

unsafe fn endpoint_mix(dev: &IMMDevice) -> Option<(u16, u32)> {
    let id = unsafe { get_endpoint_id(dev) };
    if let Some(id) = id.as_ref()
        && let Ok(guard) = MIX_CACHE.lock()
        && let Some(cache) = guard.as_ref()
        && let Some(entry) = cache.get(id)
        && entry.at.elapsed() < Duration::from_millis(1000)
    {
        return Some((entry.channels, entry.rate));
    }
    let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None).ok()? };
    let mix = unsafe { client.GetMixFormat().ok()? };
    if mix.is_null() {
        return None;
    }
    let format: WAVEFORMATEX = unsafe { std::ptr::read_unaligned(mix) };
    unsafe { CoTaskMemFree(Some(mix.cast())) };
    let sample = (format.nChannels, format.nSamplesPerSec);
    if let Some(id) = id
        && let Ok(mut guard) = MIX_CACHE.lock()
    {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(
                id,
                MixCacheEntry {
                    at: Instant::now(),
                    channels: sample.0,
                    rate: sample.1,
                },
            );
    }
    Some(sample)
}

fn reconnect_airpods_audio_throttled() -> bool {
    if let Ok(mut last) = LAST_HFP_RECONNECT.lock() {
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(3)) {
            return false;
        }
        *last = Some(Instant::now());
    }
    let _ = connect_or_disconnect_airpods_audio(true);
    true
}

unsafe fn get_endpoint_id(dev: &IMMDevice) -> Option<String> {
    let ptr = unsafe { dev.GetId().ok()? };
    let id = unsafe { ptr.to_string().ok() };
    unsafe { CoTaskMemFree(Some(ptr.0 as *const c_void)) };
    id
}

unsafe fn get_endpoint_name(dev: &IMMDevice) -> Option<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ).ok()? };
    let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName).ok()? };
    Some(prop.to_string())
}

unsafe fn get_default_id(en: &IMMDeviceEnumerator, flow: EDataFlow, role: ERole) -> Option<String> {
    let dev = unsafe { en.GetDefaultAudioEndpoint(flow, role).ok()? };
    unsafe { get_endpoint_id(&dev) }
}

unsafe fn read_endpoint_volume(dev: &IMMDevice) -> Option<(u8, bool)> {
    let vol: IAudioEndpointVolume = unsafe { dev.Activate(CLSCTX_ALL, None).ok()? };
    let scalar = unsafe { vol.GetMasterVolumeLevelScalar().ok()? };
    let muted = unsafe { vol.GetMute().map(|b| b.as_bool()).unwrap_or(false) };
    Some(((scalar * 100.0).round().clamp(0.0, 100.0) as u8, muted))
}

pub fn query_audio_status() -> AudioStatusSnapshot {
    let target = *TARGET.lock().unwrap();
    query_for(target)
}

fn query_for(target: Option<GUID>) -> AudioStatusSnapshot {
    let _com = ComGuard::enter();
    let mut out = AudioStatusSnapshot::default();

    unsafe {
        let Ok(en): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return out;
        };

        let def_render_console = get_default_id(&en, eRender, eConsole);
        let def_render_media = get_default_id(&en, eRender, eMultimedia);
        let def_render_comms = get_default_id(&en, eRender, eCommunications);
        let def_capture_console = get_default_id(&en, eCapture, eConsole);
        let def_capture_media = get_default_id(&en, eCapture, eMultimedia);
        let def_capture_comms = get_default_id(&en, eCapture, eCommunications);
        out.default_capture_id = def_capture_comms
            .clone()
            .or_else(|| def_capture_console.clone())
            .or_else(|| def_capture_media.clone());

        if let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATE_ACTIVE.0)) {
            let count = col.GetCount().unwrap_or(0);
            struct StereoPick {
                id: String,
                name: String,
                is_def: bool,
                mix: Option<(u16, u32)>,
                volume: Option<(u8, bool)>,
            }
            struct HfpPick {
                id: String,
                name: String,
                mix: Option<(u16, u32)>,
            }
            let mut stereo: Option<StereoPick> = None;
            let mut hfp: Option<HfpPick> = None;
            for i in 0..count {
                let Ok(dev) = col.Item(i) else {
                    continue;
                };
                let (Some(id), Some(name)) = (get_endpoint_id(&dev), get_endpoint_name(&dev))
                else {
                    continue;
                };
                let lower = name.to_lowercase();
                if !matches_target(&dev, &lower, target) {
                    continue;
                }
                let is_def = def_render_media
                    .as_deref()
                    .or(def_render_console.as_deref())
                    == Some(id.as_str());

                let mix = endpoint_mix(&dev);
                let mix_hfp =
                    mix.is_some_and(|(channels, rate)| mix_looks_like_hfp(channels, rate));
                if is_hfp_name(&lower) || mix_hfp {
                    if is_def
                        || def_render_comms.as_deref() == Some(id.as_str())
                        || def_render_console.as_deref() == Some(id.as_str())
                    {
                        out.airpods_hfp_render_default = true;
                    }
                    if hfp.is_none() {
                        hfp = Some(HfpPick { id, name, mix });
                    }
                } else if stereo.as_ref().is_none_or(|pick| !pick.is_def || is_def) {
                    stereo = Some(StereoPick {
                        id,
                        name,
                        is_def,
                        mix,
                        volume: read_endpoint_volume(&dev),
                    });
                }
            }
            // Prefer the stereo A2DP endpoint even when Hands-Free is currently default.
            if let Some(StereoPick {
                id,
                name,
                is_def,
                mix,
                volume,
            }) = stereo
            {
                out.airpods_is_default_render_all_roles = all_render_roles_match(
                    &id,
                    [
                        def_render_console.as_deref(),
                        def_render_media.as_deref(),
                        def_render_comms.as_deref(),
                    ],
                );
                out.airpods_render_id = Some(id);
                out.airpods_render_name = Some(name);
                out.airpods_render_mix = mix;
                out.airpods_has_distinct_stereo = true;
                out.airpods_is_default_render = is_def;
                if let Some((pct, muted)) = volume {
                    out.volume_pct = Some(pct);
                    out.muted = muted;
                }
            } else if let Some(HfpPick { id, name, mix }) = hfp {
                // Windows 11 keeps the Headphones name while the unified
                // endpoint is in HFP. Still remember the id so A2DP can return.
                out.airpods_render_id = Some(id);
                out.airpods_render_name = Some(name);
                out.airpods_render_mix = mix;
                out.airpods_has_distinct_stereo = false;
            }
        }

        if let Ok(col) = en.EnumAudioEndpoints(eCapture, DEVICE_STATE(DEVICE_STATE_ACTIVE.0)) {
            let count = col.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(dev) = col.Item(i) else {
                    continue;
                };
                let (Some(id), Some(name)) = (get_endpoint_id(&dev), get_endpoint_name(&dev))
                else {
                    continue;
                };
                let lower = name.to_lowercase();
                let is_def = def_capture_console.as_deref() == Some(id.as_str())
                    || def_capture_media.as_deref() == Some(id.as_str())
                    || def_capture_comms.as_deref() == Some(id.as_str());

                if lower.contains("cable output") {
                    out.cable_capture_id = Some(id.clone());
                    out.cable_is_default_capture_all_roles = [
                        def_capture_console.as_deref(),
                        def_capture_media.as_deref(),
                        def_capture_comms.as_deref(),
                    ]
                    .iter()
                    .all(|d| *d == Some(id.as_str()));
                }
                // Windows 11 names the AirPods mic "Микрофон (AirPods)" without
                // Hands-Free. Any AirPods capture endpoint can pull the radio into HFP.
                if matches_target(&dev, &lower, target) {
                    out.airpods_capture_id = Some(id.clone());
                    if is_def {
                        out.airpods_hfp_capture_default = true;
                    }
                } else if !lower.contains("cable output")
                    && (out.fallback_mic_id.is_none() || is_def)
                {
                    out.fallback_mic_id = Some(id);
                    out.fallback_mic_name = Some(name);
                }
            }
        }
    }

    out
}

/// Natively connects or disconnects the paired AirPods A2DP audio device in user-mode
/// (zero administrator privileges) via `IDeviceTopology` + `IKsControl` (`KSPROPSETID_BtAudio`).
pub fn connect_or_disconnect_airpods_audio(connect: bool) -> Result<(), String> {
    let target = *TARGET.lock().unwrap();
    request_connection(target, connect)
}

fn request_connection(target: Option<GUID>, connect: bool) -> Result<(), String> {
    let _com = ComGuard::enter();

    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;

        let mask = DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0);
        let col = en
            .EnumAudioEndpoints(eRender, mask)
            .map_err(|e| format!("EnumAudioEndpoints failed: {e}"))?;

        let count = col.GetCount().unwrap_or(0);
        let mut target_dev: Option<IMMDevice> = None;

        for i in 0..count {
            let Ok(dev) = col.Item(i) else {
                continue;
            };
            let Some(name) = get_endpoint_name(&dev) else {
                continue;
            };
            let lower = name.to_lowercase();
            if matches_target(&dev, &lower, target) && !is_hfp_name(&lower) {
                let active = dev.GetState().ok() == Some(DEVICE_STATE_ACTIVE);
                if active || target_dev.is_none() {
                    target_dev = Some(dev);
                }
                if active {
                    break;
                }
            }
        }

        let dev = target_dev.ok_or_else(|| {
            "AirPods audio endpoint not found (pair in Windows first)".to_string()
        })?;

        let topo: IDeviceTopology = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IDeviceTopology failed: {e}"))?;
        let conn = topo
            .GetConnector(0)
            .map_err(|e| format!("GetConnector(0) failed: {e}"))?;
        let peer_conn = conn
            .GetConnectedTo()
            .map_err(|e| format!("GetConnectedTo failed: {e}"))?;
        let peer_part: IPart = peer_conn
            .cast()
            .map_err(|e| format!("IPart cast failed: {e}"))?;
        let adapter_topo = peer_part
            .GetTopologyObject()
            .map_err(|e| format!("GetTopologyObject failed: {e}"))?;
        let adapter_id_ptr = adapter_topo
            .GetDeviceId()
            .map_err(|e| format!("GetDeviceId failed: {e}"))?;

        let adapter_dev_res = en.GetDevice(PCWSTR(adapter_id_ptr.0));
        CoTaskMemFree(Some(adapter_id_ptr.0 as *const c_void));
        let adapter_dev = adapter_dev_res.map_err(|e| format!("GetDevice(adapter) failed: {e}"))?;

        let ks: IKsControl = adapter_dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IKsControl activate failed: {e}"))?;

        let prop = KsProperty {
            set: KSPROPSETID_BT_AUDIO,
            id: if connect {
                KSPROPERTY_ONESHOT_RECONNECT
            } else {
                KSPROPERTY_ONESHOT_DISCONNECT
            },
            flags: KSPROPERTY_TYPE_GET,
        };
        let mut bytes_returned = 0u32;
        let hr = ks.ks_property(
            &prop,
            size_of::<KsProperty>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
        );
        if hr.is_ok() {
            Ok(())
        } else {
            Err(format!(
                "BT audio {} failed: 0x{:08X}",
                if connect { "connect" } else { "disconnect" },
                hr.0 as u32
            ))
        }
    }
}

fn set_default_endpoint_all_roles(device_id: &str) -> Result<(), String> {
    let _com = ComGuard::enter();
    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let cfg: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
            .map_err(|e| format!("IPolicyConfig unavailable: {e}"))?;
        for role in [eConsole, eMultimedia, eCommunications] {
            let hr = cfg.set_default_endpoint(PCWSTR(wide.as_ptr()), role);
            if hr.is_err() {
                return Err(format!("SetDefaultEndpoint failed: 0x{:08X}", hr.0 as u32));
            }
        }
    }
    Ok(())
}

fn all_render_roles_match(id: &str, defaults: [Option<&str>; 3]) -> bool {
    defaults.into_iter().all(|role| role == Some(id))
}

fn stereo_id(status: &AudioStatusSnapshot) -> Option<&str> {
    status.airpods_render_id.as_deref().filter(|_| status.airpods_has_distinct_stereo)
}

/// Prepare a paired endpoint on a worker without changing the current target,
/// disconnecting any other pair or opening an audio stream.
pub fn prepare_stereo_output(container: [u8; 16]) -> Result<(), String> {
    if container == [0; 16] {
        return Err("Missing audio device identity".into());
    }
    let target = Some(container_guid(container));
    let status = query_for(target);
    if stereo_id(&status).is_some() {
        return Ok(());
    }
    // An active hands-free endpoint may be in use by a call. Leave it alone.
    if status.airpods_render_id.is_none() {
        request_connection(target, true)?;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(200));
        if stereo_id(&query_for(target)).is_some() {
            return Ok(());
        }
    }
    Err("Selected AirPods stereo output did not become available".into())
}

/// Re-enumerate after the proxy handoff. Never fall back to a device name,
/// a stale endpoint ID or the hands-free endpoint.
pub fn select_stereo_output(container: [u8; 16]) -> Result<(), String> {
    if container == [0; 16] {
        return Err("Missing audio device identity".into());
    }
    let target = Some(container_guid(container));
    let status = query_for(target);
    let id = stereo_id(&status).ok_or("Selected stereo endpoint disappeared")?;
    set_default_endpoint_all_roles(id)?;
    for _ in 0..10 {
        let current = query_for(target);
        if current.airpods_is_default_render_all_roles && stereo_id(&current) == Some(id) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    Err("Windows did not confirm the selected stereo output".into())
}

/// Switches Windows default playback (all roles) to the active AirPods A2DP Stereo endpoint.
pub fn set_airpods_default_render() -> Result<(), String> {
    let status = query_audio_status();
    let id = status
        .airpods_render_id
        .ok_or_else(|| "AirPods Stereo endpoint is not active".to_string())?;
    set_default_endpoint_all_roles(&id)
}

/// Anti-HFP Hands-Free AG Guard: if Windows switches default playback or microphone to AirPods
/// Hands-Free AG (collapsing audio to 16 kHz mono), immediately restores Stereo A2DP render
/// and a non-HFP microphone (e.g. desk/webcam mic).
pub fn enforce_anti_hfp_guard() -> bool {
    let status = query_audio_status();
    enforce_anti_hfp_for(&status)
}

pub fn enforce_anti_hfp_for(status: &AudioStatusSnapshot) -> bool {
    enforce_audio_route(status, false)
}

/// While HD Mic is on, keep stereo A2DP and route Windows capture to VB-CABLE
/// so apps never open the AirPods Hands-Free microphone.
pub fn enforce_hd_mic_route(status: &AudioStatusSnapshot) -> bool {
    enforce_audio_route(status, true)
}

#[derive(Debug, PartialEq, Eq)]
struct RoutePlan<'a> {
    capture_target: Option<&'a str>,
    stereo_render_target: Option<&'a str>,
    reconnect_bt_audio: bool,
}

fn plan_audio_route(status: &AudioStatusSnapshot, hd_mic: bool) -> RoutePlan<'_> {
    let capture_target = if hd_mic {
        if let Some(cable_id) = status.cable_capture_id.as_deref() {
            (!status.cable_is_default_capture_all_roles || status.airpods_hfp_capture_default)
                .then_some(cable_id)
        } else if status.airpods_hfp_capture_default {
            status.fallback_mic_id.as_deref()
        } else {
            None
        }
    } else if status.airpods_hfp_capture_default {
        status.fallback_mic_id.as_deref()
    } else {
        None
    };

    let hfp_active = status.airpods_hfp_render_default || status.airpods_hfp_capture_default;
    let stereo_render_target = (hfp_active
        && status.airpods_has_distinct_stereo
        && !status.airpods_is_default_render)
        .then_some(status.airpods_render_id.as_deref())
        .flatten();

    RoutePlan {
        capture_target,
        stereo_render_target,
        reconnect_bt_audio: status.airpods_hfp_render_default,
    }
}

fn enforce_audio_route(status: &AudioStatusSnapshot, hd_mic: bool) -> bool {
    let plan = plan_audio_route(status, hd_mic);
    let mut intervened = false;

    // 1. Switch capture off AirPods Hands-Free first so Windows stops holding SCO open.
    if let Some(mic_id) = plan.capture_target
        && set_default_endpoint_all_roles(mic_id).is_ok()
    {
        intervened = true;
    }

    // 2. Restore a distinct stereo A2DP endpoint (never loop SetDefaultEndpoint on unified HFP).
    if let Some(stereo_id) = plan.stereo_render_target
        && set_default_endpoint_all_roles(stereo_id).is_ok()
    {
        intervened = true;
    }

    // 3. Reconnect BT audio only when render itself is stuck in HFP.
    if plan.reconnect_bt_audio && reconnect_airpods_audio_throttled() {
        intervened = true;
    }

    intervened
}

/// Restores a previously saved default capture endpoint for every Windows role.
pub fn restore_default_capture(device_id: &str) -> Result<(), String> {
    set_default_endpoint_all_roles(device_id)
}

/// Sets AirPods Stereo playback master volume (`0..=100`).
pub fn set_airpods_master_volume(pct: u8) -> Result<(), String> {
    let status = query_audio_status();
    let target_id = status
        .airpods_render_id
        .ok_or_else(|| "AirPods Stereo endpoint is not active".to_string())?;
    set_volume_for(&target_id, pct)
}

fn set_volume_for(target_id: &str, pct: u8) -> Result<(), String> {
    let wide: Vec<u16> = target_id.encode_utf16().chain(std::iter::once(0)).collect();

    let _com = ComGuard::enter();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;
        let dev = en
            .GetDevice(PCWSTR(wide.as_ptr()))
            .map_err(|e| format!("GetDevice failed: {e}"))?;
        let vol: IAudioEndpointVolume = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioEndpointVolume failed: {e}"))?;
        let scalar = (pct.min(100) as f32) / 100.0;
        vol.SetMasterVolumeLevelScalar(scalar, std::ptr::null())
            .map_err(|e| format!("SetMasterVolumeLevelScalar failed: {e}"))?;
    }
    Ok(())
}

fn set_mute_for(target_id: &str, muted: bool) -> Result<(), String> {
    let wide: Vec<u16> = target_id.encode_utf16().chain(std::iter::once(0)).collect();

    let _com = ComGuard::enter();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;
        let dev = en
            .GetDevice(PCWSTR(wide.as_ptr()))
            .map_err(|e| format!("GetDevice failed: {e}"))?;
        let vol: IAudioEndpointVolume = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioEndpointVolume failed: {e}"))?;
        vol.SetMute(muted, std::ptr::null())
            .map_err(|e| format!("SetMute failed: {e}"))?;
    }
    Ok(())
}

/// Optional ear-removal Mute guard for games and apps without SMTC playback controls.
/// Only mutes AirPods if the user hadn't already muted them manually, and restores Mute=false
/// on re-insertion, disable, or disconnect so AirPods are never left stuck muted.
#[derive(Debug, Default)]
pub struct WearMuteGuard {
    muted_endpoint: Option<String>,
    pending_restore: bool,
}

impl WearMuteGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_muted_by_us(&self) -> bool {
        self.muted_endpoint.is_some()
    }

    pub fn on_removed(&mut self) {
        self.pending_restore = false;
        if self.muted_endpoint.is_some() {
            return;
        }
        let status = query_audio_status();
        if !status.muted
            && let Some(id) = status.airpods_render_id
            && set_mute_for(&id, true).is_ok()
        {
            self.muted_endpoint = Some(id);
        }
    }

    pub fn on_inserted(&mut self) {
        self.restore();
    }

    pub fn restore(&mut self) {
        self.pending_restore = true;
        self.retry_restore();
    }

    pub fn retry_restore(&mut self) {
        if self.pending_restore
            && let Some(id) = &self.muted_endpoint
            && set_mute_for(id, false).is_ok()
        {
            self.muted_endpoint = None;
            self.pending_restore = false;
        }
    }
}

impl Drop for WearMuteGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Smoothly lowers Windows playback volume when AirPods Conversation Awareness detects speech
/// and restores the exact saved volume once speech ends.
#[derive(Debug, Default)]
pub struct ConversationDucker {
    saved: Option<(String, u8, u8)>,
}

fn ducked_volume(cur: u8) -> u8 {
    ((cur as f32 * 0.25).round() as u8).max(8).min(cur)
}

impl ConversationDucker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_speaking(&mut self, speaking: bool) {
        if speaking {
            if self.saved.is_some() {
                return;
            }
            let status = query_audio_status();
            if let (Some(id), Some(cur)) = (status.airpods_render_id, status.volume_pct) {
                let ducked = ducked_volume(cur);
                if ducked != cur && set_volume_for(&id, ducked).is_ok() {
                    self.saved = Some((id, cur, ducked));
                }
            }
        } else if let Some((id, orig, ducked)) = self.saved.take() {
            let status = query_audio_status();
            if status.airpods_render_id.as_ref() == Some(&id)
                && status.volume_pct.is_some_and(|cur| cur <= ducked)
            {
                let _ = set_volume_for(&id, orig);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_render_roles_allow_a_second_selection() {
        let mut roles = [Some("new"), Some("new"), Some("old")];
        assert!(!all_render_roles_match("new", roles));
        roles[2] = Some("new");
        assert!(all_render_roles_match("new", roles));
        for missing in 0..3 {
            let mut partial = roles;
            partial[missing] = None;
            assert!(!all_render_roles_match("new", partial));
        }
    }

    #[test]
    fn explicit_switch_requires_a_stereo_endpoint_and_nonzero_identity() {
        assert!(prepare_stereo_output([0; 16]).is_err());
        assert!(select_stereo_output([0; 16]).is_err());
        let mut status = AudioStatusSnapshot {
            airpods_render_id: Some("call".into()),
            airpods_is_default_render: true,
            ..Default::default()
        };
        assert_eq!(stereo_id(&status), None);
        status.airpods_has_distinct_stereo = true;
        status.airpods_render_id = Some("stereo".into());
        assert_eq!(stereo_id(&status), Some("stereo"));
        let id = container_guid([1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]);
        assert_eq!(id, GUID::from_u128(0x04030201_0605_0807_090a_0b0c0d0e0f10));
    }

    #[test]
    fn ducking_never_increases_low_volume_or_panics() {
        for cur in 0..=100 {
            assert!(ducked_volume(cur) <= cur);
        }
        assert_eq!(ducked_volume(0), 0);
        assert_eq!(ducked_volume(80), 20);
    }

    #[test]
    fn excludes_localized_hands_free_names() {
        assert!(is_hfp_name(&"Головной телефон (AirPods)".to_lowercase()));
        assert!(is_hfp_name("airpods hands-free ag audio"));
        assert!(is_hfp_name("headset earphone (airpods)"));
        assert!(!is_hfp_name("наушники (airpods)"));
        assert!(!is_hfp_name("микрофон (airpods)"));
    }

    #[test]
    fn hfp_mix_format_is_mono_or_narrowband() {
        assert!(mix_looks_like_hfp(1, 16_000));
        assert!(mix_looks_like_hfp(2, 16_000));
        assert!(mix_looks_like_hfp(1, 48_000));
        assert!(!mix_looks_like_hfp(2, 48_000));
    }

    #[test]
    fn stereo_endpoint_wins_even_when_hands_free_is_default() {
        let mut stereo = None;
        let mut hfp = None;
        for (id, is_hfp, is_def) in [("hfp", true, true), ("stereo", false, false)] {
            if is_hfp {
                if hfp.is_none() {
                    hfp = Some(id);
                }
            } else if stereo.is_none_or(|(_, def): (&str, bool)| !def || is_def) {
                stereo = Some((id, is_def));
            }
        }
        let chosen = stereo.map(|(id, _)| id).or(hfp);
        assert_eq!(chosen, Some("stereo"));
    }

    #[test]
    fn hd_mic_switches_capture_when_only_one_role_is_cable() {
        let status = AudioStatusSnapshot {
            cable_capture_id: Some("cable".into()),
            default_capture_id: Some("cable".into()),
            cable_is_default_capture_all_roles: false,
            airpods_hfp_capture_default: true,
            airpods_hfp_render_default: false,
            airpods_has_distinct_stereo: true,
            airpods_is_default_render: true,
            ..Default::default()
        };
        assert_eq!(
            plan_audio_route(&status, true),
            RoutePlan {
                capture_target: Some("cable"),
                stereo_render_target: None,
                reconnect_bt_audio: false,
            }
        );
    }

    #[test]
    fn unified_win11_hfp_endpoint_does_not_loop_set_default_render() {
        let status = AudioStatusSnapshot {
            airpods_render_id: Some("unified".into()),
            airpods_has_distinct_stereo: false,
            airpods_is_default_render: false,
            airpods_hfp_render_default: true,
            airpods_hfp_capture_default: false,
            cable_capture_id: Some("cable".into()),
            cable_is_default_capture_all_roles: true,
            ..Default::default()
        };
        assert_eq!(
            plan_audio_route(&status, true),
            RoutePlan {
                capture_target: None,
                stereo_render_target: None,
                reconnect_bt_audio: true,
            }
        );
    }

    #[test]
    fn hd_mic_falls_back_from_airpods_capture_when_cable_missing() {
        let status = AudioStatusSnapshot {
            cable_capture_id: None,
            fallback_mic_id: Some("desk-mic".into()),
            airpods_hfp_capture_default: true,
            airpods_hfp_render_default: false,
            ..Default::default()
        };
        assert_eq!(
            plan_audio_route(&status, true),
            RoutePlan {
                capture_target: Some("desk-mic"),
                stereo_render_target: None,
                reconnect_bt_audio: false,
            }
        );
    }
}

#[cfg(test)]
#[test]
fn recognizes_handsfree_label_variants() {
    for label in ["airpods handsfree", "airpods hands‑free", "airpods hands‐free"] {
        assert!(is_hfp_name(label));
    }
    assert!(!is_hfp_name("airpods stereo"));
}
