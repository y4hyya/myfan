//! The speed bar with its target tick, and the rpm history.

use std::collections::VecDeque;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use super::theme::{self, Theme};
use crate::anim::fraction;

/// A one-row bar. The filled part carries the heat ramp; a ghost runs ahead of it to the
/// target tick while the fan spins up.
pub struct FanGauge<'a> {
    pub fill: f32,
    pub tick: Option<f32>,
    /// A manual target draws a bright tick; macOS's own target a dim one.
    pub tick_strong: bool,
    pub theme: &'a Theme,
}

impl Widget for FanGauge<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let w = area.width as usize;
        if w == 0 || area.height == 0 {
            return;
        }
        let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let filled = unit(self.fill) * w as f32;
        let full = filled.floor() as usize;
        let half = filled - full as f32 >= 0.5;
        let tick = self.tick.map(|t| (unit(t) * (w - 1) as f32).round() as usize);
        for i in 0..w {
            let hot = theme::heat(i as f32 / (w - 1).max(1) as f32);
            let (symbol, rgb) = if i < full {
                ("━", hot)
            } else if i == full && half {
                ("╸", hot)
            } else if tick.is_some_and(|t| i < t) {
                ("━", theme::mix(theme::SHADOW, hot, 0.3))
            } else {
                ("─", theme::FAINT)
            };
            buf[(area.x + i as u16, area.y)].set_symbol(symbol).set_fg(self.theme.color(rgb));
        }
        if let Some(t) = tick {
            let rgb = if self.tick_strong { theme::BORDER_ACTIVE } else { theme::DIM };
            buf[(area.x + t as u16, area.y)].set_symbol("┃").set_fg(self.theme.color(rgb));
        }
    }
}

const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// Rpm history as bars, newest on the right, scaled to the fan's own range.
pub struct History<'a> {
    pub values: &'a VecDeque<f32>,
    pub min: f32,
    pub max: f32,
    pub theme: &'a Theme,
}

impl Widget for History<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (w, h, n) = (area.width as usize, area.height as usize, self.values.len());
        if w == 0 || h == 0 || n == 0 {
            return;
        }
        let cols = w.min(n);
        for c in 0..cols {
            // Bucket the samples so the whole minute fits the width.
            let (start, end) = if n <= w { (c, c + 1) } else { (c * n / w, ((c + 1) * n / w).max(c * n / w + 1)) };
            let mean = self.values.range(start..end).sum::<f32>() / (end - start) as f32;
            let frac = fraction(mean, self.min, self.max);
            let level = ((frac * (h * 8) as f32).round() as usize).max(1);
            let color = self.theme.color(theme::mix(theme::SHADOW, theme::heat(frac), 0.8));
            let x = area.right() - cols as u16 + c as u16;
            for row in 0..h {
                let eighths = level.saturating_sub(row * 8).min(8);
                let y = area.bottom() - 1 - row as u16;
                buf[(x, y)].set_symbol(BARS[eighths]).set_fg(color);
            }
        }
    }
}
