//! The logo: one quote mark, and the same mark turned half round to answer it.

use std::sync::OnceLock;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

/// The drawn mark (assets/logo.svg), on a 96 by 96 square: a start point,
/// then cubic curves. The second mark is this one turned around the middle.
const NINE: ((f32, f32), [[f32; 6]; 5]) = (
    (26.0, 20.0),
    [
        [37.0, 20.0, 44.0, 28.0, 44.0, 39.0],
        [44.0, 57.0, 34.0, 70.0, 16.0, 76.0],
        [23.0, 68.0, 26.0, 62.0, 26.0, 57.0],
        [16.0, 57.0, 9.0, 49.0, 9.0, 39.0],
        [9.0, 28.0, 16.0, 20.0, 26.0, 20.0],
    ],
);

/// The outline as straight steps.
fn outline() -> &'static [(f32, f32)] {
    static POINTS: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    POINTS.get_or_init(|| {
        let (mut at, curves) = NINE;
        let mut points = Vec::new();
        for c in curves {
            for i in 0..12 {
                let (u, v) = (i as f32 / 12.0, 1.0 - i as f32 / 12.0);
                let on = |p0, p1, p2, p3| v * v * v * p0 + 3.0 * u * v * v * p1 + 3.0 * u * u * v * p2 + u * u * u * p3;
                points.push((on(at.0, c[0], c[2], c[4]), on(at.1, c[1], c[3], c[5])));
            }
            at = (c[4], c[5]);
        }
        points
    })
}

fn inside(x: f32, y: f32) -> bool {
    let p = outline();
    let mut hit = false;
    for i in 0..p.len() {
        let ((ax, ay), (bx, by)) = (p[i], p[(i + p.len() - 1) % p.len()]);
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            hit = !hit;
        }
    }
    hit
}

/// The logo in half-block characters, `rows` high and centred in `area`.
/// `first` and `second` say how far each mark is from its place.
pub fn big(buf: &mut Buffer, area: Rect, rows: u16, first: (f32, f32), second: (f32, f32), ink: Style, accent: Style) {
    // The marks fill 56 of the 96 units from top to bottom.
    let unit = 56.0 / (rows as f32 * 2.0);
    let (cx, cy) = (area.x as f32 + area.width as f32 / 2.0, area.y as f32 + area.height as f32 / 2.0);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let at = |half: f32| {
                let px = 48.0 + (x as f32 + 0.5 - cx) * unit;
                let py = 48.0 + (y as f32 + half - cy) * 2.0 * unit;
                if inside(px - first.0, py - first.1) {
                    1
                } else if inside(96.0 - (px - second.0), 96.0 - (py - second.1)) {
                    2
                } else {
                    0
                }
            };
            let (top, bottom) = (at(0.25), at(0.75));
            let glyph = match (top > 0, bottom > 0) {
                (true, true) => "█",
                (true, false) => "▀",
                (false, true) => "▄",
                _ => continue,
            };
            buf[(x, y)].set_symbol(glyph).set_style(if top.max(bottom) == 2 { accent } else { ink });
        }
    }
}

/// Two rows, five columns: the logo beside the name.
pub fn small(buf: &mut Buffer, x: u16, y: u16, ink: Style, accent: Style) {
    for (dx, dy, s, style) in [(0, 0, "██", ink), (0, 1, "▄▀", ink), (3, 0, "▄▀", accent), (3, 1, "██", accent)] {
        if buf.area.contains((x + dx + 1, y + dy).into()) {
            buf.set_string(x + dx, y + dy, s, style);
        }
    }
}

/// The marks inside a line: on its way, and delivered.
pub const FIRST: &str = "”";
pub const SECOND: &str = "“";

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn the_big_logo_is_two_marks_that_mirror_each_other() {
        let area = Rect::new(0, 0, 60, 16);
        let mut buf = Buffer::empty(area);
        let (ink, accent) = (Style::new().fg(Color::White), Style::new().fg(Color::Red));
        big(&mut buf, area, 12, (0.0, 0.0), (0.0, 0.0), ink, accent);
        let count = |c| buf.content.iter().filter(|cell| cell.fg == c && cell.symbol() != " ").count();
        let (a, b) = (count(Color::White), count(Color::Red));
        assert!(a > 80 && a.abs_diff(b) <= a / 10, "{a} {b}");
        let right = |c| buf.content.iter().enumerate().filter(|(_, cell)| cell.fg == c).map(|(i, _)| i % 60).max().unwrap();
        assert!(right(Color::White) < 30 && right(Color::Red) > 30);
    }

    #[test]
    fn it_never_draws_outside_a_small_screen() {
        for (w, h) in [(1, 1), (3, 2), (8, 1)] {
            let area = Rect::new(0, 0, w, h);
            let mut buf = Buffer::empty(area);
            big(&mut buf, area, 12, (0.0, 0.0), (90.0, 0.0), Style::new(), Style::new());
            small(&mut buf, w - 1, h - 1, Style::new(), Style::new());
        }
    }
}
