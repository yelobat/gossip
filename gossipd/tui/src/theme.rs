//! Colours. The terminal's own background and text colours are the base, so
//! gossip looks at home in any theme; ours are only the accents.

use ratatui::style::{Color, Modifier, Style};

type Rgb = (u8, u8, u8);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Theme {
    /// 24-bit colour: everything is mixed from these two.
    Full { bg: Rgb, fg: Rgb },
    /// The terminal's 16 colours.
    Basic,
    /// NO_COLOR: weight only.
    Mono,
}

fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k.clamp(0.0, 1.0)).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn light((r, g, b): Rgb) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

const DARK: Theme = Theme::Full { bg: (0x17, 0x18, 0x1b), fg: (0xd9, 0xd8, 0xd3) };

/// Told apart by lightness as well as hue where possible.
const PEOPLE_ON_DARK: [Rgb; 6] =
    [(0x8a, 0xb8, 0xff), (0xe9, 0xa5, 0xe0), (0x79, 0xd2, 0xd6), (0xe8, 0xc3, 0x7a), (0xb5, 0xd4, 0x8a), (0xc3, 0xb1, 0xf5)];
const PEOPLE_ON_LIGHT: [Rgb; 6] =
    [(0x1f, 0x5f, 0xc4), (0xa0, 0x34, 0x8f), (0x0b, 0x6f, 0x76), (0x85, 0x55, 0x00), (0x46, 0x6e, 0x18), (0x6a, 0x4f, 0xc0)];
const PEOPLE_BASIC: [Color; 6] =
    [Color::LightBlue, Color::Magenta, Color::Cyan, Color::Yellow, Color::Green, Color::Blue];

impl Theme {
    /// Call in raw mode, before anything else reads the keyboard.
    pub fn detect() -> Self {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        if !var("NO_COLOR").is_empty() {
            return Theme::Mono;
        }
        let full = matches!(var("COLORTERM").as_str(), "truecolor" | "24bit") || !var("WT_SESSION").is_empty();
        if !full {
            return Theme::Basic;
        }
        ask_terminal().map_or(DARK, |(fg, bg)| Theme::Full { bg, fg })
    }

    fn on_dark(&self) -> bool {
        !matches!(self, Theme::Full { bg, .. } if light(*bg) > 128.0)
    }

    fn pick(&self, dark: Rgb, bright: Rgb, basic: Color) -> Style {
        match self {
            Theme::Full { .. } => Style::new().fg(rgb(if self.on_dark() { dark } else { bright })),
            Theme::Basic => Style::new().fg(basic),
            Theme::Mono => Style::new(),
        }
    }

    pub fn text(&self) -> Style {
        Style::new()
    }

    pub fn strong(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        match self {
            Theme::Full { bg, fg } => Style::new().fg(rgb(mix(*fg, *bg, 0.38))),
            Theme::Basic => Style::new().fg(Color::DarkGray),
            Theme::Mono => Style::new().add_modifier(Modifier::DIM),
        }
    }

    /// Rules and borders, and the half of the logo that is not speaking.
    pub fn line(&self) -> Style {
        match self {
            Theme::Full { bg, fg } => Style::new().fg(rgb(mix(*fg, *bg, 0.76))),
            _ => self.dim(),
        }
    }

    /// The second quote mark.
    pub fn accent(&self) -> Style {
        self.pick((0xff, 0x7a, 0x62), (0xc8, 0x33, 0x1d), Color::LightRed)
    }

    pub fn online(&self) -> Style {
        self.pick((0x7f, 0xd1, 0xa8), (0x1d, 0x6b, 0x45), Color::Green)
    }

    /// Code, inside a message.
    pub fn code(&self) -> Style {
        self.pick((0x9c, 0xcf, 0xd8), (0x24, 0x62, 0x6c), Color::Cyan)
    }

    pub fn warn(&self) -> Style {
        self.pick((0xe8, 0xb7, 0x65), (0x8a, 0x53, 0x00), Color::Yellow)
    }

    /// One of the six colours people can have.
    pub fn person(&self, n: usize) -> Style {
        self.pick(PEOPLE_ON_DARK[n], PEOPLE_ON_LIGHT[n], PEOPLE_BASIC[n]).add_modifier(Modifier::BOLD)
    }

    /// Dark text on the accent colour: badges and keys.
    pub fn key(&self) -> Style {
        match self {
            Theme::Full { .. } => {
                let accent = self.accent().fg.unwrap_or(Color::Red);
                let ink = if self.on_dark() { (0x17, 0x18, 0x1b) } else { (0xff, 0xff, 0xff) };
                Style::new().bg(accent).fg(rgb(ink)).add_modifier(Modifier::BOLD)
            }
            _ => Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD),
        }
    }

    /// What a selected row adds to its text.
    pub fn select(&self) -> Style {
        match self {
            Theme::Full { bg, fg } => Style::new().bg(rgb(mix(*bg, *fg, 0.10))),
            _ => Style::new(),
        }
    }

    /// Text on a patch of this colour.
    pub fn on(&self, patch: Style) -> Style {
        let ink = match (self, patch.fg) {
            // Whichever can be read on it.
            (Theme::Full { bg, fg }, Some(Color::Rgb(r, g, b))) => {
                let far = |c: Rgb| (light(c) - light((r, g, b))).abs();
                rgb(if far(*bg) >= far(*fg) { *bg } else { *fg })
            }
            (_, Some(Color::DarkGray)) => Color::White,
            _ => Color::Black,
        };
        Style::new().bg(patch.fg.unwrap_or(Color::Gray)).fg(ink).add_modifier(Modifier::BOLD)
    }

    /// `style` with light on it, more of it with more `k`.
    pub fn glow(&self, style: Style, k: f32) -> Style {
        match (self, style.fg) {
            (Theme::Full { .. }, Some(Color::Rgb(r, g, b))) => style.fg(rgb(mix((r, g, b), (255, 255, 255), k))),
            _ => style,
        }
    }

    /// `style` as it looks when only `k` (0 to 1) of it has appeared.
    pub fn fade(&self, style: Style, k: f32) -> Style {
        if k >= 1.0 {
            return style;
        }
        match self {
            Theme::Full { bg, fg } => {
                let from = match style.fg {
                    Some(Color::Rgb(r, g, b)) => (r, g, b),
                    _ => *fg,
                };
                style.fg(rgb(mix(*bg, from, k)))
            }
            Theme::Basic if k < 0.5 => style.fg(Color::DarkGray),
            Theme::Mono if k < 0.5 => style.add_modifier(Modifier::DIM),
            _ => style,
        }
    }
}

/// "rgb:1717/1818/1b1b" or "rgb:17/18/1b"
#[cfg(any(unix, test))]
fn parse_colour(s: &str) -> Option<Rgb> {
    let mut parts = s.strip_prefix("rgb:")?.split('/').map(|p| {
        let v = u32::from_str_radix(p, 16).ok()?;
        let max = 16u32.checked_pow(p.len() as u32)? - 1;
        (max > 0).then(|| (v * 255 / max) as u8)
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The answers to OSC 10 and 11 in `reply`.
#[cfg(any(unix, test))]
fn parse_reply(reply: &str) -> Option<(Rgb, Rgb)> {
    let find = |n: &str| {
        let rest = &reply[reply.find(n)? + n.len()..];
        parse_colour(&rest[..rest.find(['\x1b', '\x07'])?])
    };
    Some((find("\x1b]10;")?, find("\x1b]11;")?))
}

/// Ask the terminal for its text and background colours. Every terminal
/// answers the last question (what are you?), so silence ends quickly.
#[cfg(unix)]
fn ask_terminal() -> Option<(Rgb, Rgb)> {
    use std::io::Write;
    let mut out = std::io::stdout();
    out.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[c").ok()?;
    out.flush().ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    let mut reply = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd, and a buffer of the length we pass.
        if left.is_zero() || unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) } <= 0 {
            break;
        }
        let mut buf = [0u8; 256];
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        reply.extend_from_slice(&buf[..n as usize]);
        // The last answer looks like ESC [ ? 6 2 ; 4 c
        if reply.windows(3).rposition(|w| w == b"\x1b[?").is_some_and(|i| reply[i..].contains(&b'c')) {
            break;
        }
    }
    parse_reply(&String::from_utf8_lossy(&reply))
}

#[cfg(not(unix))]
fn ask_terminal() -> Option<(Rgb, Rgb)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_terminals_colours() {
        let vte = "\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:1e1e/0505/0505\x1b\\\x1b[?65;1;9c";
        assert_eq!(parse_reply(vte), Some(((255, 255, 255), (0x1e, 5, 5))));
        assert_eq!(parse_reply("\x1b]10;rgb:0/0/0\x07\x1b]11;rgb:f/f/f\x07"), Some(((0, 0, 0), (255, 255, 255))));
        for bad in ["\x1b[?62c", "\x1b]10;rgb:zz/0/0\x07\x1b]11;?\x07", "\x1b]10;rgb:\x07\x1b]11;rgb:///\x07", ""] {
            assert_eq!(parse_reply(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn everything_readable_stays_readable() {
        let lum = |c: Rgb| {
            let f = |v: u8| { let v = v as f64 / 255.0; if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
            0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
        };
        let contrast = |a: Rgb, b: Rgb| { let (x, y) = (lum(a), lum(b)); (x.max(y) + 0.05) / (x.min(y) + 0.05) };
        for (bg, fg) in [((0x17, 0x18, 0x1b), (0xd9, 0xd8, 0xd3)), ((0, 0, 0), (255, 255, 255)),
                         ((255, 255, 255), (0x20, 0x20, 0x20)), ((0x1e, 5, 5), (0xf0, 0x85, 0x70)), ((0xfd, 0xf6, 0xe3), (0x40, 0x50, 0x55))] {
            let t = Theme::Full { bg, fg };
            let mut styles = vec![("accent", t.accent()), ("online", t.online()), ("warn", t.warn()), ("code", t.code())];
            styles.extend((0..6).map(|i| ("person", t.person(i))));
            for (what, s) in styles {
                let Some(Color::Rgb(r, g, b)) = s.fg else { panic!("{what}") };
                assert!(contrast((r, g, b), bg) >= 4.4, "{what} {:?} on {bg:?}: {:.1}", (r, g, b), contrast((r, g, b), bg));
            }
            let Some(Color::Rgb(r, g, b)) = t.dim().fg else { panic!() };
            assert!(contrast((r, g, b), bg) >= 3.0, "dim on {bg:?}: {:.1}", contrast((r, g, b), bg));
        }
    }

    #[test]
    fn fading_starts_at_the_background() {
        let t = DARK;
        assert_eq!(t.fade(t.accent(), 0.0).fg, Some(Color::Rgb(0x17, 0x18, 0x1b)));
        assert_eq!(t.fade(t.accent(), 1.0), t.accent());
        assert_eq!(Theme::Mono.fade(Style::new(), 0.2), Style::new().add_modifier(Modifier::DIM));
    }
}
