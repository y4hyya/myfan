//! One fan's card: rotor, big rpm, gauge, range and history.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use super::digits;
use super::gauge::{FanGauge, History};
use super::rotor::Rotor;
use super::theme::{self, Theme};
use crate::anim::rotor_speed;
use crate::app::App;
use crate::hw::FanMode;
use crate::units;

/// Narrower than this and the big digits give way to one plain line.
pub const BIG_MIN_WIDTH: u16 = 28;
const ROTOR_MIN: u16 = 5;
const ROTOR_MAX: u16 = 14;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CardLayout {
    pub rotor: Option<Rect>,
    pub digits: Option<Rect>,
    pub rpm_line: Option<Rect>,
    pub gauge: Option<Rect>,
    pub labels: Option<Rect>,
    pub history: Option<Rect>,
}

/// Splits a card's inside: rotor on top when there is room, stats centered below it.
pub fn layout(inner: Rect) -> CardLayout {
    let mut l = CardLayout::default();
    let (w, h) = (inner.width, inner.height);
    if w < 6 || h == 0 {
        return l;
    }
    let pad = if w >= 20 { 2 } else { 1 };
    let row = |y: u16, height: u16| Rect { x: inner.x + pad, y, width: w - 2 * pad, height };
    if w >= BIG_MIN_WIDTH && h >= 7 {
        let history_h = if h >= 12 { 2 } else { 1 };
        let stats_h = digits::HEIGHT + 1 + 1 + 1 + history_h;
        let spare = h - stats_h;
        let rotor_h = if spare > ROTOR_MIN { (spare - 1).min(ROTOR_MAX) } else { 0 };
        let total = stats_h + if rotor_h > 0 { rotor_h + 1 } else { 0 };
        let mut y = inner.y + (h - total) / 2;
        if rotor_h > 0 {
            l.rotor = Some(Rect { x: inner.x, y, width: w, height: rotor_h });
            y += rotor_h + 1;
        }
        l.digits = Some(row(y, digits::HEIGHT));
        y += digits::HEIGHT + 1;
        l.gauge = Some(row(y, 1));
        l.labels = Some(row(y + 1, 1));
        l.history = Some(row(y + 2, history_h));
    } else {
        let end = inner.bottom();
        let mut y = inner.y;
        l.rpm_line = Some(row(y, 1));
        y += 1;
        if y < end {
            l.gauge = Some(row(y, 1));
            y += 1;
        }
        if y < end {
            l.labels = Some(row(y, 1));
            y += 1;
        }
        if y < end {
            l.history = Some(row(y, (end - y).min(2)));
        }
    }
    l
}

pub fn render(buf: &mut Buffer, area: Rect, app: &App, fan: usize, theme: &Theme) -> CardLayout {
    let view = &app.fans[fan];
    let active = app.targets().contains(&fan);
    let manual = view.mode() == FanMode::Manual;
    let style = |rgb| Style::new().fg(theme.color(rgb));

    let (badge, badge_rgb) = if view.failing {
        ("WRITE FAILED", theme::WARN)
    } else if app.guard_active && manual {
        ("GUARD", theme::WARN)
    } else if manual {
        ("MANUAL", theme::MANUAL)
    } else {
        ("AUTO", theme::DIM)
    };
    let title = if active {
        Span::styled(format!("● FAN {}", fan + 1), style(theme::TEXT).add_modifier(Modifier::BOLD))
    } else {
        Span::styled(format!("○ FAN {}", fan + 1), style(theme::DIM))
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(if active { theme::BORDER_ACTIVE } else { theme::BORDER }))
        .title(Line::from(vec![" ".into(), title, " ".into()]))
        .title(
            Line::from(Span::styled(format!(" {badge} "), style(badge_rgb).add_modifier(Modifier::BOLD)))
                .right_aligned(),
        );
    let inner = block.inner(area);
    block.render(area, buf);

    let l = layout(inner);
    let Some(reading) = view.reading else {
        if inner.height > 0 && inner.width > 0 {
            let line = Line::from(Span::styled("waiting for the fan…", style(theme::DIM))).centered();
            let y = inner.y + inner.height / 2;
            line.render(Rect { y, height: 1, ..inner }, buf);
        }
        return l;
    };
    let (min, max) = (reading.min, reading.max);
    let heat = theme::heat(view.frac());
    if let Some(r) = l.rotor {
        Rotor { phase: view.phase, speed: rotor_speed(view.frac(), view.rpm.pos), frac: view.frac(), theme }
            .render(r, buf);
    }
    let shown = (view.rpm.pos.max(0.0) / 10.0).round() as u32 * 10;

    if let Some(r) = l.digits {
        let label = " rpm";
        let total = digits::width(shown) + label.len() as u16;
        if total <= r.width {
            let x = r.x + (r.width - total) / 2;
            digits::render(shown, x, r.y, buf, style(heat).add_modifier(Modifier::BOLD));
            buf.set_string(x + digits::width(shown), r.y + 2, label, style(theme::DIM));
        } else {
            let line = Line::from(Span::styled(format!("{} rpm", units::rpm(shown as f32)), style(heat)));
            line.centered().render(Rect { y: r.y + 1, height: 1, ..r }, buf);
        }
    }
    if let Some(r) = l.rpm_line {
        Line::from(vec![
            Span::styled(units::rpm(shown as f32), style(heat).add_modifier(Modifier::BOLD)),
            Span::styled(" rpm", style(theme::DIM)),
        ])
        .render(r, buf);
    }
    if let Some(r) = l.gauge {
        FanGauge { fill: view.fill.pos, tick: Some(view.tick.pos), tick_strong: manual, theme }.render(r, buf);
    }
    if let Some(r) = l.labels {
        let low = units::rpm(min);
        let high = units::rpm(max);
        let target = format!("target {}", view.target_rpm().map_or("—".into(), units::rpm));
        let width = r.width as usize;
        if low.len() + high.len() + 2 <= width {
            buf.set_string(r.x, r.y, &low, style(theme::DIM));
            buf.set_string(r.right() - high.len() as u16, r.y, &high, style(theme::DIM));
            let room = width - low.len() - high.len();
            if target.chars().count() + 2 <= room {
                let x = r.x + low.len() as u16 + ((room - target.chars().count()) / 2) as u16;
                buf.set_string(x, r.y, &target, style(if manual { theme::TEXT } else { theme::DIM }));
            }
        }
    }
    if let Some(r) = l.history {
        History { values: &view.history, min, max, theme }.render(r, buf);
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_puts_rotor_above_stats_when_tall() {
        let l = layout(Rect::new(0, 0, 38, 19));
        let rotor = l.rotor.expect("rotor");
        let digits = l.digits.expect("digits");
        assert!(rotor.bottom() < digits.y);
        assert!(l.history.expect("history").bottom() <= 19);
    }

    #[test]
    fn layout_goes_compact_when_small() {
        let l = layout(Rect::new(0, 0, 20, 4));
        assert!(l.rotor.is_none() && l.digits.is_none());
        assert!(l.rpm_line.is_some() && l.gauge.is_some());
    }
}
