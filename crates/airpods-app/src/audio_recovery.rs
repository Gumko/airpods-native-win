use std::time::{Duration, Instant};

// A KS request being accepted isn't a connection. Allow the Windows page
// timeout to elapse before retrying. No periodic paging while idle.
const FRESH: &[u64] = &[0, 6, 14];
const NO_BEACON: &[u64] = &[3, 10, 20, 35, 55, 80];
const RESET_COOLDOWN: Duration = Duration::from_secs(90);

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Connect,
    Probe(String, u64),
    DisconnectForRepair,
}

struct Attempts {
    start: Instant,
    offsets: &'static [u64],
    background: bool,
}

impl Attempts {
    fn expired(&self, now: Instant) -> bool {
        let age = now.saturating_duration_since(self.start).as_secs();
        self.offsets.last().is_none_or(|last| age > last + 6)
    }
}

#[derive(Default)]
pub struct AudioRecovery {
    awaiting_removal: bool,
    attempts: Option<Attempts>,
    last_request: Option<Instant>,
    last_incoming_acl_at: Option<Instant>,
    manual_disconnect: bool,
    endpoint: Option<String>,
    generation: u64,
    ready: bool,
    probe_at: Option<Instant>,
    failures: u8,
    repairable: u8,
    last_reset: Option<Instant>,
    waiting_for_unplug: bool,
}

impl AudioRecovery {
    /// Opening a full case is enough for the BLE popup. Paging both seated
    /// buds can route audio to the bud that disconnects on primary handover.
    pub fn case_opened(&mut self, now: Instant, both_seated: bool) {
        self.awaiting_removal = both_seated;
        if !both_seated {
            self.wake(now, true);
        }
    }

    pub fn case_closed(&mut self) {
        self.awaiting_removal = false;
    }

    pub fn bud_removed(&mut self, now: Instant) -> bool {
        if !std::mem::take(&mut self.awaiting_removal) {
            return false;
        }
        self.wake(now, true);
        true
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn fast_poll(&self) -> bool {
        !self.manual_disconnect
            && ((self.probe_at.is_some() && self.failures < 3)
                || self.waiting_for_unplug
                || self.attempts.as_ref().is_some_and(|p| !p.background))
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.ready = false;
        self.endpoint = None;
        self.probe_at = None;
        self.failures = 0;
        self.repairable = 0;
    }

    /// Records an early hardware `EVT ConnRequest` (`0x04`) from the paired AirPods.
    /// Arms fast audio polling with a 1200 ms anti-glare delay without overriding an explicit
    /// user `manual_disconnect`.
    pub fn on_incoming_acl(&mut self, now: Instant) {
        self.last_incoming_acl_at = Some(now);
        if self.manual_disconnect || self.waiting_for_unplug || self.ready {
            return;
        }
        if self.attempts.as_ref().is_none_or(|p| p.background || p.expired(now)) {
            self.attempts = Some(Attempts {
                start: now + Duration::from_millis(1200),
                offsets: FRESH,
                background: false,
            });
        }
    }

    /// Only a new physical gesture or an explicit Connect overrides Disconnect.
    pub fn wake(&mut self, now: Instant, gesture: bool) {
        if gesture {
            self.awaiting_removal = false;
            self.manual_disconnect = false;
        }
        if self.manual_disconnect || self.waiting_for_unplug || self.ready {
            return;
        }
        let recent_incoming = self
            .last_incoming_acl_at
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(2));
        if self.attempts.as_ref().is_none_or(|p| p.background || p.expired(now)) {
            self.attempts = Some(Attempts {
                start: if gesture && !recent_incoming {
                    now
                } else {
                    now + Duration::from_millis(1200)
                },
                offsets: FRESH,
                background: false,
            });
        }
        if gesture && self.failures >= 3 {
            self.invalidate();
        }
    }

    pub fn manual(&mut self, now: Instant, connect: bool) {
        self.awaiting_removal = false;
        self.manual_disconnect = !connect;
        self.waiting_for_unplug = false;
        self.last_incoming_acl_at = None;
        self.invalidate();
        self.last_request = connect.then_some(now);
        self.attempts = connect.then_some(Attempts {
            start: now,
            offsets: &FRESH[1..],
            background: false,
        });
    }

    pub fn lost(&mut self, now: Instant, no_beacon: bool) {
        self.last_incoming_acl_at = None;
        self.invalidate();
        // CoreAudio may announce unplug *before* PnP reports the ACL loss.
        // Keep the repair's reconnect scheduled in either notification order.
        if self.manual_disconnect
            || self.waiting_for_unplug
            || (self
                .last_reset
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(8))
                && self.attempts.is_some())
        {
            return;
        }
        self.attempts = no_beacon.then_some(Attempts {
            start: now,
            offsets: NO_BEACON,
            background: true,
        });
    }

    pub fn observe(&mut self, now: Instant, endpoint: Option<&str>) {
        if self.waiting_for_unplug {
            if endpoint.is_some()
                && self
                    .last_reset
                    .is_some_and(|t| now.duration_since(t) < Duration::from_secs(5))
            {
                return;
            }
            self.waiting_for_unplug = false;
            self.attempts = Some(Attempts {
                start: now + Duration::from_millis(600),
                offsets: FRESH,
                background: false,
            });
        }
        if self.endpoint.as_deref() != endpoint {
            self.invalidate();
            if let Some(id) = endpoint {
                self.endpoint = Some(id.to_owned());
                // Bluetooth render endpoints can become ACTIVE before the
                // audio engine accepts the advertised mix format.
                self.probe_at = Some(now + Duration::from_millis(700));
            }
        }
    }

    pub fn next(&mut self, now: Instant, allow_reset: bool) -> Option<Action> {
        if self.manual_disconnect || self.waiting_for_unplug || self.ready {
            return None;
        }
        if let Some(id) = self.endpoint.as_ref() {
            if self.probe_at.is_some_and(|t| now >= t) {
                self.probe_at = None;
                if allow_reset
                    && self.repairable >= 2
                    && self
                        .last_reset
                        .is_none_or(|t| now.duration_since(t) >= RESET_COOLDOWN)
                {
                    self.last_reset = Some(now);
                    self.waiting_for_unplug = true;
                    self.last_request = None;
                    self.invalidate();
                    return Some(Action::DisconnectForRepair);
                }
                return Some(Action::Probe(id.clone(), self.generation));
            }
            return None;
        }
        // The ACL request may arrive after the lid event already armed paging.
        if self.last_incoming_acl_at.is_some_and(|t| {
            now.saturating_duration_since(t) < Duration::from_millis(1200)
        }) {
            return None;
        }
        let plan = self.attempts.as_mut()?;
        let age = now.checked_duration_since(plan.start)?.as_secs();
        if plan.expired(now) {
            self.attempts = None;
            return None;
        }
        if age < plan.offsets[0]
            || self
                .last_request
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(6))
        {
            return None;
        }
        self.last_request = Some(now);
        plan.offsets = &plan.offsets[1..];
        if plan.offsets.is_empty() {
            self.attempts = None;
        }
        Some(Action::Connect)
    }

    /// Returns true only for the first successful check of this live endpoint.
    pub fn probed(&mut self, now: Instant, generation: u64, result: Result<(), bool>) -> bool {
        if self.generation != generation || self.manual_disconnect || self.ready {
            return false;
        }
        if let Err(reconnectable) = result {
            self.failures = self.failures.saturating_add(1);
            self.repairable = if reconnectable {
                self.repairable.saturating_add(1)
            } else {
                0
            };
            if self.failures < 3 {
                self.probe_at = Some(now + Duration::from_millis(900));
            } else {
                self.attempts = None;
                self.probe_at = Some(now + Duration::from_secs(30));
            }
            return false;
        }
        self.ready = true;
        // A successful stream proves the previous page has completed. Its
        // retry cooldown must not delay a new session after a quick reopen.
        self.last_request = None;
        self.attempts = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sec(n: u64) -> Duration {
        Duration::from_secs(n)
    }
    fn probe(r: &mut AudioRecovery, now: Instant) -> u64 {
        let Some(Action::Probe(_, generation)) = r.next(now, true) else {
            panic!("expected probe")
        };
        generation
    }

    #[test]
    fn full_case_waits_for_removal_without_spending_a_connect_attempt() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.case_opened(t, true);
        for i in 0..=4 {
            assert_eq!(r.next(t + sec(i), false), None);
        }
        assert!(r.bud_removed(t + sec(4)));
        assert_eq!(r.next(t + sec(4), false), Some(Action::Connect));
        assert!(!r.bud_removed(t + sec(5)));
        assert_eq!(r.next(t + sec(5), true), None);
    }

    #[test]
    fn case_wait_respects_close_manual_disconnect_and_incoming_acl() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.case_opened(t, true);
        r.case_closed();
        assert!(!r.bud_removed(t));
        r.case_opened(t, true);
        r.manual(t, false);
        assert!(!r.bud_removed(t));
        assert_eq!(r.next(t, false), None);
        r.case_opened(t, false);
        assert_eq!(r.next(t, false), Some(Action::Connect));
        let mut r = AudioRecovery::default();
        r.case_opened(t, true);
        r.on_incoming_acl(t);
        assert!(r.bud_removed(t));
        assert_eq!(r.next(t, false), None);
        assert_eq!(r.next(t + sec(2), false), Some(Action::Connect));
    }

    #[test]
    fn aap_before_render_retries_and_waits_for_playback() {
        let mut r = AudioRecovery::default();
        let t = Instant::now();
        r.wake(t, false);
        assert_eq!(r.next(t, true), None);
        assert_eq!(r.next(t + sec(2), true), Some(Action::Connect));
        assert_eq!(r.next(t + sec(4), true), None);
        assert_eq!(r.next(t + sec(8), true), Some(Action::Connect));
        r.observe(t + sec(9), Some("AirPods"));
        let generation = probe(&mut r, t + sec(10));
        assert!(!r.ready());
        assert!(r.probed(t + sec(10), generation, Ok(())));
        assert!(r.ready());
        assert_eq!(r.next(t + sec(20), true), None);
    }

    #[test]
    fn quick_reopen_after_verified_playback_can_connect_immediately() {
        let mut r = AudioRecovery::default();
        let t = Instant::now();
        r.wake(t, true);
        assert_eq!(r.next(t, true), Some(Action::Connect));
        r.observe(t + sec(1), Some("AirPods"));
        let generation = probe(&mut r, t + sec(2));
        assert!(r.probed(t + sec(2), generation, Ok(())));
        r.lost(t + sec(3), false);
        r.wake(t + sec(4), true);
        assert_eq!(r.next(t + sec(4), true), Some(Action::Connect));
        assert_eq!(r.next(t + sec(5), true), None);
    }

    #[test]
    fn fallback_covers_missing_case_advertisement_and_stops() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.lost(t, true);
        let requests: Vec<_> = (0..180)
            .filter(|s| r.next(t + sec(*s), false).is_some())
            .collect();
        assert_eq!(requests, NO_BEACON);
        r.lost(t + sec(180), false);
        assert_eq!(r.next(t + sec(190), false), None);
    }

    #[test]
    fn user_disconnect_suppresses_automatic_paging_until_new_gesture() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.manual(t, false);
        r.lost(t, true);
        r.wake(t + sec(2), false);
        assert_eq!(r.next(t + sec(10), true), None);
        r.wake(t + sec(11), true);
        assert_eq!(r.next(t + sec(11), true), Some(Action::Connect));
    }

    #[test]
    fn case_open_preempts_slow_retries_without_overlapping_page_requests() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.lost(t, true);
        assert_eq!(r.next(t + sec(3), false), Some(Action::Connect));
        assert!(!r.fast_poll());
        r.wake(t + sec(5), true);
        assert!(r.fast_poll());
        assert_eq!(r.next(t + sec(5), false), None);
        assert_eq!(r.next(t + sec(9), false), Some(Action::Connect));
    }

    #[test]
    fn failed_render_rebuilds_once_then_waits_for_unplug() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.observe(t, Some("A"));
        for i in 1..=2 {
            let g = probe(&mut r, t + sec(i));
            assert!(!r.probed(t + sec(i), g, Err(true)));
        }
        assert_eq!(r.next(t + sec(3), true), Some(Action::DisconnectForRepair));
        r.lost(t + sec(3), true);
        r.observe(t + sec(3), Some("A"));
        assert_eq!(r.next(t + sec(3), true), None);
        r.observe(t + sec(4), None);
        r.lost(t + sec(4), false);
        assert_eq!(r.next(t + sec(5), true), Some(Action::Connect));
        r.observe(t + sec(6), Some("A"));
        for i in 7..=9 {
            let g = probe(&mut r, t + sec(i));
            r.probed(t + sec(i), g, Err(true));
        }
        assert_eq!(r.next(t + sec(10), true), None);
    }

    #[test]
    fn ignores_old_probe_and_never_resets_for_exclusive_use() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();
        r.observe(t, Some("A"));
        let stale = probe(&mut r, t + sec(1));
        r.observe(t + sec(1), Some("B"));
        assert!(!r.probed(t + sec(1), stale, Ok(())));
        for i in 2..=4 {
            let g = probe(&mut r, t + sec(i));
            r.probed(t + sec(i), g, Err(false));
        }
        assert_eq!(r.next(t + sec(5), true), None);
    }

    #[test]
    fn incoming_acl_arms_fast_poll_with_anti_glare_and_preserves_manual_disconnect() {
        let t = Instant::now();
        let mut r = AudioRecovery::default();

        // 1. User clicked Disconnect -> autonomous incoming ACL must NOT override manual_disconnect.
        r.manual(t, false);
        r.on_incoming_acl(t + sec(1));
        assert!(!r.fast_poll());
        assert_eq!(r.next(t + sec(3), true), None);

        // 2. Late BLE CaseLidOpened (+478 ms after incoming ACL) clears manual_disconnect
        //    but keeps the +1200 ms anti-glare delay instead of firing 0 ms KSPROPSETID_BtAudio!
        let ble_at = t + Duration::from_millis(1478);
        r.wake(ble_at, true);
        assert!(r.fast_poll());
        assert_eq!(r.next(ble_at, true), None);
        assert_eq!(r.next(ble_at + Duration::from_millis(800), true), None);
        assert_eq!(
            r.next(ble_at + Duration::from_millis(1300), true),
            Some(Action::Connect)
        );

        // 3. Normal idle incoming ACL arms fast_poll immediately and blocks 0 ms BLE glare.
        let mut r2 = AudioRecovery::default();
        r2.on_incoming_acl(t);
        assert!(r2.fast_poll());
        r2.wake(t + Duration::from_millis(478), true);
        assert_eq!(r2.next(t + Duration::from_millis(478), true), None);
        assert_eq!(
            r2.next(t + Duration::from_millis(1250), true),
            Some(Action::Connect)
        );
    }
}

#[cfg(test)]
#[test]
fn gesture_replaces_expired_plan() {
    let now = Instant::now();
    let mut r = AudioRecovery::default();
    r.wake(now, true);
    let after_sleep = now + Duration::from_secs(60);
    r.wake(after_sleep, true);
    assert_eq!(r.next(after_sleep, true), Some(Action::Connect));
}

#[cfg(test)]
#[test]
fn incoming_acl_delays_pending_page() {
    let now = Instant::now();
    let mut r = AudioRecovery::default();
    r.wake(now, true);
    r.on_incoming_acl(now);
    assert_eq!(r.next(now, true), None);
    assert_eq!(r.next(now + Duration::from_millis(1200), true), Some(Action::Connect));
}
