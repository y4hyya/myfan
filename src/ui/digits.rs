//! Large three-row digits drawn with heavy box lines.

use ratatui::buffer::Buffer;
use ratatui::style::Style;

const FONT: [[&str; 3]; 10] = [
    ["┏━┓", "┃ ┃", "┗━┛"],
    ["  ╻", "  ┃", "  ╹"],
    ["╺━┓", "┏━┛", "┗━╸"],
    ["╺━┓", " ━┫", "╺━┛"],
    ["╻ ╻", "┗━┫", "  ╹"],
    ["┏━╸", "┗━┓", "╺━┛"],
    ["┏━╸", "┣━┓", "┗━┛"],
    ["╺━┓", "  ┃", "  ╹"],
    ["┏━┓", "┣━┫", "┗━┛"],
    ["┏━┓", "┗━┫", "╺━┛"],
];

pub const HEIGHT: u16 = 3;

/// Columns `n` takes: three per digit, one between digits.
pub fn width(n: u32) -> u16 {
    n.to_string().len() as u16 * 4 - 1
}

/// Draws `n` with its top-left corner at (x, y). Anything outside the buffer is skipped.
pub fn render(n: u32, x: u16, y: u16, buf: &mut Buffer, style: Style) {
    let area = buf.area;
    for (i, digit) in n.to_string().bytes().map(|b| (b - b'0') as usize).enumerate() {
        for (row, glyph) in FONT[digit].iter().enumerate() {
            let gy = y + row as u16;
            for (col, ch) in glyph.chars().enumerate() {
                let gx = x + i as u16 * 4 + col as u16;
                if ch != ' ' && gx >= area.left() && gx < area.right() && gy >= area.top() && gy < area.bottom() {
                    buf[(gx, gy)].set_char(ch).set_style(style);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    use super::*;

    fn rows(buf: &Buffer) -> Vec<String> {
        (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
    }

    #[test]
    fn digits_width_matches_render() {
        assert_eq!(width(7), 3);
        assert_eq!(width(4180), 15);
        let mut buf = Buffer::empty(Rect::new(0, 0, 17, 3));
        render(4180, 1, 0, &mut buf, Style::new());
        let rows = rows(&buf);
        assert_eq!(rows[0], " ╻ ╻   ╻ ┏━┓ ┏━┓ ");
        assert_eq!(rows[1], " ┗━┫   ┃ ┣━┫ ┃ ┃ ");
        assert_eq!(rows[2], "   ╹   ╹ ┗━┛ ┗━┛ ");
    }

    #[test]
    fn render_clips_instead_of_panicking() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 5, 2));
        render(4180, 3, 1, &mut buf, Style::new());
    }
}
