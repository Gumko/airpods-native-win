use crate::config::Language;
use airpods_protocol::AirPodsSnapshot;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub(super) struct CaseHistory(Option<Sample>);

#[derive(Debug, Serialize, Deserialize)]
struct Sample {
    name: String,
    #[serde(default)]
    device_key: Option<u64>,
    pid: u16,
    percent: u8,
    measured: u64,
}

// This local cache may safely miss if the standard library changes its hash.
fn device_key(snap: &AirPodsSnapshot) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    snap.container.map(|id| {
        let mut h = DefaultHasher::new();
        id.hash(&mut h);
        h.finish()
    })
}

impl Sample {
    fn matches(&self, snap: &AirPodsSnapshot) -> bool {
        self.pid == snap.model.product_id()
            && self.name == snap.device_name
            && self.device_key == device_key(snap)
    }
}

fn path() -> std::path::PathBuf {
    crate::log_path().with_file_name("case-reading.json")
}

impl CaseHistory {
    pub(super) fn load() -> Self {
        Self(
            std::fs::read(path())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok()),
        )
    }

    pub(super) fn observe(&mut self, snap: &AirPodsSnapshot) {
        let Some((percent, at)) = snap.last_exact_case else {
            return;
        };
        let Ok(elapsed) = at.duration_since(UNIX_EPOCH) else {
            return;
        };
        let measured = elapsed.as_secs();
        if !snap.model.is_known() || snap.device_name.is_empty() || percent > 100 {
            return;
        }
        if self
            .0
            .as_ref()
            .is_some_and(|s| s.matches(snap) && s.percent == percent && s.measured == measured)
        {
            return;
        }
        self.0 = Some(Sample {
            name: snap.device_name.clone(),
            device_key: device_key(snap),
            pid: snap.model.product_id(),
            percent,
            measured,
        });
        if let Ok(data) = serde_json::to_vec(&self.0) {
            let dest = path();
            let tmp = dest.with_extension("tmp");
            let write = (|| -> std::io::Result<()> {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&tmp, data)?;
                let _ = std::fs::remove_file(&dest);
                std::fs::rename(&tmp, &dest)?;
                Ok(())
            })();
            if let Err(err) = write {
                let _ = std::fs::remove_file(&tmp);
                crate::log_line(&format!("Cannot save case reading: {err}"));
            }
        }
    }

    // Apply history only to a display copy, never to lid, wear or audio logic.
    pub(super) fn popup_snapshot<'a>(
        &self,
        snap: &'a AirPodsSnapshot,
        now: SystemTime,
    ) -> std::borrow::Cow<'a, AirPodsSnapshot> {
        use std::borrow::Cow;
        if snap.case_charging || snap.case_level.as_percent().is_some() {
            return Cow::Borrowed(snap);
        }
        let Some(s) = self.0.as_ref() else {
            return Cow::Borrowed(snap);
        };
        let age = now
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| d.as_secs().checked_sub(s.measured));
        if !s.matches(snap)
            || s.percent > 100
            || !matches!(age, Some(0..1800))
            || (snap.last_case_signal_at.is_some() && s.percent >= 10)
        {
            return Cow::Borrowed(snap);
        }
        let mut display = snap.clone();
        display.case_level = airpods_protocol::BatteryLevel::Percent(s.percent);
        display.case_level_cached = true;
        display.case_charging = false;
        Cow::Owned(display)
    }

    pub(super) fn reading(
        &self,
        snap: &AirPodsSnapshot,
        lang: Language,
        now: SystemTime,
    ) -> Option<(u8, String)> {
        let s = self.0.as_ref()?;
        if !s.matches(snap)
            || s.percent > 100
            || snap.case_charging
            || snap
                .case_level
                .as_percent()
                .is_some_and(|p| !snap.case_level_cached || p != s.percent)
        {
            return None;
        }
        let age = now
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs()
            .checked_sub(s.measured)?;
        let caption = match (lang, age) {
            (_, 86400..) => return None,
            (Language::Ru, 0..60) => "<1 мин назад".into(),
            (Language::En, 0..60) => "<1 min ago".into(),
            (Language::Ru, 60..3600) => format!("{} мин назад", age / 60),
            (Language::En, 60..3600) => format!("{} min ago", age / 60),
            (Language::Ru, _) => format!("{} ч назад", age / 3600),
            (Language::En, _) => format!("{} h ago", age / 3600),
        };
        Some((s.percent, caption))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airpods_protocol::{AirPodsModel, BatteryLevel};
    use std::time::Duration;

    #[test]
    fn history_is_scoped_and_never_overrides_live_data() {
        let mut snap = AirPodsSnapshot {
            model: AirPodsModel::AirPods5Wireless,
            ..Default::default()
        };
        let history = CaseHistory(Some(Sample {
            name: snap.device_name.clone(),
            device_key: device_key(&snap),
            pid: 0x2030,
            percent: 7,
            measured: 100,
        }));
        let read = |s: &AirPodsSnapshot, t| {
            history.reading(s, Language::Ru, UNIX_EPOCH + Duration::from_secs(t))
        };
        assert_eq!(read(&snap, 7300), Some((7, "2 ч назад".into())));
        let at = UNIX_EPOCH + Duration::from_secs(200);
        let display = history.popup_snapshot(&snap, at);
        assert_eq!(display.case_level, BatteryLevel::Percent(7));
        assert!(display.case_level_cached && !display.case_charging);
        assert_eq!(display.last_case_signal_at, None);
        assert_eq!(
            history
                .popup_snapshot(&snap, at + Duration::from_secs(1800))
                .case_level,
            BatteryLevel::Unknown
        );
        assert!(read(&snap, 99).is_none());
        assert!(read(&snap, 86500).is_none());
        snap.case_level = BatteryLevel::Percent(0);
        assert_eq!(
            history.popup_snapshot(&snap, at).case_level,
            BatteryLevel::Percent(0)
        );
        assert!(read(&snap, 200).is_none());
        snap.case_level = BatteryLevel::Unknown;
        snap.device_name.push('X');
        assert_eq!(
            history.popup_snapshot(&snap, at).case_level,
            BatteryLevel::Unknown
        );
        assert!(read(&snap, 200).is_none());
    }
}

#[cfg(test)]
#[test]
fn cached_case_never_cancels_charging() {
    let snap = AirPodsSnapshot {
        model: airpods_protocol::AirPodsModel::AirPods5Wireless,
        case_charging: true,
        ..Default::default()
    };
    let history = CaseHistory(Some(Sample {
        name: snap.device_name.clone(),
        device_key: device_key(&snap),
        pid: snap.model.product_id(),
        percent: 7,
        measured: 100,
    }));
    let display = history.popup_snapshot(&snap, UNIX_EPOCH + std::time::Duration::from_secs(110));
    assert!(display.case_charging);
    assert!(!display.case_level_cached);
}

#[cfg(test)]
#[test]
fn case_history_separates_same_named_pairs() {
    let mut snap = AirPodsSnapshot {
        model: airpods_protocol::AirPodsModel::AirPods5Wireless,
        container: Some([1; 16]),
        ..Default::default()
    };
    let sample = Sample {
        name: snap.device_name.clone(),
        device_key: device_key(&snap),
        pid: snap.model.product_id(),
        percent: 42,
        measured: 1,
    };
    assert!(sample.matches(&snap));
    snap.container = Some([2; 16]);
    assert!(!sample.matches(&snap));
}
