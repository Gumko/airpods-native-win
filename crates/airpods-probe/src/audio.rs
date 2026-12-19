use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_UNPLUGGED, EDataFlow,
    ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications, eConsole,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STGM_READ,
};

#[derive(Debug)]
struct AudioEndpointInfo {
    id: String,
    name: String,
    state: u32,
    is_default_console: bool,
    is_default_comms: bool,
}

fn state_label(state: u32) -> &'static str {
    if state == DEVICE_STATE_ACTIVE.0 {
        "ACTIVE"
    } else if state == DEVICE_STATE_UNPLUGGED.0 {
        "UNPLUGGED"
    } else if state == DEVICE_STATE_DISABLED.0 {
        "DISABLED"
    } else {
        "OTHER"
    }
}

unsafe fn get_default_id(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    role: ERole,
) -> Option<String> {
    let dev = unsafe { enumerator.GetDefaultAudioEndpoint(flow, role).ok()? };
    let id_ptr = unsafe { dev.GetId().ok()? };
    let id = unsafe { id_ptr.to_string().ok()? };
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(id_ptr.0 as *const _)) };
    Some(id)
}

unsafe fn read_endpoint(
    dev: &IMMDevice,
    default_console: Option<&str>,
    default_comms: Option<&str>,
) -> Option<AudioEndpointInfo> {
    let id_ptr = unsafe { dev.GetId().ok()? };
    let id = unsafe { id_ptr.to_string().ok()? };
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(id_ptr.0 as *const _)) };

    let state = unsafe { dev.GetState().ok()? };
    let store = unsafe { dev.OpenPropertyStore(STGM_READ).ok()? };
    let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName).ok()? };
    let name = prop.to_string();

    Some(AudioEndpointInfo {
        is_default_console: default_console == Some(id.as_str()),
        is_default_comms: default_comms == Some(id.as_str()),
        id,
        name,
        state: state.0,
    })
}

unsafe fn collect_flow(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<AudioEndpointInfo> {
    let mut out = Vec::new();
    let default_console = unsafe { get_default_id(enumerator, flow, eConsole) };
    let default_comms = unsafe { get_default_id(enumerator, flow, eCommunications) };

    let mask = DEVICE_STATE(
        DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0 | DEVICE_STATE_DISABLED.0,
    );
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(flow, mask) }) else {
        return out;
    };
    let count = unsafe { collection.GetCount().unwrap_or(0) };

    for i in 0..count {
        if let Ok(dev) = unsafe { collection.Item(i) }
            && let Some(info) = unsafe {
                read_endpoint(&dev, default_console.as_deref(), default_comms.as_deref())
            }
        {
            out.push(info);
        }
    }
    out
}

pub fn print_audio_report(show_all: bool) {
    println!("\n=== 4. CoreAudio / WASAPI Endpoints ===");
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let enumerator: windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL);

        match enumerator {
            Ok(en) => {
                for (label, flow) in [("Render (Playback)", eRender), ("Capture (Mic)", eCapture)] {
                    println!("  [{label}]");
                    let endpoints = collect_flow(&en, flow);
                    let mut printed = 0usize;
                    for ep in &endpoints {
                        let lower = ep.name.to_ascii_lowercase();
                        let is_airpods = lower.contains("airpods")
                            || lower.contains("hands-free")
                            || lower.contains("find my");
                        if !show_all
                            && !is_airpods
                            && !ep.is_default_console
                            && !ep.is_default_comms
                        {
                            continue;
                        }
                        let mut tags = Vec::new();
                        if ep.is_default_console {
                            tags.push("DEFAULT");
                        }
                        if ep.is_default_comms {
                            tags.push("COMMS");
                        }
                        if lower.contains("hands-free") {
                            tags.push("HFP");
                        }
                        let tag_str = if tags.is_empty() {
                            String::new()
                        } else {
                            format!(" [{}]", tags.join(", "))
                        };
                        println!(
                            "    * ({}) {}{} | id={}",
                            state_label(ep.state),
                            ep.name,
                            tag_str,
                            ep.id
                        );
                        printed += 1;
                    }
                    if printed == 0 {
                        println!("    (no matching endpoints)");
                    }
                }
            }
            Err(err) => {
                println!("  Failed to create IMMDeviceEnumerator: {err}");
            }
        }

        if com_init {
            CoUninitialize();
        }
    }
}
