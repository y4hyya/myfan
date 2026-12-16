//! The spinning fan, drawn in braille dots: five swept blades, a hub, a faint shroud, and a
//! motion trail that grows with speed.

use std::f32::consts::TAU;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use super::theme::{self, Theme};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RotorCell {
    pub bits: u8,
    pub intensity: f32,
}

const BLADES: f32 = 5.0;
/// How far the blade tips trail the roots, in radians.
const SWEEP: f32 = -0.85;
const HUB: f32 = 0.2;
const BLADE_ROOT: f32 = 0.27;
const BLADE_TIP: f32 = 0.93;
const SHROUD: f32 = 0.35;
/// 4×4 ordered dither: the trail thins out like a smear instead of a solid wedge.
const BAYER: [[f32; 4]; 4] =
    [[0.0, 8.0, 2.0, 10.0], [12.0, 4.0, 14.0, 6.0], [3.0, 11.0, 1.0, 9.0], [15.0, 7.0, 13.0, 5.0]];

/// The braille bit for the dot at column `dx` (0–1) and row `dy` (0–3) of a cell.
pub fn dot_bit(dx: usize, dy: usize) -> u8 {
    const BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
    BITS[dx & 1][dy & 3]
}

/// How bright the dot at polar position (r, θ) is, 0 when unlit. `r` is in units of the
/// radius; `ring` is the shroud's half-thickness in the same units (about half a dot).
fn dot(r: f32, theta: f32, phase: f32, trail: f32, dither: f32, ring: f32) -> f32 {
    if r < HUB {
        return 1.0;
    }
    if (r - 1.0).abs() < ring {
        return SHROUD;
    }
    if !(BLADE_ROOT..=BLADE_TIP).contains(&r) {
        return 0.0;
    }
    // Offset from the nearest blade's centerline; negative is behind it.
    let period = TAU / BLADES;
    let u = (theta - phase - SWEEP * r).rem_euclid(period);
    let d = if u < period / 2.0 { u } else { u - period };
    let half_width = 0.25 - 0.05 * r;
    if d.abs() <= half_width {
        return 1.0;
    }
    if trail > 0.0 && d < 0.0 {
        let behind = (-d - half_width) / trail;
        if behind < 1.0 {
            let strength = 0.75 * (1.0 - behind);
            if strength > dither {
                return 0.25 + 0.5 * strength;
            }
        }
    }
    0.0
}

/// Rasterizes the rotor into `cols × rows` cells (row-major), inscribed in the dot grid.
/// `speed` is in revolutions per second and sets the length of the motion trail.
pub fn rasterize(cols: u16, rows: u16, phase: f32, speed: f32) -> Vec<RotorCell> {
    let (cols, rows) = (cols as usize, rows as usize);
    let mut cells = vec![RotorCell::default(); cols * rows];
    let (w, h) = (cols * 2, rows * 4);
    let radius = (w.min(h) as f32) / 2.0 - 0.5;
    if radius < 1.0 {
        return cells;
    }
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let trail = 0.6 * ((speed - 0.3) / 1.7).clamp(0.0, 1.0);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let r = (dx * dx + dy * dy).sqrt() / radius;
            let dither = BAYER[y % 4][x % 4] / 16.0;
            let intensity = dot(r, dy.atan2(dx), phase, trail, dither, 0.55 / radius);
            if intensity > 0.0 {
                let cell = &mut cells[(y / 4) * cols + x / 2];
                cell.bits |= dot_bit(x % 2, y % 4);
                cell.intensity = cell.intensity.max(intensity);
            }
        }
    }
    cells
}

pub struct Rotor<'a> {
    pub phase: f32,
    pub speed: f32,
    /// Position in the fan's range; picks the color from the heat ramp.
    pub frac: f32,
    pub theme: &'a Theme,
}

impl Widget for Rotor<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Two columns per row keeps the drawing round on ordinary terminal cells.
        let rows = area.height.min(area.width / 2);
        let cols = rows * 2;
        if rows < 2 {
            return;
        }
        let x0 = area.x + (area.width - cols) / 2;
        let y0 = area.y + (area.height - rows) / 2;
        let base = theme::heat(self.frac);
        let palette: Vec<_> =
            (0..=8).map(|i| self.theme.color(theme::mix(theme::SHADOW, base, 0.25 + 0.75 * i as f32 / 8.0))).collect();
        for (i, cell) in rasterize(cols, rows, self.phase, self.speed).iter().enumerate() {
            if cell.bits == 0 {
                continue;
            }
            let (x, y) = (x0 + (i % cols as usize) as u16, y0 + (i / cols as usize) as u16);
            let glyph = char::from_u32(0x2800 + cell.bits as u32).unwrap_or(' ');
            let color = palette[(cell.intensity * 8.0).round().clamp(0.0, 8.0) as usize];
            buf[(x, y)].set_char(glyph).set_fg(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_bit_layout() {
        let expected = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        for (dx, column) in expected.iter().enumerate() {
            for (dy, &bit) in column.iter().enumerate() {
                assert_eq!(dot_bit(dx, dy), bit, "dot ({dx}, {dy})");
            }
        }
    }

    #[test]
    fn rotor_has_hub_and_blades() {
        let cells = rasterize(8, 4, 0.0, 0.0);
        assert_eq!(cells.len(), 32);
        let center = &cells[2 * 8 + 4];
        assert!(center.bits != 0, "hub should cover the center");
        let lit = cells.iter().filter(|c| c.bits != 0).count();
        assert!(lit * 10 >= cells.len() * 3, "only {lit} of {} cells lit", cells.len());
    }

    #[test]
    fn rotor_rotates() {
        assert_ne!(rasterize(16, 8, 0.0, 0.0), rasterize(16, 8, 0.3, 0.0));
    }

    #[test]
    fn trail_grows_with_speed() {
        let total = |speed| rasterize(16, 8, 0.0, speed).iter().map(|c| c.intensity).sum::<f32>();
        assert!(total(2.0) > total(0.4), "{} vs {}", total(2.0), total(0.4));
    }

    #[test]
    fn rotor_renders_in_odd_areas() {
        let theme = Theme { truecolor: true };
        for (w, h) in [(30, 10), (5, 10), (1, 1), (0, 0)] {
            let mut buf = Buffer::empty(Rect::new(0, 0, w.max(1), h.max(1)));
            Rotor { phase: 1.0, speed: 1.0, frac: 0.5, theme: &theme }.render(Rect::new(0, 0, w, h), &mut buf);
        }
    }
}
