use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

pub type SmtcLogCallback = Arc<dyn Fn(String) + Send + Sync>;

enum SmtcCmd {
    RemovedFromEar,
    InsertedInEar(Duration),
    ClearPending,
    Shutdown,
}

/// Smart SMTC-backed auto-pause / auto-resume controller running on a dedicated COM MTA thread.
///
/// Pre-caches `GlobalSystemMediaTransportControlsSessionManager` once at startup so
/// pause/resume reacts in `< 5 ms` upon ear-state transition.
pub struct SmtcAutoPause {
    tx: Sender<SmtcCmd>,
    worker: Option<JoinHandle<()>>,
}

impl SmtcAutoPause {
    pub fn new(on_log: Option<SmtcLogCallback>) -> Self {
        let (tx, rx) = mpsc::channel::<SmtcCmd>();
        let worker = thread::Builder::new()
            .name("airpods-smtc-mta".to_string())
            .spawn(move || smtc_worker_loop(rx, on_log))
            .ok();
        Self { tx, worker }
    }

    pub fn on_removed_from_ear(&self) {
        let _ = self.tx.send(SmtcCmd::RemovedFromEar);
    }

    pub fn on_inserted_in_ear(&self, resume_window: Duration) {
        let _ = self.tx.send(SmtcCmd::InsertedInEar(resume_window));
    }

    pub fn clear_pending_resume(&self) {
        let _ = self.tx.send(SmtcCmd::ClearPending);
    }
}

impl Drop for SmtcAutoPause {
    fn drop(&mut self) {
        let _ = self.tx.send(SmtcCmd::Shutdown);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

fn log_msg(cb: &Option<SmtcLogCallback>, msg: String) {
    if let Some(f) = cb {
        f(msg);
    }
}

fn acquire_manager(
    cached: &mut Option<GlobalSystemMediaTransportControlsSessionManager>,
    on_log: &Option<SmtcLogCallback>,
) -> Option<GlobalSystemMediaTransportControlsSessionManager> {
    if let Some(m) = cached.as_ref() {
        return Some(m.clone());
    }
    match GlobalSystemMediaTransportControlsSessionManager::RequestAsync().and_then(|op| op.get())
    {
        Ok(m) => {
            *cached = Some(m.clone());
            Some(m)
        }
        Err(err) => {
            log_msg(on_log, format!("SMTC RequestAsync failed: {err}"));
            None
        }
    }
}

fn smtc_worker_loop(rx: mpsc::Receiver<SmtcCmd>, on_log: Option<SmtcLogCallback>) {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let mut manager_cache: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let _ = acquire_manager(&mut manager_cache, &on_log);

    let mut paused_app_id: Option<String> = None;
    let mut paused_at: Option<Instant> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            SmtcCmd::Shutdown => break,
            SmtcCmd::ClearPending => {
                paused_app_id = None;
                paused_at = None;
            }
            SmtcCmd::RemovedFromEar => {
                let Some(mgr) = acquire_manager(&mut manager_cache, &on_log) else {
                    continue;
                };
                match pause_active_session(&mgr, &on_log) {
                    PauseOutcome::Paused(app_id) => {
                        paused_app_id = Some(app_id);
                        paused_at = Some(Instant::now());
                    }
                    PauseOutcome::NonePlaying => {
                        log_msg(
                            &on_log,
                            "SMTC: no playing session found to pause".to_string(),
                        );
                    }
                    PauseOutcome::ManagerStale => {
                        manager_cache = None;
                        if let Some(fresh) = acquire_manager(&mut manager_cache, &on_log)
                            && let PauseOutcome::Paused(app_id) =
                                pause_active_session(&fresh, &on_log)
                        {
                            paused_app_id = Some(app_id);
                            paused_at = Some(Instant::now());
                        }
                    }
                }
            }
            SmtcCmd::InsertedInEar(window) => {
                let (Some(app_id), Some(at)) = (paused_app_id.take(), paused_at.take()) else {
                    continue;
                };
                if at.elapsed() > window {
                    log_msg(&on_log, format!("SMTC: resume window expired for {app_id}"));
                    continue;
                }
                let Some(mgr) = acquire_manager(&mut manager_cache, &on_log) else {
                    continue;
                };
                let ok = resume_session(&mgr, &app_id, &on_log);
                log_msg(&on_log, format!("SMTC: resume {app_id} -> {ok}"));
            }
        }
    }

    if com_ok {
        unsafe { CoUninitialize() };
    }
}

enum PauseOutcome {
    Paused(String),
    NonePlaying,
    ManagerStale,
}

fn pause_active_session(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    on_log: &Option<SmtcLogCallback>,
) -> PauseOutcome {
    if let Ok(current) = manager.GetCurrentSession()
        && is_playing(&current)
    {
        let app_id = current
            .SourceAppUserModelId()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let paused = current
            .TryPauseAsync()
            .and_then(|op| op.get())
            .unwrap_or(false);
        log_msg(on_log, format!("SMTC: pause current {app_id} -> {paused}"));
        if paused {
            return PauseOutcome::Paused(app_id);
        }
        return PauseOutcome::NonePlaying;
    }

    let Ok(sessions) = manager.GetSessions() else {
        return PauseOutcome::ManagerStale;
    };
    let count = sessions.Size().unwrap_or(0);
    for i in 0..count {
        let Ok(session) = sessions.GetAt(i) else {
            continue;
        };
        if !is_playing(&session) {
            continue;
        }
        let app_id = session
            .SourceAppUserModelId()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let paused = session
            .TryPauseAsync()
            .and_then(|op| op.get())
            .unwrap_or(false);
        log_msg(on_log, format!("SMTC: pause session {app_id} -> {paused}"));
        if paused {
            return PauseOutcome::Paused(app_id);
        }
    }

    PauseOutcome::NonePlaying
}

fn same_media_app(app_id: &str, target_app: &str) -> bool {
    !target_app.trim().is_empty() && app_id == target_app
}

fn resume_session(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    target_app: &str,
    on_log: &Option<SmtcLogCallback>,
) -> bool {
    let Ok(sessions) = manager.GetSessions() else {
        return false;
    };
    let count = sessions.Size().unwrap_or(0);
    for i in 0..count {
        let Ok(session) = sessions.GetAt(i) else {
            continue;
        };
        let app_id = session
            .SourceAppUserModelId()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        if !same_media_app(&app_id, target_app) {
            continue;
        }
        let is_paused = session
            .GetPlaybackInfo()
            .and_then(|p| p.PlaybackStatus())
            .is_ok_and(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused);
        if is_paused {
            return session.TryPlayAsync().and_then(|op| op.get()).unwrap_or(false);
        }
        log_msg(
            on_log,
            format!("SMTC: session {app_id} no longer paused, skipping resume"),
        );
    }
    false
}

fn is_playing(
    session: &windows::Media::Control::GlobalSystemMediaTransportControlsSession,
) -> bool {
    session
        .GetPlaybackInfo()
        .and_then(|p| p.PlaybackStatus())
        .is_ok_and(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
}

#[cfg(test)]
#[test]
fn missing_media_ids_never_match() {
    assert!(!same_media_app("", ""));
    assert!(same_media_app("Edge", "Edge"));
    assert!(!same_media_app("Edge", "Player"));
}
