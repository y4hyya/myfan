//! The header (name, machine, badges, temperatures) and the footer (keys or a notice).

use std::collections::VecDeque;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use super::theme::{self, Rgb, Theme};
use crate::anim::fraction;
use crate::app::App;
use crate::units;

const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The last `n` readings as tiny bars, scaled to the window (at least 6 °C tall).
fn mini_spark(values: &VecDeque<f32>, n: usize) -> String {
    let tail: Vec<f32> = values.iter().rev().take(n).rev().copied().collect();
    if tail.is_empty() {
        return String::new();
    }
    let lo = tail.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = tail.iter().copied().fold(f32::NEG_INFINITY, f32::max).max(lo + 6.0);
    tail.iter().map(|&v| SPARK[(fraction(v, lo, hi) * 7.0).round() as usize]).collect()
}

fn temp_color(celsius: f32) -> Rgb {
    theme::heat(fraction(celsius, 40.0, 100.0))
}

fn temp_spans<'a>(
    name: &'a str,
    value: Option<f32>,
    history: &VecDeque<f32>,
    spark: bool,
    theme: &Theme,
) -> Vec<Span<'a>> {
    let rgb = value.map_or(theme::DIM, temp_color);
    let mut spans = vec![
        Span::styled(format!("{name} "), Style::new().fg(theme.color(theme::DIM))),
        Span::styled(units::celsius(value), Style::new().fg(theme.color(rgb)).add_modifier(Modifier::BOLD)),
    ];
    if spark && !history.is_empty() {
        spans.push(Span::styled(
            format!(" {}", mini_spark(history, 8)),
            Style::new().fg(theme.color(theme::mix(theme::SHADOW, rgb, 0.7))),
        ));
    }
    spans
}

fn width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.width()).sum()
}

pub fn header(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let style = |rgb| Style::new().fg(theme.color(rgb));
    let mut badges = Vec::new();
    if app.demo {
        badges.push(Span::styled("  DEMO", style(theme::TEAL).add_modifier(Modifier::BOLD)));
    } else if !app.writable {
        badges.push(Span::styled("  READ-ONLY", style(theme::AMBER).add_modifier(Modifier::BOLD)));
    }
    if app.guard_active {
        badges.push(Span::styled("  GUARD", style(theme::WARN).add_modifier(Modifier::BOLD)));
    }
    let name = Span::styled(" myfan", style(theme::TEXT).add_modifier(Modifier::BOLD));
    let label = Span::styled(format!("   {}", app.label), style(theme::DIM));

    let cpu = |spark| temp_spans("CPU", app.temps.cpu, &app.cpu_history, spark, theme);
    let gpu = |spark| temp_spans("GPU", app.temps.gpu, &app.gpu_history, spark, theme);
    let gap = || Span::raw("   ");
    let rights = [
        [cpu(true), vec![gap()], gpu(true), vec![Span::raw(" ")]].concat(),
        [cpu(false), vec![gap()], gpu(false), vec![Span::raw(" ")]].concat(),
        [cpu(false), vec![Span::raw(" ")]].concat(),
        Vec::new(),
    ];
    let avail = area.width as usize;
    let mut left = [vec![name.clone(), label], badges.clone()].concat();
    if width(&left) + 2 > avail {
        left = [vec![name], badges].concat();
    }
    let right = rights.into_iter().find(|r| width(&left) + width(r) + 2 <= avail).unwrap_or_default();
    Line::from(left).render(area, buf);
    if !right.is_empty() {
        Line::from(right).right_aligned().render(area, buf);
    }
}

const HINTS: [(&str, &str, bool); 7] = [
    ("←→", "fan", false),
    ("b", "both", false),
    ("↑↓", "±100 rpm", true),
    ("1-5", "level", true),
    ("0", "auto", true),
    ("?", "help", false),
    ("q", "quit", false),
];

pub fn footer(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    if let Some(toast) = &app.toast {
        let rgb = if toast.warn { theme::AMBER } else { theme::TEAL };
        Line::from(vec![
            Span::styled(" ● ", Style::new().fg(theme.color(rgb))),
            Span::styled(toast.text.clone(), Style::new().fg(theme.color(theme::TEXT))),
        ])
        .render(area, buf);
        return;
    }
    // Drop hints from the middle until the rest fit.
    let mut hints: Vec<_> = HINTS.iter().filter(|h| app.fans.len() > 1 || h.0 != "b").collect();
    let render = |hints: &[&(&str, &str, bool)]| -> Vec<Span<'static>> {
        hints
            .iter()
            .flat_map(|(key, what, control)| {
                let faded = *control && !app.writable;
                let key_rgb = if faded { theme::FAINT } else { theme::TEXT };
                let what_rgb = if faded { theme::FAINT } else { theme::DIM };
                [
                    Span::styled(format!(" {key} "), Style::new().fg(theme.color(key_rgb))),
                    Span::styled(format!("{what} "), Style::new().fg(theme.color(what_rgb))),
                ]
            })
            .collect()
    };
    let mut spans = render(&hints);
    while width(&spans) > area.width as usize && hints.len() > 2 {
        hints.remove(hints.len() / 2);
        spans = render(&hints);
    }
    Line::from(spans).render(area, buf);
}
