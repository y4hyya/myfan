//! Drawing: header, fan cards, footer, help.

pub mod bars;
pub mod card;
pub mod digits;
pub mod fx;
pub mod gauge;
pub mod help;
pub mod rotor;
pub mod theme;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use crate::app::App;
use theme::Theme;

/// Where things were drawn, for the effects layer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Areas {
    pub header: Rect,
    pub cards: Vec<Rect>,
    pub footer: Rect,
    pub help: Option<Rect>,
}

/// Two cards go side by side from this width on; below it they stack.
pub const SIDE_BY_SIDE_MIN_WIDTH: u16 = 72;

pub fn draw(frame: &mut Frame, app: &App, theme: &Theme) -> Areas {
    let area = frame.area();
    let buf = frame.buffer_mut();
    let mut areas = Areas::default();
    if area.width < 2 || area.height == 0 {
        return areas;
    }
    areas.header = Rect { height: 1, ..area };
    bars::header(buf, areas.header, app, theme);
    if area.height < 3 {
        return areas;
    }
    areas.footer = Rect { y: area.bottom() - 1, height: 1, ..area };
    let gap = if area.height >= 14 { 1 } else { 0 };
    let body = Rect { y: area.y + 1 + gap, height: area.height - 2 - gap, ..area };

    if app.fans.is_empty() {
        let line = Line::from(Span::styled("No fans found on this Mac.", Style::new().fg(theme.color(theme::DIM))));
        line.centered().render(Rect { y: body.y + body.height / 2, height: 1, ..body }, buf);
    } else {
        areas.cards = split(body, app.fans.len());
        for (fan, rect) in areas.cards.iter().enumerate() {
            card::render(buf, *rect, app, fan, theme);
        }
    }
    bars::footer(buf, areas.footer, app, theme);
    if app.help {
        areas.help = Some(help::render(buf, area, theme));
    }
    areas
}

fn split(body: Rect, n: usize) -> Vec<Rect> {
    let n32 = n as u32;
    let constraints = vec![Constraint::Ratio(1, n32); n];
    let layout = if body.width >= SIDE_BY_SIDE_MIN_WIDTH && n <= 3 {
        Layout::horizontal(constraints)
    } else {
        Layout::vertical(constraints)
    };
    layout.split(body).to_vec()
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::control::Desired;
    use crate::hw::{FanMode, FanReading, Temps};
    use crate::worker::Snapshot;

    fn app(writable: bool) -> App {
        app_with(writable, vec![false, false])
    }

    fn app_with(writable: bool, failing: Vec<bool>) -> App {
        let mut app = App::new("Apple M5 Pro · Mac17,9".into(), 2, writable, false, true);
        let r = |actual| Some(FanReading { actual, min: 2317.0, max: 7826.0, target: 2317.0, mode: FanMode::Auto });
        app.on_snapshot(Snapshot {
            fans: vec![r(2499.0), r(2600.0)],
            desired: vec![Desired::Auto; 2],
            temps: Some(Temps { cpu: Some(74.0), gpu: Some(64.0) }),
            notices: vec![],
            guard_active: false,
            applied_seq: 0,
            failing,
        });
        app
    }

    fn render(app: &App, w: u16, h: u16) -> (String, Areas) {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut areas = Areas::default();
        terminal.draw(|f| areas = draw(f, app, &Theme { truecolor: true })).unwrap();
        let buf = terminal.backend().buffer();
        let text = (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>();
        (text.join("\n"), areas)
    }

    #[test]
    fn renders_at_common_sizes() {
        let app = app(true);
        for (w, h) in [(120, 40), (80, 24)] {
            let (screen, areas) = render(&app, w, h);
            for needle in ["FAN 1", "FAN 2", "rpm", "AUTO", "74 °C", "2,317", "7,826"] {
                assert!(screen.contains(needle), "{w}x{h} is missing {needle:?}:\n{screen}");
            }
            assert_eq!(areas.cards.len(), 2);
            assert_eq!(areas.cards[0].y, areas.cards[1].y, "{w}x{h}: cards should sit side by side");
        }
    }

    #[test]
    fn stacks_cards_when_narrow() {
        let (_, areas) = render(&app(true), 60, 30);
        assert_eq!(areas.cards.len(), 2);
        assert!(areas.cards[1].y > areas.cards[0].y);
    }

    #[test]
    fn renders_tiny_without_panic() {
        let app = app(true);
        for (w, h) in [(40, 12), (20, 6), (72, 8), (10, 3), (1, 1)] {
            render(&app, w, h);
        }
    }

    #[test]
    fn read_only_banner_shows() {
        assert!(render(&app(false), 100, 30).0.contains("READ-ONLY"));
        assert!(!render(&app(true), 100, 30).0.contains("READ-ONLY"));
    }

    #[test]
    fn help_overlay_lists_keys() {
        let mut app = app(true);
        app.help = true;
        let (screen, areas) = render(&app, 100, 30);
        assert!(areas.help.is_some());
        assert!(screen.contains("back to auto"), "{screen}");
    }

    #[test]
    fn failing_fan_shows_write_failed() {
        let (screen, _) = render(&app_with(true, vec![true, false]), 100, 30);
        assert!(screen.contains("WRITE FAILED"), "{screen}");
        assert!(!render(&app(true), 100, 30).0.contains("WRITE FAILED"));
    }

    #[test]
    fn waits_for_first_reading() {
        let app = App::new("Mac".into(), 2, true, false, true);
        assert!(render(&app, 100, 30).0.contains("waiting"));
    }
}
