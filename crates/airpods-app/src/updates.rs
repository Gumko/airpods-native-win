//! Public release lookup. No Bluetooth identifiers or telemetry in the request.
use std::{
    ffi::c_void,
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, w},
};

#[derive(Debug, Clone)]
pub enum Check {
    Current,
    Available(String),
    Unavailable,
}

static CHECK: Mutex<Option<Check>> = Mutex::new(None);
static CHECKING: AtomicBool = AtomicBool::new(false);

pub fn result() -> Option<Check> {
    CHECK.lock().ok().and_then(|guard| guard.clone())
}

pub fn is_checking() -> bool {
    CHECKING.load(Ordering::Relaxed)
}

pub fn start() {
    begin_check(false);
}

pub fn recheck() {
    begin_check(true);
}

fn begin_check(force: bool) {
    #[cfg(debug_assertions)]
    if std::env::args().any(|a| a == "--demo") && std::env::args().any(|a| a == "--preview-update")
    {
        if let Ok(mut guard) = CHECK.lock() {
            *guard = Some(Check::Available("v0.4.7".into()));
        }
        return;
    }
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    if !force && result().is_some() {
        CHECKING.store(false, Ordering::SeqCst);
        return;
    }
    if force && let Ok(mut guard) = CHECK.lock() {
        *guard = None;
    }
    if std::thread::Builder::new()
        .name("release-check".into())
        .spawn(|| {
            let state = match fetch().and_then(|bytes| classify(&bytes, env!("CARGO_PKG_VERSION")))
            {
                Ok(state) => state,
                Err(e) => {
                    crate::log_line(&format!("Update check failed: {e}"));
                    Check::Unavailable
                }
            };
            if let Ok(mut guard) = CHECK.lock() {
                *guard = Some(state);
            }
            CHECKING.store(false, Ordering::SeqCst);
        })
        .is_err()
    {
        if let Ok(mut guard) = CHECK.lock() {
            *guard = Some(Check::Unavailable);
        }
        CHECKING.store(false, Ordering::SeqCst);
    }
}

fn version(raw: &str) -> Option<[u32; 3]> {
    // Build metadata does not affect SemVer precedence.
    let raw = match raw.split_once('+') {
        Some((core, build)) => {
            if build.split('.').any(|id| {
                id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }) {
                return None;
            }
            core
        }
        None => raw,
    };
    let mut parts = raw.strip_prefix('v').unwrap_or(raw).split('.');
    let mut v = [0; 3];
    for n in &mut v {
        let p = parts.next()?;
        if !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
            return None;
        }
        *n = p.parse().ok()?;
    }
    parts.next().is_none().then_some(v)
}

fn classify(bytes: &[u8], current: &str) -> Result<Check, String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }
    let r: Release = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if r.draft || r.prerelease {
        return Ok(Check::Current);
    }
    let latest = version(&r.tag_name).ok_or("invalid release tag")?;
    if latest > version(current).ok_or("invalid package version")? {
        Ok(Check::Available(r.tag_name))
    } else {
        Ok(Check::Current)
    }
}

struct Handle(*mut c_void);
impl Handle {
    fn new(h: *mut c_void) -> Result<Self, String> {
        if h.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Self(h))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn retryable_http(status: u32) -> bool {
    matches!(status, 403 | 429 | 500 | 502 | 503 | 504)
}

fn fetch() -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for attempt in 0..3 {
        match fetch_once() {
            Ok(body) => return Ok(body),
            Err(err) => {
                let retry = err
                    .strip_prefix("HTTP ")
                    .and_then(|code| code.parse::<u32>().ok())
                    .is_some_and(retryable_http)
                    || err.contains("timed out")
                    || err.contains("timeout");
                last = err;
                if !retry || attempt == 2 {
                    break;
                }
                thread::sleep(Duration::from_millis(400 * (attempt as u64 + 1)));
            }
        }
    }
    Err(last)
}

fn fetch_once() -> Result<Vec<u8>, String> {
    let err = |e: windows::core::Error| e.to_string();
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("AirPodsNativeWin"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 4000, 4000, 5000, 5000).map_err(err)?;
        let host = Handle::new(WinHttpConnect(session.0, w!("api.github.com"), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(
            host.0,
            w!("GET"),
            w!("/repos/Gumko/airpods-native-win/releases/latest"),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let headers: Vec<u16> =
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
                .encode_utf16()
                .chain([0])
                .collect();
        WinHttpAddRequestHeaders(req.0, &headers[..headers.len() - 1], WINHTTP_ADDREQ_FLAG_ADD)
            .map_err(err)?;
        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(err)?;
        WinHttpReceiveResponse(req.0, ptr::null_mut()).map_err(err)?;
        let mut status = 0u32;
        let mut len = 4;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut len,
            ptr::null_mut(),
        )
        .map_err(err)?;
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut n = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n)
                .map_err(err)?;
            if n == 0 {
                return Ok(body);
            }
            if body.len() + n as usize > 512 * 1024 {
                return Err("response too large".into());
            }
            body.extend_from_slice(&buf[..n as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_newer_stable_tags() {
        let check = |tag: &str, draft: bool, prerelease: bool| {
            classify(
                serde_json::json!({"tag_name":tag,"draft":draft,"prerelease":prerelease})
                    .to_string()
                    .as_bytes(),
                "0.4.9",
            )
        };
        assert!(matches!(
            check("v0.4.10", false, false),
            Ok(Check::Available(_))
        ));
        for tag in ["v0.4.9", "0.3.20"] {
            assert!(matches!(check(tag, false, false), Ok(Check::Current)));
        }
        assert!(matches!(check("v1.0.0", true, false), Ok(Check::Current)));
        assert!(matches!(
            check("v2.0.0-beta", false, true),
            Ok(Check::Current)
        ));
        for tag in ["v0.4.10/path", "1.2", "1.2.3.4", "v0.4.9-rc", "v01.0.0"] {
            assert!(check(tag, false, false).is_err());
        }
        assert!(classify(b"{}", "0.4.1").is_err());
    }
    #[test]
    fn retries_github_rate_limit_and_gateway_failures() {
        assert!(retryable_http(403));
        assert!(retryable_http(429));
        assert!(retryable_http(504));
        assert!(!retryable_http(404));
        assert!(!retryable_http(200));
    }
    #[test]
    #[ignore = "Contacts the public GitHub releases API"]
    fn live_github() {
        println!(
            "{:?}",
            classify(&fetch().unwrap(), env!("CARGO_PKG_VERSION")).unwrap()
        );
    }
}

#[cfg(test)]
#[test]
fn update_ignores_valid_build_metadata() {
    let body = br#"{"tag_name":"v0.4.17+win.1","draft":false,"prerelease":false}"#;
    assert!(matches!(classify(body, "0.4.16+local"), Ok(Check::Available(_))));
    assert!(matches!(classify(body, "0.4.17"), Ok(Check::Current)));
    for bad in ["1.2.3+", "1.2.3+..", "1.2.3+a/b", "1.2.3+a+b"] {
        assert!(version(bad).is_none());
    }
}
