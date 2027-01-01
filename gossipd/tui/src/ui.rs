//! Draws what the app knows. Reads the state, changes nothing.

use std::cell::RefCell;
use std::rc::Rc;

use chrono::{DateTime, Datelike, Local, TimeZone};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{about_approving, account, join, words, Answer, App, Choice, Did, Form, Over, Page, Person, Session, Talk, What, COMMANDS, VIEW};
use crate::edit::Edit;
use crate::page::{fate, state, Ink, Line, On, FEW};
use crate::theme::Theme;
use crate::{paths, plain, rich, text};

// ---- time in words

pub fn local(ts: f64) -> Option<DateTime<Local>> {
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
            at = self.put(at, y, s, *style, (x + max).saturating_sub(at));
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

}

/// A line of text in several styles.
#[derive(Clone)]
struct Row {
    parts: Vec<(String, Style)>,
}

fn row<const N: usize>(parts: [(&str, Style); N]) -> Row {
    Row { parts: parts.into_iter().map(|(s, st)| (s.to_string(), st)).collect() }
}

fn blank() -> Row {
    row([])
}

/// Paragraphs as rows.
fn para(s: &str, width: u16, style: Style) -> impl Iterator<Item = Row> {
    text::wrap(s, width as usize).into_iter().map(move |l| row([(&l, style)]))
}

/// One long word, as full rows.
fn pieces(s: &str, width: u16, style: Style) -> impl Iterator<Item = Row> {
    let all: Vec<char> = s.chars().collect();
    all.chunks(width.max(1) as usize).map(|c| row([(&c.iter().collect::<String>(), style)])).collect::<Vec<_>>().into_iter()
}

// ---- where a conversation goes

struct Places {
    /// How many rows the heading has.
    head: u16,
    talk: Rect,
    /// Where a file that waits for an answer is named.
    offer: Option<u16>,
    /// With a line above it, if there is room for one.
    compose: Rect,
    ruled: bool,
}

/// Longer lines than this are hard to read.
const LONG: u16 = 110;

/// In the rows above `bottom`; nothing is written while something is asked.
fn places(app: &App, bottom: u16, writing: bool) -> Places {
    let (w, h) = app.size;
    let ruled = writing && bottom >= 6;
    let typed = text::flow(&app.draft().text, compose_width(w)).len() as u16;
    let rows = if writing { (typed.clamp(1, (h / 4).max(1)) + ruled as u16).min(bottom) } else { 0 };
    let compose = Rect::new(0, bottom - rows, w, rows);
    let head = match compose.y {
        0..=4 => 0,
        5..=11 => 1,
        _ => 3,
    };
    let offer = app.offer().filter(|_| compose.y > head).map(|_| compose.y - 1);
    let inset = (w >= 30) as u16 * 2;
    let end = offer.unwrap_or(compose.y);
    Places { head, talk: Rect::new(inset, head, w.saturating_sub(2 * inset).min(LONG), end.saturating_sub(head)), offer, compose, ruled }
}

fn compose_width(width: u16) -> usize {
    // One column stays free for the cursor after the last letter.
    width.saturating_sub(3).max(1) as usize
}

fn talk_area(app: &App) -> Rect {
    places(app, app.size.1 - (app.size.1 >= 8) as u16, app.writes_here()).talk
}

/// Rows of the whole conversation in view, and rows there is room for.
pub fn extent(app: &App) -> (usize, usize) {
    let talk = talk_area(app);
    let rows = all_blocks(app).map_or_else(|| conversation(app, Theme::Mono, talk.width, usize::MAX).len(), |(_, rows, _)| rows);
    (rows, talk.height as usize)
}

/// What there is to see of it, scrolled `up` so many rows.
fn shown(app: &App, theme: Theme, width: u16, height: usize, up: usize) -> Vec<Row> {
    // One more than there is room for says whether this is all of it.
    let need = height + up + 1;
    let (mut rows, all);
    if let Some(s) = app.reading() {
        let blocks = blocks(app, s, theme, width, need);
        let n = blocks.iter().map(Block::len).sum::<usize>();
        let mut below = up.min(n.saturating_sub(height));
        all = n <= height;
        rows = Vec::new();
        for b in &blocks {
            rows.extend(b.rows().rev().skip(below).take(height - rows.len()).cloned());
            below = below.saturating_sub(b.len());
        }
        rows.reverse();
    } else {
        rows = conversation(app, theme, width, need);
        all = rows.len() <= height;
        rows.truncate(rows.len() - up.min(rows.len().saturating_sub(height)));
        rows = rows.split_off(rows.len().saturating_sub(height));
    }
    // The heading has an empty row below it already.
    if all && rows.first().is_some_and(|r| r.parts.is_empty()) {
        rows.remove(0);
    }
    rows
}

// ---- the conversation

/// The conversation's newest rows, at least `need` of them if there are.
fn conversation(app: &App, theme: Theme, width: u16, need: usize) -> Vec<Row> {
    let Some(talk) = app.talk() else { return Vec::new() };
    // Between which two.
    let who = match app.overheard() {
        Some(c) => format!("{} and {}", app.agent_called(&c.ours), app.called(&c.with, &c.with_name)),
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
        rows.extend(message(app, theme, talk, i, width, newest_mine == Some(i)).into_iter().rev());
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

/// What rows of a session are about.
#[derive(Clone, PartialEq)]
pub enum Spot {
    /// What was said or done, by its key.
    Did(String),
    /// The reply that is being written.
    Writing,
    /// What it asks.
    Ask,
    /// What has not gone in yet.
    Waiting,
}

/// Something in a session that is drawn as one, and found again by its spot
/// after anything was added above it.
struct Block {
    at: Spot,
    /// Who speaks from here on.
    name: Vec<Row>,
    lines: Vec<Row>,
    /// Laid out once and kept: these can be long.
    body: Rc<[Row]>,
}

impl Block {
    fn len(&self) -> usize {
        self.name.len() + self.lines.len() + self.body.len()
    }

    fn rows(&self) -> impl DoubleEndedIterator<Item = &Row> {
        self.name.iter().chain(&self.lines).chain(self.body.iter())
    }
}

/// What something long looked like last.
pub struct Laid {
    theme: Theme,
    width: u16,
    rows: Rc<[Row]>,
}

/// What was kept, unless the window is another now: then what `make` makes.
fn laid(kept: &RefCell<Option<Laid>>, theme: Theme, width: u16, make: impl FnOnce() -> Rc<[Row]>) -> Rc<[Row]> {
    let mut kept = kept.borrow_mut();
    if let Some(l) = kept.as_ref().filter(|l| l.width == width && l.theme == theme) {
        return l.rows.clone();
    }
    let rows = make();
    *kept = Some(Laid { theme, width, rows: rows.clone() });
    rows
}

/// The rows of `did` itself.
fn body(did: &Did, theme: Theme, width: u16) -> Rc<[Row]> {
    laid(&did.laid, theme, width, || match &did.who[..] {
        "tool" => quote(&did.input, width, theme.text()).into_iter().chain(quote(&did.result, width, theme.dim())).collect(),
        "you" => para(&did.text, width, theme.text()).collect(),
        _ => formatted(&did.text, theme, width),
    })
}

fn formatted(text: &str, theme: Theme, width: u16) -> Rc<[Row]> {
    rich::rows(text, width as usize, theme.text(), theme).into_iter().map(|parts| Row { parts }).collect()
}

/// What was said and done in a session, the newest first: at least `need` rows
/// of it if there are.
fn blocks(app: &App, s: &Session, theme: Theme, width: u16, need: usize) -> Vec<Block> {
    let only = |at: Spot, lines: Vec<Row>| Block { at, name: Vec::new(), lines, body: Rc::new([]) };
    let say = |what: &str| only(Spot::Did(String::new()), vec![row([(what, theme.dim())])]);
    let Some(seen) = &s.seen else { return vec![say(if s.ended() { "It ended before anything was here." } else { "Loading…" })] };
    let whole = app.talk().is_some_and(|t| t.whole);
    let wide = width as usize;
    let mut blocks = Vec::new();
    if !seen.waiting.is_empty() {
        // Those behind it, if it ended first.
        let how = if s.ended() { "not sent" } else { "waiting" };
        let name = vec![blank(), row([("you", theme.strong()), ("  ", theme.text()), (how, theme.dim())])];
        let lines = seen.waiting.iter().flat_map(|w| para(w, width, theme.dim())).collect();
        blocks.push(Block { at: Spot::Waiting, name, lines, body: Rc::new([]) });
    }
    if let Some(ask) = &s.ask {
        let mut all = vec![blank()];
        all.extend(para(&format!("{} asks: {}", s.name, ask.line), width, theme.accent()));
        all.extend(quote(&ask.input, width, theme.text()));
        all.extend(para(if ask.id.is_some() { "F2 answers it, F4 refuses." } else { "Answer it in the terminal it runs in." }, width, theme.dim()));
        blocks.push(only(Spot::Ask, all));
    }
    let by = |r: &Did| if r.who == "tool" { "claude".to_string() } else { r.who.clone() };
    let head = |who: &str, ts: f64| {
        let name = if who == "you" { "you" } else { &s.name };
        let time = if ts > 0.0 { plain::hhmm(ts) } else { String::new() };
        vec![blank(), row([(name, theme.strong()), ("  ", theme.text()), (&time, theme.dim())])]
    };
    if !seen.writing.is_empty() {
        let goes_on = seen.rows.last().is_some_and(|r| by(r) == "claude");
        let name = if goes_on { Vec::new() } else { head("claude", app.clock) };
        blocks.push(Block { at: Spot::Writing, name, lines: Vec::new(), body: laid(&seen.laid, theme, width, || formatted(&seen.writing, theme, width)) });
    }
    let (mut end, mut rows) = (seen.rows.len(), blocks.iter().map(Block::len).sum::<usize>());
    while end > 0 && rows < need {
        // What it did in between is one line.
        let tools = seen.rows[..end].iter().rev().take_while(|r| r.who == "tool").count();
        let from = end - tools.max(1);
        let first = &seen.rows[from];
        let goes_on = first.who == "note" || from.checked_sub(1).is_some_and(|i| by(&seen.rows[i]) == by(first));
        let name = if goes_on { Vec::new() } else { head(&first.who, first.ts) };
        let at = |r: &Did| Spot::Did(r.key.clone());
        let before = blocks.len();
        match &first.who[..] {
            "tool" => {
                let group = &seen.rows[from..end];
                let mut all: Vec<Block> = group.iter().take(if whole { group.len() } else { 0 }).map(|r| {
                    let style = if r.failed { theme.warn() } else { theme.text() };
                    let line = row([("  ", theme.text()), (&text::clip(&r.line(), wide.saturating_sub(2)), style)]);
                    Block { at: at(r), name: Vec::new(), lines: if group.len() > 1 { vec![line] } else { Vec::new() }, body: body(r, theme, width) }
                }).collect();
                if all.is_empty() {
                    all.push(only(at(first), Vec::new()));
                }
                all[0].name = name;
                all[0].lines.insert(0, used(group, whole, theme, width));
                blocks.extend(all.into_iter().rev());
            }
            "note" => {
                let time = if first.ts > 0.0 { plain::hhmm(first.ts) + "  " } else { String::new() };
                let said = time + &text::line(&first.text);
                blocks.push(only(at(first), vec![blank(), rule(&text::clip(&said, wide.saturating_sub(6)), width, theme.line(), theme.dim())]));
            }
            _ => blocks.push(Block { at: at(first), name, lines: Vec::new(), body: body(first, theme, width) }),
        }
        rows += blocks[before..].iter().map(Block::len).sum::<usize>();
        end = from;
    }
    if blocks.is_empty() {
        blocks.push(say("Nothing was said here yet."));
    }
    blocks
}

/// Where the first line of the session in view is: in what, and how many rows
/// after who says it.
pub type Place = (Spot, isize);

fn all_blocks(app: &App) -> Option<(Vec<Block>, usize, usize)> {
    let talk = talk_area(app);
    let blocks = blocks(app, app.reading()?, app.theme, talk.width, usize::MAX);
    let rows: usize = blocks.iter().map(Block::len).sum();
    Some((blocks, rows, rows.saturating_sub(talk.height as usize)))
}

pub fn place(app: &App) -> Option<Place> {
    let (blocks, _, most) = all_blocks(app)?;
    let mut top = most - app.talk()?.up.min(most);
    for b in blocks.iter().rev() {
        if top < b.len() {
            return Some((b.at.clone(), top as isize - b.name.len() as isize));
        }
        top -= b.len();
    }
    None
}

/// How far up that place is now.
pub fn up_to(app: &App, (at, line): &Place) -> usize {
    let Some((blocks, rows, most)) = all_blocks(app) else { return 0 };
    let did = app.reading().and_then(|s| s.seen.as_ref()).map_or(&[][..], |s| &s.rows);
    let index = |key: &str| did.iter().position(|r| r.key == key);
    let find = |at: &Spot| match at {
        // It may be one of several that are a line together now.
        Spot::Did(key) => {
            let i = index(key)?;
            blocks.iter().position(|b| matches!(&b.at, Spot::Did(k) if index(k).is_some_and(|from| from <= i)))
        }
        _ => blocks.iter().position(|b| b.at == *at),
    };
    let found = find(at).or_else(|| match at {
        // All of it is there now.
        Spot::Writing => find(&Spot::Did(did.iter().rfind(|r| r.who == "claude")?.key.clone())),
        _ => None,
    });
    let Some(i) = found else {
        // A question that was answered was at the end.
        return if matches!(at, Spot::Ask | Spot::Waiting) { 0 } else { app.talk().map_or(0, |t| t.up).min(most) };
    };
    let b = &blocks[i];
    let below: usize = blocks[..=i].iter().map(Block::len).sum();
    let row = (b.name.len() as isize + line).clamp(0, b.len().saturating_sub(1) as isize) as usize;
    most.saturating_sub(rows - below + row)
}

/// Tools that were used one after the other, in a line.
fn used(block: &[Did], whole: bool, theme: Theme, width: u16) -> Row {
    let failed = block.iter().filter(|r| r.failed).count();
    let say = match (block.len(), failed) {
        (1, 0) => block[0].line(),
        (1, _) => format!("{}, failed", block[0].line()),
        (n, 0) => format!("{n} tool calls"),
        (n, f) => format!("{n} tool calls, {f} failed"),
    };
    row([(if whole { "▾ " } else { "▸ " }, theme.dim()), (&text::clip(&say, (width as usize).saturating_sub(2)), theme.dim())])
}

/// The beginning of what went into a tool or came out of it.
fn quote(s: &str, width: u16, style: Style) -> Vec<Row> {
    let lines = text::wrap(s, (width as usize).saturating_sub(4).max(1));
    let left = lines.len().saturating_sub(FEW);
    // What is cut already has more than we know of.
    let more = (left > 0).then(|| if s.ends_with('…') { "and more".into() } else { format!("and {left} more lines") });
    let lines = lines.into_iter().filter(|_| !s.is_empty()).take(FEW).map(|l| l.replace('\t', "    "));
    lines.chain(more).map(|l| row([("    ", style), (&l, style)])).collect()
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
        rows.push(row([(name, theme.strong()), ("  ", theme.text()), (&plain::hhmm(m.ts), theme.dim())]));
    }
    match m.kind.as_str() {
        "file" => {
            let name = words(&m.kind, &m.body);
            rows.push(row([("file  ", theme.dim()), (&text::clip(&name, (width as usize).saturating_sub(6)), theme.text())]));
            let note = match talk.saved.get(&m.key) {
                Some(path) if !m.sent => Some(format!("saved: {}", text::tilde(path))),
                _ if app.file(&m.key).is_some_and(|f| f.state == "asked") => Some("waits for your answer".into()),
                _ => None,
            };
            rows.extend(note.map(|n| row([("      ", theme.text()), (&text::clip(&n, (width as usize).saturating_sub(6)), theme.dim())])));
        }
        "chat" => rows.extend(rich::rows(&m.body, width as usize, theme.text(), theme).into_iter().map(|parts| Row { parts })),
        kind => rows.extend(para(&words(kind, &m.body), width, theme.dim())),
    }
    // What became of it: always when that is not what one expects.
    let Some(f) = fate(app, m).filter(|f| newest_mine || f.bad || f.short != "delivered" && f.short != "read") else { return rows };
    let style = if f.bad { theme.warn() } else { theme.dim() };
    let used = rows.last().map_or(0, |r| r.parts.iter().map(|(s, _)| text::width(s)).sum::<usize>());
    match rows.last_mut() {
        Some(last) if used + 2 + text::width(&f.long) <= width as usize => last.parts.extend([("  ".into(), theme.text()), (f.long, style)]),
        _ => rows.extend(para(&f.long, width, style)),
    }
    rows
}

fn rule(label: &str, width: u16, line: Style, style: Style) -> Row {
    let side = (width as usize).saturating_sub(text::width(label) + 2);
    let (left, right) = ("─".repeat(side.min(3)), "─".repeat(side.saturating_sub(3)));
    row([(&left, line), (" ", line), (label, style), (" ", line), (&right, line)])
}

// ---- the parts of the screen

/// Draw everything; returns where the cursor belongs.
pub fn draw(app: &mut App, theme: Theme, buf: &mut Buffer) -> Option<(u16, u16)> {
    app.theme = theme;
    let mut pen = Pen { buf, theme };
    let (w, h) = app.size;
    if w == 0 || h == 0 {
        return None;
    }
    // What is asked at the bottom comes first: the page gets the rest.
    let over = app.over.as_ref().map(|over| overlay(app, &mut pen, over));
    let room = over.as_ref().map_or(h, |(rows, _)| h - rows);
    let words = said(app, room);
    let foot = match words.len() as u16 {
        0 if over.is_none() && h >= 8 => 1,
        n => n,
    };
    let bottom = room - foot;
    let cursor = match app.current {
        None => status(app, &mut pen, bottom),
        Some(_) => page(app, &mut pen, bottom, over.is_none() && app.writes_here()),
    };
    if words.is_empty() && foot > 0 {
        hints(app, &mut pen, bottom);
    }
    let style = if app.toast.as_ref().is_some_and(|t| t.bad) { theme.warn() } else { theme.strong() };
    for (y, line) in (bottom..).zip(&words) {
        pen.put(0, y, line, style, w);
    }
    over.map_or(cursor, |(_, cursor)| cursor)
}

/// What just happened, where otherwise the keys are.
fn said(app: &App, room: u16) -> Vec<String> {
    let Some(toast) = &app.toast else { return Vec::new() };
    let most = (room / 3).clamp(room.min(1), 4) as usize;
    text::wrap(&toast.text, app.size.0.max(1) as usize).into_iter().take(most).map(String::from).collect()
}

/// The keys that are of use here.
fn hints(app: &App, pen: &mut Pen, y: u16) {
    let w = app.size.0;
    if app.current.is_some() {
        return keys(pen, y, w, talk_keys(app));
    }
    let marked = app.status.marked.len();
    let end = if marked > 0 { pen.end(w.saturating_sub(1), y, &format!("{marked} marked"), pen.theme.accent()) } else { w };
    keys(pen, y, end, STATUS_KEYS);
}

// ---- the page with everything

fn status(app: &mut App, pen: &mut Pen, bottom: u16) -> Option<(u16, u16)> {
    let t = pen.theme;
    let w = app.size.0;
    if app.people.is_none() {
        pen.put(0, 0, "Looking up your contacts…", t.dim(), if bottom > 0 { w } else { 0 });
        return None;
    }
    let lines = app.steady();
    let height = (bottom as usize).max(1);
    let row = app.row();
    let top = &mut app.status.top;
    // Everything above the first line one can be on stays with it.
    let first = lines.iter().position(|l| l.on != On::Nothing).unwrap_or(0);
    *top = if row <= first { 0 } else { (*top).min(row).max((row + 1).saturating_sub(height)) }.min(lines.len().saturating_sub(height));
    let top = *top;
    for (y, (i, l)) in (0..bottom).zip(lines.iter().enumerate().skip(top)) {
        line(app, pen, l, y);
        if i == row {
            pen.tint(Rect::new(0, y, w, 1), t.select());
        }
    }
    (bottom > 0).then(|| (0, (row.saturating_sub(top) as u16).min(bottom.saturating_sub(1))))
}

fn line(app: &App, pen: &mut Pen, l: &Line, y: u16) {
    let t = pen.theme;
    // Once, on its first line.
    let first = l.open.is_some() || l.cells.is_empty();
    if first && app.status.marked.contains(&l.id) {
        pen.put(0, y, "*", t.accent(), 1);
    }
    for c in &l.cells {
        let style = match c.ink {
            Ink::Text => t.text(),
            Ink::Strong => t.strong(),
            Ink::Dim => t.dim(),
            Ink::Head => t.head(),
            Ink::Needs => t.accent(),
            Ink::Warn => t.warn(),
            Ink::Label(n) => t.label(n),
            Ink::Pixels(up, down) => t.pixels(up, down),
        };
        pen.put(c.x, y, &c.text, style, u16::MAX);
    }
}

const STATUS_KEYS: &[(&str, &str)] =
    &[("Tab", "open or close"), ("Enter", "visit"), ("s", "send"), ("r", "write"), ("l", "label"), ("m", "mark"), ("/", "show only"), ("?", "all keys")];

/// Keys and what they do, as many as fit before `end`.
fn keys(pen: &mut Pen, y: u16, end: u16, list: &[(&str, &str)]) {
    let mut x = 0;
    for (key, what) in list {
        let after = x + (text::width(key) + 1 + text::width(what)) as u16;
        if after > end {
            break;
        }
        let at = pen.put(x, y, key, pen.theme.strong(), end) + 1;
        pen.put(at, y, what, pen.theme.dim(), end);
        x = after + 3;
    }
}

// ---- a conversation

fn page(app: &App, pen: &mut Pen, bottom: u16, writing: bool) -> Option<(u16, u16)> {
    let theme = pen.theme;
    let p = places(app, bottom, writing);
    heading(app, pen, p.head);
    let up = app.talk().map_or(0, |t| t.up);
    let shown = shown(app, theme, p.talk.width, p.talk.height as usize, up);
    for (y, r) in (p.talk.y..).zip(&shown) {
        pen.row(p.talk.x, y, r, p.talk.width);
    }
    if let (Some(y), Some(f)) = (p.offer, app.offer()) {
        let whom = if f.to == app.me { String::new() } else { format!(" for {}", app.called(&f.to, &f.to_name)) };
        let say = format!("{} offers {}, {}{whom}", app.called(&f.from, &f.from_name), f.name, text::size(f.size));
        pen.put(p.talk.x, y, &say, theme.accent(), p.talk.width);
    }
    let cursor = compose(app, pen, &p);
    slash_menu(app, pen, &p);
    cursor
}

fn heading(app: &App, pen: &mut Pen, rows: u16) {
    let (t, w) = (pen.theme, app.size.0);
    if rows == 0 {
        return;
    }
    if let Some(s) = app.reading() {
        let x = pen.put(0, 0, &s.name, t.head(), w) + 2;
        pen.put(x, 0, &s.state, if s.ask.is_some() { t.accent() } else { t.dim() }, w.saturating_sub(x));
        if rows > 1 {
            pen.put(0, 1, &text::tilde(&s.folder), t.dim(), w);
        }
        return;
    }
    let (names, how, more) = match (app.person(), app.overheard()) {
        (Some(p), _) => {
            let name = if p.name == p.real { p.name.clone() } else { format!("{} ({})", p.name, p.real) };
            (name, state(app, p).0, details(app, p))
        }
        (_, Some(c)) => {
            let (one, two) = (app.ours(&c.ours), app.named(&c.with));
            let how = |p: Option<&Person>| p.map_or("no contact any more".into(), |p| state(app, p).0);
            let trust = app.trusted(&c.with, one.map(|p| &p.id[..]));
            (format!("{} and {}", app.agent_called(&c.ours), app.called(&c.with, &c.with_name)), format!("{}; {}", how(one), how(two)), trust.join("; "))
        }
        _ => return,
    };
    let x = pen.put(0, 0, &names, t.head(), w) + 2;
    let x = pen.put(x, 0, &how, t.dim(), w.saturating_sub(x)) + 2;
    if rows == 1 {
        // No room for a second line: who may give work is what matters.
        let trust = match app.overheard() {
            Some(_) => more,
            None => app.person().map_or(String::new(), |p| app.trusted(&p.id, None).join("; ")),
        };
        pen.put(x, 0, &trust, t.accent(), w.saturating_sub(x));
        return;
    }
    pen.put(0, 1, &more, t.dim(), w);
}

fn talk_keys(app: &App) -> &'static [(&'static str, &'static str)] {
    if app.reading().is_some() && app.slashes().get(app.slash).is_some_and(|c| c.0 != app.draft().text) {
        &[("↑ ↓", "choose"), ("Tab, Enter", "fill in")]
    } else if !app.slashes().is_empty() {
        &[("↑ ↓", "choose"), ("Tab", "fill in"), ("Enter", "run")]
    } else if app.reading().and_then(|s| s.ask.as_ref()).is_some_and(|a| a.id.is_some()) {
        &[("F2", "answer"), ("F4", "refuse"), ("Esc", "back"), ("Tab", "what it did"), ("↑ ↓", "scroll"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else if app.reading().is_some_and(|s| s.here() && s.no().is_none() && s.state != "idle") {
        &[("Esc", "back"), ("Ctrl+X", "stop it"), ("Tab", "what it did"), ("↑ ↓", "scroll"), ("Ctrl+Y", "copy the code"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else if app.reading().is_some() {
        &[("Esc", "back"), ("Tab", "what it did"), ("↑ ↓", "scroll"), ("Ctrl+Y", "copy the code"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else if app.offer().is_some() {
        &[("F2", "save"), ("F3", "save elsewhere"), ("F4", "decline"), ("Esc", "back"), ("F1", "all keys")]
    } else if app.overheard().is_some_and(|c| account(&c.with) == app.me) {
        &[("Esc", "back"), ("Tab", "write to the other"), ("F5", "trust"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else if app.deaf() {
        &[("Esc", "back"), ("F8", "make it listen"), ("Tab", "next unread"), ("F5", "trust"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else if app.talk().is_some_and(|t| t.msgs.iter().rev().take(3).any(|m| m.body.contains("```"))) {
        &[("Esc", "back"), ("Ctrl+Y", "copy the code"), ("Tab", "next unread"), ("Ctrl+K", "find"), ("F1", "all keys")]
    } else {
        &[("Esc", "back"), ("Tab", "next unread"), ("Ctrl+O", "send a file"), ("F5", "trust"), ("Ctrl+K", "find"), ("F1", "all keys")]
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
        parts.extend(a.listening.map(|on| if on { "messages wake it" } else { "sees messages only when you use it" }.to_string()));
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

fn compose(app: &App, pen: &mut Pen, p: &Places) -> Option<(u16, u16)> {
    let (t, r) = (pen.theme, p.compose);
    let edge = p.ruled as u16;
    let draft = app.draft();
    if p.ruled {
        pen.put(r.x, r.y, &"─".repeat(r.width as usize), t.line(), r.width);
        let whom = app.reading().map(|s| &s.name).or(app.writes_to().map(|p| &p.name)).map_or(String::new(), |name| format!("To {name} "));
        let x = pen.put(r.x, r.y, &whom, t.dim(), r.width / 2);
        if let Some(what) = elsewhere(app) {
            let what = text::clip(&format!(" {what}"), r.right().saturating_sub(x + 2) as usize);
            pen.end(r.right(), r.y, &what, t.accent());
        }
    }
    let width = compose_width(r.width);
    let rows = text::flow(&draft.text, width);
    let on = rows.iter().rposition(|row| row.start <= draft.at).unwrap_or(0);
    let height = r.height.saturating_sub(edge) as usize;
    if height == 0 {
        return None;
    }
    let from = (on + 1).saturating_sub(height);
    let x = pen.put(r.x, r.y + edge, "› ", t.dim(), 2);
    for (i, row) in rows.iter().skip(from).take(height).enumerate() {
        // A tab is one column here, as it is one letter to the cursor.
        pen.put(x, r.y + edge + i as u16, &draft.text[row.clone()].replace('\t', " "), t.text(), width as u16);
    }
    let column = text::width(&draft.text[rows[on].start..draft.at]).min(width) as u16;
    Some(((x + column).min(app.size.0 - 1), r.y + edge + (on - from) as u16))
}

/// What is new further down or in other conversations, and the key for it.
fn elsewhere(app: &App) -> Option<String> {
    if !app.linked {
        return Some("not connected, trying again".into());
    }
    if let Some(t) = app.talk().filter(|t| t.up > 0) {
        let new = app.person().map_or(0, |p| p.unread);
        return Some(format!("{}, Ctrl+End goes down", if new > 0 { format!("{new} new below") } else { format!("{} lines up", t.up) }));
    }
    let away = |id: &str| Some(id) != app.current.as_deref();
    let offers = app.offers().filter(|f| away(&app.page_of(&f.from, &f.to))).count();
    let new: Vec<&Person> = app.people.iter().flatten().filter(|p| p.unread > 0 && away(&p.id)).collect();
    match (&new[..], offers) {
        ([], 0) => None,
        ([], _) => Some("a file waits for your answer".into()),
        ([one], _) => Some(format!("{} wrote to you", one.name)),
        ([one, rest @ ..], _) => Some(format!("{} and {} more wrote to you", one.name, rest.len())),
    }
}

/// The part of a list of `n` that keeps `pick` in view.
fn window(n: usize, pick: usize, height: usize) -> std::ops::Range<usize> {
    let from = (pick + 1).saturating_sub(height).min(n.saturating_sub(height));
    from..(from + height).min(n)
}

fn slash_menu(app: &App, pen: &mut Pen, p: &Places) {
    let list = app.slashes();
    let height = list.len().min(8).min(p.compose.y.saturating_sub(2) as usize);
    let t = pen.theme;
    let r = Rect::new(0, p.compose.y.saturating_sub(height as u16), p.compose.width, height as u16);
    pen.clear(r);
    for (i, at) in window(list.len(), app.slash, height).enumerate() {
        let (name, args, what) = list[at];
        let y = r.y + i as u16;
        let x = pen.put(2, y, name, t.strong(), r.width);
        pen.put(x + 1, y, args, t.dim(), 28u16.saturating_sub(x));
        pen.put(x.max(28) + 2, y, what, t.dim(), r.width);
        chosen(pen, y, at == app.slash);
    }
}

fn chosen(pen: &mut Pen, y: u16, yes: bool) {
    if yes {
        pen.tint(Rect::new(0, y, pen.buf.area.width, 1), pen.theme.select());
    }
}

// ---- what is asked at the bottom

/// Room for `rows` at the bottom, below a line; returns its inside.
fn panel(app: &App, pen: &mut Pen, rows: usize, hint: &str) -> Rect {
    let (w, h) = app.size;
    let height = (rows as u16).saturating_add(2).min(h);
    let r = Rect::new(0, h - height, w, height);
    pen.clear(r);
    pen.put(0, r.y, &"─".repeat(w as usize), pen.theme.line(), w);
    if height > 2 {
        pen.put(0, h - 1, hint, pen.theme.dim(), w);
    }
    Rect::new(0, r.y + 1, w, height.saturating_sub(2).max((height == 2) as u16))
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

/// What is asked, how many rows that takes, and where the cursor belongs.
fn overlay(app: &App, pen: &mut Pen, over: &Over) -> (u16, Option<(u16, u16)>) {
    let t = pen.theme;
    let (w, h) = app.size;
    let most = (h as usize).saturating_sub(4).max(1);
    let mut cursor = None;
    let r = match over {
        Over::Page { page, up } => {
            let r = panel(app, pen, page_height(app, *page), "Any key closes, ↑ ↓ scroll");
            for (i, line) in page_rows(app, t, *page, r.width).iter().skip(*up).take(r.height as usize).enumerate() {
                pen.row(r.x, r.y + i as u16, line, r.width);
            }
            r
        }
        Over::Find { edit, pick } => {
            let list = app.choices(&edit.text);
            let height = list.len().clamp(1, 12).min(most);
            let r = panel(app, pen, height + 1, "Enter opens, Esc closes");
            cursor = input(pen, r, edit, "Find a person or something to do");
            let q = edit.text.trim().to_lowercase();
            if list.is_empty() && r.height > 1 {
                pen.put(2, r.y + 1, "Nothing by that name", t.dim(), r.width);
            }
            for (i, at) in window(list.len(), *pick, height).enumerate().take(r.height.saturating_sub(1) as usize) {
                option(pen, r, r.y + 1 + i as u16, &list[at], &q, at == *pick);
            }
            r
        }
        Over::Pick { title, list, pick } => several(app, pen, &[row([(title, t.head())])], list, *pick, CHOOSE),
        Over::Trust { agent, id, until, pick } => {
            let (title, about, list) = app.trust_panel(agent, id, *until);
            let mut rows: Vec<Row> = para(&title, w, t.head()).collect();
            // First what can be done, if the window is small.
            if h as usize > list.len() + 9 {
                rows.extend(para(&about, w, t.dim()));
            }
            several(app, pen, &rows, &list, (*pick).min(list.len() - 1), CHOOSE)
        }
        Over::Send(form) => sending(app, pen, form),
        Over::Answer(a) => answering(app, pen, a),
        Over::Switch { pick, .. } => {
            let mut rows = vec![row([("Allow things from here?", t.head())])];
            rows.extend(para(about_approving(), w, t.text()));
            if !switch_fits(app) {
                rows = vec![row([("Make this window larger to read what it means", t.text())])];
            }
            several(app, pen, &rows, &app.switches(), *pick, CHOOSE)
        }
        Over::Gone(said) => several(app, pen, &para(said, w, t.text()).collect::<Vec<_>>(), &[], 0, "Esc closes"),
        Over::Ask { what, edit, pick, pasted } => {
            let list = if what.takes_path() { paths::complete(&edit.text) } else { Vec::new() };
            let (title, about) = asking(app, what);
            let mut rows: Vec<Row> = para(&title, w, t.head()).collect();
            rows.extend(para(&about, w, t.dim()));
            let height = list.len().min(8).min((h as usize).saturating_sub(rows.len() + 5));
            let hint = match (pasted, what) {
                (true, What::Ticket) => "Enter adds them, Esc puts it in your message",
                (true, _) => "Enter goes on, Esc puts it in your message",
                (_, What::Only) => "Enter shows only this, Tab completes a name, Esc cancels",
                _ if what.takes_path() => "Tab completes, ↑ ↓ choose, Enter confirms, Esc cancels",
                _ => "Enter confirms, Esc cancels",
            };
            let r = panel(app, pen, rows.len() + 1 + height, hint);
            // If there is no room, what is typed matters most.
            let above = rows.len().min((r.height as usize).saturating_sub(1));
            for (i, line) in rows.iter().take(above).enumerate() {
                pen.row(r.x, r.y + i as u16, line, r.width);
            }
            let y = r.y + above as u16;
            cursor = input(pen, Rect { y, height: r.bottom().saturating_sub(y), ..r }, edit, "");
            if *what == What::Only {
                let like = if edit.text.trim().is_empty() { Vec::new() } else { app.names_like(&edit.text) };
                let x = (text::width(&edit.text) as u16 + 5).min(w);
                pen.put(x, y, &join(&like, w.saturating_sub(x) as usize), t.dim(), w.saturating_sub(x));
            }
            for (i, at) in window(list.len(), pick.unwrap_or(0), height).enumerate() {
                let (e, y) = (&list[at], y + 1 + i as u16);
                if y >= r.bottom() {
                    break;
                }
                let x = pen.put(2, y, &format!("{}{}", text::line(&e.name), if e.dir { "/" } else { "" }), t.text(), w.min(60)).max(42);
                pen.put(x + 2, y, &if e.dir { "folder".into() } else { text::size(e.size) }, t.dim(), w);
                chosen(pen, y, Some(at) == *pick);
            }
            r
        }
    };
    (h - r.y + 1, cursor)
}

const CHOOSE: &str = "Press the letter, or choose with ↑ ↓ and Enter. Esc closes";

/// Things to choose from, each with its key.
fn several(app: &App, pen: &mut Pen, above: &[Row], list: &[Choice], pick: usize, hint: &str) -> Rect {
    let room = (app.size.1 as usize).saturating_sub(above.len() + 2);
    let height = list.len().min(room.max(1));
    let r = panel(app, pen, above.len() + height, hint);
    let above = &above[..above.len().min((r.height as usize).saturating_sub(list.len().min(1)))];
    for (i, line) in above.iter().enumerate() {
        pen.row(r.x, r.y + i as u16, line, r.width);
    }
    let left = (r.height as usize).saturating_sub(above.len());
    for (i, at) in window(list.len(), pick, left).enumerate() {
        option(pen, r, r.y + (above.len() + i) as u16, &list[at], "", at == pick);
    }
    r
}

/// Paragraphs that stand apart from what is around them.
fn inset(s: &str, width: u16, style: Style) -> Vec<Row> {
    let mut rows: Vec<Row> = para(s, width.saturating_sub(4).max(1), style).collect();
    rows.iter_mut().for_each(|r| r.parts.insert(0, ("    ".into(), style)));
    rows
}

/// What a session asks, all of it: who, and the lines one can scroll. With the
/// `options` of a question, if what one chooses from doesn't say all of them.
fn asked_rows(app: &App, t: Theme, a: &Answer, options: bool) -> (Vec<Row>, Vec<Row>) {
    let w = app.size.0;
    let many = a.ask.questions.len();
    if let Some(q) = a.question() {
        let at = if many > 1 { format!("{} asks, {} of {many}:", a.name, a.said.len() + 1) } else { format!("{} asks:", a.name) };
        let mut rows = inset(&q.text, w, t.text());
        if options || q.options.len() > 9 || q.options.iter().any(|(name, about)| !about.is_empty() || text::width(name) + 10 > w as usize) {
            rows.extend(q.options.iter().enumerate().flat_map(|(i, (name, about))| {
                let line = if about.is_empty() { format!("{}. {name}", i + 1) } else { format!("{}. {name}: {about}", i + 1) };
                inset(&line, w, t.dim())
            }));
        }
        return (para(&at, w, t.head()).collect(), rows);
    }
    if a.always {
        let mut rows: Vec<Row> = a.ask.always.iter().flat_map(|r| inset(r, w, t.text())).collect();
        if !a.ask.saved.is_empty() {
            rows.extend(inset(&format!("For good: {}.", a.ask.saved), w, t.dim()));
        }
        return (para(&format!("From then on {} may do this without asking:", a.name), w, t.head()).collect(), rows);
    }
    let mut above: Vec<Row> = para(&format!("{} asks: {}", a.name, a.ask.line), w, t.head()).collect();
    let more = app.session(&a.session).and_then(|s| s.ask.as_ref()).map_or(0, |ask| ask.more);
    if more > 0 {
        above.extend(para(&format!("It asks {more} more after this."), w, t.dim()));
    }
    (above, inset(&a.ask.input, w, t.text()))
}

/// How that is laid out in this window: what stays at the top, what one can
/// scroll, and so many rows of that. None if the window is too small to show a
/// line of it and that there is more.
fn answer_view(app: &App, t: Theme, a: &Answer) -> Option<(Vec<Row>, Vec<Row>, usize)> {
    let (most, list) = ((app.size.1 as usize).saturating_sub(2), app.replies(a).len());
    let (head, rows) = asked_rows(app, t, a, false);
    if head.len() + rows.len() + list <= most {
        let room = rows.len();
        return Some((head, rows, room));
    }
    let few = list.min((most / 2).max(1));
    let (mut head, mut rows) = asked_rows(app, t, a, few < list);
    let mut room = most.saturating_sub(few);
    if head.len() * 3 > room {
        rows = std::mem::take(&mut head).into_iter().chain(rows).collect();
    }
    room -= head.len();
    (room >= 2).then_some((head, rows, room))
}

/// How far down one can go in it, and how far at once so that nothing is passed over.
pub fn answer_pages(app: &App, a: &Answer) -> Option<(usize, usize)> {
    let (_, rows, room) = answer_view(app, app.theme, a)?;
    Some((rows.len().saturating_sub(room), room.saturating_sub(1).max(1)))
}

/// Whether there is room for all that is said about the switch.
pub fn switch_fits(app: &App) -> bool {
    text::wrap(about_approving(), app.size.0 as usize).len() + 5 <= app.size.1 as usize
}

fn answering(app: &App, pen: &mut Pen, a: &Answer) -> Rect {
    let Some((mut above, rows, room)) = answer_view(app, pen.theme, a) else {
        return several(app, pen, &[row([("Make this window larger to answer", pen.theme.text())])], &[], 0, "Esc closes");
    };
    let list = app.replies(a);
    let down = a.down.min(rows.len().saturating_sub(room));
    let left = rows.len() - down;
    // What is not in view is never left unsaid.
    let shown = if left > room { room - 1 } else { left };
    above.extend(rows.into_iter().skip(down).take(shown));
    if left > shown {
        above.push(row([(&format!("and {} more lines: Page Down", left - shown), pen.theme.accent())]));
    }
    let hint = if a.question().is_some_and(|q| q.many) { "Mark them with the number or Space, then Enter. Esc closes" } else { CHOOSE };
    several(app, pen, &above, &list, a.pick.min(list.len() - 1), hint)
}

/// Something is about to be sent: what, how, and to whom.
fn sending(app: &App, pen: &mut Pen, form: &Form) -> Rect {
    let (t, w) = (pen.theme, app.size.0);
    // Names first: of a long path the end is what matters.
    let ends = |p: &String| {
        // Not split at a separator by hand: Windows knows two.
        let at = std::path::Path::new(p);
        let dir = at.parent().map_or(String::new(), |d| d.display().to_string());
        let name = at.file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned());
        (text::tilde(&dir), text::line(&name))
    };
    let what = match (&form.paths[..], form.folder()) {
        ([], _) => "a file or folder".to_string(),
        ([one], Some(_)) => format!("{}/", ends(one).1),
        (more, _) => join(&more.iter().map(|p| ends(p).1).collect::<Vec<_>>(), 60),
    };
    let place = form.paths.first().map_or(String::new(), |p| ends(p).0);
    let mut whom = if form.to.is_empty() { "to nobody yet".into() } else { format!("to {}", app.names(&form.to, usize::MAX)) };
    let many: Vec<Row> = if text::width(&whom) > 60 { para(&std::mem::take(&mut whom), w, t.strong()).collect() } else { Vec::new() };
    let amount = form.amount().map_or(String::new(), |(n, size)| format!("{n} {}, {}", if n == 1 { "file" } else { "files" }, text::size(size)));
    let mut rows = vec![row([("Send ", t.head()), (&text::clip(&what, 60), t.strong()), (" ", t.text()), (&whom, if form.to.is_empty() { t.dim() } else { t.strong() }), ("  ", t.text()), (&amount, t.dim())])];
    rows.extend(many);
    if !place.is_empty() {
        rows.push(row([("in ", t.dim()), (&text::clip(&place, w.saturating_sub(4) as usize), t.dim())]));
    }
    if let Some((read, _)) = form.packing {
        rows.push(row([(&format!("Packing it: {} read", text::size(read)), t.text())]));
        return several(app, pen, &rows, &[], 0, CHOOSE);
    }
    rows.push(blank());
    let on = |on: bool| if on { ("on", t.accent()) } else { ("off", t.dim()) };
    rows.push(row([("  f  ", t.strong()), ("choose another file or folder", t.text())]));
    if form.folder().is_some() {
        rows.push(row([("  1  ", t.strong()), ("pack it as one .tar.gz  ", t.text()), on(form.package), ("  keeps what can run, links and dates", t.dim())]));
        if form.package {
            rows.push(row([("  2  ", t.strong()), ("leave out what .gitignore names, and .git  ", t.text()), on(form.ignored)]));
        }
    }
    rows.push(blank());
    let away: Vec<String> = form.to.iter().filter(|id| !app.named(id).is_some_and(|p| p.online)).cloned().collect();
    // Side by side, as many as fit.
    let takers = app.takers();
    let wide = 26.min(w).max(1);
    let across = (w / wide).max(1) as usize;
    let room = (app.size.1 as usize).saturating_sub(rows.len() + 3 + !away.is_empty() as usize).max(1);
    let down = takers.len().div_ceil(across).min(room);
    let mut lines: Vec<Row> = (0..down).map(|_| blank()).collect();
    for (i, (key, p)) in takers.iter().enumerate().take(down * across) {
        let (yes, style) = if form.to.contains(&p.id) { ("*", t.accent()) } else { (" ", if p.online { t.text() } else { t.dim() }) };
        let name = text::clip(&p.name, (wide as usize).saturating_sub(7));
        let pad = " ".repeat((wide as usize).saturating_sub(5 + text::width(&name)));
        lines[i % down].parts.extend([(format!("{yes} "), t.accent()), (format!("{key}  "), t.strong()), (format!("{name}{pad}"), style)]);
    }
    rows.extend(lines);
    if !away.is_empty() {
        let is = if away.len() == 1 { "is offline and gets" } else { "are offline and get" };
        rows.push(row([(&format!("{} {is} it once back.", app.names(&away, 60)), t.dim())]));
    }
    let r = panel(app, pen, rows.len(), "Letters choose who gets it, Enter sends, Esc cancels");
    for (i, line) in rows.iter().take(r.height as usize).enumerate() {
        pen.row(r.x, r.y + i as u16, line, r.width);
    }
    r
}

fn input(pen: &mut Pen, r: Rect, edit: &Edit, hint: &str) -> Option<(u16, u16)> {
    if r.height == 0 || r.width == 0 {
        return None;
    }
    let t = pen.theme;
    let (shown, column) = field(edit, r.width.saturating_sub(3) as usize);
    let x = pen.put(r.x, r.y, "› ", t.accent(), 2);
    pen.put(x, r.y, &shown, t.text(), r.right().saturating_sub(x));
    if edit.text.is_empty() {
        pen.put(x + 1, r.y, hint, t.dim(), r.right().saturating_sub(x + 1));
    }
    Some(((x + column).min(r.right().saturating_sub(1)), r.y))
}

/// One of several things to choose from, with what was typed lit up.
fn option(pen: &mut Pen, r: Rect, y: u16, c: &Choice, q: &str, picked: bool) {
    let t = pen.theme;
    pen.put(2, y, &c.key.to_string(), t.strong(), 1);
    let style = match (c.colour, c.online) {
        (Some(n), _) => t.label(n),
        (_, Some(false)) => t.dim(),
        _ => t.text(),
    };
    let after = pen.put(5, y, &c.name, style, r.width.saturating_sub(5));
    let also = if c.also.is_empty() || c.also == c.name { String::new() } else { format!(" ({})", c.also) };
    let after = pen.put(after, y, &also, t.dim(), r.width.saturating_sub(after));
    pen.put((after + 2).max(46), y, &c.note, t.dim(), r.width);
    // Show why it is on the list.
    let lower = c.name.to_lowercase();
    if let Some(i) = lower.find(q).filter(|_| !q.is_empty() && lower.len() == c.name.len()) {
        if let (Some(before), Some(hit)) = (c.name.get(..i), c.name.get(i..i + q.len())) {
            pen.put(5 + text::width(before) as u16, y, hit, t.accent(), r.width);
        }
    }
    chosen(pen, y, picked);
}

fn asking(app: &App, what: &What) -> (String, String) {
    let name = |id: &str| app.named(id).map_or("them".to_string(), |p| p.name.clone());
    let (title, about) = match what {
        What::Ticket => ("Add someone".into(), "Paste the ticket they sent you. They need yours as well: c, then t."),
        What::Name { .. } => ("What do you call them?".into(), "Only you see this. Leave it empty to use the name they chose."),
        What::SendFile { to } if to.is_empty() => ("Send which file or folder?".into(), "Type where it is, or drop it on this window. Next you choose who gets it."),
        What::SendFile { to } => (format!("Send {} which file or folder?", app.names(to, 60)), "Type where it is, or drop it on this window."),
        // All of them, however many: it can't be taken back.
        What::Tell { to } if to.len() > 1 && to.iter().any(|t| t.starts_with(VIEW)) => (format!("To {}", app.names(to, usize::MAX)), "Each gets it, a session as if you had typed it there. They aren't told about each other."),
        What::Tell { to } if to.len() > 1 => (format!("To {}", app.names(to, usize::MAX)), "Each gets it as an ordinary message. They aren't told about each other."),
        What::Tell { to } => (format!("To {}", app.names(to, 80)), if to.iter().any(|t| t.starts_with(VIEW)) { "It goes in as if you had typed it there." } else { "" }),
        What::Only => ("Show only".into(), "A label, a group or somebody by name, or messages and files with these words."),
        What::Own(a) => (a.question().map_or(String::new(), |q| text::line(&q.text)), "Your own answer."),
        What::Instead(a) => (format!("What should {} do instead?", a.name), "It is refused, and goes in as if you had typed it there."),
        What::MyName => ("What are you called?".into(), "Your contacts see this name."),
        What::NewLabel { ids } if ids.len() == 1 => ("A label".into(), "One or a few words. Only you see it."),
        What::NewLabel { .. } => ("A label for all of them".into(), "One or a few words. Only you see it."),
        What::RenameLabel { name } => (format!("Another name for the label {name}"), "Everything that has it keeps it."),
        What::SaveOffer { id } => {
            let file = app.offers().find(|o| o.offer == *id).map_or("the file", |o| &o.name);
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
                false => format!("Name the group, or add to one you have: {}.", join(&names, 100)),
            };
            return (format!("Put {} together", app.names(ids, 40)), about);
        }
        What::Rename { group } => (format!("Another name for {group}"), "Only you see it."),
        What::Trust { agent, id, .. } => (format!("How long may {} give {} work?", app.exactly(id, id), app.agent_exactly(agent)), "Like 30m, 2h or 1d; 30 days at most."),
        What::Called { id } => (format!("What do you call {}?", name(id)), "Only you see this. Leave it empty for the name they have."),
    };
    (title, about.into())
}

fn page_width(app: &App) -> u16 {
    app.size.0.min(100)
}

fn page_height(app: &App, page: Page) -> usize {
    page_rows(app, Theme::Mono, page, page_width(app)).len()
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
            rows.extend(para("Send it to someone you want to talk to, and add theirs. You can write to each other once both of you have done that.", width, t.dim()));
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
            for (title, list) in [("Everything, on one page", STATUS_HELP), ("In a conversation", TALK_HELP)] {
                rows.push(row([(title, t.head())]));
                for (key, what) in list {
                    rows.push(row([(&format!("  {key:<16}"), t.strong()), (what, t.text())]));
                }
                rows.push(blank());
            }
            rows.push(row([("Commands, in a conversation", t.head())]));
            for (name, args, what) in COMMANDS {
                rows.push(row([(&format!("  {:<27}", format!("{name} {args}")), t.strong()), (what, t.text())]));
            }
        }
    }
    rows
}

const STATUS_HELP: &[(&str, &str)] = &[
    ("n p, ↑ ↓", "next and previous line; with Alt: section"),
    ("Tab, Shift+Tab", "open or close this; everything"),
    ("Enter", "open the conversation or the file; the folder of what could run"),
    ("m u U", "mark this line; unmark it; unmark all"),
    ("s", "send files: these, or to these"),
    ("r", "write to whoever the line is about, or to all marked"),
    ("a d", "answer a session, or accept a file; refuse, or decline it"),
    ("z x", "pause a transfer, or go on; stop it, or what a session does"),
    ("l", "labels"),
    ("M", "move to a group; on the name of a group: change it"),
    ("t", "let somebody give an agent work, for a while"),
    ("/", "show only a label, group or person, or what has these words"),
    ("c", "add somebody, my ticket, let an agent in, other names"),
    ("y", "copy the code or link, the path, or the address"),
    ("k", "remove a contact or an agent"),
    (",", "my name, folder for files, whose files are saved, back up"),
    ("g ? q", "ask again; these keys; close"),
];

const TALK_HELP: &[(&str, &str)] = &[
    ("Enter", "send; Alt+Enter starts a new line"),
    ("Esc", "back to the page with everything"),
    ("↑ ↓ PgUp PgDn", "read back; Ctrl+End goes to the newest"),
    ("Tab", "the next conversation with something new"),
    ("Ctrl+K", "find anyone, or anything you can do"),
    ("Ctrl+O", "send a file, or drop one on the window"),
    ("F2 F3 F4", "a file for you: save, save elsewhere, decline"),
    ("F2 F4", "what a session asks: answer, refuse"),
    ("Ctrl+Y", "copy the last code or link; again: the one before"),
    ("Tab, Ctrl+X", "in a session: what its tools did; stop it"),
    ("F5", "let somebody give an agent work, for a while"),
    ("F8", "have messages wake an agent that doesn't listen"),
    ("Ctrl+N, Ctrl+T", "add someone; show and copy your ticket"),
    ("Ctrl+Q", "close; agents that run keep their connection"),
];
