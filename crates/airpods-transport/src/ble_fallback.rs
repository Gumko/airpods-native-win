use crate::LogCallback;
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationUpdate, DeviceWatcher, DeviceWatcherStatus,
};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};

const STOP_HYSTERESIS: Duration = Duration::from_secs(2);
const SCAN_OFF_RECYCLE_GRACE: Duration = Duration::from_secs(2);
const RETRY_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackAction {
    Keep,
    Start,
    Stop,
    Recycle,
}

#[derive(Default)]
struct FallbackPolicy {
    retry_at: Option<Instant>,
    backoff_step: usize,
    unneeded_since: Option<Instant>,
    scan_off_since: Option<Instant>,
}

impl FallbackPolicy {
    fn next_backoff(&mut self) -> Duration {
        let delay = RETRY_BACKOFFS[self.backoff_step.min(RETRY_BACKOFFS.len() - 1)];
        self.backoff_step = (self.backoff_step + 1).min(RETRY_BACKOFFS.len() - 1);
        delay
    }

    fn note_failure(&mut self, now: Instant) {
        let delay = self.next_backoff();
        self.retry_at = Some(now + delay);
        self.scan_off_since = None;
    }

    fn step(
        &mut self,
        now: Instant,
        needed: bool,
        le_scan_enabled: Option<bool>,
        watcher_alive: bool,
    ) -> FallbackAction {
        // An unrelated LE scan does not mean our failed watcher recovered.
        if watcher_alive && le_scan_enabled == Some(true) {
            self.scan_off_since = None;
            self.backoff_step = 0;
            self.retry_at = None;
        }

        if !needed {
            self.scan_off_since = None;
            if watcher_alive {
                let since = *self.unneeded_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= STOP_HYSTERESIS {
                    self.unneeded_since = None;
                    self.retry_at = None;
                    self.backoff_step = 0;
                    return FallbackAction::Stop;
                }
                return FallbackAction::Keep;
            }
            self.unneeded_since = None;
            self.retry_at = None;
            self.backoff_step = 0;
            return FallbackAction::Keep;
        }

        self.unneeded_since = None;

        if watcher_alive {
            if le_scan_enabled == Some(false) {
                let off_since = *self.scan_off_since.get_or_insert(now);
                if now.saturating_duration_since(off_since) >= SCAN_OFF_RECYCLE_GRACE
                    && self.retry_at.is_none_or(|retry| now >= retry)
                {
                    let delay = self.next_backoff();
                    self.retry_at = Some(now + delay);
                    self.scan_off_since = None;
                    return FallbackAction::Recycle;
                }
            } else {
                self.scan_off_since = None;
            }
            return FallbackAction::Keep;
        }

        self.scan_off_since = None;
        if self.retry_at.is_some_and(|retry| now < retry) {
            return FallbackAction::Keep;
        }
        FallbackAction::Start
    }
}

/// Windows may abort the advertisement watcher without ever enabling LE scanning
/// on the USB/IP adapter. Device discovery still requests scans via the OS. The
/// proxy receives the reports through HCI; we don't consume or store device IDs.
#[derive(Default)]
pub(crate) struct BleFallback {
    scan: Option<Discovery>,
    policy: FallbackPolicy,
}

impl BleFallback {
    pub(crate) fn update(
        &mut self,
        needed: bool,
        le_scan_enabled: Option<bool>,
        log: Option<&LogCallback>,
    ) {
        let now = Instant::now();
        let watcher_alive = if let Some(scan) = &self.scan {
            let status = scan.watcher.Status();
            if matches!(
                status,
                Ok(DeviceWatcherStatus::Started | DeviceWatcherStatus::EnumerationCompleted)
            ) {
                true
            } else {
                self.scan = None;
                self.policy.note_failure(now);
                if let Some(log) = log {
                    log(format!("BLE fallback: discovery ended, status={status:?}"));
                }
                false
            }
        } else {
            false
        };

        match self.policy.step(now, needed, le_scan_enabled, watcher_alive) {
            FallbackAction::Keep => {}
            FallbackAction::Stop => {
                if self.scan.take().is_some()
                    && let Some(log) = log
                {
                    log("BLE fallback: stopped device discovery".into());
                }
            }
            FallbackAction::Recycle => {
                self.scan = None;
                match Discovery::start() {
                    Ok(scan) => {
                        self.scan = Some(scan);
                        if let Some(log) = log {
                            log(
                                "BLE fallback: recycled device discovery after LE scan disabled"
                                    .into(),
                            );
                        }
                    }
                    Err(error) => {
                        self.policy.note_failure(now);
                        if let Some(log) = log {
                            log(format!("BLE fallback: discovery recycle failed: {error}"));
                        }
                    }
                }
            }
            FallbackAction::Start => match Discovery::start() {
                Ok(scan) => {
                    self.scan = Some(scan);
                    if let Some(log) = log {
                        log("BLE fallback: requested device discovery for HCI reports".into());
                    }
                }
                Err(error) => {
                    self.policy.note_failure(now);
                    if let Some(log) = log {
                        log(format!("BLE fallback: discovery failed: {error}"));
                    }
                }
            },
        }
    }
}

struct Discovery {
    watcher: DeviceWatcher,
    added: EventRegistrationToken,
    updated: EventRegistrationToken,
    removed: EventRegistrationToken,
}

impl Discovery {
    fn start() -> windows::core::Result<Self> {
        // The rotating LE address advertised by an already-paired Classic device
        // can appear as an unpaired BLE endpoint. Discovery never initiates pairing.
        let selector = BluetoothLEDevice::GetDeviceSelectorFromPairingState(false)?;
        let watcher = DeviceInformation::CreateWatcherAqsFilter(&selector)?;
        let added = watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(
            |_, _| Ok(()),
        ))?;
        let ignore =
            TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(|_, _| Ok(()));
        let updated = watcher.Updated(&ignore)?;
        let removed = watcher.Removed(&ignore)?;
        let scan = Self {
            watcher,
            added,
            updated,
            removed,
        };
        scan.watcher.Start()?;
        Ok(scan)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.watcher.Stop();
        let _ = self.watcher.RemoveAdded(self.added);
        let _ = self.watcher.RemoveUpdated(self.updated);
        let _ = self.watcher.RemoveRemoved(self.removed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_failure_backs_off_but_reconnection_resets_retry() {
        let now = Instant::now();
        let retry = now + Duration::from_secs(30);
        let mut fallback = BleFallback {
            scan: None,
            policy: FallbackPolicy {
                retry_at: Some(retry),
                backoff_step: 2,
                unneeded_since: None,
                scan_off_since: None,
            },
        };
        fallback.update(true, None, None);
        assert_eq!(fallback.policy.retry_at, Some(retry));
        assert!(fallback.scan.is_none());
        fallback.update(false, None, None);
        assert!(fallback.policy.retry_at.is_none());
        assert_eq!(fallback.policy.backoff_step, 0);
    }

    #[test]
    fn stop_hysteresis_suppresses_transient_teardown_and_connect_bounces() {
        let t0 = Instant::now();
        let mut p = FallbackPolicy::default();

        // Start initially.
        assert_eq!(p.step(t0, true, Some(false), false), FallbackAction::Start);

        // 259 ms teardown bounce or 504 ms connect bounce: needed flips false briefly -> Keep!
        assert_eq!(
            p.step(t0 + Duration::from_millis(100), false, Some(true), true),
            FallbackAction::Keep
        );
        assert_eq!(
            p.step(t0 + Duration::from_millis(600), false, Some(true), true),
            FallbackAction::Keep
        );
        // Back to needed before 2s -> never stopped!
        assert_eq!(
            p.step(t0 + Duration::from_millis(800), true, Some(true), true),
            FallbackAction::Keep
        );

        // Sustained unneeded >= 2s stops cleanly.
        assert_eq!(
            p.step(t0 + Duration::from_secs(2), false, Some(true), true),
            FallbackAction::Keep
        );
        assert_eq!(
            p.step(t0 + Duration::from_secs(4), false, Some(true), true),
            FallbackAction::Stop
        );
    }

    #[test]
    fn le_scan_disabled_recycles_after_grace_with_backoff_reset_only_on_scan_true() {
        let t0 = Instant::now();
        let mut p = FallbackPolicy::default();

        // Running watcher sees le_scan_enabled == Some(false): must wait >= 2s grace.
        assert_eq!(p.step(t0, true, Some(false), true), FallbackAction::Keep);
        assert_eq!(
            p.step(t0 + Duration::from_millis(1900), true, Some(false), true),
            FallbackAction::Keep
        );
        // At +2s -> Recycle #1 (sets 3s backoff).
        assert_eq!(
            p.step(t0 + Duration::from_secs(2), true, Some(false), true),
            FallbackAction::Recycle
        );

        // Still false after recycle: blocked during 3s backoff even after 2s grace.
        assert_eq!(
            p.step(t0 + Duration::from_secs(4), true, Some(false), true),
            FallbackAction::Keep
        );
        // Note scan_off_since starts at t0+4s, so +2s grace reaches t0+6s (>= retry_at t0+5s) -> Recycle #2 (10s backoff).
        assert_eq!(
            p.step(t0 + Duration::from_secs(6), true, Some(false), true),
            FallbackAction::Recycle
        );
        // During 10s backoff (until t0+16s), never recycles.
        assert_eq!(
            p.step(t0 + Duration::from_secs(12), true, Some(false), true),
            FallbackAction::Keep
        );
        assert_eq!(
            p.step(t0 + Duration::from_secs(15), true, Some(false), true),
            FallbackAction::Keep
        );
        // At t0+16s -> Recycle #3 (30s backoff).
        assert_eq!(
            p.step(t0 + Duration::from_secs(16), true, Some(false), true),
            FallbackAction::Recycle
        );
        assert_eq!(p.backoff_step, 2);

        // Only le_scan_enabled == Some(true) resets backoff!
        assert_eq!(
            p.step(t0 + Duration::from_secs(17), true, Some(true), true),
            FallbackAction::Keep
        );
        assert_eq!(p.backoff_step, 0);
        assert!(p.retry_at.is_none());
    }
}

#[cfg(test)]
#[test]
fn unrelated_le_scan_preserves_watcher_backoff() {
    let now = Instant::now();
    let mut policy = FallbackPolicy::default();
    policy.note_failure(now);
    let retry = policy.retry_at.unwrap();
    assert_eq!(policy.step(now, true, Some(true), false), FallbackAction::Keep);
    assert_eq!(policy.step(retry, true, Some(true), false), FallbackAction::Start);
}
