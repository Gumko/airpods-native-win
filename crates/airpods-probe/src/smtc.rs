use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

fn status_name(status: GlobalSystemMediaTransportControlsSessionPlaybackStatus) -> &'static str {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed => "Closed",
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Opened => "Opened",
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Changing => "Changing",
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => "Stopped",
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => "Playing",
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => "Paused",
        _ => "Unknown",
    }
}

pub fn print_smtc_report() {
    println!("\n=== 5. WinRT SMTC Media Sessions ===");
    let manager = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|op| op.get())
    {
        Ok(m) => m,
        Err(err) => {
            println!("  SMTC unavailable: {err}");
            return;
        }
    };

    let Ok(sessions) = manager.GetSessions() else {
        println!("  (failed to query sessions)");
        return;
    };

    let count = sessions.Size().unwrap_or(0);
    if count == 0 {
        println!("  (no active media sessions)");
        return;
    }

    let current_app = manager
        .GetCurrentSession()
        .ok()
        .and_then(|s| s.SourceAppUserModelId().ok())
        .map(|s| s.to_string_lossy());

    for i in 0..count {
        let Ok(session) = sessions.GetAt(i) else {
            continue;
        };
        let app = session
            .SourceAppUserModelId()
            .map(|s| s.to_string_lossy())
            .unwrap_or_else(|_| "(unknown)".to_string());
        let playback = session
            .GetPlaybackInfo()
            .and_then(|p| p.PlaybackStatus())
            .map(status_name)
            .unwrap_or("Unknown");
        let is_current = current_app.as_deref() == Some(app.as_str());
        let marker = if is_current { " [CURRENT]" } else { "" };

        let media_desc = session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.get())
            .ok()
            .map(|props| {
                let title = props
                    .Title()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default();
                let artist = props
                    .Artist()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default();
                if artist.is_empty() {
                    title
                } else {
                    format!("{artist} - {title}")
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(no metadata)".to_string());

        println!("  - {app}{marker} | status={playback} | track={media_desc}");
    }
}
