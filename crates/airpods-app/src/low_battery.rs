use crate::config::Language;
use airpods_protocol::{AirPodsSnapshot, BatteryLevel};

const WARN_THRESHOLD: u8 = 20;
const WARN_RESET_THRESHOLD: u8 = 25;
const CRIT_THRESHOLD: u8 = 10;
const CRIT_RESET_THRESHOLD: u8 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AlertStage {
    #[default]
    None,
    Warn20,
    Crit10,
}

/// Hysteresis-based low-battery alert tracker for Left pod, Right pod, and Case.
/// Fires at most once when a live, non-charging component drops to `<= 20%` and again at `<= 10%`,
/// and never spams until the component is charged or recovers above the hysteresis threshold.
#[derive(Debug, Default)]
pub struct LowBatteryNotifier {
    container: Option<[u8; 16]>,
    left: AlertStage,
    right: AlertStage,
    case: AlertStage,
}

impl LowBatteryNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.left = AlertStage::None;
        self.right = AlertStage::None;
        self.case = AlertStage::None;
    }

    /// Evaluates the latest snapshot and returns `Some((title, body))` when one or more
    /// live, non-charging components cross a new low-battery threshold.
    pub fn evaluate(&mut self, snap: &AirPodsSnapshot, lang: Language) -> Option<(String, String)> {
        // A missing PnP identity during reconnection is not a new pair.
        if let Some(id) = snap.container {
            if self.container.is_some_and(|previous| previous != id) {
                self.reset();
            }
            self.container = Some(id);
        }
        if !snap.is_actively_linked() {
            return None;
        }

        let mut parts: Vec<String> = Vec::new();
        let mut any_critical = false;

        let describe = |label: &str, pct| {
            let percent = crate::ui::headset_percent(pct, snap.headset_ble_estimate);
            format!("{label} {percent}")
        };
        let mut check = |stage: &mut AlertStage,
                         level: BatteryLevel,
                         cached: bool,
                         charging: bool,
                         label: &str| {
            if cached {
                return;
            }
            let Some(pct) = level.as_percent() else {
                return;
            };
            if charging || pct >= WARN_RESET_THRESHOLD {
                *stage = AlertStage::None;
                return;
            }
            if pct >= CRIT_RESET_THRESHOLD && *stage == AlertStage::Crit10 {
                *stage = AlertStage::Warn20;
            }
            if pct <= CRIT_THRESHOLD && *stage != AlertStage::Crit10 {
                *stage = AlertStage::Crit10;
                any_critical = true;
                parts.push(describe(label, pct));
            } else if pct <= WARN_THRESHOLD && *stage == AlertStage::None {
                *stage = AlertStage::Warn20;
                parts.push(describe(label, pct));
            }
        };

        let (lbl_l, lbl_r, lbl_c) = match lang {
            Language::Ru => ("Левый", "Правый", "Кейс"),
            Language::En => ("Left", "Right", "Case"),
        };

        if snap.model.capabilities().is_over_ear {
            let headset = match lang {
                Language::Ru => "Наушники",
                Language::En => "Headset",
            };
            check(
                &mut self.left,
                snap.left.level,
                snap.left.level_cached,
                snap.left.charging,
                headset,
            );
        } else {
            check(
                &mut self.left,
                snap.left.level,
                snap.left.level_cached,
                snap.left.charging,
                lbl_l,
            );
            check(
                &mut self.right,
                snap.right.level,
                snap.right.level_cached,
                snap.right.charging,
                lbl_r,
            );
        }
        check(
            &mut self.case,
            snap.case_level,
            snap.case_level_cached,
            snap.case_charging,
            lbl_c,
        );

        if parts.is_empty() {
            return None;
        }

        let title = match (lang, any_critical) {
            (Language::Ru, true) => format!("{} — критически низкий заряд", snap.device_name),
            (Language::Ru, false) => format!("{} — низкий заряд", snap.device_name),
            (Language::En, true) => format!("{} — Critically Low Battery", snap.device_name),
            (Language::En, false) => format!("{} — Low Battery", snap.device_name),
        };
        let suffix = match lang {
            Language::Ru => "Пора зарядить.",
            Language::En => "Time to charge.",
        };
        let body = format!("{}. {suffix}", parts.join(" · "));
        Some((title, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked_snapshot(l: u8, r: u8, c: u8) -> AirPodsSnapshot {
        let mut s = AirPodsSnapshot {
            device_name: "AirPods Test".to_string(),
            classic_connected: true,
            aap_connected: true,
            case_level: BatteryLevel::Percent(c),
            ..Default::default()
        };
        s.left.level = BatteryLevel::Percent(l);
        s.right.level = BatteryLevel::Percent(r);
        s
    }

    #[test]
    fn max_alert_uses_the_same_approximation_as_the_widget() {
        let mut snap = linked_snapshot(10, 10, 80);
        snap.model = airpods_protocol::AirPodsModel::AirPodsMaxUsbC;
        snap.headset_ble_estimate = true;
        let (_, body) = LowBatteryNotifier::new().evaluate(&snap, Language::Ru).unwrap();
        assert_eq!(body.matches("≈10%").count(), 1);
    }

    #[test]
    fn fires_once_at_20_and_10_with_hysteresis_and_ignores_cached_or_charging() {
        let mut n = LowBatteryNotifier::new();

        // Above 20% -> silent
        assert!(n.evaluate(&linked_snapshot(50, 60, 80), Language::Ru).is_none());

        // Cached or charging at 15% -> silent
        let mut cached = linked_snapshot(15, 60, 80);
        cached.left.level_cached = true;
        assert!(n.evaluate(&cached, Language::Ru).is_none());

        let mut charging = linked_snapshot(15, 60, 80);
        charging.left.charging = true;
        assert!(n.evaluate(&charging, Language::Ru).is_none());

        // Live non-charging 20% -> fires once
        let (title, body) = n
            .evaluate(&linked_snapshot(20, 60, 80), Language::Ru)
            .expect("20% warning");
        assert!(title.contains("низкий заряд"));
        assert!(body.contains("Левый 20%"));

        // Repeated 19% or bounce to 21% -> does NOT spam
        assert!(n.evaluate(&linked_snapshot(19, 60, 80), Language::Ru).is_none());
        assert!(n.evaluate(&linked_snapshot(21, 60, 80), Language::Ru).is_none());

        // Drop to 10% -> critical alert fires once
        let (title, body) = n
            .evaluate(&linked_snapshot(10, 60, 80), Language::Ru)
            .expect("10% critical");
        assert!(title.contains("критически"));
        assert!(body.contains("Левый 10%"));
        assert!(n.evaluate(&linked_snapshot(9, 60, 80), Language::Ru).is_none());

        // Charging resets alert state so future drain below 20% notifies again
        let mut chg = linked_snapshot(18, 60, 80);
        chg.left.charging = true;
        assert!(n.evaluate(&chg, Language::Ru).is_none());
        assert!(n.evaluate(&linked_snapshot(18, 60, 80), Language::Ru).is_some());
    }
}

#[cfg(test)]
#[test]
fn temporary_container_loss_does_not_rearm_alert() {
    let mut n = LowBatteryNotifier::new();
    let mut s = AirPodsSnapshot {
        classic_connected: true,
        container: Some([1; 16]),
        ..Default::default()
    };
    s.left.level = BatteryLevel::Percent(15);
    assert!(n.evaluate(&s, Language::Ru).is_some());
    s.container = None;
    assert!(n.evaluate(&s, Language::Ru).is_none());
    s.container = Some([1; 16]);
    assert!(n.evaluate(&s, Language::Ru).is_none());
    s.container = Some([2; 16]);
    assert!(n.evaluate(&s, Language::Ru).is_some());
}
