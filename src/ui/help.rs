//! The help overlay.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Widget};

use super::theme::{self, Theme};

const KEYS: [(&str, &str); 7] = [
    ("← →", "pick a fan"),
    ("b", "both fans together"),
    ("↑ ↓", "100 rpm up or down"),
    ("1 … 5", "speed levels, min to max"),
    ("0  a", "back to auto"),
    ("?  esc", "close this help"),
    ("q", "quit, fans go back to auto"),
];

const NOTES: [&str; 2] = ["Speeds stay inside each fan's own range.", "Too hot while held? Fans go to max."];

/// Draws the overlay centered in `area` and returns where it went.
pub fn render(buf: &mut Buffer, area: Rect, theme: &Theme) -> Rect {
    let width = 50.min(area.width);
    let height = (KEYS.len() + NOTES.len() + 5) as u16;
    let height = height.min(area.height);
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    Clear.render(rect, buf);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.color(theme::BORDER_ACTIVE)))
        .title(Line::from(Span::styled(" Keys ", Style::new().fg(theme.color(theme::TEXT)).add_modifier(Modifier::BOLD))));
    let inner = block.inner(rect);
    block.render(rect, buf);
    let mut y = inner.y + 1;
    for (key, what) in KEYS {
        if y >= inner.bottom() {
            return rect;
        }
        Line::from(vec![
            Span::styled(format!("  {key:<8}"), Style::new().fg(theme.color(theme::TEXT)).add_modifier(Modifier::BOLD)),
            Span::styled(what, Style::new().fg(theme.color(theme::DIM))),
        ])
        .render(Rect { y, height: 1, ..inner }, buf);
        y += 1;
    }
    y += 1;
    for note in NOTES {
        if y >= inner.bottom() {
            break;
        }
        Line::from(Span::styled(format!("  {note}"), Style::new().fg(theme.color(theme::DIM))))
            .render(Rect { y, height: 1, ..inner }, buf);
        y += 1;
    }
    rect
}
