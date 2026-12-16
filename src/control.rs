//! The control policy, kept pure so it can be tested with synthetic time.

use std::time::{Duration, Instant};

use crate::hw::{FanMode, FanReading, Temps, clamp_rpm};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Desired {
    Auto,
    Manual(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    SetManual { fan: usize, rpm: f32 },
    SetAuto { fan: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    LeftoverReset { fan: usize },
    GuardOn,
    GuardOff,
    Overridden { fan: usize },
    ReadFailed(String),
    WriteFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardConfig {
    pub on_celsius: f32,
    pub off_celsius: f32,
    pub on_after: Duration,
    pub off_after: Duration,
}

impl GuardConfig {
    /// Guard at `celsius`, releasing 10 °C lower. 0 or less turns the guard off.
    pub fn with_threshold(celsius: f32) -> GuardConfig {
        let on = if celsius > 0.0 { celsius } else { f32::INFINITY };
        GuardConfig {
            on_celsius: on,
            off_celsius: on - 10.0,
            on_after: Duration::from_secs(3),
            off_after: Duration::from_secs(10),
        }
    }
}

/// No re-apply this soon after our own write: the SMC needs a moment to reflect it.
const GRACE: Duration = Duration::from_secs(1);
/// How far the reported target may drift before we write again.
const TARGET_TOLERANCE: f32 = 50.0;
/// Three re-applies inside this window means macOS keeps taking the fan back.
const OVERRIDE_WINDOW: Duration = Duration::from_secs(30);
const OVERRIDE_LIMIT: usize = 3;

struct FanCtl {
    desired: Desired,
    range: Option<(f32, f32)>,
    last_write: Option<Instant>,
    reapplies: Vec<Instant>,
    warned: bool,
    /// Consecutive failed writes; while non-zero, retries back off and nothing counts as an override.
    failures: u32,
    retry_at: Option<Instant>,
}

pub struct Controller {
    fans: Vec<FanCtl>,
    guard: GuardConfig,
    guard_active: bool,
    hot_since: Option<Instant>,
    cool_since: Option<Instant>,
}

impl Controller {
    pub fn new(fans: usize, guard: GuardConfig) -> Controller {
        let fans = (0..fans)
            .map(|_| FanCtl {
                desired: Desired::Auto,
                range: None,
                last_write: None,
                reapplies: Vec::new(),
                warned: false,
                failures: 0,
                retry_at: None,
            })
            .collect();
        Controller { fans, guard, guard_active: false, hot_since: None, cool_since: None }
    }

    /// Fans found in manual mode at startup were left behind by an earlier session: reset them.
    pub fn startup(&mut self, readings: &[Option<FanReading>]) -> (Vec<Action>, Vec<Notice>) {
        self.update_ranges(readings);
        let mut actions = Vec::new();
        let mut notices = Vec::new();
        for (fan, reading) in readings.iter().enumerate().take(self.fans.len()) {
            if let Some(r) = reading
                && r.mode == FanMode::Manual
            {
                actions.push(Action::SetAuto { fan });
                notices.push(Notice::LeftoverReset { fan });
            }
        }
        (actions, notices)
    }

    pub fn request(&mut self, fan: usize, desired: Desired, now: Instant) -> Vec<Action> {
        let Some(ctl) = self.fans.get_mut(fan) else { return Vec::new() };
        ctl.desired = match desired {
            Desired::Manual(rpm) => Desired::Manual(match ctl.range {
                Some((min, max)) => clamp_rpm(rpm, min, max),
                None => rpm,
            }),
            Desired::Auto => Desired::Auto,
        };
        ctl.reapplies.clear();
        ctl.warned = false;
        ctl.failures = 0;
        ctl.retry_at = None;
        vec![self.write(fan, now)]
    }

    pub fn on_fans(&mut self, readings: &[Option<FanReading>], now: Instant) -> (Vec<Action>, Vec<Notice>) {
        self.update_ranges(readings);
        let mut actions = Vec::new();
        let mut notices = Vec::new();
        for fan in 0..self.fans.len() {
            let Some(Some(reading)) = readings.get(fan) else { continue };
            let Desired::Manual(rpm) = self.effective(fan) else { continue };
            let ctl = &self.fans[fan];
            if ctl.last_write.is_some_and(|t| now.duration_since(t) < GRACE) || ctl.retry_at.is_some_and(|t| now < t) {
                continue;
            }
            let drifted = reading.mode == FanMode::Auto || (reading.target - rpm).abs() > TARGET_TOLERANCE;
            if !drifted {
                continue;
            }
            let retrying_a_failure = ctl.failures > 0;
            actions.push(self.write(fan, now));
            if retrying_a_failure {
                continue;
            }
            let ctl = &mut self.fans[fan];
            ctl.reapplies.retain(|&t| now.duration_since(t) <= OVERRIDE_WINDOW);
            ctl.reapplies.push(now);
            if ctl.reapplies.len() >= OVERRIDE_LIMIT && !ctl.warned {
                ctl.warned = true;
                notices.push(Notice::Overridden { fan });
            }
        }
        (actions, notices)
    }

    /// The thermal guard. Only ever adds cooling, and only for fans held in manual.
    pub fn on_temps(&mut self, temps: Temps, now: Instant) -> (Vec<Action>, Vec<Notice>) {
        let hottest = match (temps.cpu, temps.gpu) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let mut actions = Vec::new();
        let mut notices = Vec::new();
        let Some(hottest) = hottest else {
            self.hot_since = None;
            self.cool_since = None;
            return (actions, notices);
        };
        if hottest >= self.guard.on_celsius {
            self.cool_since = None;
            let since = *self.hot_since.get_or_insert(now);
            if !self.guard_active && now.duration_since(since) >= self.guard.on_after && self.guard_would_help() {
                self.guard_active = true;
                actions = self.rewrite_manual_fans(now);
                notices.push(Notice::GuardOn);
            }
        } else if hottest < self.guard.off_celsius {
            self.hot_since = None;
            let since = *self.cool_since.get_or_insert(now);
            if self.guard_active && now.duration_since(since) >= self.guard.off_after {
                self.guard_active = false;
                actions = self.rewrite_manual_fans(now);
                notices.push(Notice::GuardOff);
            }
        } else {
            self.hot_since = None;
            self.cool_since = None;
        }
        (actions, notices)
    }

    /// The worker reports a failed write. Returns true when this starts a failure streak.
    pub fn write_failed(&mut self, fan: usize, now: Instant) -> bool {
        let Some(ctl) = self.fans.get_mut(fan) else { return false };
        ctl.failures += 1;
        // 2 s, 4 s, 8 s, 16 s, then every 30 s.
        let backoff = (2u64 << (ctl.failures - 1).min(4)).min(30);
        ctl.retry_at = Some(now + Duration::from_secs(backoff));
        ctl.failures == 1
    }

    /// The worker reports a write that went through.
    pub fn write_ok(&mut self, fan: usize) {
        if let Some(ctl) = self.fans.get_mut(fan) {
            ctl.failures = 0;
            ctl.retry_at = None;
        }
    }

    /// Whether the last write to this fan failed.
    pub fn failing(&self, fan: usize) -> bool {
        self.fans.get(fan).is_some_and(|f| f.failures > 0)
    }

    pub fn shutdown(&self) -> Vec<Action> {
        (0..self.fans.len()).map(|fan| Action::SetAuto { fan }).collect()
    }

    pub fn desired(&self, fan: usize) -> Desired {
        self.fans.get(fan).map_or(Desired::Auto, |f| f.desired)
    }

    pub fn guard_active(&self) -> bool {
        self.guard_active
    }

    /// What the fan should actually do: the user's wish, or max while the guard is on.
    fn effective(&self, fan: usize) -> Desired {
        let ctl = &self.fans[fan];
        match ctl.desired {
            Desired::Manual(rpm) if self.guard_active => Desired::Manual(ctl.range.map_or(rpm, |(_, max)| max)),
            other => other,
        }
    }

    fn write(&mut self, fan: usize, now: Instant) -> Action {
        self.fans[fan].last_write = Some(now);
        match self.effective(fan) {
            Desired::Auto => Action::SetAuto { fan },
            Desired::Manual(rpm) => Action::SetManual { fan, rpm },
        }
    }

    fn guard_would_help(&self) -> bool {
        self.fans.iter().any(|f| match (f.desired, f.range) {
            (Desired::Manual(rpm), Some((_, max))) => rpm < max - 1.0,
            (Desired::Manual(_), None) => true,
            _ => false,
        })
    }

    fn rewrite_manual_fans(&mut self, now: Instant) -> Vec<Action> {
        let manual: Vec<usize> =
            (0..self.fans.len()).filter(|&fan| matches!(self.fans[fan].desired, Desired::Manual(_))).collect();
        manual.into_iter().map(|fan| self.write(fan, now)).collect()
    }

    fn update_ranges(&mut self, readings: &[Option<FanReading>]) {
        for (ctl, reading) in self.fans.iter_mut().zip(readings) {
            if let Some(r) = reading
                && r.min.is_finite()
                && r.max.is_finite()
                && r.max > r.min
            {
                ctl.range = Some((r.min, r.max));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::FanMode;

    const MIN: f32 = 2317.0;
    const MAX: f32 = 7826.0;

    fn fan(mode: FanMode, target: f32) -> Option<FanReading> {
        Some(FanReading { actual: target, min: MIN, max: MAX, target, mode })
    }

    fn secs(t0: Instant, s: f32) -> Instant {
        t0 + Duration::from_secs_f32(s)
    }

    fn hot(c: f32) -> Temps {
        Temps { cpu: Some(c), gpu: Some(c - 20.0) }
    }

    /// Two fans in auto, started up.
    fn controller() -> Controller {
        let mut c = Controller::new(2, GuardConfig::with_threshold(100.0));
        c.startup(&[fan(FanMode::Auto, MIN), fan(FanMode::Auto, MIN)]);
        c
    }

    #[test]
    fn startup_resets_leftover_manual() {
        let mut c = Controller::new(2, GuardConfig::with_threshold(100.0));
        let (actions, notices) = c.startup(&[fan(FanMode::Auto, MIN), fan(FanMode::Manual, 5000.0)]);
        assert_eq!(actions, vec![Action::SetAuto { fan: 1 }]);
        assert_eq!(notices, vec![Notice::LeftoverReset { fan: 1 }]);
    }

    #[test]
    fn request_manual_writes_clamped() {
        let mut c = controller();
        let actions = c.request(0, Desired::Manual(9000.0), Instant::now());
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: MAX }]);
        assert_eq!(c.desired(0), Desired::Manual(MAX));
    }

    #[test]
    fn request_auto_hands_back() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(1, Desired::Manual(4000.0), t0);
        assert_eq!(c.request(1, Desired::Auto, t0), vec![Action::SetAuto { fan: 1 }]);
    }

    #[test]
    fn reapplies_when_overridden() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(4000.0), t0);
        let readings = [fan(FanMode::Auto, MIN), fan(FanMode::Auto, MIN)];

        let (actions, notices) = c.on_fans(&readings, secs(t0, 2.0));
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: 4000.0 }]);
        assert!(notices.is_empty());

        c.on_fans(&readings, secs(t0, 4.0));
        let (actions, notices) = c.on_fans(&readings, secs(t0, 6.0));
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: 4000.0 }]);
        assert_eq!(notices, vec![Notice::Overridden { fan: 0 }]);
    }

    #[test]
    fn failed_writes_back_off_and_are_not_overrides() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(4000.0), t0);
        assert!(c.write_failed(0, t0), "first failure starts a streak");
        assert!(c.failing(0));
        let auto = [fan(FanMode::Auto, MIN), fan(FanMode::Auto, MIN)];

        let (actions, _) = c.on_fans(&auto, secs(t0, 1.5));
        assert!(actions.is_empty(), "backing off for 2 s");
        let (actions, notices) = c.on_fans(&auto, secs(t0, 2.1));
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: 4000.0 }]);
        assert!(notices.is_empty());
        assert!(!c.write_failed(0, secs(t0, 2.1)), "same streak");

        let (actions, _) = c.on_fans(&auto, secs(t0, 5.0));
        assert!(actions.is_empty(), "now backing off for 4 s");
        let mut all_notices = Vec::new();
        for s in [6.2, 20.0, 40.0, 80.0, 120.0] {
            let (actions, notices) = c.on_fans(&auto, secs(t0, s));
            all_notices.extend(notices);
            if !actions.is_empty() {
                c.write_failed(0, secs(t0, s));
            }
        }
        assert!(all_notices.is_empty(), "our own failures are not macOS overrides: {all_notices:?}");

        c.write_ok(0);
        assert!(!c.failing(0));
    }

    #[test]
    fn a_new_request_retries_right_away() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(4000.0), t0);
        c.write_failed(0, t0);
        assert_eq!(
            c.request(0, Desired::Manual(4500.0), secs(t0, 0.2)),
            vec![Action::SetManual { fan: 0, rpm: 4500.0 }]
        );
        assert!(c.write_failed(0, secs(t0, 0.2)), "a fresh request starts a fresh streak");
    }

    #[test]
    fn no_reapply_within_grace() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(4000.0), t0);
        let (actions, _) = c.on_fans(&[fan(FanMode::Auto, MIN), fan(FanMode::Auto, MIN)], secs(t0, 0.5));
        assert!(actions.is_empty());
    }

    #[test]
    fn no_reapply_when_holding() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(4000.0), t0);
        let (actions, _) = c.on_fans(&[fan(FanMode::Manual, 4000.0), fan(FanMode::Auto, MIN)], secs(t0, 3.0));
        assert!(actions.is_empty());
    }

    #[test]
    fn guard_engages_after_sustained_heat() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(3000.0), t0);
        let (actions, _) = c.on_temps(hot(101.0), t0);
        assert!(actions.is_empty());
        let (actions, notices) = c.on_temps(hot(101.0), secs(t0, 3.1));
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: MAX }]);
        assert_eq!(notices, vec![Notice::GuardOn]);
        assert!(c.guard_active());
        assert_eq!(c.desired(0), Desired::Manual(3000.0));
    }

    #[test]
    fn guard_releases_after_cooldown() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(3000.0), t0);
        c.on_temps(hot(101.0), t0);
        c.on_temps(hot(101.0), secs(t0, 3.1));
        c.on_temps(hot(85.0), secs(t0, 4.0));
        let (actions, _) = c.on_temps(hot(85.0), secs(t0, 10.0));
        assert!(actions.is_empty());
        let (actions, notices) = c.on_temps(hot(85.0), secs(t0, 14.1));
        assert_eq!(actions, vec![Action::SetManual { fan: 0, rpm: 3000.0 }]);
        assert_eq!(notices, vec![Notice::GuardOff]);
        assert!(!c.guard_active());
    }

    #[test]
    fn guard_leaves_auto_fans_alone() {
        let mut c = controller();
        let t0 = Instant::now();
        c.on_temps(hot(105.0), t0);
        let (actions, notices) = c.on_temps(hot(105.0), secs(t0, 5.0));
        assert!(actions.is_empty() && notices.is_empty());
    }

    #[test]
    fn guard_ignores_missing_temps() {
        let mut c = controller();
        let t0 = Instant::now();
        c.request(0, Desired::Manual(3000.0), t0);
        for s in 0..20 {
            let (actions, notices) = c.on_temps(Temps::default(), secs(t0, s as f32));
            assert!(actions.is_empty() && notices.is_empty());
        }
    }

    #[test]
    fn guard_can_be_disabled() {
        let mut c = Controller::new(1, GuardConfig::with_threshold(0.0));
        c.startup(&[fan(FanMode::Auto, MIN)]);
        let t0 = Instant::now();
        c.request(0, Desired::Manual(3000.0), t0);
        c.on_temps(hot(120.0), t0);
        let (actions, _) = c.on_temps(hot(120.0), secs(t0, 60.0));
        assert!(actions.is_empty());
    }

    #[test]
    fn shutdown_sets_all_auto() {
        let c = controller();
        assert_eq!(c.shutdown(), vec![Action::SetAuto { fan: 0 }, Action::SetAuto { fan: 1 }]);
    }
}
