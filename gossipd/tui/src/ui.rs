//! Draws what the app knows. Reads the state, changes nothing.

use chrono::{DateTime, Datelike, Local, TimeZone};
use gossip_client::serde_json::Value;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{account, words, Agent, App, Choice, Entry, Eyes, Last, Msg, Offer, Over, Page, Pair, Person, Talk, Transfer, What, COMMANDS, SPLASH, TRAFFIC};
use crate::edit::Edit;
use crate::theme::Theme;
use crate::{logo, paths, plain, rich, text};

pub mod everyone;
mod files;
pub use everyone::{group_at, tab_at, tank_area};
pub use files::file_at;

// ---- time in words

fn local(ts: f64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(ts as i64, 0).single()
}

fn days_ago(ts: f64, clock: f64) -> Option<(DateTime<Local>, i64)> {
    let (then, now) = (local(ts)?, local(clock)?);
    Some((then, (now.date_naive() - then.date_naive()).num_days()))
}

/// 14:06, Fri, 2 Dec, 2 Dec 2025
pub fn when(ts: f64, clock: f64) -> String {
    match days_ago(ts, clock) {
        None => String::new(),
        Some((t, 0)) => t.format("%H:%M").to_string(),
        Some((t, 1..=6)) => t.format("%a").to_string(),
        Some((t, _)) if local(clock).is_some_and(|n| n.year() == t.year()) => t.format("%-d %b").to_string(),
        Some((t, _)) => t.format("%-d %b %Y").to_string(),
    }
}

fn day(ts: f64, clock: f64) -> String {
    match days_ago(ts, clock) {
        None => String::new(),
        Some((_, 0)) => "Today".into(),
        Some((_, 1)) => "Yesterday".into(),
        Some((t, _)) if local(clock).is_some_and(|n| n.year() == t.year()) => t.format("%A %-d %B").to_string(),
        Some((t, _)) => t.format("%A %-d %B %Y").to_string(),
    }
}

// ---- drawing that cannot leave the screen

struct Pen<'a> {
    buf: &'a mut Buffer,
    theme: Theme,
}

impl Pen<'_> {
    /// Write `s` in at most `max` columns; returns the column after it.
    fn put(&mut self, x: u16, y: u16, s: &str, style: Style, max: u16) -> u16 {
        let a = self.buf.area;
        if !a.contains((x, y).into()) || max == 0 {
            return x;
        }
        let room = (a.right() - x).min(max) as usize;
        self.buf.set_stringn(x, y, text::clip(s, room), room, style).0
    }

    /// Write `s` so that it ends just before column `right`.
    fn end(&mut self, right: u16, y: u16, s: &str, style: Style) -> u16 {
        let w = text::width(s) as u16;
        let x = right.saturating_sub(w);
        self.put(x, y, s, style, w);
        x
    }

    fn row(&mut self, x: u16, y: u16, row: &Row, max: u16) {
        let mut at = x;
        for (s, style) in &row.parts {
            at = self.put(at, y, s, self.theme.fade(*style, row.k), (x + max).saturating_sub(at));
        }
    }

    fn clear(&mut self, r: Rect) {
        let r = r.intersection(self.buf.area);
        for p in r.positions() {
            self.buf[p].reset();
        }
    }

    fn tint(&mut self, r: Rect, style: Style) {
        self.buf.set_style(r.intersection(self.buf.area), style);
    }

    fn frame(&mut self, r: Rect, style: Style) {
        if r.width < 2 || r.height < 2 {
            return;
        }
        let across = "─".repeat(r.width as usize - 2);
        self.put(r.x, r.y, &format!("╭{across}╮"), style, r.width);
        self.put(r.x, r.bottom() - 1, &format!("╰{across}╯"), style, r.width);
        for y in r.y + 1..r.bottom() - 1 {
            self.put(r.x, y, "│", style, 1);
            self.put(r.right() - 1, y, "│", style, 1);
        }
    }

    fn bar(&mut self, x: u16, y: u16, w: u16, share: f32, style: Style) {
        let full = (share.clamp(0.0, 1.0) * w as f32 * 2.0).round() as u16;
        self.put(x, y, &"━".repeat(w as usize), self.theme.line(), w);
        self.put(x, y, &"━".repeat(full as usize / 2), style, w);
        if full % 2 == 1 {
            self.put(x + full / 2, y, "╸", style, 1);
        }
    }

    /// Everything drawn so far steps back behind what comes next.
    fn recede(&mut self, k: f32) {
        for cell in &mut self.buf.content {
            let mut style = self.theme.fade(cell.style(), 1.0 - 0.6 * k);
            if let Color::Rgb(..) = cell.bg {
                style.bg = self.theme.fade(Style::new().fg(cell.bg), 1.0 - 0.6 * k).fg;
            }
            cell.set_style(style);
        }
    }
}

/// A line of text in several styles, `k` of the way to being there.
struct Row {
    parts: Vec<(String, Style)>,
    k: f32,
}

fn row<const N: usize>(parts: [(&str, Style); N]) -> Row {
    Row { parts: parts.into_iter().map(|(s, st)| (s.to_string(), st)).collect(), k: 1.0 }
}

fn blank() -> Row {
    row([])
}

/// Paragraphs as rows.
fn para(s: &str, width: u16, style: Style) -> impl Iterator<Item = Row> + '_ {
    text::wrap(s, width as usize).into_iter().map(move |l| row([(&l.replace('\t', "    "), style)]))
}

/// One long word, as full rows.
fn pieces(s: &str, width: u16, style: Style) -> impl Iterator<Item = Row> {
    let all: Vec<char> = s.chars().collect();
    all.chunks(width.max(1) as usize).map(|c| row([(&c.iter().collect::<String>(), style)])).collect::<Vec<_>>().into_iter()
}

// ---- who is who: people are round, agents are square

const HEAD_AND_SHOULDERS: [&str; 2] = [" ▆▆ ", "▃▆▆▃"];

fn icon(app: &App, theme: Theme, p: &Person) -> ([&'static str; 2], Style) {
    let face = match app.face(p).0 {
        _ if p.agent.is_none() => HEAD_AND_SHOULDERS,
        Eyes::Open => ["█▜▛█", "█▟▙█"],
        Eyes::Closed => ["████", "█▟▙█"],
        Eyes::Left => ["▛█▜█", "▙█▟█"],
        Eyes::Right => ["█▛█▜", "█▙█▟"],
    };
    let style = if p.online { theme.fade(theme.person(p.colour), app.k(p.moved, 0.7).max(0.3)) } else { theme.line() };
    (face, style)
}

/// Rows of the heading above a conversation: with a face, if there is room.
const TALL: u16 = 3;

// ---- where things go

struct Places {
    top: bool,
    side: Option<Rect>,
    /// Where it starts, and how many rows it has.
    head: Option<(u16, u16)>,
    talk: Rect,
    card: Rect,
    /// With its frame, if there is room for one.
    compose: Rect,
    framed: bool,
    hints: Option<u16>,
}

fn places(app: &App) -> Places {
    let (w, h) = app.size;
    let top = h >= 16;
    let y0 = if top { 3 } else { 0 };
    let hints = (h >= 8).then(|| h - 1);
    let bottom = h - if h >= 24 { 2 } else { hints.is_some() as u16 };
    let across = if w >= 100 { 39 } else { 33 };
    let side = (w >= 72).then(|| Rect::new(0, y0, across, bottom - y0));
    let (x, width) = if side.is_some() { (across + 2, w - across - 3) } else { (0, w) };

    let framed = bottom - y0 >= 6;
    let edge = framed as u16;
    let typed = text::flow(&app.draft().text, compose_width(width, framed)).len() as u16;
    let ch = (typed.clamp(1, (h / 4).max(1)) + 2 * edge).min(bottom - y0);
    let compose = Rect::new(x, bottom - ch, width, ch);

    let head = match compose.y - y0 {
        0..=4 => None,
        5..=11 => Some((y0, 2)),
        _ => Some((y0, TALL)),
    };
    let start = y0 + head.map_or(0, |(_, rows)| rows);
    let room = compose.y - start;
    let gap = (room >= 8) as u16;
    let card = match app.offer() {
        None => 0,
        Some(_) if room >= 9 && width >= 48 => 5,
        Some(_) => room.min(1),
    };
    let inset = (width >= 30) as u16;
    let end = compose.y - gap - card;
    Places {
        top,
        side,
        head,
        talk: Rect::new(x + inset, start, width.saturating_sub(2 * inset), end - start),
        card: Rect::new(x, end, width.min(64), card),
        compose,
        framed,
        hints,
    }
}

fn compose_width(width: u16, framed: bool) -> usize {
    // One column stays free for the cursor after the last letter.
    width.saturating_sub(if framed { 5 } else { 3 }).max(1) as usize
}

/// Rows of the whole conversation in view, and rows there is room for.
pub fn extent(app: &App) -> (usize, usize) {
    let talk = places(app).talk;
    (conversation(app, Theme::Mono, talk.width, usize::MAX).len(), talk.height as usize)
}

// ---- the conversation

/// The conversation's newest rows, at least `need` of them if there are.
fn conversation(app: &App, theme: Theme, width: u16, need: usize) -> Vec<Row> {
    let Some(talk) = app.talk() else { return Vec::new() };
    // Between which two.
    let who = match app.overheard() {
        Some(c) => format!("{} and {}", ours(app, c), app.called(&c.with, &c.with_name)),
        None => app.person().map_or(String::new(), |p| p.name.clone()),
    };
    let newest_mine = talk.msgs.iter().rposition(|m| m.sent && m.kind != "note");
    let mut rows: Vec<Row> = Vec::new();
    if let Some(p) = app.person().filter(|p| app.deaf() && p.agent.as_ref().is_some_and(|a| a.missed().is_some())) {
        let say = format!("Nothing tells {} about new messages. It sees them the next time you use that session; F8 changes that.", p.name);
        rows.push(blank());
        rows.extend(para(&say, width, theme.warn()));
        rows.reverse();
    }
    for i in (0..talk.msgs.len()).rev() {
        if rows.len() >= need {
            break;
        }
        let mut block = message(app, theme, talk, i, width, newest_mine == Some(i));
        // What was just opened arrives from the bottom up.
        let late = 0.012 * rows.len().min(20) as f64;
        let k = app.k(app.opened + late, 0.22).min(app.k(talk.msgs[i].born, 0.35));
        block.iter_mut().for_each(|r| r.k = k);
        rows.extend(block.into_iter().rev());
    }
    if rows.len() < need {
        let first = match (talk.loaded, talk.all, talk.msgs.is_empty()) {
            (true, true, true) if app.overheard().is_some() => format!("Nothing said yet between {who}."),
            (true, true, false) if app.overheard().is_some() => format!("The beginning of what {who} said"),
            (true, true, true) => format!("Say hello to {who}."),
            (true, true, false) => format!("The beginning of your conversation with {who}"),
            _ => "Loading…".into(),
        };
        rows.push(row([(&text::clip(&first, width as usize), theme.dim())]));
    }
    rows.reverse();
    rows
}

fn message(app: &App, theme: Theme, talk: &Talk, i: usize, width: u16, newest_mine: bool) -> Vec<Row> {
    let m = &talk.msgs[i];
    if m.kind == "note" {
        // About them, not from them.
        let said = format!("{}  {}", plain::hhmm(m.ts), m.body);
        return vec![blank(), rule(&text::clip(&said, (width as usize).saturating_sub(6)), width, theme.line(), theme.accent())];
    }
    let before = i.checked_sub(1).map(|j| &talk.msgs[j]);
    // A line about trust says no day, so that has yet to be said.
    let new_day = talk.msgs[..i].iter().rfind(|b| b.kind != "note").is_none_or(|b| local(b.ts).map(|t| t.date_naive()) != local(m.ts).map(|t| t.date_naive()));
    let fresh = talk.fresh.as_ref() == Some(&m.key);
    let mut rows = Vec::new();
    if new_day {
        rows.extend((i > 0).then(blank));
        rows.push(rule(&day(m.ts, app.clock), width, theme.line(), theme.dim()));
    }
    if fresh {
        rows.push(rule("New", width, theme.accent(), theme.accent()));
    }
    if new_day || fresh || before.is_none_or(|b| b.from != m.from || b.to != m.to || m.ts - b.ts > 300.0) {
        rows.push(blank());
        let name = app.called(&m.from, if m.from_name.is_empty() { app.named(&m.from).map_or("", |p| &p.name) } else { &m.from_name });
        let style = if m.mine { theme.strong() } else { theme.person(app.colour(&m.from)) };
        let mut head = row([]);
        if [&m.from, &m.to].iter().any(|a| a.contains('/')) {
            head.parts.push((if m.from.contains('/') { "◆ " } else { "● " }.into(), style));
        }
        head.parts.push((name.to_string(), style));
        head.parts.extend([("  ".into(), theme.text()), (plain::hhmm(m.ts), theme.dim())]);
        rows.push(head);
    }
    match m.kind.as_str() {
        "file" => {
            let name = words(&m.kind, &m.body);
            let arrow = if m.sent { ("↑ ", theme.accent()) } else { ("↓ ", theme.online()) };
            rows.push(row([arrow, (&text::clip(&name, (width as usize).saturating_sub(2)), theme.strong())]));
            let note = match talk.saved.get(&m.key) {
                Some(path) if !m.sent => Some(format!("saved: {}", text::tilde(path))),
                _ if !m.sent && app.offers.iter().any(|o| Some(&o.page) == app.current.as_ref() && o.name == name) => Some("waiting for your answer".into()),
                _ => None,
            };
            rows.extend(note.map(|n| row([("  ", theme.text()), (&text::clip(&n, (width as usize).saturating_sub(2)), theme.dim())])));
        }
        "chat" => rows.extend(rich::rows(&m.body, width as usize, theme.text(), theme).into_iter().map(|parts| Row { parts, k: 1.0 })),
        kind => rows.extend(para(&words(kind, &m.body), width, theme.dim())),
    }
    if m.held {
        let say = format!("Held back: {} talks only to others in its group", app.called(&m.to, &m.to_name));
        rows.extend(para(&say, width, theme.dim()));
    }
    if m.sent && m.kind != "file-declined" {
        mark(app, theme, m, newest_mine, width, &mut rows);
    }
    rows
}

/// Who has to update gossip before they can get what `from` sends `to`.
fn outdated<'a>(app: &'a App, from: &str, to: &str) -> Option<&'a str> {
    let person = app.named(account(to)).filter(|p| p.outdated)?;
    (from.contains('/') || to.contains('/')).then_some(&person.name)
}

/// When a file that waits will be sent.
fn starts(app: &App, from: &str, to: &str, name: &str) -> String {
    match outdated(app, from, to) {
        Some(name) => format!("starts when {name} has updated gossip"),
        None => format!("starts when {name} is online"),
    }
}

/// One mark: on its way. Both: they have it.
fn mark(app: &App, theme: Theme, m: &Msg, newest: bool, width: u16, rows: &mut Vec<Row>) {
    if let Some(why) = &m.failed {
        let last = rows.last_mut().expect("a message has a body");
        let room = (width as usize).saturating_sub(last.parts.iter().map(|(s, _)| text::width(s)).sum::<usize>() + 2);
        last.parts.push((format!("  {}", text::clip(why, room)), theme.warn()));
        return;
    }
    let to = app.named(&m.to).or_else(|| app.named(account(&m.to)));
    // An agent of ours says how far it has read; nobody else does.
    let agent = to.filter(|p| m.mine && p.own).and_then(|p| p.agent.as_ref()).filter(|a| a.behind.is_some());
    let read = agent.map(|a| a.read.filter(|(upto, _)| *upto >= m.seq));
    let at = read.flatten().map(|(_, ts)| ts).filter(|ts| *ts > 0.0);
    let (first, second, note) = if let Some(ts) = at {
        (theme.strong(), theme.accent(), format!("read {}", when(ts, app.clock)))
    } else if read == Some(None) {
        (theme.strong(), theme.accent(), "not read yet".into())
    } else if m.delivered {
        (theme.strong(), theme.accent(), "delivered".to_string())
    } else if let Some(name) = outdated(app, &m.from, &m.to) {
        (theme.strong(), theme.line(), format!("waits until {name} updates gossip"))
    } else if to.is_some_and(|p| p.online) {
        let turn = !app.still && (app.now * 4.0) as u64 % 2 == 1;
        let (a, b) = if turn { (theme.line(), theme.accent()) } else { (theme.strong(), theme.line()) };
        (a, b, "sending".into())
    } else {
        (theme.strong(), theme.line(), format!("waiting for {}", to.map_or(&m.to_name, |p| &p.name)))
    };
    // Without colour, a mark that isn't there yet must not be drawn at all.
    let second_mark = if m.delivered || matches!(theme, Theme::Full { .. }) { logo::SECOND } else { " " };
    let mut parts = vec![(logo::FIRST.to_string(), first), (second_mark.to_string(), second)];
    if newest || read == Some(None) {
        let style = agent.filter(|_| read == Some(None)).map_or(theme.dim(), |a| waits(a, theme));
        parts.push((format!(" {note}"), style));
    }
    let size = |parts: &[(String, Style)]| parts.iter().map(|(s, _)| text::width(s)).sum::<usize>();
    let last = rows.last_mut().expect("a message has a body");
    if size(&last.parts) + 2 + size(&parts) <= width as usize {
        last.parts.push(("  ".into(), theme.text()));
        last.parts.extend(parts);
    } else {
        rows.push(Row { parts, k: 1.0 });
    }
}

fn rule(label: &str, width: u16, line: Style, style: Style) -> Row {
    let side = (width as usize).saturating_sub(text::width(label) + 2);
    let (left, right) = ("─".repeat(side.min(3)), "─".repeat(side.saturating_sub(3)));
    row([(&left, line), (" ", line), (label, style), (" ", line), (&right, line)])
}

// ---- the parts of the screen

/// Draw everything; returns where the cursor belongs.
pub fn draw(app: &App, theme: Theme, buf: &mut Buffer) -> Option<(u16, u16)> {
    let mut pen = Pen { buf, theme };
    let (w, h) = app.size;
    if w == 0 || h == 0 {
        return None;
    }
    if app.splash() {
        splash(app, &mut pen);
        return None;
    }
    let mut cursor = match &app.everyone {
        Some(e) => everyone::draw(app, &mut pen, e),
        None => page(app, &mut pen),
    };
    let appear = app.k(SPLASH, 0.35);
    if appear < 1.0 {
        pen.recede((1.0 - appear) * 1.6);
    }
    if let Some(over) = &app.over {
        let k = app.k(app.over_since, 0.18);
        pen.recede(k);
        // Slows down as it arrives.
        cursor = overlay(app, &mut pen, over, 1.0 - (1.0 - k).powi(3));
    }
    cursor
}

/// The one in view, and who else there is.
fn page(app: &App, pen: &mut Pen) -> Option<(u16, u16)> {
    let theme = pen.theme;
    let p = places(app);
    if p.top {
        header(app, pen);
    }
    if let Some(side) = p.side {
        sidebar(app, pen, side);
    }
    match (app.person(), app.overheard()) {
        (None, None) => {
            let y = p.head.map_or(p.talk.y, |(y, _)| y);
            welcome(app, pen, Rect { y, height: p.compose.y - y, ..p.talk })
        }
        (person, pair) => {
            match (p.head, person, pair) {
                (Some(at), Some(person), _) => heading(app, pen, person, at, p.compose),
                (Some(at), _, Some(pair)) => both(app, pen, pair, at, p.compose),
                _ => {}
            }
            let need = p.talk.height as usize + app.talk().map_or(0, |t| t.up);
            let rows = conversation(app, theme, p.talk.width, need);
            let end = rows.len() - app.talk().map_or(0, |t| t.up).min(rows.len());
            let shown = &rows[end.saturating_sub(p.talk.height as usize)..end];
            let y0 = p.talk.bottom() - shown.len() as u16;
            for (i, r) in shown.iter().enumerate() {
                pen.row(p.talk.x, y0 + i as u16, r, p.talk.width);
            }
            if let Some(o) = app.offer() {
                card(app, pen, o, p.card);
            }
        }
    }
    let cursor = compose(app, pen, &p);
    slash_menu(app, pen, &p);
    toast(app, pen, p.compose);
    if let Some(y) = p.hints {
        hints(app, pen, y);
    }
    cursor
}

/// The marks come in from both sides, and nod in turn while we wait.
fn splash(app: &App, pen: &mut Pen) {
    let (w, h) = app.size;
    let ease = |x: f32| 1.0 - (1.0 - x).powi(3);
    let (first, second) = (ease(app.k(0.0, 0.55)), ease(app.k(0.25, 0.55)));
    let nod = |offset: f64| {
        let t = (app.now - SPLASH - offset).max(0.0) % 0.8 / 0.4;
        if app.still || t >= 1.0 { 0.0 } else { -5.0 * (t * std::f64::consts::PI).sin() as f32 }
    };
    let rows = h.saturating_sub(8).min(14);
    let (ink, accent) = (pen.theme.strong(), pen.theme.accent());
    let y = (h.saturating_sub(rows + 5)) / 2;
    if rows >= 4 {
        let far = w as f32 * 56.0 / (rows as f32 * 2.0);
        let area = Rect::new(0, y, w, rows + 1);
        logo::big(pen.buf, area, rows, (-far * (1.0 - first), nod(0.0)), (far * (1.0 - second), nod(0.4)), ink, accent);
    }
    let y = y + rows + 2;
    pen.put(w.saturating_sub(6) / 2, y, "gossip", ink, 6);
    let note = if app.linked { "Finding your contacts" } else { "Starting up" };
    let style = pen.theme.fade(pen.theme.dim(), app.k(0.8, 0.4));
    pen.put(w.saturating_sub(note.len() as u16) / 2, y + 2, note, style, w);
}

fn header(app: &App, pen: &mut Pen) {
    let (w, t) = (app.size.0, pen.theme);
    let waiting = !app.linked && !app.still;
    let turn = (app.now * 4.0) as u64 % 2 == 1;
    let (ink, accent) = match (waiting, turn) {
        (false, _) => (t.strong(), t.accent()),
        (true, true) => (t.line(), t.accent()),
        (true, false) => (t.strong(), t.line()),
    };
    logo::small(pen.buf, 2, 0, ink, accent);
    let x = pen.put(9, 1, "gossip", t.strong(), 6);
    if !app.linked {
        pen.put(x + 3, 1, "Connection to the background service lost. Trying again.", t.warn(), w.saturating_sub(x + 4));
        return;
    }
    let all = app.people.as_deref().unwrap_or_default();
    if all.is_empty() {
        return;
    }
    let people = all.iter().filter(|p| p.agent.is_none());
    let mut say = format!("{} of {} online", people.clone().filter(|p| p.online).count(), people.count());
    let agents = all.iter().filter(|p| p.own);
    if agents.clone().next().is_some() {
        let on = agents.clone().filter(|p| p.online).count();
        let told: Vec<bool> = agents.filter(|p| p.online).filter_map(|p| p.agent.as_ref()?.listening).collect();
        let (of, what) = if told.is_empty() { (String::new(), "running") } else { (format!("{} of ", told.iter().filter(|t| **t).count()), "listening") };
        say = format!("{of}{on} agent{} {what}, {}", if on == 1 { "" } else { "s" }, say.replace(" online", " people online"));
    }
    pen.end(w.saturating_sub(2), 1, &say, t.dim());
}

fn dot(app: &App, theme: Theme, p: &Person) -> (&'static str, Style) {
    let agent = p.agent.is_some();
    if !p.online {
        return (if agent { "◇" } else { "○" }, theme.dim());
    }
    let glyph = match app.k(p.moved, 0.7) {
        k if k < 0.35 => "∙",
        k if k < 0.7 => if agent { "◈" } else { "◉" },
        _ => if agent { "◆" } else { "●" },
    };
    (glyph, theme.online())
}

/// Which way the last message between an agent of ours and somebody else went.
/// A light runs along it for a while after each.
fn way(app: &App, theme: Theme, c: &Pair) -> Vec<(String, Style)> {
    let out = c.last.from != c.with;
    let ago = app.now - c.wrote;
    let lit = (!app.still && (0.0..TRAFFIC).contains(&ago)).then(|| (ago / 0.16) as usize % 5);
    let glyphs = if out { ["─", "─", "→"] } else { ["←", "─", "─"] };
    let cell = |i: usize| {
        let along = if out { i } else { 2 - i };
        let style = if lit == Some(along) { theme.accent() } else { theme.dim() };
        (glyphs[i].to_string(), style)
    };
    (0..3).map(cell).collect()
}

/// What our agent in a conversation with somebody else is called.
fn ours<'a>(app: &'a App, c: &'a Pair) -> &'a str {
    app.agent_called(&c.ours)
}

fn sidebar(app: &App, pen: &mut Pen, r: Rect) {
    let (t, right) = (pen.theme, r.right() - 2);
    for y in r.y..r.bottom() {
        pen.put(r.right(), y, "│", t.line(), 1);
    }
    let mut y = r.y;
    if !app.offers.is_empty() && r.height >= 14 {
        pen.put(2, y, "Waiting for you", t.strong(), 30);
        y += 1;
        for o in app.offers.iter().take(2) {
            let k = app.k(o.born, 0.35);
            let x = pen.end(right, y, &text::size(o.size), t.fade(t.dim(), k));
            pen.put(2, y, &o.name, t.fade(t.accent(), k), x.saturating_sub(3));
            let whom = if o.for_name.is_empty() { String::new() } else { format!(" for {}", o.for_name) };
            pen.put(2, y + 1, &format!("from {}{whom}", o.from_name), t.fade(t.dim(), k), right - 2);
            y += 2;
        }
        if app.offers.len() > 2 {
            pen.put(2, y, &format!("and {} more", app.offers.len() - 2), t.dim(), 29);
            y += 1;
        }
        y += 1;
    }

    // Files on their way sit at the bottom, if the people leave room.
    let moving: Vec<&Transfer> = app.moving().collect();
    let shown = moving.len().min(2).min((r.bottom().saturating_sub(y + 8) / 4) as usize);
    let mut bottom = r.bottom();
    if shown > 0 {
        bottom -= shown as u16 * 4 + 1;
        let title = if moving.len() > shown { format!("Sending {} files", moving.len()) } else { "Sending".into() };
        pen.put(2, bottom, &title, t.strong(), 29);
        for (i, f) in moving.iter().rev().take(shown).enumerate() {
            transfer(app, pen, f, Rect::new(2, bottom + 1 + 4 * i as u16, right - 2, 3));
        }
    }

    let list = app.entries();
    let title = |i: usize| (i == 0 || list[i].section != list[i - 1].section).then(|| list[i].section.title());
    let nobody = app.people.iter().flatten().all(|p| p.own);
    let titles = (0..list.len()).filter(|i| title(*i).is_some()).count() + 2 * nobody as usize;
    let room = bottom.saturating_sub(y) as usize;
    // With a face each, if they all fit.
    let each = if list.len() * 3 + titles <= room + 1 { 3 } else { 2 };
    let rows = |i: usize| each + title(i).map_or(0, |_| if i > 0 && each == 2 { 2 } else { 1 });
    let at = list.iter().position(|e| Some(e.id) == app.current.as_deref()).unwrap_or(0);
    // As far down as it takes to see the one that is open, and no further.
    let mut from = 0;
    while from < at && (from..=at).map(rows).sum::<usize>() > room {
        from += 1;
    }
    let mut next = from;
    while next < list.len() && (y + rows(next) as u16) <= bottom + (each == 3) as u16 {
        if let Some(title) = title(next) {
            y += (next > 0 && each == 2 && next > from) as u16;
            pen.put(2, y, title, t.strong(), 29);
            y += 1;
        }
        entry(app, pen, &list[next], Rect::new(0, y, right, each as u16), next == at && app.current.is_some());
        y += each as u16;
        next += 1;
    }
    if nobody && y + 1 < bottom {
        pen.put(2, y, "People", t.strong(), 29);
        pen.put(2, y + 1, "Nobody yet", t.dim(), 29);
    }
    if next < list.len() {
        pen.end(right, r.y, &format!("{} more ↓", list.len() - next), t.dim());
    }
}

/// A name; of somebody's agent first whose it is.
fn whose(pen: &mut Pen, (x, y): (u16, u16), name: &str, split: bool, style: Style, end: u16) -> u16 {
    match name.split_once('/').filter(|_| split) {
        Some((owner, name)) => {
            let at = pen.put(x, y, &format!("{owner}/"), pen.theme.dim(), end.saturating_sub(x));
            pen.put(at, y, name, style, end.saturating_sub(at))
        }
        None => pen.put(x, y, name, style, end.saturating_sub(x)),
    }
}

fn entry(app: &App, pen: &mut Pen, e: &Entry, r: Rect, here: bool) {
    match e.pair.filter(|c| !c.ours.is_empty()) {
        Some(c) => overheard(app, pen, c, r),
        None => _ = e.person.map(|p| person(app, pen, p, e.pair.map(|c| &c.last), r)),
    }
    if here {
        pen.tint(Rect::new(1, r.y, r.width, 2), pen.theme.select());
        for y in [r.y, r.y + 1] {
            pen.put(0, y, "▌", pen.theme.accent(), 1);
        }
    }
}

/// An agent of ours and somebody else.
fn overheard(app: &App, pen: &mut Pen, c: &Pair, r: Rect) {
    let (t, y, right) = (pen.theme, r.y, r.width);
    let agent = app.ours(&c.ours);
    let mut x = 2;
    if let (3, Some(p)) = (r.height, agent) {
        let (lines, style) = icon(app, t, p);
        pen.put(2, y, lines[0], style, 4);
        pen.put(2, y + 1, lines[1], style, 4);
        x = 7;
    }
    if let Some(p) = agent {
        let (glyph, style) = dot(app, t, p);
        pen.put(x, y, glyph, style, 1);
    }
    let end = pen.end(right, y, &when(c.last.ts, app.clock), t.dim()).saturating_sub(1);
    let at = pen.put(x + 2, y, ours(app, c), t.text(), end.saturating_sub(x + 2));
    let at = pen.put(at, y, " ⇄ ", t.dim(), end.saturating_sub(at));
    let name = app.called(&c.with, &c.with_name);
    whose(pen, (at, y), name, name == c.with_name && account(&c.with) != app.me, t.text(), end);
    let mut parts = way(app, t, c);
    parts.push((format!(" {}", text::line(&words(&c.last.kind, &c.last.body))), t.dim()));
    pen.row(x + 2, y + 1, &Row { parts, k: app.k(c.wrote, 0.35) }, right.saturating_sub(x + 2));
}

/// For what an agent has not read: one that isn't listening may never.
fn waits(a: &Agent, theme: Theme) -> Style {
    if a.listening == Some(true) { theme.dim() } else { theme.warn() }
}

fn person(app: &App, pen: &mut Pen, p: &Person, last: Option<&Last>, r: Rect) {
    let (t, y, right) = (pen.theme, r.y, r.width);
    let x = if r.height == 3 {
        let (lines, style) = icon(app, t, p);
        pen.put(2, y, lines[0], style, 4);
        pen.put(2, y + 1, lines[1], style, 4);
        7
    } else {
        2
    };
    let (glyph, style) = dot(app, t, p);
    pen.put(x, y, glyph, style, 1);
    let x = x + 2;
    let agent = p.agent.as_ref();
    let end = match agent.and_then(|a| a.listening).filter(|_| p.own && p.online) {
        Some(true) => pen.end(right, y, "listening", t.online()),
        Some(false) => pen.end(right, y, "not listening", t.warn()),
        None => pen.end(right, y, &last.map_or(String::new(), |l| when(l.ts, app.clock)), t.dim()),
    };
    let end = end.saturating_sub(1);
    let style = if p.online || p.unread > 0 { t.strong() } else { t.text() };
    whose(pen, (x, y), &p.name, p.agent.is_some() && p.name == p.real, style, end);

    let badge = (p.unread > 0).then(|| if p.unread > 99 { " 99+ ".into() } else { format!(" {} ", p.unread) });
    let end = right - badge.as_ref().map_or(0, |b| b.len() as u16 + 1);
    let k = app.k(p.wrote, 0.35);
    let missed = agent.and_then(|a| Some((a.missed()?, waits(a, t))));
    let say = match (last, missed) {
        _ if p.turned_away => vec![("hasn't added you back".into(), t.dim())],
        _ if p.undelivered > 0 && p.unread == 0 => vec![(format!("{} not delivered yet", p.undelivered), t.warn())],
        _ if p.online && agent.is_some_and(|a| a.waiting.is_some()) => vec![(waiting(app, p), t.text())],
        (_, Some((n, style))) if p.unread == 0 => vec![(format!("{n} it hasn't read"), style)],
        (Some(l), _) => {
            let mut parts = if l.mine { vec![("You: ".into(), t.dim())] } else { Vec::new() };
            parts.push((text::line(&words(&l.kind, &l.body)), if p.unread > 0 { t.text() } else { t.dim() }));
            parts
        }
        (None, _) => match agent.filter(|a| !a.about.is_empty()) {
            Some(a) => vec![(a.about.clone(), t.dim())],
            None => vec![("no messages yet".into(), t.dim())],
        },
    };
    pen.row(x, y + 1, &Row { parts: say, k }, end.saturating_sub(x));
    if let Some(b) = badge {
        let beat = app.k(p.wrote, 1.0);
        let style = if beat < 1.0 && (beat * 6.0) as u32 % 2 == 1 { t.accent() } else { t.key() };
        pen.end(right, y + 1, &b, style);
    }
}

/// What an agent that is listening listens for.
fn waiting(app: &App, p: &Person) -> String {
    match p.agent.as_ref().and_then(|a| a.waiting.as_deref()).filter(|w| !w.is_empty()) {
        None => "waiting for a message".into(),
        Some(id) if id == app.me => "waiting for you".into(),
        Some(id) => format!("waiting for {}", app.named(id).map_or("somebody", |o| &o.name)),
    }
}

fn transfer(app: &App, pen: &mut Pen, f: &Transfer, r: Rect) {
    let t = pen.theme;
    let by = if f.by.is_empty() { String::new() } else { format!("{}: ", f.by) };
    pen.put(r.x, r.y, &format!("{by}{} to {}", f.name, app.called(&f.to, &f.to_name)), t.text(), r.width);
    let (style, state) = match f.state.as_str() {
        "done" => (t.online(), "✓ sent".to_string()),
        "failed" => (t.warn(), "not sent".into()),
        "sending" => (t.accent(), format!("{}%", (f.shown * 100.0) as u32)),
        _ => (t.dim(), text::line(&f.state)),
    };
    let x = pen.end(r.right(), r.y + 1, &state, if f.state == "sending" { t.text() } else { style });
    pen.bar(r.x, r.y + 1, x.saturating_sub(r.x + 1), f.shown, style);
    let speed = f.speed(app.now).filter(|s| *s > 0);
    let detail = match (f.state.as_str(), speed) {
        ("failed", _) => text::line(&f.error),
        ("done", _) => text::size(f.size),
        ("sending", Some(s)) => format!("{} of {}, {}/s", text::size(f.sent), text::size(f.size), text::size(s)),
        ("sending", None) => format!("{} of {}", text::size(f.sent), text::size(f.size)),
        ("waiting", _) => starts(app, if f.by.is_empty() { "" } else { "/" }, &f.to, app.called(&f.to, &f.to_name)),
        _ => text::size(f.size),
    };
    pen.put(r.x, r.y + 2, &detail, t.dim(), r.width);
}

/// How someone can be reached right now.
fn state(app: &App, p: &Person) -> String {
    let last = |ts: f64| when(ts, app.clock);
    match &p.agent {
        Some(a) if p.own => match a.since {
            _ if !p.online && a.seen > 0.0 => format!("not running, last seen {}", last(a.seen)),
            _ if !p.online => "not running".into(),
            _ if a.waiting.is_some() => waiting(app, p),
            _ if a.listening == Some(true) => "listening".into(),
            _ if a.listening == Some(false) => "not listening".into(),
            Some(since) => format!("running since {}", last(since)),
            None => "running".into(),
        },
        _ if p.turned_away => "hasn't added you back".into(),
        Some(_) => {
            let owner = app.named(account(&p.id)).map_or("somebody", |o| &o.name);
            format!("{owner}'s agent, {}", if p.online { "running" } else { "not running" })
        }
        None => match (p.online, p.path.as_deref(), &p.last) {
            (true, Some("relay"), _) => "online, through a relay".into(),
            (true, ..) => "online, direct".into(),
            (false, _, Some(l)) => format!("offline, last message {}", last(l.ts)),
            (false, ..) => "offline".into(),
        },
    }
}

/// What tells this one from the others.
fn details(app: &App, p: &Person) -> String {
    let mut parts = app.trusted(&p.id, None);
    let Some(a) = &p.agent else {
        let theirs = app.people.iter().flatten().filter(|o| o.agent.is_some() && account(&o.id) == p.id);
        let names: Vec<&str> = theirs.map(|o| o.name.rsplit('/').next().unwrap_or_default()).collect();
        if !names.is_empty() {
            parts.push(format!("agents: {}", names.join(", ")));
        }
        return parts.join("  ·  ");
    };
    if p.own && p.online {
        parts.extend(a.listening.map(|on| if on { "answers by itself" } else { "sees messages only when you use it" }.to_string()));
    }
    parts.push(a.about.clone());
    if p.own {
        parts.push(text::tilde(&a.folder));
        parts.push(format!("{} sent, {} received", a.sent, a.received));
        parts.extend(a.since.filter(|_| a.listening.is_some()).map(|since| format!("running since {}", when(since, app.clock))));
    }
    parts.retain(|s| !s.is_empty());
    parts.join("  ·  ")
}

/// A name, and with a label also their own.
fn named(pen: &mut Pen, x: u16, y: u16, p: &Person, end: u16) -> u16 {
    let x = pen.put(x, y, &p.name, pen.theme.person(p.colour), end.saturating_sub(x));
    if p.name == p.real { x } else { pen.put(x, y, &format!(" ({})", p.real), pen.theme.dim(), end.saturating_sub(x)) }
}

/// The line below a heading. Without a second row of names above it, it says
/// who may give work.
fn below(pen: &mut Pen, (x, right): (u16, u16), (y, rows): (u16, u16), trust: &[String]) {
    let (t, y) = (pen.theme, y + rows - 1);
    pen.put(x, y, &"─".repeat(right.saturating_sub(x) as usize), t.line(), right.saturating_sub(x));
    if rows != TALL && !trust.is_empty() {
        pen.put(x + 2, y, &format!(" {} ", trust.join("  ·  ")), t.accent(), right.saturating_sub(x + 2));
    }
}

fn heading(app: &App, pen: &mut Pen, p: &Person, (y, rows): (u16, u16), over: Rect) {
    let t = pen.theme;
    let (mut x, right) = (over.x + 1, over.right().saturating_sub(1));
    below(pen, (x, right), (y, rows), &app.trusted(&p.id, None));
    if rows == TALL && over.width >= 30 {
        let (lines, style) = icon(app, t, p);
        pen.put(x, y, lines[0], style, 4);
        pen.put(x, y + 1, lines[1], style, 4);
        x += 6;
    }
    let how = text::clip(&state(app, p), (right.saturating_sub(x) as usize * 2 / 3).saturating_sub(2)).to_string();
    let k = app.k(p.moved, 0.5);
    let at = pen.end(right, y, &how, t.fade(t.dim(), k));
    let (glyph, style) = dot(app, t, p);
    pen.put(at.saturating_sub(2), y, glyph, style, 1);
    let end = at.saturating_sub(3);
    let after = named(pen, x, y, p, end);
    if let Some(a) = &p.agent {
        let several = if a.sessions > 1 { format!(", {} sessions", a.sessions) } else { String::new() };
        pen.put(after + 2, y, &format!("{}{several}", a.program), t.dim(), end.saturating_sub(after + 2));
    }
    if rows == TALL {
        pen.put(x, y + 1, &details(app, p), t.dim(), right.saturating_sub(x));
    }
}

/// The heading of a conversation between an agent of ours and somebody else:
/// both, and which way the last message went.
fn both(app: &App, pen: &mut Pen, c: &Pair, (y, rows): (u16, u16), over: Rect) {
    let t = pen.theme;
    let (mut x, right) = (over.x + 1, over.right().saturating_sub(1));
    let (one, two) = (app.ours(&c.ours), app.named(&c.with));
    let trust = app.trusted(&c.with, one.map(|p| &p.id[..]));
    below(pen, (x, right), (y, rows), &trust);
    let mut end = right;
    if rows == TALL && over.width >= 30 {
        for (at, p) in [(x, one), (right.saturating_sub(4), two)] {
            let Some(p) = p else { continue };
            let (lines, style) = icon(app, t, p);
            pen.put(at, y, lines[0], style, 4);
            pen.put(at, y + 1, lines[1], style, 4);
        }
        (x, end) = (x + 6, right.saturating_sub(6));
    }
    let room = |x: u16| end.saturating_sub(x);
    let mut at = pen.put(x, y, ours(app, c), one.map_or(t.dim(), |p| t.person(p.colour)), room(x)) + 1;
    for (s, style) in way(app, t, c) {
        at = pen.put(at, y, &s, style, room(at));
    }
    pen.put(at + 1, y, app.called(&c.with, &c.with_name), two.map_or(t.dim(), |p| t.person(p.colour)), room(at + 1));
    if rows == TALL {
        let is = |p: Option<&Person>| p.map_or("no longer among your contacts".into(), |p| state(app, p));
        for trust in &trust {
            x = pen.put(x, y + 1, trust, t.accent(), room(x));
            x = pen.put(x, y + 1, "  ·  ", t.dim(), room(x));
        }
        pen.put(x, y + 1, &format!("{}  ·  {}", is(one), is(two)), t.dim(), room(x));
    }
}

/// Someone wants to send you a file.
fn card(app: &App, pen: &mut Pen, o: &Offer, r: Rect) {
    let t = pen.theme;
    let k = app.k(o.born, 0.35);
    if r.height < 5 {
        pen.put(r.x, r.y, &format!("{} ({}): F2 save, F3 elsewhere, F4 decline", o.name, text::size(o.size)), t.accent(), r.width);
        return;
    }
    // Twice around the frame, to be noticed without a sound.
    let beat = app.k(o.born, 0.8);
    let edge = if beat < 1.0 && (beat * 4.0) as u32 % 2 == 1 { t.line() } else { t.accent() };
    pen.frame(r, edge);
    let (x, right) = (r.x + 2, r.right() - 2);
    let at = pen.end(right, r.y + 1, &text::size(o.size), t.fade(t.dim(), k));
    pen.put(x, r.y + 1, &o.name, t.fade(t.strong(), k), at.saturating_sub(x + 2));
    let others = app.offers.iter().filter(|other| other.page == o.page).count() - 1;
    let more = if others > 0 { format!(" {others} more after this.") } else { String::new() };
    let whom = if o.for_name.is_empty() { "Arrived, and".into() } else { format!("For {},", o.for_name) };
    pen.put(x, r.y + 2, &format!("{whom} not saved until you say so.{more}"), t.fade(t.dim(), k), right.saturating_sub(x));
    let mut at = x;
    for (key, label) in [(" F2 ", "Save"), (" F3 ", "Save elsewhere"), (" F4 ", "Decline")] {
        at = pen.put(at, r.y + 3, key, t.key(), right.saturating_sub(at));
        at = pen.put(at + 1, r.y + 3, label, t.text(), right.saturating_sub(at + 1)) + 2;
    }
}

/// Nobody is chosen: usually because there is nobody yet.
fn welcome(app: &App, pen: &mut Pen, r: Rect) {
    let t = pen.theme;
    let mut rows = Vec::new();
    if app.people.as_ref().is_some_and(|p| !p.is_empty()) {
        rows.push(row([("Ctrl+K", t.strong()), (" finds someone to talk to.", t.dim())]));
    } else {
        rows.push(row([("Welcome to gossip", t.strong())]));
        rows.push(blank());
        rows.extend(para("Two people can write to each other once each has added the other's ticket.", r.width, t.text()));
        rows.push(blank());
        rows.push(row([("1  ", t.accent()), ("Send them your ticket: ", t.text()), ("Ctrl+T", t.strong()), (" copies it.", t.text())]));
        match &app.ticket {
            Some((ticket, _)) => rows.extend(pieces(ticket, r.width, t.dim())),
            None => rows.push(row([("   Getting your ticket…", t.dim())])),
        }
        rows.push(blank());
        rows.push(row([("2  ", t.accent()), ("Add theirs: ", t.text()), ("Ctrl+N", t.strong()), (", or paste it here.", t.text())]));
        rows.extend(app.ticket.iter().filter_map(|(_, w)| w.as_deref()).flat_map(|w| {
            std::iter::once(blank()).chain(para(w, r.width, t.warn()))
        }));
    }
    let logo = r.height.saturating_sub(rows.len() as u16 + 4).min(8);
    let mut y = r.y + r.height.saturating_sub(rows.len() as u16 + if logo >= 4 { logo + 2 } else { 0 }) / 2;
    if logo >= 4 {
        let area = Rect::new(r.x, y, (logo * 3).min(r.width), logo);
        logo::big(pen.buf, area, logo, (0.0, 0.0), (0.0, 0.0), t.strong(), t.accent());
        y += logo + 2;
    }
    for (i, line) in rows.iter().take((r.bottom().saturating_sub(y)) as usize).enumerate() {
        pen.row(r.x, y + i as u16, line, r.width);
    }
}

fn compose(app: &App, pen: &mut Pen, p: &Places) -> Option<(u16, u16)> {
    let (t, r) = (pen.theme, p.compose);
    let edge = p.framed as u16;
    let draft = app.draft();
    if p.framed {
        pen.frame(r, if draft.text.is_empty() { t.line() } else { t.accent() });
        // Not one of the two who can be seen talking, perhaps: say who.
        if let Some(p) = app.overheard().and_then(|_| app.writes_to()) {
            pen.put(r.x + 2, r.y, &format!(" To {} ", p.name), t.strong(), r.width.saturating_sub(4) / 2);
        }
        if let Some((what, key)) = elsewhere(app) {
            let what = text::clip(&what, (r.width as usize).saturating_sub(key.len() + 8));
            let w = (text::width(&what) + key.len() + 3) as u16;
            let x = pen.put(r.right().saturating_sub(w + 2), r.y, &format!(" {what} "), t.accent(), w);
            pen.put(x, r.y, &format!("{key} "), t.dim(), key.len() as u16 + 1);
        }
    }
    let (x, width) = (r.x + edge * 2, compose_width(r.width, p.framed));
    let rows = text::flow(&draft.text, width);
    let on = rows.iter().rposition(|row| row.start <= draft.at).unwrap_or(0);
    let height = (r.height - 2 * edge) as usize;
    let from = (on + 1).saturating_sub(height);
    for (i, row) in rows.iter().skip(from).take(height).enumerate() {
        pen.put(x, r.y + edge + i as u16, &draft.text[row.clone()], t.text(), width as u16);
    }
    if draft.text.is_empty() {
        let hint = match app.writes_to() {
            Some(p) => format!("Message {}", p.name),
            None => "Paste a ticket, or type / for commands".into(),
        };
        pen.put(x + 1, r.y + edge, &hint, t.dim(), width as u16);
    }
    let column = text::width(&draft.text[rows[on].start..draft.at]).min(width) as u16;
    Some(((x + column).min(app.size.0 - 1), r.y + edge + (on - from) as u16))
}

/// What is new in other conversations, and the key that goes there.
fn elsewhere(app: &App) -> Option<(String, &'static str)> {
    // Between two agents of ours Tab chooses the one to write to.
    let ours = app.overheard().is_some_and(|c| account(&c.with) == app.me);
    let see = |tab| if ours { "Ctrl+K finds them" } else { tab };
    let away = |id: &String| Some(id) != app.current.as_ref();
    if let Some(t) = app.talk().filter(|t| t.up > 0) {
        let new = app.person().map_or(0, |p| p.unread);
        let what = if new > 0 { format!("{new} new below") } else { format!("{} lines up", t.up) };
        return Some((what, "Esc goes down"));
    }
    if let Some(o) = app.offers.iter().find(|o| away(&o.page)) {
        let whom = if o.for_name.is_empty() { "you" } else { &o.for_name };
        return Some((format!("{} sent {whom} a file", o.from_name), see("Tab to see it")));
    }
    let mut new = app.people.iter().flatten().filter(|p| p.unread > 0 && away(&p.id));
    let first = new.next()?;
    let what = match new.count() {
        0 => format!("{} wrote to you", first.name),
        n => format!("{} and {n} more wrote to you", first.name),
    };
    Some((what, see("Tab to read")))
}

/// The part of a list of `n` that keeps `pick` in view.
fn window(n: usize, pick: usize, height: usize) -> std::ops::Range<usize> {
    let from = (pick + 1).saturating_sub(height).min(n.saturating_sub(height));
    from..(from + height).min(n)
}

fn slash_menu(app: &App, pen: &mut Pen, p: &Places) {
    let list = app.slashes();
    let height = list.len().min(8).min(p.compose.y.saturating_sub(2) as usize);
    if height == 0 {
        return;
    }
    let t = pen.theme;
    let r = Rect::new(p.compose.x, p.compose.y - height as u16 - 2, p.compose.width.min(66), height as u16 + 2);
    pen.clear(r);
    pen.frame(r, t.line());
    for (i, at) in window(list.len(), app.slash, height).enumerate() {
        let (name, args, what) = list[at];
        let y = r.y + 1 + i as u16;
        let x = pen.put(r.x + 2, y, name, t.strong(), r.width.saturating_sub(4));
        pen.put(x + 1, y, args, t.dim(), r.right().saturating_sub(x + 3));
        let x = r.x + 29;
        pen.put(x, y, what, t.dim(), r.right().saturating_sub(x + 1));
        chosen(pen, r, y, at == app.slash);
    }
}

fn chosen(pen: &mut Pen, r: Rect, y: u16, yes: bool) {
    if yes {
        pen.tint(Rect::new(r.x + 1, y, r.width.saturating_sub(2), 1), pen.theme.select());
        pen.put(r.x, y, "▌", pen.theme.accent(), 1);
    }
}

fn toast(app: &App, pen: &mut Pen, under: Rect) {
    let Some(toast) = &app.toast else { return };
    let t = pen.theme;
    let width = under.width.saturating_sub(4).max(1);
    let rows = text::wrap(&toast.text, width as usize);
    let n = rows.len().min(4).min(under.y as usize) as u16;
    let k = app.k(toast.born, 0.25).min(app.k(app.now - (toast.until - app.now), 0.25).max(0.0));
    let style = if toast.bad { t.warn() } else { t.text() };
    let y0 = under.y - n;
    pen.clear(Rect::new(under.x, y0, under.width, n));
    for (i, line) in rows.iter().take(n as usize).enumerate() {
        let y = y0 + i as u16;
        pen.put(under.x + 1, y, "▌", t.fade(if toast.bad { t.warn() } else { t.accent() }, k), 1);
        pen.put(under.x + 3, y, line, t.fade(style, k), width);
    }
}

/// The keys that matter now: where each is on the last row, and what it does.
fn keys(app: &App) -> Vec<(u16, &'static str, &'static str)> {
    let list: &[(&str, &str)] = if !app.slashes().is_empty() {
        &[("↑ ↓", "choose"), ("Tab", "fill in"), ("Enter", "run")]
    } else if let Some(f) = app.files() {
        match (&f.form, f.offer(), &f.look) {
            (Some(form), ..) if form.packing.is_some() => &[("Esc", "don't send it")],
            (Some(form), ..) if form.folder() => &[("Tab", "next line"), ("Space", "change"), ("Enter", if form.package { "pack and send" } else { "send" }), ("Esc", "back")],
            (Some(_), ..) => &[("Tab", "next line"), ("Enter", "send"), ("Esc", "back")],
            (_, Some(o), _) if o.package => &[("F2", "save"), ("F3", "save and unpack"), ("F4", "decline"), ("F5", "always unpack"), ("Esc", "later")],
            (_, Some(_), _) => &[("F2", "save"), ("F4", "decline"), ("Esc", "later")],
            (_, _, Some(_)) => &[("o", "open where it is"), ("p", "pause"), ("x", "stop"), ("Esc", "back to all"), ("F1", "help")],
            _ => &[("s", "send files"), ("Enter", "look inside"), ("p", "pause"), ("x", "stop"), ("F6", "messages"), ("← → Space", "choose"), ("F1", "help"), ("F5", "always unpack")],
        }
    } else if let Some(e) = &app.everyone {
        match (e.writing, e.tank.chosen.is_empty()) {
            (true, _) => &[("Enter", "send to each"), ("F7", "group"), ("F8", "label"), ("F9", "colour"), ("Esc", "choose others"), ("F1", "help")],
            (_, false) => &[("Enter", "write"), ("← → Space", "choose"), ("g", "group"), ("l", "label"), ("c", "colour"), ("a", "all"), ("Esc", "let go"), ("F1", "help")],
            _ => &[("← → Space", "choose"), ("Enter", "open"), ("F6", "files"), ("g", "group"), ("l", "label"), ("c", "colour"), ("a", "all"), ("Esc", "back"), ("F1", "help")],
        }
    } else if app.offer().is_some() {
        &[("F2", "save"), ("F3", "save elsewhere"), ("F4", "decline"), ("Ctrl+K", "find"), ("F1", "help")]
    } else if let Some(c) = app.overheard() {
        match account(&c.with) == app.me {
            true => &[("Tab", "write to the other"), ("F5", "trust"), ("F6", "everyone"), ("Ctrl+K", "find"), ("Alt+↑ ↓", "next to this one"), ("F1", "help")],
            false => &[("Tab", "next unread"), ("F5", "trust"), ("F6", "everyone"), ("Ctrl+K", "find"), ("Alt+↑ ↓", "next to this one"), ("F1", "help")],
        }
    } else if app.talk().is_some_and(|t| t.msgs.iter().rev().take(3).any(|m| m.body.contains("```"))) {
        &[("Ctrl+Y", "copy the code"), ("Tab", "next unread"), ("F6", "everyone"), ("Ctrl+K", "find"), ("F1", "help")]
    } else if app.person().is_none() {
        &[("Ctrl+T", "my ticket"), ("Ctrl+N", "add someone"), ("Ctrl+K", "find"), ("F1", "help")]
    } else if app.deaf() {
        &[("F8", "make it listen"), ("Tab", "next unread"), ("F5", "trust"), ("F6", "everyone"), ("Ctrl+K", "find"), ("F1", "help")]
    } else if app.person().is_some_and(|p| p.own) {
        &[("Tab", "next unread"), ("F5", "trust"), ("F6", "everyone"), ("Ctrl+K", "find"), ("Alt+↑ ↓", "next to this one"), ("Ctrl+T", "my ticket"), ("F1", "help")]
    } else {
        &[("Tab", "next unread"), ("F6", "everyone"), ("Ctrl+K", "find"), ("Ctrl+O", "send a file"), ("Ctrl+T", "my ticket"), ("F1", "help")]
    };
    let w = app.size.0;
    let mut x = if w >= 72 { 2 } else { 0 };
    let mut keys = Vec::new();
    let file = app.files().map(|f| f.at_hand());
    for (key, what) in list {
        let what = match (*key, file) {
            ("p" | "x", Some(f)) if !f.is_some_and(|f| f.ours_to_stop()) => continue,
            ("o", Some(f)) if !f.is_some_and(|f| !f.paths.is_empty() && !f.gone) => continue,
            ("p", Some(Some(f))) if f.state == "paused" => &"go on",
            ("F5", Some(_)) if app.files().is_some_and(|f| f.offer().is_none()) => match app.device() {
                Some(p) if p.unpacks => &"don't unpack",
                Some(_) => what,
                None => continue,
            },
            _ => what,
        };
        let end = x + (text::width(key) + 1 + what.len()) as u16;
        if end > w {
            break;
        }
        keys.push((x, *key, *what));
        x = end + 3;
    }
    keys
}

fn hints(app: &App, pen: &mut Pen, y: u16) {
    for (x, key, what) in keys(app) {
        let x = pen.put(x, y, key, pen.theme.strong(), app.size.0) + 1;
        pen.put(x, y, what, pen.theme.dim(), app.size.0);
    }
}

/// The key that is named at `column` of the last row.
pub fn key_at(app: &App, column: u16) -> Option<&'static str> {
    keys(app).into_iter().find(|(x, key, what)| (*x..*x + (text::width(key) + 1 + what.len()) as u16).contains(&column)).map(|(_, key, _)| key)
}

// ---- over the conversation

/// Where a box for `rows` goes. It hangs from where its full size will
/// start, so nothing jumps while it grows.
fn panel_at(app: &App, width: u16, rows: usize, grown: f32) -> Rect {
    let (w, h) = app.size;
    let width = width.min(w);
    let full = (rows as u16).saturating_add(2).min(h);
    let height = ((full as f32 * grown).round() as u16).clamp(3.min(full), full);
    Rect::new((w - width) / 2, (h - full) / 3, width, height)
}

/// A box in the middle, `grown` of its full height; returns its inside.
fn panel(app: &App, pen: &mut Pen, width: u16, rows: usize, grown: f32, hint: &str) -> Rect {
    let r = panel_at(app, width, rows, grown);
    let (width, height) = (r.width, r.height);
    pen.clear(r);
    pen.frame(r, pen.theme.accent());
    if width as usize > hint.len() + 5 && grown >= 1.0 && height > 2 {
        pen.put(r.x + 2, r.bottom() - 1, &format!(" {hint} "), pen.theme.dim(), width - 4);
    }
    Rect::new(r.x + 2, r.y + 1, width.saturating_sub(4), height.saturating_sub(2))
}

/// The part of a one-line field that shows the cursor, and its column.
fn field(edit: &Edit, width: usize) -> (String, u16) {
    let one = |s: &str| s.replace('\n', " ");
    let before = one(&edit.text[..edit.at]);
    let mut from = 0;
    let mut used = text::width(&before);
    for g in before.graphemes(true) {
        if used < width.max(1) {
            break;
        }
        used -= g.width();
        from += g.len();
    }
    (format!("{}{}", &before[from..], one(&edit.text[edit.at..])), used as u16)
}

fn overlay(app: &App, pen: &mut Pen, over: &Over, grown: f32) -> Option<(u16, u16)> {
    let t = pen.theme;
    let (w, h) = app.size;
    match over {
        Over::Page { page, up } => {
            let rows = page_height(app, *page);
            if matches!(page, Page::Ticket | Page::Agent | Page::Listen) {
                // Nothing beside it, so that the mouse selects only that.
                pen.clear(Rect { x: 0, width: w, ..panel_at(app, page_width(app), rows, grown) });
            }
            let r = panel(app, pen, page_width(app), rows, grown, "Any key closes, ↑ ↓ scroll");
            for (i, line) in page_rows(app, t, *page, r.width).iter().skip(*up).take(r.height as usize).enumerate() {
                pen.row(r.x, r.y + i as u16, line, r.width);
            }
            None
        }
        Over::Find { edit, pick } => {
            let list = app.choices(&edit.text);
            let height = list.len().clamp(1, 12).min(h.saturating_sub(5).max(1) as usize);
            let r = panel(app, pen, 64, height + 2, grown, "Enter opens, Esc closes");
            let cursor = input(pen, r, edit, "Find a person or something to do");
            let q = edit.text.trim().to_lowercase();
            if list.is_empty() {
                pen.put(r.x, r.y + 2, "Nothing by that name", t.dim(), if r.height > 2 { r.width } else { 0 });
            }
            for (i, at) in window(list.len(), *pick, height).enumerate().take(r.height.saturating_sub(2) as usize) {
                let (c, y) = (&list[at], r.y + 2 + i as u16);
                offer(pen, r, y, c, &q, at == *pick);
            }
            cursor
        }
        Over::Pick { title, list, pick } => {
            let height = list.len().min(h.saturating_sub(5).max(1) as usize);
            let r = panel(app, pen, 58, height + 2, grown, "Enter chooses, Esc closes");
            pen.put(r.x, r.y, title, t.strong(), if r.height > 0 { r.width } else { 0 });
            for (i, at) in window(list.len(), *pick, height).enumerate().take(r.height.saturating_sub(2) as usize) {
                offer(pen, r, r.y + 2 + i as u16, &list[at], "", at == *pick);
            }
            None
        }
        Over::Trust { agent, id, until, pick } => {
            let (title, about, list) = app.trust_panel(agent, id, *until);
            let width = w.min(64);
            let mut rows: Vec<Row> = para(&title, width.saturating_sub(4), t.strong()).collect();
            // First what can be done, if the window is small.
            if h as usize > list.len() + 9 {
                rows.extend(para(&about, width.saturating_sub(4), t.dim()));
            }
            rows.push(blank());
            let r = panel(app, pen, width, rows.len() + list.len(), grown, "Enter chooses, Esc closes");
            for (i, line) in rows.iter().take(r.height as usize).enumerate() {
                pen.row(r.x, r.y + i as u16, line, r.width);
            }
            let room = (r.height as usize).saturating_sub(rows.len());
            let pick = (*pick).min(list.len() - 1);
            for (i, at) in window(list.len(), pick, room).enumerate() {
                offer(pen, r, r.y + (rows.len() + i) as u16, &list[at], "", at == pick);
            }
            None
        }
        Over::Ask { what, edit, pick, pasted } => {
            let list = if what.takes_path() { paths::complete(&edit.text) } else { Vec::new() };
            let (title, about) = asking(app, what);
            let width = w.min(72);
            let about: Vec<Row> = para(&about, width.saturating_sub(4), t.dim()).collect();
            let height = list.len().min(8).min(h.saturating_sub(about.len() as u16 + 7) as usize);
            let hint = match (pasted, what.takes_path()) {
                (true, _) => "Enter sends, Esc puts it in your message",
                (_, true) => "Tab completes, ↑ ↓ choose, Enter confirms, Esc cancels",
                _ => "Enter confirms, Esc cancels",
            };
            let hint = if *pasted && *what == What::Ticket { "Enter adds them, Esc puts it in your message" } else { hint };
            let r = panel(app, pen, width, about.len() + 3 + if height > 0 { height + 1 } else { 0 }, grown, hint);
            let mut rows = vec![row([(&title, t.strong())])];
            rows.extend(about);
            for (i, line) in rows.iter().take(r.height as usize).enumerate() {
                pen.row(r.x, r.y + i as u16, line, r.width);
            }
            let y = r.y + rows.len() as u16;
            if y + 1 >= r.bottom() {
                return (r.height > 0).then(|| input(pen, Rect { y: r.bottom() - 1, height: 1, ..r }, edit, "")).flatten();
            }
            let cursor = input(pen, Rect { y: y + 1, height: r.bottom() - y - 1, ..r }, edit, "");
            for (i, at) in window(list.len(), pick.unwrap_or(0), height).enumerate() {
                let (e, y) = (&list[at], y + 3 + i as u16);
                if y >= r.bottom() {
                    break;
                }
                let note = if e.dir { "folder".into() } else { text::size(e.size) };
                let end = pen.end(r.right(), y, &note, t.dim());
                let slash = if e.dir { "/" } else { "" };
                pen.put(r.x, y, &format!("{}{slash}", text::line(&e.name)), t.text(), end.saturating_sub(r.x + 2));
                chosen(pen, Rect::new(r.x - 2, y, r.width + 4, 1), y, Some(at) == *pick);
            }
            cursor
        }
    }
}

fn input(pen: &mut Pen, r: Rect, edit: &Edit, hint: &str) -> Option<(u16, u16)> {
    if r.height == 0 || r.width == 0 {
        return None;
    }
    let t = pen.theme;
    let (shown, column) = field(edit, r.width.saturating_sub(2) as usize);
    let x = pen.put(r.x, r.y, "› ", t.accent(), 2);
    pen.put(x, r.y, &shown, t.text(), r.right().saturating_sub(x));
    if edit.text.is_empty() {
        pen.put(x, r.y, hint, t.dim(), r.right().saturating_sub(x));
    }
    if r.height > 1 {
        pen.put(r.x, r.y + 1, &"─".repeat(r.width as usize), t.line(), r.width);
    }
    Some(((x + column).min(r.right().saturating_sub(1)), r.y))
}

/// One of several things to choose from, with what was typed lit up.
fn offer(pen: &mut Pen, r: Rect, y: u16, c: &Choice, q: &str, picked: bool) {
    let t = pen.theme;
    let (glyph, style) = match (c.who, c.colour) {
        (_, Some(n)) => ("●", t.person(n)),
        (Some((false, true)), _) => ("●", t.online()),
        (Some((false, false)), _) => ("○", t.dim()),
        (Some((true, true)), _) => ("◆", t.online()),
        (Some((true, false)), _) => ("◇", t.dim()),
        (None, None) => ("›", t.accent()),
    };
    pen.put(r.x, y, glyph, style, 1);
    let end = pen.end(r.right(), y, &c.note, t.dim());
    let room = end.saturating_sub(r.x + 4);
    let x = r.x + 2;
    let after = pen.put(x, y, &c.name, t.strong(), room);
    if !c.also.is_empty() && c.also != c.name {
        pen.put(after, y, &format!(" ({})", c.also), t.dim(), end.saturating_sub(after + 2));
    }
    // Show why it is on the list.
    let lower = c.name.to_lowercase();
    if let Some(i) = lower.find(q).filter(|_| !q.is_empty() && lower.len() == c.name.len()) {
        if let (Some(before), Some(hit)) = (c.name.get(..i), c.name.get(i..i + q.len())) {
            let skip = text::width(before) as u16;
            pen.put(x + skip, y, hit, t.accent(), room.saturating_sub(skip + 1));
        }
    }
    chosen(pen, Rect::new(r.x - 2, y, r.width + 4, 1), y, picked);
}

fn asking(app: &App, what: &What) -> (String, String) {
    let name = |id: &str| app.named(id).map_or("them".to_string(), |p| p.name.clone());
    let (title, about) = match what {
        What::Ticket => ("Add someone".into(), "Paste the ticket they sent you. They need yours as well: Ctrl+T."),
        What::Name { .. } => ("What do you call them?".into(), "Only you see this. Leave it empty to use the name they chose."),
        What::SendFile { to } => (format!("Send {} a file or folder", name(to)), "Type where it is, or drop it on this window."),
        What::SaveOffer { id } => {
            let file = app.offers.iter().find(|o| o.id == *id).map_or("the file", |o| &o.name);
            (format!("Save {file} in which folder?"), "A folder that doesn't exist yet is made for you.")
        }
        What::Downloads => ("Save received files in which folder?".into(), "A folder that doesn't exist yet is made for you."),
        What::Backup => ("Back up your profile to which file?".into(), "It holds your identity and all your messages, so keep it private."),
        What::Remove { id } if account(id) == app.me => (format!("Forget {}?", name(id)), "Type its name to confirm. It is back as soon as it runs again, with all it said."),
        What::Remove { id } => (format!("Remove {}?", name(id)), "Type their name to confirm. Your history with them is kept."),
        What::Group { ids } => {
            let names: Vec<String> = app.groups.iter().map(|g| g.name.clone()).collect();
            let about = match names.is_empty() {
                true => "Name the group. Only you see it.".into(),
                false => format!("Name the group, or add to one you have: {}.", crate::app::join(&names, 100)),
            };
            return (format!("Put {} together", app.names(ids, 40)), about);
        }
        What::Rename { group } => (format!("Another name for {group}"), "Only you see it."),
        What::Trust { agent, id, .. } => (format!("How long may {} give {} work?", app.exactly(id, id), app.agent_exactly(agent)), "Like 30m, 2h or 1d; 30 days at most."),
        What::Label { id } => (format!("What do you call {}?", name(id)), "Only you see this. Leave it empty for the name they have."),
    };
    (title, about.into())
}

fn page_width(app: &App) -> u16 {
    app.size.0.min(76)
}

fn page_height(app: &App, page: Page) -> usize {
    page_rows(app, Theme::Mono, page, page_width(app).saturating_sub(4)).len()
}

/// Rows of `page` that don't fit on the screen.
pub fn page_overflow(app: &App, page: Page) -> usize {
    page_height(app, page).saturating_sub(app.size.1.saturating_sub(2) as usize)
}

/// Once on each computer: has Claude Code run `gossip-mcp listen` beside its
/// sessions.
pub const PLUGIN: &str = "claude plugin install gossip --marketplace yelobat/gossip";

fn copied(app: &App) -> &'static str {
    match app.copied {
        Some(false) => "Could not copy it: select it with the mouse instead.",
        _ => "Copied, if your terminal allows it. If not, select it with the mouse.",
    }
}

fn page_rows(app: &App, t: Theme, page: Page, width: u16) -> Vec<Row> {
    let mut rows = Vec::new();
    match page {
        Page::Ticket => {
            rows.push(row([("Your ticket", t.strong())]));
            rows.extend(para("Send it to someone you want to talk to, and add theirs with Ctrl+N. You can write to each other once both of you have done that.", width, t.dim()));
            rows.push(blank());
            let Some((ticket, warning)) = &app.ticket else {
                rows.push(row([("Getting your ticket…", t.dim())]));
                return rows;
            };
            rows.extend(pieces(ticket, width, t.accent()));
            rows.push(blank());
            let copied = match app.copied {
                Some(true) => "Copied. Paste it wherever you talk to them.",
                Some(false) => "Could not copy it: select it with the mouse instead.",
                None => "Copied, if your terminal allows it. If not, select it with the mouse.",
            };
            rows.extend(para(copied, width, t.text()));
            if let Some(w) = warning {
                rows.push(blank());
                rows.extend(para(w, width, t.warn()));
            }
        }
        Page::Listen => {
            rows.push(row([("Make agents answer by themselves", t.strong())]));
            rows.extend(para("Do this once on this computer. From then on, messages wake every Claude Code session here that uses gossip, also one that you resume.", width, t.dim()));
            rows.push(blank());
            rows.extend(pieces(PLUGIN, width, t.accent()));
            rows.push(blank());
            rows.extend(para(copied(app), width, t.text()));
            if let Some(dir) = &app.mcp_missing {
                let to = if dir.is_empty() { "the folder it is in".into() } else { text::tilde(dir) };
                rows.push(blank());
                rows.extend(para(&format!("It runs gossip-mcp, which isn't on your PATH now. Add {to} to it first."), width, t.warn()));
            }
            rows.push(blank());
            rows.extend(para("Then start the session again. What you wrote waits for it.", width, t.text()));
        }
        Page::Agent => {
            rows.push(row([("Add an agent", t.strong())]));
            rows.extend(para("Run this in the folder where it works. Claude Code sessions there then write from your account, under the name of that folder, and everything they say and hear is shown here.", width, t.dim()));
            rows.push(blank());
            rows.extend(pieces(&app.agent_command, width, t.accent()));
            rows.push(blank());
            rows.extend(para(copied(app), width, t.text()));
            rows.push(blank());
            for (what, why) in [("--name reviewer", "calls it something else"), ("--about \"the api\"", "says what it does, here and to your contacts")] {
                rows.push(row([(&format!("{what:<20}"), t.accent()), (why, t.text())]));
            }
            rows.push(blank());
            rows.extend(para("So that messages wake it, also run this, once on this computer:", width, t.text()));
            rows.extend(pieces(PLUGIN, width, t.accent()));
        }
        Page::Help => {
            rows.push(row([("Keys", t.strong())]));
            for (key, what) in KEYS {
                rows.push(row([(&format!("{key:<18}"), t.accent()), (what, t.text())]));
            }
            rows.push(blank());
            rows.push(row([("Who is who", t.strong())]));
            rows.push(row([("●", t.online()), (&" ".repeat(17), t.text()), ("a person", t.text())]));
            rows.push(row([("◆", t.online()), (&" ".repeat(17), t.text()), ("an agent, running; ◇ not running", t.text())]));
            rows.push(blank());
            rows.push(row([("After your messages", t.strong())]));
            rows.push(row([(logo::FIRST, t.strong()), (&" ".repeat(17), t.text()), ("on its way", t.text())]));
            rows.push(row([(logo::FIRST, t.strong()), (logo::SECOND, t.accent()), (&" ".repeat(16), t.text()), ("delivered", t.text())]));
            rows.push(blank());
            rows.push(row([("Commands", t.strong())]));
            for (name, args, what) in COMMANDS {
                rows.push(row([(&format!("{:<27}", format!("{name} {args}")), t.accent()), (what, t.text())]));
            }
        }
    }
    rows
}

const KEYS: &[(&str, &str)] = &[
    ("Tab", "go to the next one with something new"),
    ("Ctrl+K", "find anyone, or anything you can do"),
    ("F6", "everyone: who talks to whom, and telling several"),
    ("F6 again", "files: how far they are, and sending more"),
    ("F7, F8, F9", "there: group those you chose, label, colour"),
    ("Alt+↑, Alt+↓", "the one above or below"),
    ("Enter", "send; Alt+Enter starts a new line"),
    ("↑ ↓ PgUp PgDn", "read back, or use the mouse wheel; Esc returns"),
    ("Ctrl+O", "send a file, or drop one on the window"),
    ("F2, F3, F4", "a file for you: save, save elsewhere, decline"),
    ("Ctrl+Y", "copy the last code or link; again: the one before"),
    ("F5", "let someone give an agent of yours work, for a while"),
    ("F8", "make an agent answer by itself, if it doesn't"),
    ("F5 with the files", "unpack packages from this device, or not"),
    ("Ctrl+N", "add someone"),
    ("Ctrl+T", "show and copy your ticket"),
    ("Ctrl+Q", "close; agents that run keep their connection"),
];
