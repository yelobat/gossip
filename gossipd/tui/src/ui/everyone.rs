//! Draws everyone at once: as blobs, two dots to a character, or as a list
//! where there is no room or no colour for them.

use ratatui::style::Modifier;

use super::*;
use crate::app::{join, Everyone, WORDS};
use crate::blobs::{Area, Blob, HIT};

/// The rows of the page: for everyone, and for what is said or sent.
pub(super) fn split(app: &App) -> (Rect, Rect) {
    let (w, h) = app.size;
    let top = if h >= 16 { 3 } else { 0 };
    let bottom = h - if h >= 24 { 2 } else { (h >= 8) as u16 };
    let low = match bottom - top {
        room @ 0..=1 => room,
        room if app.files().is_some() => room / 2,
        2..=5 => 1,
        6..=11 => 3,
        _ => 6,
    };
    let x = (w >= 30) as u16;
    let area = |y, height| Rect::new(x, y, w - 2 * x, height);
    (area(top, bottom - top - low), area(bottom - low, low))
}

/// The inside of the lower part, and whether it has a frame.
pub(super) fn framed(r: Rect) -> (Rect, bool) {
    let yes = r.height >= 6 && r.width >= 12;
    (if yes { Rect::new(r.x + 2, r.y + 1, r.width - 4, r.height - 2) } else { r }, yes)
}

/// The two sides of this page, beside the logo.
const TABS: [(u16, &str); 2] = [(19, " Messages "), (30, " Files ")];

fn tabs(app: &App) -> bool {
    app.size.0 >= 80 && app.size.1 >= 16 && app.linked
}

/// Whether the name of the other side is there.
pub fn tab_at(app: &App, x: u16, y: u16) -> bool {
    let (from, name) = TABS[app.files().is_none() as usize];
    tabs(app) && y == 1 && (from..from + name.len() as u16).contains(&x)
}

/// Where the blobs are, if they are shown.
pub fn tank_area(app: &App) -> Option<Rect> {
    app.pictured().then(|| split(app).0)
}

pub(super) fn draw(app: &App, pen: &mut Pen, e: &Everyone) -> Option<(u16, u16)> {
    let h = app.size.1;
    let (all, low) = split(app);
    if h >= 16 {
        header(app, pen);
    }
    if tabs(app) {
        for (i, (x, name)) in TABS.into_iter().enumerate() {
            let here = app.files().is_some() == (i == 1);
            pen.put(x, 1, name, if here { pen.theme.key() } else { pen.theme.dim() }, 10);
        }
    }
    if app.pictured() && pen.theme != Theme::Mono {
        tank(app, pen, e, all);
    } else {
        list(app, pen, e, all);
    }
    let cursor = match &e.files {
        Some(f) => files::draw(app, pen, f),
        None => foot(app, pen, e, low),
    };
    toast(app, pen, low);
    if h >= 8 {
        hints(app, pen, h - 1);
    }
    cursor
}

fn hue(app: &App, theme: Theme, id: &str) -> Style {
    let there = if id == app.me { app.linked } else { app.named(id).is_some_and(|p| p.online) };
    match theme {
        _ if there && id != app.me => theme.person(app.colour(id)),
        Theme::Full { fg, .. } if there => Style::new().fg(Color::Rgb(fg.0, fg.1, fg.2)),
        Theme::Full { .. } => theme.fade(theme.dim(), 0.55),
        _ => Style::new().fg(if there { Color::Gray } else { Color::DarkGray }),
    }
}

// ---- as blobs

struct Dots {
    w: usize,
    h: usize,
    all: Vec<Option<Color>>,
}

impl Dots {
    fn at(&mut self, x: i32, y: i32) -> Option<&mut Option<Color>> {
        let inside = (0..self.w as i32).contains(&x) && (0..self.h as i32).contains(&y);
        inside.then(|| &mut self.all[y as usize * self.w + x as usize])
    }
}

/// The outline of a group on the screen.
fn outline(r: Rect, a: &Area) -> Rect {
    let (x, y) = (a.x.ceil() as u16, (a.y / 2.0).ceil() as u16);
    let (right, bottom) = ((a.x + a.w) as u16, ((a.y + a.h) / 2.0) as u16);
    Rect::new(r.x + x, r.y + y, right.saturating_sub(x), bottom.saturating_sub(y)).intersection(r)
}

fn title(app: &App, name: &str, room: u16) -> String {
    let only = app.groups.iter().any(|g| g.name == name && g.only);
    let full = format!(" {name}{} ", if only { ", only among themselves" } else { "" });
    if text::width(&full) <= room as usize { full } else { format!(" {} ", text::clip(name, (room as usize).saturating_sub(2))) }
}

/// The group whose name is there.
pub fn group_at(app: &App, x: u16, y: u16) -> Option<String> {
    let r = tank_area(app)?;
    app.everyone.as_ref()?.tank.areas.iter().find_map(|a| {
        let (o, name) = (outline(r, a), a.group.as_ref()?);
        let wide = text::width(&title(app, name, o.width.saturating_sub(4))) as u16;
        (y == o.y && (o.x + 1..o.x + 1 + wide).contains(&x)).then(|| name.clone())
    })
}

/// Who belongs together, behind them.
fn areas(app: &App, pen: &mut Pen, e: &Everyone, dots: &Dots, r: Rect) {
    let t = pen.theme;
    for a in &e.tank.areas {
        let o = outline(r, a);
        let Some(name) = &a.group else {
            // Not half of it, if somebody is in the way.
            let label = if a.here { "This computer" } else { "Elsewhere" };
            let at = if a.here { o.x + 1 } else { o.right().saturating_sub(label.len() as u16 + 1).max(o.x) };
            let (x, y) = ((at - r.x) as usize, (o.y - r.y) as usize * 2);
            let free = |y: usize| dots.all[y * dots.w + x..].iter().take(label.len()).all(Option::is_none);
            if free(y) && free(y + 1) {
                pen.put(at, o.y, label, t.dim(), r.right().saturating_sub(at));
            }
            continue;
        };
        if o.width < 6 || o.height < 3 {
            continue;
        }
        let group = app.groups.iter().find(|g| g.name == *name);
        let (across, down) = if group.is_some_and(|g| g.only) { ("─", "│") } else { ("┄", "┆") };
        let all = group.is_some_and(|g| g.members.iter().all(|m| e.tank.chosen.contains(m) || e.tank.find(m).is_none()));
        let style = if all { t.accent() } else { t.line() };
        let (right, bottom) = (o.right() - 1, o.bottom() - 1);
        for (y, ends) in [(o.y, ["╭", "╮"]), (bottom, ["╰", "╯"])] {
            pen.put(o.x, y, &format!("{}{}{}", ends[0], across.repeat(o.width as usize - 2), ends[1]), style, o.width);
        }
        for y in o.y + 1..bottom {
            pen.put(o.x, y, down, style, 1);
            pen.put(right, y, down, style, 1);
        }
        pen.put(o.x + 1, o.y, &title(app, name, o.width.saturating_sub(4)), if all { t.accent() } else { t.strong().fg(Color::Reset) }, o.width - 2);
    }
    // Between here and elsewhere, if nothing else is.
    if let [_, b] = &e.tank.areas[..] {
        if b.group.is_none() && e.tank.areas[0].group.is_none() {
            let o = outline(r, b);
            match b.x > 0.0 {
                true => (r.y..r.bottom()).step_by(2).for_each(|y| _ = pen.put(o.x, y, "·", t.line(), 1)),
                false => (r.x..r.right()).step_by(4).for_each(|x| _ = pen.put(x, o.y, "·", t.line(), 1)),
            }
        }
    }
}

fn tank(app: &App, pen: &mut Pen, e: &Everyone, r: Rect) {
    let t = pen.theme;
    let (w, h) = (r.width as usize, r.height as usize * 2);
    let mut dots = Dots { w, h, all: vec![None; w * h] };
    pieces(app, t, e, &mut dots);
    for b in &e.tank.blobs {
        blob(app, t, e, b, &mut dots);
    }
    areas(app, pen, e, &dots, r);
    for y in 0..r.height {
        for x in 0..r.width {
            let dot = |row: usize| dots.all[row * w + x as usize];
            let (glyph, style) = match (dot(y as usize * 2), dot(y as usize * 2 + 1)) {
                (None, None) => continue,
                (Some(a), None) => ("▀", Style::new().fg(a)),
                (None, Some(b)) => ("▄", Style::new().fg(b)),
                (Some(a), Some(b)) if a == b => ("█", Style::new().fg(a)),
                (Some(a), Some(b)) => ("▀", Style::new().fg(a).bg(b)),
            };
            pen.put(r.x + x, r.y + y, glyph, style, 1);
        }
    }
    for b in &e.tank.blobs {
        name(app, pen, e, b, &dots, r);
    }
    words(app, pen, e, &dots, r);
    // What the mouse draws, dotted.
    let mut far = 0;
    for ends in e.ring.windows(2) {
        let (a, b) = (ends[0], ends[1]);
        let n = (b.0 - a.0).hypot(b.1 - a.1).ceil().max(1.0) as usize;
        for j in 0..n {
            let k = j as f32 / n as f32;
            let (x, y) = (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k);
            far += 1;
            if far % 3 != 0 && x >= 0.0 && y >= 0.0 && x < w as f32 && y < h as f32 {
                pen.put(r.x + x as u16, r.y + y as u16 / 2, if y as u16 % 2 == 0 { "▀" } else { "▄" }, t.accent(), 1);
            }
        }
    }
    if e.more > 0 {
        pen.end(r.right() - 1, r.bottom() - 1, &format!("and {} more", e.more), t.dim());
    }
}

/// What is on its way between two of them, behind everybody; and at the edge
/// of who has it, what waits.
pub fn under_way<'a>(app: &'a App, e: &'a Everyone) -> Vec<(&'a str, (f32, f32))> {
    let (mut seen, mut all) = (Vec::new(), Vec::new());
    for n in e.files.iter().flat_map(|f| &f.list) {
        let waits = matches!(n.state.as_str(), "waiting" | "paused" | "asked");
        let key = (&n.with, n.mine, waits);
        if !(waits || n.moving()) || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let (from, to) = if n.mine { (&app.me, &n.with) } else { (&n.with, &app.me) };
        let at = |id: &str| e.tank.find(id).map(|i| &e.tank.blobs[i]);
        let (Some(a), Some(b)) = (at(from), at(to)) else { continue };
        let far = (b.x - a.x).hypot(b.y - a.y).max(1.0);
        let (dx, dy) = ((b.x - a.x) / far, (b.y - a.y) / far);
        // Each way has its side, as on a road.
        let mut piece = |d: f32| all.push((from.as_str(), (a.x + dx * d - dy * 1.5, a.y + dy * d + dx * 1.5)));
        if waits {
            piece(a.size + 2.0);
            continue;
        }
        let gap = (far - a.size - b.size).max(1.0);
        let time = if app.still { 0.0 } else { app.now };
        (0..5).for_each(|i| piece(a.size + gap * ((time * 0.5 + i as f64 / 5.0) % 1.0) as f32));
    }
    all
}

fn pieces(app: &App, t: Theme, e: &Everyone, dots: &mut Dots) {
    for (from, (x, y)) in under_way(app, e) {
        for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(dot) = dots.at(x as i32 + i, y as i32 + j) {
                *dot = hue(app, t, from).fg;
            }
        }
    }
}

/// How much of what is under way to them is there.
fn fill(app: &App, e: &Everyone, id: &str) -> Option<f32> {
    e.files.as_ref()?.fill(id, &app.me)
}

fn blob(app: &App, t: Theme, e: &Everyone, b: &Blob, dots: &mut Dots) {
    let fill = fill(app, e, &b.id);
    let full = matches!(t, Theme::Full { .. });
    let hue = hue(app, t, &b.id);
    let chosen = e.tank.chosen.contains(&b.id);
    let edge = match () {
        _ if chosen => t.accent(),
        _ if e.at.as_ref() == Some(&b.id) => t.glow(hue, 0.8),
        _ => hue,
    };
    let flash = if app.still { 0.0 } else { (1.0 - (app.now - b.hit) / HIT).clamp(0.0, 1.0) as f32 };
    let far = b.ring.iter().fold(0.0, |a: f32, r| a.max(*r)) + 1.0;
    for y in (b.y - far) as i32..=(b.y + far) as i32 {
        for x in (b.x - far) as i32..=(b.x + far) as i32 {
            let (dx, dy) = (x as f32 + 0.5 - b.x, y as f32 + 0.5 - b.y);
            let depth = b.edge(dy.atan2(dx)) - dx.hypot(dy);
            // In steps, so that not everything changes in each picture.
            let cover = ((depth + 0.5).clamp(0.0, 1.0) * 3.0).round() / 3.0;
            if cover == 0.0 || (!full && cover < 0.5) {
                continue;
            }
            let empty = fill.is_some_and(|k| dy < b.size * (1.0 - 2.0 * k));
            if empty && !full && depth >= 1.3 {
                continue;
            }
            let shine = (dx + b.size * 0.42).hypot(dy + b.size * 0.5) < b.size * 0.2;
            let mut c = match () {
                _ if depth < if chosen { 1.9 } else { 1.3 } => edge,
                _ if empty => t.fade(hue, EMPTY),
                _ if shine => t.glow(hue, 0.55),
                _ => t.fade(hue, 0.8),
            };
            if flash > 0.0 {
                c = t.glow(c, (flash * 3.0).round() / 8.0);
            }
            if full {
                c = t.fade(c, cover);
            }
            if let Some(dot) = dots.at(x, y) {
                *dot = c.fg;
            }
        }
    }
    let Some(p) = app.named(&b.id).filter(|p| p.agent.is_some()) else { return };
    // Eyes, as in its icon; they look at whom it talks to.
    let (wide, tall) = if b.size >= 4.6 { (2, 3) } else { (1, 2) };
    let face = app.face(p).0;
    let turn = match face {
        Eyes::Left => -1.0,
        Eyes::Right => 1.0,
        _ => b.look.0 * b.size * 0.22,
    };
    let (x, y) = ((b.x + turn).round() as i32, (b.y - b.size * 0.42 + b.look.1 * b.size * 0.14).round() as i32);
    for j in if face == Eyes::Closed { tall - 1..tall } else { 0..tall } {
        for i in 0..wide {
            for eye in [x - 1 - wide + i, x + 1 + i] {
                if let Some(dot) = dots.at(eye, y + j) {
                    *dot = None;
                }
            }
        }
    }
}

/// How much of its colour the part of a blob has that is not filled yet.
const EMPTY: f32 = 0.26;

fn name(app: &App, pen: &mut Pen, e: &Everyone, b: &Blob, dots: &Dots, r: Rect) {
    let t = pen.theme;
    let chosen = e.tank.chosen.contains(&b.id);
    let tick = if chosen { "✓ " } else { "" };
    let room = (b.size * 2.0 + 3.0) as usize;
    let name = format!("{tick}{}", app.names(std::slice::from_ref(&b.id), room.saturating_sub(text::width(tick))));
    let wide = text::width(&name) as f32;
    let below = if b.agent { (b.size * 0.4).max(3.0) } else { 0.0 };
    let y = r.y + (((b.y + below) / 2.0 - 0.5).round().max(0.0) as u16).min(r.height - 1);
    let hue = hue(app, t, &b.id);
    let empty = t.fade(hue, EMPTY).fg.filter(|_| matches!(t, Theme::Full { .. }));
    let mut say = |name: &str, wide: f32, y: u16, at_it: bool| {
        let mut x = r.x + (b.x - wide / 2.0).round().max(0.0) as u16;
        for g in name.graphemes(true) {
            let at = (y - r.y) as usize * 2 * dots.w + (x - r.x) as usize;
            let under = if x < r.right() { dots.all[at].or(dots.all[at + dots.w]) } else { None };
            let style = match under {
                _ if at_it => t.key(),
                Some(c) if under == empty => hue.add_modifier(Modifier::BOLD).bg(c),
                Some(_) => t.on(t.fade(hue, 0.8)),
                None => hue.add_modifier(Modifier::BOLD),
            };
            x = pen.put(x, y, g, style, r.right().saturating_sub(x));
        }
    };
    say(&name, wide, y, e.at.as_ref() == Some(&b.id));
    if let Some(k) = fill(app, e, &b.id).filter(|_| y + 1 < r.bottom()) {
        let share = format!("{}%", (k * 100.0) as u32);
        say(&share, share.len() as f32, y + 1, false);
    }
    if let Some(p) = app.named(&b.id).filter(|p| p.unread > 0) {
        let (x, y) = ((b.x + b.size * 0.5) as u16, ((b.y - b.size) / 2.0).max(0.0) as u16);
        pen.put(r.x + x, r.y + y, &format!(" {} ", p.unread.min(99)), t.key(), r.width.saturating_sub(x));
    }
}

#[derive(Clone, Copy)]
enum Side {
    Above(f32),
    Below(f32),
    Right,
    Left,
}

/// Where words may be, and how far aside; first whole, then cut shorter.
const SIDES: [Side; 12] = {
    use Side::*;
    [Above(0.0), Below(0.0), Above(-0.25), Below(-0.25), Above(0.25), Below(0.25),
     Above(-0.45), Below(-0.45), Above(0.45), Below(0.45), Right, Left]
};
const CUT: [usize; 3] = [66, 40, 24];

/// What was just said, next to those who talk but never on anybody.
fn words(app: &App, pen: &mut Pen, e: &Everyone, dots: &Dots, r: Rect) {
    let Some((key, since)) = &e.words else { return };
    let left = WORDS - (app.now - since);
    let lines = e.lines(usize::MAX);
    let Some((m, all)) = lines.iter().find(|(_, all)| all.iter().any(|m| m.key == *key)).filter(|_| left > 0.0) else { return };
    let part = |b: &&Blob| all.iter().any(|m| m.from == b.id || m.to == b.id);
    let who: Vec<&Blob> = e.tank.blobs.iter().filter(part).collect();
    let far = |b: &Blob| b.ring.iter().fold(0.0, |a: f32, r| a.max(*r));
    let least = |f: &dyn Fn(&Blob) -> f32| who.iter().map(|b| f(b)).fold(f32::INFINITY, f32::min);
    let mean = |f: &dyn Fn(&Blob) -> f32| who.iter().map(|b| f(b)).sum::<f32>() / who.len().max(1) as f32;
    let line = words_of(m);
    let place = |i: usize| {
        let say = format!(" {} ", text::clip(&line, CUT[i / SIDES.len()].min(r.width as usize - 4)));
        let wide = text::width(&say) as f32;
        let aside = |shift: f32| (mean(&|b| b.x) + wide * (shift - 0.5)).clamp(0.0, (r.width as f32 - wide).max(0.0));
        let level = (mean(&|b| b.y) / 2.0).floor();
        let (x, y) = match SIDES[i % SIDES.len()] {
            Side::Above(shift) => (aside(shift), (least(&|b| b.y - far(b)) / 2.0).floor() - 1.0),
            Side::Below(shift) => (aside(shift), (-least(&|b| -b.y - far(b)) / 2.0).ceil()),
            Side::Right => (1.0 - least(&|b| -b.x - far(b)), level),
            Side::Left => (least(&|b| b.x - far(b)) - 1.0 - wide, level),
        };
        if x < 0.0 || y < 0.0 || x + wide > r.width as f32 || y as u16 >= r.height {
            return None;
        }
        let x = x as usize;
        let free = |row: usize| dots.all[row * dots.w + x..row * dots.w + x + wide as usize].iter().all(Option::is_none);
        (free(2 * y as usize) && free(2 * y as usize + 1)).then_some((i, x, y, say))
    };
    // Where they were, while that is possible: they don't jump about.
    let Some((i, x, y, say)) = std::iter::once(e.place.get()).chain(0..CUT.len() * SIDES.len()).find_map(place) else { return };
    e.place.set(i);
    let style = if m.to == app.me { pen.theme.key() } else { pen.theme.fade(who_style(app, pen.theme, &m.from), (left / 0.4) as f32) };
    pen.put(r.x + x as u16, r.y + y as u16, &say, style, r.width);
}

// ---- as a list

fn list(app: &App, pen: &mut Pen, e: &Everyone, r: Rect) {
    let t = pen.theme;
    let ids: Vec<&String> = e.tank.blobs.iter().map(|b| &b.id).filter(|id| **id != app.me).collect();
    let at = e.at.as_ref().and_then(|at| ids.iter().position(|id| *id == at));
    let from = (at.unwrap_or(0) + 1).saturating_sub(r.height as usize);
    for (i, id) in ids.iter().enumerate().skip(from).take(r.height as usize) {
        let (y, Some(p)) = (r.y + (i - from) as u16, app.named(id)) else { continue };
        chosen(pen, r, y, at == Some(i));
        let ticked = e.tank.chosen.contains(id);
        let x = pen.put(r.x + 1, y, if ticked { "✓ " } else { "  " }, t.accent(), 2);
        let (glyph, style) = dot(app, t, p);
        let x = pen.put(x, y, glyph, style, 1) + 1;
        let x = pen.put(x, y, &p.name, hue(app, t, id), 24) + 2;
        let with: Vec<String> = e.tank.with(id, app.now).into_iter().map(str::to_string).collect();
        let right = match app.group_of(id) {
            Some(g) => pen.end(r.right(), y, &text::clip(&format!("in {}", g.name), 20), t.dim()).saturating_sub(1),
            None => r.right(),
        };
        let x = if p.unread > 0 { pen.put(x, y, &format!("{} new", p.unread), t.accent(), 9) + 2 } else { x };
        if !with.is_empty() {
            let room = right.saturating_sub(x);
            pen.put(x, y, &format!("talking to {}", app.names(&with, room.saturating_sub(11) as usize).replacen("You", "you", (with[0] == app.me) as usize)), t.text(), room);
        }
    }
}

// ---- below: what was said, and to whom one writes

pub(super) fn who_style(app: &App, t: Theme, id: &str) -> Style {
    if id == app.me { t.strong() } else { t.person(app.colour(id)) }
}

fn foot(app: &App, pen: &mut Pen, e: &Everyone, r: Rect) -> Option<(u16, u16)> {
    let t = pen.theme;
    if r.height == 0 || r.width == 0 {
        return None;
    }
    let (_, framed) = framed(r);
    let edge = framed as u16;
    if framed {
        pen.frame(r, if e.tank.chosen.is_empty() { t.line() } else { t.accent() });
    }
    let (x, right) = (r.x + 2 * edge, r.right() - 2 * edge);
    let rows = r.height - 1 - 2 * edge;
    for (i, (m, all)) in e.lines(rows as usize).into_iter().enumerate() {
        let y = r.y + edge + i as u16;
        let x = pen.put(x, y, app.called(&m.from, &m.from_name), who_style(app, t, &m.from), 24);
        let x = pen.put(x, y, " → ", t.dim(), right.saturating_sub(x));
        let names = join(&all.iter().map(|m| app.called(&m.to, &m.to_name).to_string()).collect::<Vec<_>>(), 48);
        let x = pen.put(x, y, &names, if all.len() == 1 { who_style(app, t, &m.to) } else { t.strong() }, right.saturating_sub(x)) + 2;
        let waits: Vec<String> = all.iter().filter(|m| !m.delivered && m.failed.is_none()).map(|m| app.called(&m.to, &m.to_name).to_string()).collect();
        let note = match () {
            _ if all.iter().any(|m| m.failed.is_some()) => "not sent".into(),
            _ if m.held => format!("held back from {}", app.called(&m.to, &m.to_name)),
            _ if !waits.is_empty() => format!("waiting for {}", join(&waits, 24)),
            _ => when(m.ts, app.clock),
        };
        let end = if x + 50 < right { pen.end(right, y, &note, t.dim()) } else { right };
        pen.put(x, y, &words_of(m), t.text(), end.saturating_sub(x + 1));
    }
    let y = r.bottom() - 1 - edge;
    let room = right.saturating_sub(x);
    if e.tank.chosen.is_empty() {
        let at = e.at.as_ref().and_then(|at| app.named(at));
        let Some(p) = at else {
            let tip = if app.pictured() { "Draw a loop round those you want to write to, or choose them with ← → and Space." } else { "Choose those you want to write to with ↑ ↓ and Space." };
            pen.put(x, y, tip, t.dim(), room);
            return None;
        };
        let x = named(pen, x, y, p, right) + 2;
        let about = p.agent.as_ref().map_or("", |a| &a.about);
        let there = if p.online { "" } else if p.agent.is_some() { "not running" } else { "offline" };
        let mut parts = app.trusted(&p.id, None);
        parts.extend([about, there].iter().filter(|s| !s.is_empty()).map(|s| s.to_string()));
        pen.put(x, y, &parts.join(", "), t.dim(), right.saturating_sub(x));
        return None;
    }
    let to = format!("To {}", app.names(&e.tank.chosen, (room as usize / 2).saturating_sub(3)));
    let x = pen.put(x, y, &to, t.strong(), room) + 2;
    let (shown, at) = field(&e.edit, right.saturating_sub(x + 1) as usize);
    pen.put(x, y, &shown, t.text(), right.saturating_sub(x));
    (e.writing && x + at < app.size.0).then_some((x + at, y))
}

/// On one line, and no more of it than could be shown: it may be very long.
fn words_of(m: &Msg) -> String {
    let some = m.body.char_indices().nth(1000).map_or(&m.body[..], |(at, _)| &m.body[..at]);
    text::line(&super::words(&m.kind, if m.kind == "doc-invite" { &m.body } else { some }))
}
