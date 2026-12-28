//! The lower half of the page of files: the list, one of them closely, or
//! what is about to be sent. The blobs above are drawn by `everyone`.

use super::everyone::{framed, split, who_style};
use super::*;
use crate::app::{File, Files, Form, Line, MOMENTS};

/// Where the rows of the list are, and which of them is on top.
struct Listed {
    r: Rect,
    from: usize,
    /// Says what the columns are, and at the end something about one file.
    head: bool,
    foot: bool,
}

fn listed(app: &App, f: &Files) -> Listed {
    let r = framed(split(app).1).0;
    let (head, foot) = (r.height >= 6, r.height >= 5);
    let r = Rect::new(r.x, r.y + head as u16, r.width, r.height - head as u16 - foot as u16);
    Listed { r, from: window(f.list.len(), f.pick, r.height as usize).start, head, foot }
}

/// Which one of the list is there.
pub fn file_at(app: &App, x: u16, y: u16) -> Option<usize> {
    let f = app.files().filter(|f| f.form.is_none() && f.look.is_none())?;
    let l = listed(app, f);
    let at = l.from + (y.checked_sub(l.r.y)?) as usize;
    (l.r.contains((x, y).into()) && at < f.list.len()).then_some(at)
}

pub(super) fn draw(app: &App, pen: &mut Pen, f: &Files) -> Option<(u16, u16)> {
    let t = pen.theme;
    let low = split(app).1;
    if low.height == 0 || low.width == 0 {
        return None;
    }
    let one = f.looked_at();
    let offer = f.offer().is_some();
    let name = |n: &File| app.called(&n.from, &n.from).to_string();
    let title = match (&f.form, one) {
        (Some(form), _) => format!("Send to {}", app.names(&form.to, (low.width as usize).saturating_sub(16))),
        (_, Some((n, _))) if offer => format!("{} wants to send you something", if n.from == app.me { app.called(&n.with, &n.with).into() } else { name(n) }),
        (_, Some((n, _))) if n.mine => format!("{} → {}", n.name, app.called(&n.with, &n.with)),
        (_, Some((n, _))) => format!("{} ← {}", n.name, app.called(&n.with, &n.with)),
        _ => "Files".into(),
    };
    let (mut r, edge) = framed(low);
    if edge {
        pen.frame(low, if f.form.is_some() || offer { t.accent() } else { t.line() });
        pen.put(low.x + 2, low.y, &format!(" {} ", text::clip(&title, low.width as usize - 6)), t.strong(), low.width - 4);
    } else if (f.form.is_some() || one.is_some()) && r.height > 2 {
        pen.put(r.x, r.y, &title, t.strong(), r.width);
        r = Rect::new(r.x, r.y + 1, r.width, r.height - 1);
    }
    match (&f.form, one) {
        (Some(form), _) => return form_lines(app, pen, form, r),
        (_, Some((n, inside))) if offer => offered(app, pen, n, inside, r),
        (_, Some((n, inside))) => closely(app, pen, n, inside, r),
        _ => list(app, pen, f),
    }
    None
}

// ---- the list

/// What became of it.
fn note(app: &App, n: &File) -> String {
    let with = app.called(&n.with, &n.with);
    let there = app.there(&n.with);
    let place = |paths: &[String]| {
        let dir = |p: &String| std::path::Path::new(p).parent().map(|d| text::tilde(&d.display().to_string()));
        paths.first().and_then(dir).unwrap_or_default()
    };
    match n.state.as_str() {
        "sending" | "arriving" => match n.speed(app.now).filter(|s| *s > 0) {
            Some(speed) => format!("{}/s, {}", text::size(speed), left(n.size.saturating_sub(n.so_far) / speed)),
            None => String::new(),
        },
        "waiting" if n.so_far > 0 && !there => format!("goes on when {with} is online"),
        "waiting" if there && !n.mine => format!("waiting for {with}"),
        "waiting" if there && outdated(app, &n.from, &n.to).is_none() => "next".into(),
        "waiting" => starts(app, &n.from, &n.to, with),
        "asked" => "waits for your answer".into(),
        "coming" => "on its way to you".into(),
        "here" if n.gone => format!("no longer in {}", place(&n.paths)),
        "here" if n.unpacked && !n.left_out.is_empty() => format!("✓ unpacked, {} left out, in {}", n.left_out.len(), place(&n.paths)),
        "here" if n.unpacked => format!("✓ unpacked in {}", place(&n.paths)),
        "missing" => "not saved".into(),
        "here" => format!("✓ saved in {}", place(&n.paths)),
        "done" if n.unpacked => "✓ there and unpacked".into(),
        "done" => "✓ there".into(),
        "failed" if n.error == "stopped" || n.error == "declined" => n.error.clone(),
        "failed" => format!("not sent: {}", n.error),
        other => text::line(other),
    }
}

/// 200 s -> "3 min 20 s"
fn left(s: u64) -> String {
    match s {
        0..=59 => format!("{} s", s.max(1)),
        60..=3599 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

fn way_of(t: Theme, n: &File) -> (&'static str, Style) {
    if n.mine { ("→", t.accent()) } else { ("←", t.online()) }
}

fn list(app: &App, pen: &mut Pen, f: &Files) {
    let t = pen.theme;
    let Listed { r, from, head, foot } = listed(app, f);
    // Device, what, kind and size, and how long the bar is.
    let [device, what, kind, size, bar] = match r.width {
        104.. => [13, 20, 26, 9, 12],
        72.. => [13, 21, 0, 9, 12],
        44.. => [9, 16, 0, 0, 6],
        _ => [0, 12, 0, 0, 0],
    };
    let right = r.right();
    let put = |pen: &mut Pen, x: u16, y: u16, s: &str, style: Style, wide: u16| {
        pen.put(x, y, s, style, wide.saturating_sub(1).min(right.saturating_sub(x)));
        x + wide
    };
    if head && !f.list.is_empty() {
        let mut x = r.x + 3;
        for (name, wide) in [("Device", device), ("What", what), ("Kind", kind), ("Size", size), ("How far", 9)] {
            x = put(pen, x, r.y - 1, name, t.dim(), wide);
        }
    }
    for (i, n) in f.list.iter().enumerate().skip(from).take(r.height as usize) {
        let y = r.y + (i - from) as u16;
        chosen(pen, r, y, i == f.pick);
        let (glyph, hue) = way_of(t, n);
        pen.put(r.x + 1, y, glyph, hue, 1);
        let x = put(pen, r.x + 3, y, app.called(&n.with, &n.with), who_style(app, t, &n.with), device);
        let x = put(pen, x, y, &n.name, t.text(), what);
        let x = put(pen, x, y, &n.kind, t.dim(), kind);
        let x = put(pen, x, y, &if n.size > 0 { text::size(n.size) } else { String::new() }, t.text(), size);
        let hue = if n.moving() { hue } else { t.dim() };
        let x = match n.share() {
            Some(share) => {
                pen.bar(x, y, bar.min(right.saturating_sub(x)), share, hue);
                let x = x + bar + (bar > 0) as u16;
                pen.put(x, y, &format!("{:>3}%", (share * 100.0) as u32), t.strong(), right.saturating_sub(x)) + 2
            }
            None => x,
        };
        let say = note(app, n);
        let style = if say.starts_with('✓') { t.online() } else if n.state == "asked" { t.accent() } else { t.dim() };
        pen.put(x, y, &say, style, right.saturating_sub(x));
    }
    if f.list.is_empty() {
        let say = if f.loaded { "Nothing was sent or received yet." } else { "Loading…" };
        pen.put(r.x, r.y, say, t.dim(), r.width);
    }
    if foot {
        about(app, pen, f, Rect::new(r.x, r.bottom(), r.width, 1));
    }
}

/// Whom the keys would send to, or how the picked one gets there.
fn about(app: &App, pen: &mut Pen, f: &Files, r: Rect) {
    let t = pen.theme;
    let Some(e) = &app.everyone else { return };
    let to = if e.tank.chosen.is_empty() { e.at.as_slice() } else { &e.tank.chosen[..] };
    let say = |pen: &mut Pen, who: &str, style, what: &str| {
        let x = pen.put(r.x, r.y, who, style, r.width);
        pen.put(x, r.y, what, t.dim(), r.right().saturating_sub(x));
    };
    if !to.is_empty() {
        let unpacked = if app.device().is_some_and(|p| p.unpacks) { "; its packages are unpacked" } else { "" };
        return say(pen, &format!("To {}", app.names(to, r.width as usize / 2)), t.strong(), &format!(":  s sends them something{unpacked}"));
    }
    match f.picked().and_then(|n| Some((n, app.named(&n.with)?))) {
        Some((n, p)) => say(pen, &p.name, who_style(app, t, &p.id), &format!(": {}{}.  Sent by {}", state(app, p), if p.unpacks { ", its packages are unpacked" } else { "" }, sender(app, n))),
        None => say(pen, "", t.dim(), "Choose devices with ← → and Space, or draw a loop round them."),
    }
}

fn sender(app: &App, n: &File) -> String {
    let who = match n.mine {
        true if n.from == app.me => "you",
        true => app.called(&n.from, &n.from),
        // Which of theirs sent it is in its kind.
        false => app.called(&n.with, &n.with),
    };
    format!("{who}, {}", when(n.ts, app.clock))
}

// ---- one of them

/// The names inside, as many as fit.
fn names_inside(pen: &mut Pen, v: &Value, r: Rect, rest: &str) {
    let t = pen.theme;
    let first = v["first"].as_array().map_or(&[][..], |a| a);
    let all = v["files"].as_u64().unwrap_or(0);
    let more = |shown: usize| all.saturating_sub(shown as u64);
    let mut n = first.len().min(r.height as usize);
    if n > 0 && n == r.height as usize && more(n) > 0 {
        n -= 1;
    }
    let wide = (r.width / 2).min(28);
    for (i, item) in first[..n].iter().enumerate() {
        let y = r.y + i as u16;
        pen.put(r.x, y, &text::line(item["name"].as_str().unwrap_or("")), t.text(), wide.saturating_sub(2));
        let size = text::size(item["size"].as_u64().unwrap_or(0));
        let what = match item["to"].as_str() {
            Some(to) => format!("→ {}", text::line(to)),
            None if item["program"] == true => format!("{size}, program"),
            None => size,
        };
        pen.put(r.x + wide, y, &what, t.dim(), r.width - wide);
    }
    if more(n) > 0 && (n as u16) < r.height {
        pen.put(r.x, r.y + n as u16, &format!("and {} more{rest}", more(n)), t.dim(), r.width);
    }
}

fn some(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn offered(app: &App, pen: &mut Pen, n: &File, inside: Option<&Value>, r: Rect) {
    let t = pen.theme;
    let gap = (r.height >= 8) as u16;
    let x = pen.put(r.x, r.y, &n.name, t.strong(), r.width);
    pen.put(x, r.y, &format!("  {}, {}, {}", n.kind, text::size(n.size), when(n.ts, app.clock)), t.dim(), r.right().saturating_sub(x));
    let y = r.y + 1 + gap;
    if y >= r.bottom() {
        return;
    }
    let broken = inside.and_then(|v| v["error"].as_str());
    let Some(v) = inside.filter(|_| broken.is_none()) else {
        let say = match broken {
            Some(why) => &format!("Cannot look inside: {}", text::line(why)),
            None if n.package => "Looking inside…",
            None => "Nothing is saved before you answer.",
        };
        pen.put(r.x, y, say, t.dim(), r.width);
        return;
    };
    let of = |key: &str| v[key].as_u64().unwrap_or(0);
    let mut say = some(of("files"), "file");
    match of("programs") {
        0 => {}
        1 => say += ", 1 of them a program",
        n => say += &format!(", {n} of them programs"),
    }
    if of("links") > 0 {
        say += &format!(", {}", some(of("links"), "link"));
    }
    let x = pen.put(r.x, y, "Inside  ", t.dim(), r.width);
    pen.put(x, y, &say, t.text(), r.right().saturating_sub(x));
    let top = v["top"].as_str().map_or(String::new(), |top| format!(", all of them inside {}/", text::line(top)));
    let in_by = 8.min(r.width / 4);
    names_inside(pen, v, Rect::new(r.x + in_by, y + 1, r.width - in_by, r.bottom() - y - 1), &top);
}

fn closely(app: &App, pen: &mut Pen, n: &File, inside: Option<&Value>, r: Rect) {
    let t = pen.theme;
    let hue = if n.moving() { way_of(t, n).1 } else { t.dim() };
    let share = n.share().unwrap_or(if matches!(n.state.as_str(), "done" | "here") { 1.0 } else { 0.0 });
    let of = if n.size > 0 { format!("  of {}", text::size(n.size)) } else { String::new() };
    let end = format!("{:>3}%{of}", (share * 100.0) as u32);
    let x = pen.end(r.right(), r.y, &end, t.text());
    pen.bar(r.x, r.y, x.saturating_sub(r.x + 1), share, if share == 1.0 { t.online() } else { hue });
    let y = r.y + 1 + (r.height >= 8) as u16;
    if y >= r.bottom() {
        return;
    }
    let mut r = Rect::new(r.x, y, r.width, r.bottom() - y);
    let broken = |v: &Value| v["error"].as_str().map(|e| format!("Cannot look inside: {}", text::line(e)));
    if let (Some(v), 80..) = (inside.filter(|v| broken(v).is_none()), r.width) {
        let wide = r.width * 2 / 5;
        names_inside(pen, v, Rect::new(r.x, r.y, wide - 2, r.height), "");
        (r.y..r.bottom()).for_each(|y| _ = pen.put(r.x + wide - 1, y, "│", t.line(), 1));
        r = Rect::new(r.x + wide + 1, r.y, r.width - wide - 1, r.height);
    }
    let person = app.named(&n.with);
    let way = match person {
        Some(p) if p.online && p.path.as_deref() == Some("relay") => "through a relay",
        Some(p) if p.online => "direct",
        _ => "none right now",
    };
    let path = n.paths.first().map(|p| text::tilde(p)).unwrap_or_default();
    let facts = [
        ("Speed", curve(app, n), t.accent()),
        ("Now", note(app, n), t.text()),
        ("What", n.kind.clone(), t.text()),
        ("Way", if n.moving() || n.share().is_some() || n.state == "waiting" { way.into() } else { String::new() }, t.text()),
        ("Sent by", sender(app, n), t.text()),
        (if n.mine { "From" } else { "Saved as" }, path, t.text()),
        ("Left out", n.left_out.join("; "), t.warn()),
        ("Inside", inside.and_then(broken).unwrap_or_default(), t.dim()),
    ];
    let facts = facts.iter().filter(|(_, s, _)| !s.is_empty()).take(r.height as usize);
    for (i, (name, say, style)) in facts.enumerate() {
        let y = r.y + i as u16;
        let x = pen.put(r.x, y, &format!("{name:<10}"), t.dim(), r.width);
        pen.put(x, y, say, *style, r.right().saturating_sub(x));
    }
}

/// How fast it was, the latest at the right; nothing while it cannot be told.
fn curve(app: &App, n: &File) -> String {
    if !n.moving() || n.speed(app.now).is_none() {
        return String::new();
    }
    let speeds: Vec<f64> = n.moments.windows(2).map(|w| w[1].1.saturating_sub(w[0].1) as f64 / (w[1].0 - w[0].0).max(0.01)).collect();
    let most = speeds.iter().fold(1.0, |a: f64, s| a.max(*s));
    let glyph = |s: &f64| ['▁', '▂', '▃', '▄', '▅', '▆', '▇'][(s / most * 6.0).round() as usize];
    let before = "▁".repeat(MOMENTS - 1 - speeds.len().min(MOMENTS - 1));
    before + &speeds.iter().map(glyph).collect::<String>()
}

// ---- sending

fn form_lines(app: &App, pen: &mut Pen, form: &Form, r: Rect) -> Option<(u16, u16)> {
    let t = pen.theme;
    if let Some((_, read, _)) = form.packing {
        let all = form.amount().map_or(0, |(_, size)| size);
        pen.put(r.x, r.y, &format!("Packing {}…", form.path.text.trim()), t.text(), r.width);
        if r.height > 1 {
            // Without knowing how much it is, only how much was read.
            let share = read as f32 / all.max(1) as f32;
            let end = if all > 0 { format!("{:>3}%", (share.min(1.0) * 100.0) as u32) } else { text::size(read) };
            let x = pen.end(r.right(), r.y + 1, &end, t.strong());
            pen.bar(r.x, r.y + 1, x.saturating_sub(r.x + 1), if all > 0 { share } else { 0.0 }, t.accent());
        }
        return None;
    }
    let lines = form.lines();
    // `As` has two rows; between the lines is room, or not.
    let need = lines.len() as u16 + lines.contains(&Line::As) as u16;
    let gap = (r.height >= need + lines.len() as u16 + 1) as u16;
    let at = lines.iter().position(|l| *l == form.line).unwrap_or(0);
    let short = (r.height < need) as usize * at;
    let label = if r.width >= 60 { 14 } else { 6.min(r.width / 3) };
    let (mut y, mut cursor) = (r.y, None);
    let total = form.about.as_ref().filter(|_| form.folder()).map(|(_, v)| (v["files"].as_u64().unwrap_or(0), v["size"].as_u64().unwrap_or(0)));
    let amount = |(files, size): (u64, u64)| format!("{}, {}", some(files, "file"), text::size(size));
    for line in &lines[short..] {
        if y >= r.bottom() {
            break;
        }
        let here = *line == form.line;
        let name = match line {
            Line::What => "What",
            Line::As => "Send it as",
            Line::Without => "Leave out",
            Line::Say => "Say with it",
        };
        pen.put(r.x, y, name, if here { t.accent() } else { t.strong() }, label.saturating_sub(1));
        let x = r.x + label;
        let room = r.right().saturating_sub(x);
        let choice = |pen: &mut Pen, y: u16, mark: &str, on: bool, what: &str, why: &str| {
            if y < r.bottom() {
                let x = pen.put(x, y, mark, if on { t.accent() } else { t.dim() }, room) + 1;
                pen.put(x, y, what, if on { t.strong() } else { t.dim() }, r.right().saturating_sub(x));
                pen.put(x + 16, y, why, t.dim(), r.right().saturating_sub(x + 16));
            }
        };
        match line {
            Line::What | Line::Say => {
                let edit = if *line == Line::What { &form.path } else { &form.say };
                // How much it is stays in view beside a long path.
                let much = total.filter(|_| *line == Line::What).map_or(String::new(), amount);
                let room = room.saturating_sub(if much.is_empty() { 0 } else { text::width(&much) as u16 + 3 });
                let (shown, column) = field(edit, room.saturating_sub(1) as usize);
                let end = pen.put(x, y, &shown, t.text(), room);
                if here && column < room {
                    cursor = Some((x + column, y));
                }
                if *line == Line::What {
                    let rest = form.rest().filter(|_| here).unwrap_or_default();
                    let end = pen.put(end, y, &rest, t.line(), (x + room).saturating_sub(end)) + 3;
                    pen.put(end, y, &much, t.dim(), r.right().saturating_sub(end));
                }
            }
            Line::As => {
                let dot = |on| if on { "●" } else { "○" };
                choice(pen, y, dot(!form.package), !form.package, "a folder", "easy to look through; programs arrive as plain files");
                y += 1;
                choice(pen, y, dot(form.package), form.package, "one package", "keeps what can run, links, dates and empty folders");
            }
            Line::Without => {
                let less = total.zip(form.amount()).map_or(0, |((_, all), (_, kept))| all.saturating_sub(kept));
                let why = match less {
                    0 => "what .gitignore names, and .git".into(),
                    less => format!("what .gitignore names, and .git: {} less", text::size(less)),
                };
                choice(pen, y, if form.ignored { "✓" } else { "·" }, form.ignored, "ignored files", &why);
            }
        }
        y += 1 + gap;
    }
    if y < r.bottom() {
        let mut say = match form.amount().filter(|_| form.folder()) {
            Some(n) if form.package => format!("{} to pack. ", amount(n)),
            Some(n) => format!("{} to each. ", amount(n)),
            None => String::new(),
        };
        let away: Vec<String> = form.to.iter().filter(|id| !app.there(id)).cloned().collect();
        if !away.is_empty() {
            let is = if away.len() == 1 { "is offline and gets" } else { "are offline and get" };
            say += &format!("{} {is} it once back.", app.names(&away, 40));
        }
        pen.put(r.x, r.bottom() - 1, &say, t.dim(), r.width);
    }
    cursor
}
