//! Colors: a quiet gray UI with one heat ramp, truecolor or 256-color.

use ratatui::style::Color;

pub type Rgb = (u8, u8, u8);

pub const TEAL: Rgb = (0x2D, 0xD4, 0xBF);
pub const AMBER: Rgb = (0xF5, 0x9E, 0x0B);
pub const RED: Rgb = (0xEF, 0x44, 0x44);

pub const TEXT: Rgb = (0xD8, 0xDE, 0xE9);
pub const DIM: Rgb = (0x8A, 0x93, 0xA6);
pub const FAINT: Rgb = (0x3B, 0x42, 0x52);
pub const BORDER: Rgb = (0x43, 0x4C, 0x5E);
pub const BORDER_ACTIVE: Rgb = (0xE5, 0xE9, 0xF0);
pub const MANUAL: Rgb = AMBER;
pub const WARN: Rgb = RED;
/// What dim things fade toward: close to a dark terminal background.
pub const SHADOW: Rgb = (0x1C, 0x1F, 0x26);

/// The speed ramp: teal at min, amber in the middle, red at max.
pub fn heat(frac: f32) -> Rgb {
    let t = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
    if t <= 0.5 { mix(TEAL, AMBER, t * 2.0) } else { mix(AMBER, RED, (t - 0.5) * 2.0) }
}

/// Blends two colors in OKLab, which keeps the midpoints vivid instead of muddy.
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let (la, lb) = (to_oklab(a), to_oklab(b));
    from_oklab([0, 1, 2].map(|i| la[i] + (lb[i] - la[i]) * t))
}

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let c = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    (c * 255.0).round() as u8
}

fn to_oklab((r, g, b): Rgb) -> [f32; 3] {
    let (r, g, b) = (to_linear(r), to_linear(g), to_linear(b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab([l, a, b]: [f32; 3]) -> Rgb {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    (
        from_linear(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        from_linear(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        from_linear(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    )
}

/// Nearest xterm-256 color: the 6×6×6 cube or the gray ramp, whichever is closer.
pub fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let split = |v: u8| -> usize {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            ((v - 35) / 40) as usize
        }
    };
    let (qr, qg, qb) = (split(r), split(g), split(b));
    let cube = (LEVELS[qr], LEVELS[qg], LEVELS[qb]);
    let cube_index = (16 + 36 * qr + 6 * qg + qb) as u8;
    if cube == (r, g, b) {
        return cube_index;
    }
    let avg = (r as u16 + g as u16 + b as u16) / 3;
    let gray_index = if avg > 238 { 23 } else { (avg.saturating_sub(3) / 10) as u8 };
    let gray = 8 + 10 * gray_index;
    let dist = |(cr, cg, cb): Rgb| {
        let d = |a: u8, b: u8| (a as i32 - b as i32).pow(2);
        d(cr, r) + d(cg, g) + d(cb, b)
    };
    if dist((gray, gray, gray)) < dist(cube) { 232 + gray_index } else { cube_index }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub truecolor: bool,
}

impl Theme {
    /// Truecolor when the terminal says so (`COLORTERM`), or is one known to support it.
    pub fn detect() -> Theme {
        let colorterm = std::env::var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
        let known = ["iTerm.app", "WezTerm", "ghostty", "vscode", "tmux"].contains(&program.as_str());
        Theme { truecolor: colorterm.contains("truecolor") || colorterm.contains("24bit") || known }
    }

    pub fn color(&self, (r, g, b): Rgb) -> Color {
        if self.truecolor { Color::Rgb(r, g, b) } else { Color::Indexed(rgb_to_ansi256(r, g, b)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgb, b: Rgb) -> bool {
        a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1 && a.2.abs_diff(b.2) <= 1
    }

    #[test]
    fn heat_endpoints() {
        assert!(close(heat(0.0), TEAL), "{:?}", heat(0.0));
        assert!(close(heat(0.5), AMBER), "{:?}", heat(0.5));
        assert!(close(heat(1.0), RED), "{:?}", heat(1.0));
        assert!(close(heat(f32::NAN), TEAL));
        assert!(close(heat(7.0), RED));
    }

    #[test]
    fn mix_round_trips_through_oklab() {
        assert!(close(mix(AMBER, AMBER, 0.5), AMBER));
        assert!(close(mix(TEAL, RED, 0.0), TEAL));
        assert!(close(mix(TEAL, RED, 1.0), RED));
    }

    #[test]
    fn ansi256_maps_pure_colors() {
        assert_eq!(rgb_to_ansi256(255, 0, 0), 196);
        assert_eq!(rgb_to_ansi256(0, 0, 0), 16);
        assert_eq!(rgb_to_ansi256(128, 128, 128), 244);
        assert_eq!(rgb_to_ansi256(255, 255, 255), 231);
    }

    #[test]
    fn theme_picks_color_depth() {
        assert_eq!(Theme { truecolor: true }.color((1, 2, 3)), Color::Rgb(1, 2, 3));
        assert_eq!(Theme { truecolor: false }.color((255, 0, 0)), Color::Indexed(196));
    }
}
