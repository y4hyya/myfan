//! UI state: what the user sees and what their keys ask for.

use std::collections::VecDeque;
use std::f32::consts::TAU;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::anim::{Spring, fraction, rotor_speed};
use crate::control::{Desired, Notice};
use crate::hw::{FanMode, FanReading, Temps, clamp_rpm};
use crate::worker::{Command, Snapshot};

/// 60 s of fan readings at 4 Hz.
pub const FAN_HISTORY: usize = 240;
/// 60 s of temperatures at 1 Hz.
pub const TEMP_HISTORY: usize = 60;
pub const STEP_RPM: f32 = 100.0;
pub const TOAST_SECS: f32 = 4.0;
pub const READ_ONLY_TOAST: &str = "Read-only. Run with sudo to change fan speeds.";

/// Readout and fill: smooth, settles in about 0.7 s.
const RPM_OMEGA: f32 = 6.0;
/// Target tick: snappy, follows the keys.
const TICK_OMEGA: f32 = 14.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub text: String,
    pub warn: bool,
    pub age: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEvent {
    SelectionChanged,
    ModeChanged(usize),
    HelpOpened,
    Toast,
    Quit,
}

pub struct FanView {
    pub reading: Option<FanReading>,
    pub desired: Desired,
    pub history: VecDeque<f32>,
    /// Displayed rpm.
    pub rpm: Spring,
    /// Gauge fill, 0..1.
    pub fill: Spring,
    /// Target tick, 0..1.
    pub tick: Spring,
    /// Rotor angle in radians.
    pub phase: f32,
    /// The last write to this fan failed.
    pub failing: bool,
}

impl FanView {
    fn new(index: usize) -> FanView {
        FanView {
            reading: None,
            desired: Desired::Auto,
            history: VecDeque::with_capacity(FAN_HISTORY),
            rpm: Spring::new(0.0, RPM_OMEGA),
            fill: Spring::new(0.0, RPM_OMEGA),
            tick: Spring::new(0.0, TICK_OMEGA),
            // Start the rotors out of step so two fans never look cloned.
            phase: index as f32 * 0.9,
            failing: false,
        }
    }

    pub fn range(&self) -> Option<(f32, f32)> {
        self.reading.map(|r| (r.min, r.max))
    }

    pub fn mode(&self) -> FanMode {
        match self.desired {
            Desired::Manual(_) => FanMode::Manual,
            Desired::Auto => self.reading.map_or(FanMode::Auto, |r| r.mode),
        }
    }

    /// The speed the fan is heading for: the user's wish, or what macOS asked for.
    pub fn target_rpm(&self) -> Option<f32> {
        match self.desired {
            Desired::Manual(rpm) => Some(rpm),
            Desired::Auto => self.reading.map(|r| r.target),
        }
    }

    /// Where the displayed rpm sits in the fan's range.
    pub fn frac(&self) -> f32 {
        self.range().map_or(0.0, |(min, max)| fraction(self.rpm.pos, min, max))
    }

    fn retarget_tick(&mut self, animate: bool) {
        if let (Some(target), Some((min, max))) = (self.target_rpm(), self.range()) {
            let f = fraction(target, min, max);
            if animate { self.tick.set_target(f) } else { self.tick.snap(f) }
        }
    }
}

pub struct App {
    pub label: String,
    pub fans: Vec<FanView>,
    pub selected: usize,
    pub linked: bool,
    pub writable: bool,
    pub demo: bool,
    pub animate: bool,
    pub temps: Temps,
    pub cpu_history: VecDeque<f32>,
    pub gpu_history: VecDeque<f32>,
    pub guard_active: bool,
    pub help: bool,
    pub toast: Option<Toast>,
    pub quit: bool,
    /// One-shot happenings for the effects layer; drained by the main loop.
    pub events: Vec<UiEvent>,
    seq: u64,
}

impl App {
    pub fn new(label: String, fans: usize, writable: bool, demo: bool, animate: bool) -> App {
        App {
            label,
            fans: (0..fans).map(FanView::new).collect(),
            selected: 0,
            linked: false,
            writable,
            demo,
            animate,
            temps: Temps::default(),
            cpu_history: VecDeque::with_capacity(TEMP_HISTORY),
            gpu_history: VecDeque::with_capacity(TEMP_HISTORY),
            guard_active: false,
            help: false,
            toast: None,
            quit: false,
            events: Vec::new(),
            seq: 0,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Command> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if ctrl => self.request_quit(),
            KeyCode::Char('q') => self.request_quit(),
            KeyCode::Esc if self.help => self.help = false,
            KeyCode::Esc => self.request_quit(),
            KeyCode::Char('?') => {
                self.help = !self.help;
                if self.help {
                    self.events.push(UiEvent::HelpOpened);
                }
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => self.select(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.select(1),
            KeyCode::Char('b') if self.fans.len() > 1 => {
                self.linked = !self.linked;
                self.events.push(UiEvent::SelectionChanged);
            }
            KeyCode::Up | KeyCode::Char('k') => return self.nudge(STEP_RPM),
            KeyCode::Down | KeyCode::Char('j') => return self.nudge(-STEP_RPM),
            KeyCode::Char(c @ '1'..='5') => return self.level(c as u8 - b'1'),
            KeyCode::Char('0' | 'a') => return self.set(Desired::Auto),
            _ => {}
        }
        Vec::new()
    }

    pub fn on_snapshot(&mut self, snap: Snapshot) {
        let fresh = snap.applied_seq >= self.seq;
        for (fan, view) in self.fans.iter_mut().enumerate() {
            if let Some(Some(r)) = snap.fans.get(fan) {
                let first = view.reading.is_none();
                view.reading = Some(*r);
                if view.history.len() == FAN_HISTORY {
                    view.history.pop_front();
                }
                view.history.push_back(r.actual);
                let frac = fraction(r.actual, r.min, r.max);
                if first || !self.animate {
                    view.rpm.snap(r.actual);
                    view.fill.snap(frac);
                } else {
                    view.rpm.set_target(r.actual);
                    view.fill.set_target(frac);
                }
                if first {
                    view.retarget_tick(false);
                }
            }
            if fresh && let Some(&desired) = snap.desired.get(fan) {
                view.desired = desired;
            }
            view.failing = snap.failing.get(fan).copied().unwrap_or(false);
            view.retarget_tick(self.animate);
        }
        if let Some(temps) = snap.temps {
            self.temps = temps;
            for (history, value) in [(&mut self.cpu_history, temps.cpu), (&mut self.gpu_history, temps.gpu)] {
                if let Some(v) = value {
                    if history.len() == TEMP_HISTORY {
                        history.pop_front();
                    }
                    history.push_back(v);
                }
            }
        }
        self.guard_active = snap.guard_active;
        for notice in &snap.notices {
            if let Notice::LeftoverReset { fan } = notice {
                self.events.push(UiEvent::ModeChanged(*fan));
            }
            let warn = !matches!(notice, Notice::LeftoverReset { .. } | Notice::GuardOff);
            self.show_toast(notice_text(notice), warn);
        }
    }

    pub fn tick(&mut self, dt: f32) {
        for view in &mut self.fans {
            if self.animate {
                view.rpm.step(dt);
                view.fill.step(dt);
                view.tick.step(dt);
                let speed = rotor_speed(view.frac(), view.rpm.pos);
                view.phase = (view.phase + dt * speed * TAU) % TAU;
            } else {
                view.rpm.snap(view.rpm.target);
                view.fill.snap(view.fill.target);
                view.tick.snap(view.tick.target);
            }
        }
        if let Some(toast) = &mut self.toast {
            toast.age += dt;
            if toast.age >= TOAST_SECS {
                self.toast = None;
            }
        }
    }

    /// The fans the next change applies to.
    pub fn targets(&self) -> Vec<usize> {
        if self.fans.is_empty() {
            Vec::new()
        } else if self.linked {
            (0..self.fans.len()).collect()
        } else {
            vec![self.selected]
        }
    }

    /// Whether anything is still moving (springs, rotors), so the loop knows to keep drawing.
    pub fn is_animating(&self) -> bool {
        self.animate && self.fans.iter().any(|v| v.reading.is_some())
    }

    fn request_quit(&mut self) {
        self.quit = true;
        self.events.push(UiEvent::Quit);
    }

    fn select(&mut self, delta: isize) {
        let n = self.fans.len();
        if n == 0 {
            return;
        }
        self.linked = false;
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
        self.events.push(UiEvent::SelectionChanged);
    }

    fn nudge(&mut self, delta: f32) -> Vec<Command> {
        let Some(view) = self.fans.get(self.selected) else { return Vec::new() };
        let base = match view.desired {
            Desired::Manual(rpm) => Some(rpm),
            Desired::Auto => view.reading.map(|r| (r.actual / STEP_RPM).round() * STEP_RPM),
        };
        match base {
            Some(base) => self.set(Desired::Manual(base + delta)),
            None => Vec::new(),
        }
    }

    fn level(&mut self, step: u8) -> Vec<Command> {
        match self.fans.get(self.selected).and_then(|v| v.range()) {
            Some((min, max)) => self.set(Desired::Manual(min + (max - min) * step as f32 / 4.0)),
            None => Vec::new(),
        }
    }

    fn set(&mut self, desired: Desired) -> Vec<Command> {
        if !self.writable {
            self.show_toast(READ_ONLY_TOAST.into(), false);
            return Vec::new();
        }
        let Some((min, max)) = self.fans.get(self.selected).and_then(|v| v.range()) else { return Vec::new() };
        let desired = match desired {
            Desired::Manual(rpm) => Desired::Manual(clamp_rpm(rpm, min, max)),
            Desired::Auto => Desired::Auto,
        };
        let fans = self.targets();
        for &fan in &fans {
            let view = &mut self.fans[fan];
            let was_manual = matches!(view.desired, Desired::Manual(_));
            if was_manual != matches!(desired, Desired::Manual(_)) {
                self.events.push(UiEvent::ModeChanged(fan));
            }
            view.desired = desired;
            view.retarget_tick(self.animate);
        }
        self.seq += 1;
        vec![Command::Set { fans, desired, seq: self.seq }]
    }

    fn show_toast(&mut self, text: String, warn: bool) {
        self.toast = Some(Toast { text, warn, age: 0.0 });
        self.events.push(UiEvent::Toast);
    }
}

pub fn notice_text(notice: &Notice) -> String {
    match notice {
        Notice::LeftoverReset { fan } => {
            format!("Fan {} was left in manual by an earlier session. Back on auto.", fan + 1)
        }
        Notice::GuardOn => "Thermal guard: fans at max until things cool down.".into(),
        Notice::GuardOff => "Thermal guard off. Back to your setting.".into(),
        Notice::Overridden { fan } => format!("macOS keeps taking Fan {} back.", fan + 1),
        Notice::ReadFailed(e) => format!("Read failed: {e}"),
        Notice::WriteFailed(e) => format!("Write failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};

    use super::*;
    use crate::control::Notice;
    use crate::hw::FanMode;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn reading(actual: f32, mode: FanMode, target: f32) -> Option<FanReading> {
        Some(FanReading { actual, min: 2317.0, max: 7826.0, target, mode })
    }

    fn snapshot(fans: Vec<Option<FanReading>>, notices: Vec<Notice>) -> Snapshot {
        let desired = fans.iter().map(|_| Desired::Auto).collect();
        let failing = vec![false; fans.len()];
        Snapshot { fans, desired, temps: None, notices, guard_active: false, applied_seq: 0, failing }
    }

    /// Two fans in auto at 2499 and 2600 rpm, writable.
    fn app() -> App {
        let mut app = App::new("test".into(), 2, true, false, true);
        app.on_snapshot(snapshot(
            vec![reading(2499.0, FanMode::Auto, 2317.0), reading(2600.0, FanMode::Auto, 2317.0)],
            vec![],
        ));
        app
    }

    fn manual_rpm(cmds: &[Command]) -> f32 {
        match cmds.last() {
            Some(Command::Set { desired: Desired::Manual(rpm), .. }) => *rpm,
            other => panic!("expected a manual command, got {other:?}"),
        }
    }

    #[test]
    fn level_keys_map_evenly() {
        let mut app = app();
        assert_eq!(manual_rpm(&app.on_key(key(KeyCode::Char('1')))), 2317.0);
        assert_eq!(manual_rpm(&app.on_key(key(KeyCode::Char('3')))), 5071.5);
        assert_eq!(manual_rpm(&app.on_key(key(KeyCode::Char('5')))), 7826.0);
    }

    #[test]
    fn up_from_auto_starts_at_actual() {
        let mut app = app();
        let cmds = app.on_key(key(KeyCode::Up));
        assert_eq!(manual_rpm(&cmds), 2600.0);
        assert_eq!(app.fans[0].desired, Desired::Manual(2600.0));
        assert!(app.events.contains(&UiEvent::ModeChanged(0)));
    }

    #[test]
    fn up_clamps_at_max() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('5')));
        let mut last = Vec::new();
        for _ in 0..100 {
            last = app.on_key(key(KeyCode::Up));
        }
        assert_eq!(manual_rpm(&last), 7826.0);
    }

    #[test]
    fn down_clamps_at_min() {
        let mut app = app();
        let mut last = Vec::new();
        for _ in 0..100 {
            last = app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(manual_rpm(&last), 2317.0);
    }

    #[test]
    fn zero_sets_auto() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('4')));
        let cmds = app.on_key(key(KeyCode::Char('0')));
        assert!(matches!(&cmds[..], [Command::Set { fans, desired: Desired::Auto, .. }] if fans == &vec![0]));
        assert_eq!(app.fans[0].desired, Desired::Auto);
    }

    #[test]
    fn linked_sends_both_fans() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('b')));
        let cmds = app.on_key(key(KeyCode::Char('3')));
        assert!(matches!(&cmds[..], [Command::Set { fans, .. }] if fans == &vec![0, 1]));
        assert_eq!(app.targets(), vec![0, 1]);
    }

    #[test]
    fn arrows_move_selection_and_unlink() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('b')));
        app.on_key(key(KeyCode::Right));
        assert_eq!((app.selected, app.linked), (1, false));
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.selected, 0);
        app.on_key(key(KeyCode::Left));
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn read_only_sends_nothing_and_toasts() {
        let mut app = App::new("test".into(), 2, false, false, true);
        app.on_snapshot(snapshot(vec![reading(2499.0, FanMode::Auto, 2317.0), None], vec![]));
        assert!(app.on_key(key(KeyCode::Char('3'))).is_empty());
        assert!(app.on_key(key(KeyCode::Up)).is_empty());
        let toast = app.toast.as_ref().expect("toast");
        assert_eq!(toast.text, "Read-only. Run with sudo to change fan speeds.");
    }

    #[test]
    fn esc_closes_help_before_quitting() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('?')));
        assert!(app.help);
        app.on_key(key(KeyCode::Esc));
        assert!(!app.help && !app.quit);
        app.on_key(key(KeyCode::Esc));
        assert!(app.quit);
    }

    #[test]
    fn ctrl_c_quits() {
        let mut app = app();
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    fn snapshot_updates_history_and_toasts_notices() {
        let mut app = app();
        app.on_snapshot(snapshot(vec![reading(2510.0, FanMode::Auto, 2317.0), None], vec![Notice::GuardOn]));
        assert_eq!(app.fans[0].history.len(), 2);
        assert_eq!(app.fans[1].history.len(), 1, "a missing reading adds no history");
        let toast = app.toast.as_ref().expect("toast");
        assert_eq!(toast.text, "Thermal guard: fans at max until things cool down.");
        assert!(toast.warn);
    }

    #[test]
    fn stale_snapshots_do_not_undo_wishes() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('5')));
        app.on_snapshot(snapshot(vec![reading(2500.0, FanMode::Auto, 2317.0), None], vec![]));
        assert_eq!(app.fans[0].desired, Desired::Manual(7826.0));
    }

    #[test]
    fn tick_spins_rotor_and_ages_toasts() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('?')));
        app.toast = Some(Toast { text: "hi".into(), warn: false, age: 0.0 });
        let before = app.fans[0].phase;
        app.tick(0.1);
        assert!(app.fans[0].phase != before);
        for _ in 0..50 {
            app.tick(0.1);
        }
        assert!(app.toast.is_none());
    }

    #[test]
    fn no_fans_is_harmless() {
        let mut app = App::new("test".into(), 0, true, false, true);
        assert!(app.on_key(key(KeyCode::Right)).is_empty());
        assert!(app.on_key(key(KeyCode::Char('3'))).is_empty());
        app.tick(0.1);
    }
}
