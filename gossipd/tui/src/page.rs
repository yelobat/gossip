//! The page with everything on it, as lines: what is there, in which order and
//! in which words. Emacs shows the same (`gossip-status.el`); the files in
//! `tests/status` keep the two alike.

use gossip_client::serde_json::Value;

use crate::app::{account, words, App, Did, File, Msg, Only, Person, Session, MOST};
use crate::text;
use crate::ui::when;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    Text,
    Strong,
    Dim,
    Head,
    /// Something waits for the person.
    Needs,
    Warn,
    Label(usize),
    /// Two pixels of a picture, one above the other.
    Pixels([u8; 3], [u8; 3]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub x: u16,
    pub text: String,
    pub ink: Ink,
}

/// What a key acts on.
#[derive(Clone, Debug, PartialEq)]
pub enum On {
    Nothing,
    Section(String),
    Person(String),
    /// One of Claude Code.
    Session(String),
    /// By the key of its message, like a message.
    File(String),
    Message(String),
    /// The rest of a section.
    More(String),
}

pub struct Line {
    /// The same as long as it is about the same. All lines of one that is
    /// open have the same.
    pub id: String,
    /// Which section it is in.
    pub section: String,
    pub on: On,
    pub cells: Vec<Cell>,
    /// Whether it is open, if it can be.
    pub open: Option<bool>,
}

/// So many files or messages are shown at first.
pub const FEW: usize = 10;
/// So many messages with somebody who is open.
const SAID: usize = 5;

/// A line that is being put together, from left to right.
struct Row {
    cells: Vec<Cell>,
    x: u16,
    end: u16,
}

impl Row {
    /// `s` in a column of this `width`, two of which stay free.
    fn col(self, width: u16, s: &str, ink: Ink) -> Self {
        let x = self.x;
        let mut row = self.run(&text::clip(s, width.saturating_sub(2) as usize), ink);
        row.x = x + width;
        row
    }

    fn right(mut self, width: u16, s: &str, ink: Ink) -> Self {
        let x = self.x;
        self.x += width.saturating_sub(2 + text::width(s) as u16);
        let mut row = self.run(s, ink);
        row.x = x + width;
        row
    }

    /// `s` as far as there is room, and what follows two columns after it.
    fn run(mut self, s: &str, ink: Ink) -> Self {
        let s = text::clip(s, self.end.saturating_sub(self.x) as usize);
        if !s.is_empty() {
            let x = self.x;
            self.x += text::width(&s) as u16 + 2;
            self.cells.push(Cell { x, text: s, ink });
        }
        self
    }

    /// `s` at the right end; what comes next stays before it.
    fn last(mut self, s: &str, ink: Ink) -> Self {
        let w = text::width(s) as u16;
        if w > 0 && self.x + w < self.end {
            self.cells.push(Cell { x: self.end - w, text: s.into(), ink });
            self.end -= w + 2;
        }
        self
    }
}

struct Page<'a> {
    app: &'a App,
    width: u16,
    out: Vec<Line>,
    section: String,
}

/// Everything, for a window of this `width`.
pub fn lines(app: &App, width: u16) -> Vec<Line> {
    let mut p = Page { app, width, out: Vec::new(), section: String::new() };
    p.top();
    p.needs();
    p.sessions();
    for g in &app.groups {
        let also = if g.only { "its agents talk only to each other and to you" } else { "" };
        p.people(&format!("g:{}", g.name), &g.name, also, g.members.iter().filter_map(|m| app.named(m)).collect());
    }
    let alone = |agent: bool| app.people.iter().flatten().filter(move |p| p.agent.is_some() == agent && app.group_of(&p.id).is_none());
    p.people("s:people", "People", "", alone(false).collect());
    // Those that run in a session are on its line.
    let in_session = |p: &&Person| app.sessions.iter().any(|s| s.agent.as_ref() == Some(&p.id));
    p.people("s:agents", "Agents", "", alone(true).filter(|p| !in_session(p)).collect());
    p.files("s:transfers", "Transfers", app.files.iter().filter(|f| f.under_way()).collect());
    p.files("s:files", "Files", app.files.iter().filter(|f| !f.under_way() && f.state != "asked").collect());
    p.messages();
    p.out
}

impl<'a> Page<'a> {
    fn row(&self, x: u16) -> Row {
        Row { cells: Vec::new(), x, end: self.width.saturating_sub(1) }
    }

    fn put(&mut self, id: &str, on: On, open: Option<bool>, row: Row) {
        self.out.push(Line { id: id.into(), section: self.section.clone(), on, cells: row.cells, open });
    }

    /// Another line of what is open.
    fn more(&mut self, row: Row) {
        let last = self.out.last().expect("something is open");
        let (id, on) = (last.id.clone(), last.on.clone());
        self.put(&id, on, None, row);
    }

    fn blank(&mut self) {
        let row = self.row(0);
        self.put("", On::Nothing, None, row);
    }

    fn top(&mut self) {
        let app = self.app;
        let there = |relay: bool| {
            let on = app.people.iter().flatten().filter(|p| p.agent.is_none() && p.online);
            on.filter(|p| (p.path.as_deref() == Some("relay")) == relay).count()
        };
        let network = match (there(false), there(true)) {
            _ if !app.linked => "not connected to gossipd, trying again".into(),
            (0, 0) => "nobody is online".to_string(),
            (n, 0) => format!("{n} online, direct"),
            (0, n) => format!("{n} online, through a relay"),
            (a, b) => format!("{} online: {a} direct, {b} through a relay", a + b),
        };
        let account = self.row(0).col(10, "Account", Ink::Dim).run(&format!("{}, on this computer", app.name), Ink::Text);
        self.put("", On::Nothing, None, account);
        let network = self.row(0).col(10, "Network", Ink::Dim).run(&network, if app.linked { Ink::Text } else { Ink::Warn });
        self.put("", On::Nothing, None, network);
        if let Some(only) = &app.status.only {
            let (what, ink) = match only {
                Only::Label(l) => (format!("label {l}"), app.labels.iter().find(|(name, _)| name == l).map_or(Ink::Text, |(_, c)| Ink::Label(*c))),
                Only::Group(g) => (format!("group {g}"), Ink::Strong),
                Only::Person(id) => (app.called(id, id).into(), Ink::Strong),
                Only::Words(w) => (format!("what has \"{w}\" in it"), Ink::Strong),
            };
            let row = self.row(0).col(10, "Showing", Ink::Dim).run(&what, ink).run("/ shows everything again", Ink::Dim);
            self.put("", On::Nothing, None, row);
        }
        if app.people.as_ref().is_some_and(Vec::is_empty) {
            self.blank();
            let row = self.row(0).run("Nobody is here yet. Press c to get your ticket, add somebody, or let an agent in.", Ink::Text);
            self.put("", On::Nothing, None, row);
        }
    }

    /// The heading of a section, and whether it is open.
    fn head(&mut self, id: &str, title: &str, count: &str, also: &str) -> bool {
        let open = self.app.status.open(id);
        // Closed ones stay together.
        let after_closed = self.out.last().is_some_and(|l| matches!(l.on, On::Section(_)) && l.open == Some(false));
        if open || !after_closed {
            self.blank();
        }
        self.section = id.into();
        let row = self.row(0).run(if open { "▾" } else { "▸" }, Ink::Dim);
        let mut row = Row { x: 2, ..row }.run(title, Ink::Head);
        row.x -= 1;
        let row = row.run(&format!("({count})"), Ink::Dim).run(also, Ink::Dim);
        self.put(id, On::Section(id.into()), Some(open), row);
        open
    }

    fn needs(&mut self) {
        let app = self.app;
        let offers: Vec<&File> = app.offers().filter(|f| app.keeps_file(f)).collect();
        let new: Vec<&Person> = app.people.iter().flatten().filter(|p| p.unread > 0 && app.keeps(&p.id)).collect();
        let asking: Vec<&Session> = app.sessions.iter().filter(|s| s.ask.is_some() && app.keeps_session(s)).collect();
        if !self.head("s:needs", "Needs you", &(asking.len() + offers.len() + new.len()).to_string(), "") {
            return;
        }
        let name = self.name();
        for s in asking {
            let id = format!("a:{}", s.id);
            let open = app.status.open(&id);
            let row = self.row(2).last(&when(s.ts, app.clock), Ink::Dim).col(name, &s.name, Ink::Text);
            let row = row.col(16, "asks", Ink::Needs).run(s.ask.as_ref().map_or("", |a| &a.line), Ink::Text);
            self.put(&id, On::Session(s.id.clone()), Some(open), row);
            if open {
                self.asks(s);
            }
        }
        for f in offers {
            let whom = if f.to == app.me { String::new() } else { format!(", for {}", app.called(&f.to, &f.to)) };
            let row = self.row(2).last(&when(f.ts, app.clock), Ink::Dim).col(name, app.called(&f.from, &f.from_name), Ink::Text);
            let row = row.col(16, "offers a file", Ink::Needs).run(&format!("{}, {}{whom}", f.name, text::size(f.size)), Ink::Text);
            self.file(&f.key, row, f);
        }
        for p in new {
            let last = p.last.as_ref();
            let row = self.row(2).last(&last.map_or(String::new(), |l| when(l.ts, app.clock)), Ink::Dim).col(name, &p.name, Ink::Text);
            let row = row.col(16, &format!("{} new", p.unread), Ink::Needs).run(&last.map_or(String::new(), |l| one_line(&l.kind, &l.body)), Ink::Text);
            let id = format!("n:{}", p.id);
            let open = app.status.open(&id);
            self.put(&id, On::Person(p.id.clone()), Some(open), row);
            if open {
                self.said(&p.id);
            }
        }
    }

    // ---- sessions of Claude Code

    fn sessions(&mut self) {
        let app = self.app;
        let list: Vec<&Session> = app.sessions.iter().filter(|s| app.keeps_session(s)).collect();
        if list.is_empty() || !self.head("s:sessions", "Sessions", &list.len().to_string(), "") {
            return;
        }
        for s in list {
            let id = format!("c:{}", s.id);
            let open = app.status.open(&id);
            let ink = if s.state == "idle" { Ink::Dim } else { Ink::Text };
            let mut row = self.row(2).last(&when(s.ts, app.clock), Ink::Dim).col(self.name(), &s.name, Ink::Text);
            if self.width >= 80 {
                let wide = if self.width >= 100 { 29 } else { 21 };
                row = row.col(wide, &text::clip_start(&text::tilde(&s.folder), wide as usize - 2), Ink::Dim);
            }
            let row = row.col(9, &s.state, if s.ask.is_some() { Ink::Needs } else { ink });
            let row = if s.windows > 1 { row.run(&format!("{} windows", s.windows), Ink::Text) } else { row }.run(&s.last, Ink::Dim);
            self.put(&id, On::Session(s.id.clone()), Some(open), row);
            if open {
                self.session(s);
            }
        }
    }

    fn session(&mut self, s: &'a Session) {
        let app = self.app;
        self.fact("Folder", &text::tilde(&s.folder), Ink::Text);
        if s.windows > 1 {
            self.fact("Windows", &format!("This is the newest of {}. Close the others in their terminals", s.windows), Ink::Text);
        }
        if let Some(p) = s.agent.as_ref().and_then(|a| app.named(a)) {
            let missed = p.agent.as_ref().and_then(|a| a.missed()).map_or(String::new(), |n| format!(", {n} messages it hasn't read"));
            self.fact("Agent", &format!("{}, {}{missed}", p.name, state(app, p).0), Ink::Text);
            self.labels(&p.id);
        }
        self.asks(s);
        let Some(seen) = &s.seen else { return };
        let writing = (!seen.writing.is_empty()).then(|| ("claude", "", text::line(&seen.writing), "", 0.0));
        let waiting = seen.waiting.iter().rev().map(|w| ("you", "", text::line(w), "waiting", 0.0));
        let said = |r: &'a Did| (&r.who[..], &r.tool[..], text::line(&r.text), if r.failed { "failed" } else { "" }, r.ts);
        let last: Vec<_> = waiting.chain(writing).chain(seen.rows.iter().rev().map(said)).take(SAID).collect();
        if !last.is_empty() {
            let row = self.row(0);
            self.more(row);
        }
        for (who, tool, say, how, ts) in last.into_iter().rev() {
            let who = match who {
                "claude" => &s.name,
                "tool" => tool,
                "note" => "",
                who => who,
            };
            let time = if ts > 0.0 { day_or_time(ts, app.clock) } else { String::new() };
            let row = self.row(4).last(how, if how == "failed" { Ink::Warn } else { Ink::Dim }).col(8, &time, Ink::Dim);
            let row = row.col(if self.width >= 100 { 18 } else { 14 }, who, if tool.is_empty() { Ink::Text } else { Ink::Dim });
            let row = row.run(&say, if tool.is_empty() { Ink::Text } else { Ink::Dim });
            self.more(row);
        }
        let row = self.row(4).run("Enter shows the session", Ink::Dim);
        self.more(row);
    }

    /// What it wants to do and waits with.
    fn asks(&mut self, s: &Session) {
        let Some(ask) = &s.ask else { return };
        self.fact("Asks", &ask.line, Ink::Needs);
        let lines = text::wrap(&ask.input, self.width.saturating_sub(15) as usize);
        for l in lines.iter().take(FEW) {
            self.fact("", l, Ink::Text);
        }
        if lines.len() > FEW {
            self.fact("", &format!("and {} more lines", lines.len() - FEW), Ink::Dim);
        }
        if ask.more > 0 {
            self.fact("", &format!("and {} more after this", ask.more), Ink::Dim);
        }
        self.fact("", if ask.id.is_some() { "a answers it, d refuses" } else { "Answer it in the terminal" }, Ink::Dim);
    }

    /// The width of names.
    fn name(&self) -> u16 {
        if self.width >= 100 { 22 } else { 16 }
    }

    fn people(&mut self, id: &str, title: &str, also: &str, mut list: Vec<&Person>) {
        let app = self.app;
        list.retain(|p| app.keeps(&p.id));
        if list.is_empty() {
            return;
        }
        list.sort_by_cached_key(|p| (!p.own, p.name.to_lowercase()));
        if !self.head(id, title, &list.len().to_string(), also) {
            return;
        }
        for p in list {
            let id = format!("p:{}", p.id);
            let open = app.status.open(&id);
            let last = last_of(app, p);
            let ink = if p.online { Ink::Text } else { Ink::Dim };
            let mut row = self.row(2).last(&last.as_ref().map_or(String::new(), |(ts, _)| when(*ts, app.clock)), Ink::Dim).col(self.name(), &p.name, ink);
            if self.width >= 80 {
                row = row.col(8, if p.agent.is_some() { "agent" } else { "person" }, Ink::Dim);
            }
            let (state, needs) = state(app, p);
            row = row.col(21, &state, if needs { Ink::Needs } else { ink });
            if p.unread > 0 {
                row = row.run(&format!("{} new", p.unread), Ink::Needs);
            }
            let agent = p.agent.as_ref();
            if let Some(n) = agent.filter(|_| p.own).and_then(|a| a.missed()) {
                let deaf = agent.is_some_and(|a| a.listening == Some(false));
                row = row.run(&format!("{n} it hasn't read"), if deaf { Ink::Warn } else { Ink::Dim });
            }
            if p.undelivered > 0 {
                row = row.run(&format!("{} not sent yet", p.undelivered), Ink::Dim);
            }
            let row = row.run(&last.map_or(String::new(), |(_, said)| said), Ink::Dim);
            self.put(&id, On::Person(p.id.clone()), Some(open), row);
            if open {
                self.about(p);
            }
        }
    }

    fn fact(&mut self, name: &str, say: &str, ink: Ink) {
        if !say.is_empty() {
            let row = self.row(4).col(10, name, Ink::Dim).run(say, ink);
            self.more(row);
        }
    }

    fn labels(&mut self, id: &str) {
        let has = self.app.labels_of(id);
        if !has.is_empty() {
            let row = self.row(4).col(10, "Labels", Ink::Dim);
            let row = has.iter().fold(row, |row, (name, colour)| row.run(name, Ink::Label(*colour)));
            self.more(row);
        }
    }

    fn about(&mut self, p: &Person) {
        let app = self.app;
        let owner = || app.called(account(&p.id), account(&p.id)).to_string();
        match &p.agent {
            None => self.fact("Account", &p.id, Ink::Text),
            Some(_) if p.own => self.fact("Account", "yours, on this computer", Ink::Text),
            Some(_) => self.fact("Account", &format!("of {}", owner()), Ink::Text),
        }
        if p.name != p.real {
            self.fact("Name", &p.real, Ink::Text);
        }
        if let Some(a) = &p.agent {
            self.fact("Does", &a.about, Ink::Text);
            let mut runs = a.program.clone();
            if !a.folder.is_empty() {
                runs += &format!(" in {}", text::tilde(&a.folder));
            }
            if let Some(since) = a.since.filter(|_| p.online) {
                runs += &format!(", since {}", when(since, app.clock));
            }
            if a.sessions > 1 {
                runs += &format!(", {} sessions", a.sessions);
            }
            self.fact("Runs", runs.trim_start_matches([',', ' ']), Ink::Text);
            if p.own && p.online && a.listening == Some(false) {
                self.fact("Listens", "no: it sees messages the next time you use it. F8 changes that", Ink::Warn);
            }
        } else {
            let rule = match p.files.as_str() {
                "accept" => "saved without asking",
                "reject" => "not accepted, and they aren't told",
                "ask" => "you are asked about each",
                _ => "as for everyone",
            };
            self.fact("Files", &format!("{rule}{}", if p.unpacks { "; packages are unpacked" } else { "" }), Ink::Text);
        }
        for (i, trust) in app.trusted(&p.id, None).iter().enumerate() {
            self.fact(if i == 0 { "Trust" } else { "" }, trust, Ink::Text);
        }
        self.labels(&p.id);
        self.said(&p.id);
    }

    /// What was said last, from or to `id`.
    fn said(&mut self, id: &str) {
        let list = self.app.said(id, SAID + 1);
        if list.is_empty() {
            return;
        }
        let row = self.row(0);
        self.more(row);
        for m in list.iter().take(SAID) {
            let row = self.message(4, m);
            self.more(row);
        }
        if list.len() > SAID {
            let row = self.row(4).run("Enter shows the conversation", Ink::Dim);
            self.more(row);
        }
    }

    fn message(&self, x: u16, m: &Msg) -> Row {
        let app = self.app;
        let name = |id: &str, name: &str| if id == app.me { "you".to_string() } else { app.called(id, name).to_string() };
        let (mark, ink) = fate(app, m).map_or((String::new(), Ink::Dim), |f| (f.short.to_string(), if f.bad { Ink::Warn } else { Ink::Dim }));
        let row = self.row(x).last(&mark, ink).col(8, &day_or_time(m.ts, app.clock), Ink::Dim).col(if self.width >= 100 { 18 } else { 14 }, &name(&m.from, &m.from_name), Ink::Text);
        let row = if self.width >= 80 { row.col(19, &format!("to {}", name(&m.to, &m.to_name)), Ink::Dim) } else { row };
        row.run(&one_line(&m.kind, &m.body), Ink::Text)
    }

    fn messages(&mut self) {
        let app = self.app;
        let list = app.messages();
        let all = app.recent_all || app.found.is_some();
        let full = app.found.as_ref().is_some_and(|f| f.len() >= MOST as usize);
        let count = format!("{}{}", list.len(), if all && !full { "" } else { "+" });
        // What is left out while there may be older ones would seem not to exist.
        if (list.is_empty() && all) || !self.head("s:messages", "Messages", &count, "") {
            return;
        }
        let few = app.status.shown("s:messages");
        for m in list.iter().take(few) {
            let id = format!("m:{}", m.key);
            let open = app.status.open(&id);
            let row = self.message(2, m);
            self.put(&id, On::Message(m.key.clone()), Some(open), row);
            if open {
                let whole = if m.kind == "chat" { m.body.clone() } else { words(&m.kind, &m.body) };
                for l in text::wrap(&whole, self.width.saturating_sub(5) as usize) {
                    let row = self.row(4).run(&l, Ink::Text);
                    self.more(row);
                }
                let mut say = date(m.ts);
                if let Some(f) = fate(app, m) {
                    say += &format!(", {}", f.long);
                }
                let row = self.row(4).run(&say, Ink::Dim);
                self.more(row);
            }
        }
        self.rest(list.len().saturating_sub(few), all);
    }

    /// How many more there are.
    fn rest(&mut self, left: usize, all: bool) {
        if left > 0 || !all {
            let say = match (left, all) {
                (0, _) => "+ older".into(),
                (n, true) => format!("+ {n} older"),
                (n, false) => format!("+ {n} older, and more"),
            };
            let (row, section) = (self.row(2).run(&say, Ink::Dim), self.section.clone());
            self.put(&format!("+:{section}"), On::More(section), None, row);
        }
    }

    fn files(&mut self, id: &str, title: &str, mut list: Vec<&File>) {
        let app = self.app;
        list.retain(|f| app.keeps_file(f));
        let moving = id == "s:transfers";
        let all = moving || app.files_all;
        let count = format!("{}{}", list.len(), if all { "" } else { "+" });
        if (list.is_empty() && all) || !self.head(id, title, &count, "") {
            return;
        }
        let few = if moving { usize::MAX } else { app.status.shown(id) };
        let (name, wide) = (if self.width >= 100 { 28 } else { 24 }, self.width >= 80);
        let you = |id: &str, name: &str| if id == app.me { "you".to_string() } else { app.called(id, name).to_string() };
        for f in list.iter().take(few) {
            let ends = format!("{} to {}", you(&f.from, &f.from_name), you(&f.to, &f.to_name));
            let row = self.row(2);
            let row = if moving { row } else { row.last(&when(f.ts, app.clock), Ink::Dim) };
            let mut row = row.col(name, &f.name, Ink::Text);
            if wide && !moving {
                let has = app.labels_of(&f.key);
                let (label, ink) = has.first().map_or(("", Ink::Dim), |(name, c)| (*name, Ink::Label(*c)));
                let more = if has.len() > 1 { format!("{} +{}", text::clip(label, 10), has.len() - 1) } else { label.into() };
                row = row.col(14, &more, ink);
            }
            if wide {
                row = row.col(23, &ends, Ink::Dim);
            }
            row = row.right(10, &if f.size > 0 { text::size(f.size) } else { String::new() }, Ink::Dim);
            if moving {
                let share = f.share().map_or(String::new(), |s| format!("{s}%"));
                row = row.right(6, &share, Ink::Text);
            }
            let bad = matches!(f.state.as_str(), "failed" | "missing");
            let row = row.run(&fared(app, f), if bad { Ink::Warn } else { Ink::Dim });
            self.file(&f.key, row, f);
        }
        self.rest(list.len().saturating_sub(few), all);
    }

    fn file(&mut self, key: &str, row: Row, f: &File) {
        let app = self.app;
        let id = format!("f:{key}");
        let open = app.status.open(&id);
        self.put(&id, On::File(key.into()), Some(open), row);
        if !open {
            return;
        }
        let you = |id: &str, name: &str| if id == app.me { "you".to_string() } else { app.called(id, name).to_string() };
        self.fact("From", &you(&f.from, &f.from_name), Ink::Text);
        self.fact("To", &you(&f.to, &f.to_name), Ink::Text);
        self.fact("Sent", &date(f.ts), Ink::Text);
        let size = if f.size > 0 { text::size(f.size) } else { "not known".into() };
        self.fact("Size", &if f.kind == "file" { size } else { format!("{size}, {}", f.kind) }, Ink::Text);
        self.labels(key);
        self.fact("State", &fared(app, f), if f.state == "failed" { Ink::Warn } else { Ink::Text });
        self.fact("Path", &f.paths.first().map_or(String::new(), |p| text::tilde(p)), Ink::Text);
        self.fact("Left out", &f.left_out.join("; "), Ink::Warn);
        match app.inside.get(key) {
            Some(v) if v["error"].is_string() => self.fact("Inside", &format!("can't be seen: {}", text::line(v["error"].as_str().unwrap_or(""))), Ink::Dim),
            Some(v) => self.inside(v),
            None => {}
        }
        match app.pictures.iter().find(|p| p.key == key).map(|p| &p.seen) {
            Some(Err(why)) => self.fact("Picture", &format!("none: {why}"), Ink::Dim),
            Some(Ok(seen)) => {
                self.fact("Picture", &format!("{} x {}", seen.of.0, seen.of.1), Ink::Text);
                for two in seen.pixels.chunks(2 * seen.width) {
                    let (up, down) = two.split_at(seen.width.min(two.len()));
                    let cell = |(i, up): (usize, &[u8; 3])| Cell { x: 14 + i as u16, text: "▀".into(), ink: Ink::Pixels(*up, *down.get(i).unwrap_or(&seen.on)) };
                    let row = Row { cells: up.iter().enumerate().map(cell).collect(), x: 0, end: 0 };
                    self.more(row);
                }
            }
            None => {}
        }
    }

    fn inside(&mut self, v: &Value) {
        let of = |key: &str| v[key].as_u64().unwrap_or(0);
        let some = |n: u64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let mut say = some(of("files"), "file");
        for (n, what) in [(of("programs"), "program"), (of("links"), "link")] {
            if n > 0 {
                say += &format!(", {}", some(n, what));
            }
        }
        if let Some(top) = v["top"].as_str() {
            say += &format!(", all in {}/", text::line(top));
        }
        self.fact("Inside", &say, Ink::Text);
        for item in v["first"].as_array().into_iter().flatten().take(8) {
            let size = text::size(item["size"].as_u64().unwrap_or(0));
            let what = match item["to"].as_str() {
                Some(to) => format!("→ {}", text::line(to)),
                None if item["program"] == true => format!("{size}, program"),
                None => size,
            };
            let row = self.row(14).col(30, &text::line(item["name"].as_str().unwrap_or("")), Ink::Dim).run(&what, Ink::Dim);
            self.more(row);
        }
    }
}

/// 29 Dec 2026, 14:06
fn date(ts: f64) -> String {
    crate::ui::local(ts).map_or(String::new(), |t| t.format("%-d %b %Y, %H:%M").to_string())
}

/// The same as `when`, but never wide: of an earlier year only that year.
fn day_or_time(ts: f64, clock: f64) -> String {
    let s = when(ts, clock);
    s.rsplit(' ').next().filter(|y| y.len() == 4 && s.len() > 6).map_or(s.clone(), str::to_string)
}

fn one_line(kind: &str, body: &str) -> String {
    text::line(&words(kind, body))
}

/// The last that `p` said or was told, by anyone, and when.
fn last_of(app: &App, p: &Person) -> Option<(f64, String)> {
    let own = p.last.as_ref().map(|l| {
        let said = one_line(&l.kind, &l.body);
        (l.ts, if l.mine { format!("you: {said}") } else { said })
    });
    let others = app.pairs.iter().flatten().filter(|c| !c.ours.is_empty()).filter_map(|c| {
        let ours = format!("{}/{}", app.me, c.ours);
        let other = if ours == p.id { &c.with } else if c.with == p.id { &ours } else { return None };
        let name = app.called(other, if *other == c.with { &c.with_name } else { &c.ours });
        let said = one_line(&c.last.kind, &c.last.body);
        Some((c.last.ts, if c.last.from == p.id { format!("to {name}: {said}") } else { format!("{name}: {said}") }))
    });
    others.chain(own).max_by(|a, b| a.0.total_cmp(&b.0))
}

/// How somebody is, in a word or two, and whether they wait for the person.
pub fn state(app: &App, p: &Person) -> (String, bool) {
    let say = match &p.agent {
        _ if p.turned_away => "hasn't added you",
        _ if !p.online => "offline",
        Some(a) if a.waiting.as_ref() == Some(&app.me) => return ("waits for you".into(), true),
        Some(a) if a.waiting.is_some() => {
            let whom = a.waiting.as_deref().filter(|w| !w.is_empty());
            return (whom.map_or("waits for messages".into(), |id| format!("waits for {}", app.called(id, "somebody"))), false);
        }
        Some(a) if a.listening == Some(true) => "listening",
        Some(a) if a.listening == Some(false) => "not listening",
        Some(_) => "running",
        None if p.path.as_deref() == Some("relay") => "online, relay",
        None => "online",
    };
    (say.into(), false)
}

pub struct Fate {
    pub short: &'static str,
    pub long: String,
    pub bad: bool,
}

/// What became of a message that was sent from here, or was held back here.
pub fn fate(app: &App, m: &Msg) -> Option<Fate> {
    if !(m.sent || m.held) || matches!(m.kind.as_str(), "file-declined" | "note") {
        return None;
    }
    let ok = |short, long: String| Some(Fate { short, long, bad: false });
    if let Some(why) = &m.failed {
        return Some(Fate { short: "not sent", long: why.clone(), bad: true });
    }
    if m.held {
        return Some(Fate { short: "held back", long: format!("held back: {} talks only to others in its group", app.called(&m.to, &m.to_name)), bad: true });
    }
    let to = app.named(&m.to).or_else(|| app.named(account(&m.to)));
    // An agent of ours says how far it has read; nobody else does.
    let agent = to.filter(|p| m.mine && p.own).and_then(|p| p.agent.as_ref()).filter(|a| a.behind.is_some());
    match agent.map(|a| a.read.filter(|(upto, _)| *upto >= m.seq)) {
        Some(None) => return ok("not read", "not read yet".into()),
        Some(Some((_, ts))) if ts > 0.0 => return ok("read", format!("read {}", when(ts, app.clock))),
        _ => {}
    }
    if m.delivered {
        return ok("delivered", "delivered".into());
    }
    match outdated(app, &m.from, &m.to) {
        Some(name) => ok("waits", format!("waits until {name} updates gossip")),
        None if to.is_some_and(|p| p.online) => ok("sending", "sending".into()),
        None => ok("waits", format!("waits for {}", to.map_or(&m.to_name, |p| &p.name))),
    }
}

/// Who has to update gossip before they can get what `from` sends `to`.
pub fn outdated<'a>(app: &'a App, from: &str, to: &str) -> Option<&'a str> {
    let person = app.named(account(to)).filter(|p| p.outdated)?;
    (from.contains('/') || to.contains('/')).then_some(&person.name)
}

/// How far a file is, or what became of it.
pub fn fared(app: &App, f: &File) -> String {
    let with = app.called(&f.with, &f.with);
    let there = app.named(&f.with).is_some_and(|p| p.online);
    let place = || {
        let dir = |p: &String| std::path::Path::new(p).parent().map(|d| text::tilde(&d.display().to_string()));
        f.paths.first().and_then(dir).unwrap_or_default()
    };
    match f.state.as_str() {
        "sending" | "arriving" => match f.speed(app.now).filter(|s| *s > 0) {
            Some(speed) => format!("{}/s, {} left", text::size(speed), left(f.size.saturating_sub(f.so_far) / speed)),
            None => String::new(),
        },
        "waiting" if !there && f.so_far > 0 => format!("goes on when {with} is online"),
        "waiting" if there && !f.mine => format!("waits for {with}"),
        "waiting" => match outdated(app, &f.from, &f.to) {
            Some(name) => format!("starts when {name} has updated gossip"),
            None if there => "next".into(),
            None => format!("starts when {with} is online"),
        },
        "asked" => "waits for your answer".into(),
        "coming" => "on its way to you".into(),
        "here" if f.gone => format!("not in {} any more", place()),
        "here" if f.unpacked && !f.left_out.is_empty() => format!("unpacked in {}, {} left out", place(), f.left_out.len()),
        "here" if f.unpacked => format!("unpacked in {}", place()),
        "here" => format!("saved in {}", place()),
        "missing" => "not saved".into(),
        "done" if f.unpacked => "delivered and unpacked".into(),
        "done" => "delivered".into(),
        "failed" if f.error == "stopped" || f.error == "declined" => f.error.clone(),
        "failed" => format!("not sent: {}", f.error),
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
