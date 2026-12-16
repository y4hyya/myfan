//! Transitions: tachyonfx effects that post-process each drawn frame.

use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::style::Color;
use tachyonfx::{CellFilter, EffectManager, Interpolation, Motion, fx};

use super::Areas;
use super::theme::{self, Rgb, Theme};
use crate::app::{App, UiEvent};
use crate::hw::FanMode;

/// How long the fade-out on quit lasts.
pub const QUIT_MS: u32 = 420;

/// One running effect per slot: a repeat replaces the old one instead of stacking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    #[default]
    Screen,
    Card(usize),
    Mode(usize),
    Help,
    Toast,
}

pub struct Fx {
    effects: EffectManager<Slot>,
    enabled: bool,
    started: bool,
    theme: Theme,
}

impl Fx {
    pub fn new(enabled: bool, theme: Theme) -> Fx {
        Fx { effects: EffectManager::default(), enabled, started: false, theme }
    }

    /// Turns this frame's UI events into effects. Call after drawing and before `process`.
    pub fn handle(&mut self, events: &[UiEvent], areas: &Areas, app: &App, screen: Rect) {
        if !self.enabled {
            return;
        }
        if !self.started {
            self.started = true;
            self.startup(screen);
        }
        for event in events {
            match *event {
                UiEvent::SelectionChanged => {
                    for fan in app.targets() {
                        if let Some(&card) = areas.cards.get(fan) {
                            self.selection(fan, card);
                        }
                    }
                }
                UiEvent::ModeChanged(fan) => {
                    if let Some(&card) = areas.cards.get(fan) {
                        let manual = app.fans.get(fan).is_some_and(|v| v.mode() == FanMode::Manual);
                        self.mode(fan, card, manual);
                    }
                }
                UiEvent::HelpOpened => {
                    if let Some(help) = areas.help {
                        self.help(help);
                    }
                }
                UiEvent::Toast => self.toast(areas.footer),
                UiEvent::Quit => self.quit(screen),
            }
        }
    }

    pub fn process(&mut self, dt: Duration, buf: &mut Buffer, area: Rect) {
        if self.enabled {
            self.effects.process_effects(dt.into(), buf, area);
        }
    }

    pub fn running(&self) -> bool {
        self.enabled && self.effects.is_running()
    }

    fn color(&self, rgb: Rgb) -> Color {
        self.theme.color(rgb)
    }

    /// Everything materializes out of the dark.
    fn startup(&mut self, area: Rect) {
        let effect = fx::parallel(&[
            fx::coalesce((650, Interpolation::QuadOut)),
            fx::fade_from_fg(self.color(theme::SHADOW), (750, Interpolation::QuadOut)),
        ])
        .with_area(area);
        self.effects.add_unique_effect(Slot::Screen, effect);
    }

    /// The selected card's border draws itself in from the left.
    fn selection(&mut self, fan: usize, card: Rect) {
        let effect = fx::sweep_in(Motion::LeftToRight, 14, 0, self.color(theme::SHADOW), (380, Interpolation::QuadOut))
            .with_area(card)
            .with_filter(CellFilter::Outer(Margin::new(1, 1)));
        self.effects.add_unique_effect(Slot::Card(fan), effect);
    }

    /// AUTO ↔ MANUAL: the card's contents flash the new mode's color and settle.
    fn mode(&mut self, fan: usize, card: Rect, manual: bool) {
        let flash = self.color(if manual { theme::MANUAL } else { theme::TEAL });
        let effect = fx::fade_from_fg(flash, (550, Interpolation::QuadOut)).with_area(card.inner(Margin::new(1, 1)));
        self.effects.add_unique_effect(Slot::Mode(fan), effect);
    }

    fn help(&mut self, area: Rect) {
        let effect = fx::sweep_in(Motion::UpToDown, 6, 0, self.color(theme::SHADOW), (300, Interpolation::QuadOut))
            .with_area(area);
        self.effects.add_unique_effect(Slot::Help, effect);
    }

    fn toast(&mut self, footer: Rect) {
        let effect = fx::fade_from_fg(self.color(theme::SHADOW), (350, Interpolation::QuadOut)).with_area(footer);
        self.effects.add_unique_effect(Slot::Toast, effect);
    }

    /// Fades and dissolves the screen while the fans are handed back.
    fn quit(&mut self, area: Rect) {
        let effect = fx::parallel(&[
            fx::fade_to_fg(self.color(theme::SHADOW), (QUIT_MS, Interpolation::QuadIn)),
            fx::dissolve((QUIT_MS, Interpolation::QuadIn)),
        ])
        .with_area(area);
        self.effects.add_unique_effect(Slot::Screen, effect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn areas() -> Areas {
        Areas {
            header: Rect::new(0, 0, 80, 1),
            cards: vec![Rect::new(0, 2, 40, 20), Rect::new(40, 2, 40, 20)],
            footer: Rect::new(0, 23, 80, 1),
            help: None,
        }
    }

    #[test]
    fn disabled_fx_never_runs() {
        let app = App::new("x".into(), 2, true, false, false);
        let mut fx = Fx::new(false, Theme { truecolor: true });
        fx.handle(&[UiEvent::Toast, UiEvent::Quit], &areas(), &app, Rect::new(0, 0, 80, 24));
        assert!(!fx.running());
    }

    #[test]
    fn effects_start_and_finish() {
        let app = App::new("x".into(), 2, true, false, true);
        let screen = Rect::new(0, 0, 80, 24);
        let mut fx = Fx::new(true, Theme { truecolor: true });
        fx.handle(&[UiEvent::SelectionChanged, UiEvent::ModeChanged(1), UiEvent::Toast], &areas(), &app, screen);
        assert!(fx.running(), "startup and event effects should be running");
        let mut buf = Buffer::empty(screen);
        for _ in 0..3 {
            fx.process(Duration::from_secs(1), &mut buf, screen);
        }
        assert!(!fx.running(), "effects should finish");
        fx.handle(&[UiEvent::Quit], &areas(), &app, screen);
        assert!(fx.running(), "quit fades out");
    }
}
