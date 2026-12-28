//! What the app knows and how it reacts. No drawing, no waiting: events go
//! in, and what should be done about them comes out.

use std::collections::HashMap;

use gossip_client::serde_json::{json, Value};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::edit::Edit;
use crate::plain::{parse_command, pick_contact, Command};
use crate::{paths, text, ui};

/// How much of a conversation is loaded at first; scrolling up doubles it.
const PAGE: u32 = 200;
/// How long a finished transfer stays in view.
const LINGER: f64 = 8.0;
/// How long the logo takes to arrive.
pub const SPLASH: f64 = 1.1;

pub enum Event {
    Key(KeyEvent),
    Paste(String),
    Focus(bool),
    Resize(u16, u16),
    /// Something the daemon says by itself.
    Note(String, Value),
    /// The answer to an `Effect::Ask`.
    Reply(Tag, Result<Value, String>),
    /// The daemon is gone; it is there (again).
    Lost,
    Linked,
    /// How an `Effect::Copy` went, if anyone can tell.
    Copied(Option<bool>),
    Tick,
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    /// `slow` requests must not hold up the others.
    Ask { tag: Tag, method: &'static str, params: Value, slow: bool },
    Copy(String),
    Quit,
}

/// Why something was asked, so the answer finds its place.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    People,
    Transfers,
    Talk(String),
    Saved(String),
    Ticket,
    Added,
    Removed(String),
    Sent { to: String, text: String },
    /// Say this if it worked, with `{field}` filled in from the answer.
    Say(&'static str),
    Done(String),
    Quiet,
}

pub struct Last {
    pub kind: String,
    pub body: String,
    pub ts: f64,
    pub mine: bool,
}

pub struct Person {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub path: Option<String>,
    pub unread: u64,
    pub undelivered: u64,
    pub turned_away: bool,
    pub files: String,
    pub last: Option<Last>,
    /// When they came or went, and when something new arrived.
    pub moved: f64,
    pub wrote: f64,
}

#[derive(Clone)]
pub struct Msg {
    pub id: String,
    pub mine: bool,
    pub kind: String,
    pub body: String,
    pub ts: f64,
    pub delivered: bool,
    /// Why a file of ours will not get there.
    pub failed: Option<String>,
    pub born: f64,
}

#[derive(Default)]
pub struct Talk {
    pub msgs: Vec<Msg>,
    pub loaded: bool,
    limit: u32,
    /// Nothing older is left.
    pub all: bool,
    pub draft: Edit,
    /// Rows scrolled up from the newest.
    pub up: usize,
    /// The first message that was new when the conversation was opened.
    pub fresh: Option<String>,
    unread_then: u64,
    /// Where received files were saved, by message id.
    pub saved: HashMap<String, String>,
    /// Histories asked for and not here yet, and what arrived meanwhile.
    loading: u32,
    late: Vec<Msg>,
    /// Unsent messages that are back at the start of the draft.
    back: String,
}

impl Talk {
    /// The daemon did not take `text`: put it before what is being written,
    /// after any that came back earlier.
    fn give_back(&mut self, text: &str) {
        let Some(rest) = self.draft.text.strip_prefix(&self.back) else {
            self.back.clear();
            return self.give_back(text);
        };
        let rest = rest.trim_start_matches('\n').to_string();
        if !self.back.is_empty() {
            self.back.push('\n');
        }
        self.back.push_str(text);
        self.draft = Edit::new(&if rest.is_empty() { self.back.clone() } else { format!("{}\n{rest}", self.back) });
    }
}

pub struct Offer {
    pub id: String,
    pub from: String,
    pub from_name: String,
    pub name: String,
    pub size: u64,
    pub born: f64,
}

pub struct Transfer {
    pub id: String,
    to: String,
    pub to_name: String,
    pub name: String,
    pub size: u64,
    pub sent: u64,
    pub state: String,
    pub error: String,
    pub started: f64,
    /// Time and bytes when it began moving, for the speed.
    from: Option<(f64, u64)>,
    pub ended: Option<f64>,
    /// The drawn share, which glides after the real one.
    pub shown: f32,
}

impl Transfer {
    pub fn share(&self) -> f32 {
        if self.state == "done" { 1.0 } else { (self.sent as f64 / self.size.max(1) as f64).min(1.0) as f32 }
    }

    pub fn speed(&self, now: f64) -> Option<u64> {
        let (at, sent) = self.from?;
        let time = self.ended.unwrap_or(now) - at;
        (time > 0.4).then(|| (self.sent.saturating_sub(sent) as f64 / time) as u64)
    }

    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "preparing" | "sending")
    }
}

pub struct Toast {
    pub text: String,
    pub bad: bool,
    pub born: f64,
    pub until: f64,
}

/// What lies over the conversation.
pub enum Over {
    Find { edit: Edit, pick: usize },
    Ask { what: What, edit: Edit, pick: Option<usize>, pasted: bool },
    Page { page: Page, up: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Ticket,
    Name { ticket: String },
    SendFile { to: String },
    SaveOffer { id: String },
    Downloads,
    Backup,
    Remove { id: String },
}

impl What {
    pub fn takes_path(&self) -> bool {
        matches!(self, What::SendFile { .. } | What::SaveOffer { .. } | What::Downloads | What::Backup)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Help,
    Ticket,
    Transfers,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Open(String),
    Add,
    SendFile,
    Page(Page),
    Files(String, &'static str),
    FilesFromAll(&'static str),
    Remove(String),
    Downloads,
    Backup,
    MyId,
    Quit,
}

pub struct Choice {
    pub name: String,
    pub note: String,
    pub online: Option<bool>,
    pub action: Action,
}

pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("/add", "<ticket> [name]", "add someone from their ticket"),
    ("/ticket", "", "show your ticket, to be added"),
    ("/to", "<name>", "talk to someone"),
    ("/file", "<path>", "send a file or folder"),
    ("/accept", "[folder]", "save the offered file"),
    ("/decline", "", "decline the offered file"),
    ("/transfers", "", "files on their way"),
    ("/files", "accept|reject|ask", "what to do with files from everyone"),
    ("/allow", "<name>", "save their files without asking"),
    ("/ask", "<name>", "ask about each of their files"),
    ("/block", "<name>", "take no files from them (they aren't told)"),
    ("/remove", "<name>", "forget a contact"),
    ("/contacts", "", "find someone"),
    ("/history", "[n]", "load the last n messages"),
    ("/downloads", "", "where received files are saved"),
    ("/savedir", "<folder>", "save received files there"),
    ("/export", "<file>", "back up your whole profile"),
    ("/id", "", "show your id"),
    ("/help", "", "keys and commands"),
    ("/quit", "", "stop gossip and close"),
];

/// Kinds that belong in a conversation; others are programs talking.
fn shown(kind: &str) -> bool {
    matches!(kind, "chat" | "file" | "file-declined" | "doc-invite")
}

/// A message in words.
pub fn words(kind: &str, body: &str) -> String {
    match kind {
        "doc-invite" => {
            let name = gossip_client::serde_json::from_str::<Value>(body).ok();
            let name = name.as_ref().and_then(|v| v["name"].as_str()).unwrap_or("something");
            format!("shared a document: {} (it opens in Emacs)", text::line(name))
        }
        "file" => text::line(body),
        _ => body.to_string(),
    }
}

pub struct App {
    /// Seconds since the app started, for motion; and since 1970, for dates.
    pub now: f64,
    pub clock: f64,
    pub size: (u16, u16),
    pub me: String,
    pub linked: bool,
    pub focused: bool,
    /// No animation.
    pub still: bool,
    /// Whether the start-up screen was cut short.
    hurry: bool,
    /// Did the last copy work? `None`: the terminal was asked, and doesn't say.
    pub copied: Option<bool>,
    /// `None` until the first answer.
    pub people: Option<Vec<Person>>,
    pub current: Option<String>,
    pub opened: f64,
    pub talks: HashMap<String, Talk>,
    pub offers: Vec<Offer>,
    pub transfers: Vec<Transfer>,
    pub toast: Option<Toast>,
    pub over: Option<Over>,
    pub over_since: f64,
    pub ticket: Option<(String, Option<String>)>,
    /// What is typed while there is nobody to write to.
    loose: Edit,
    pub slash: usize,
    quit_until: f64,
    stale: bool,
    asked: bool,
    out: Vec<Effect>,
}

fn s(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

impl App {
    pub fn new(me: String) -> Self {
        App {
            now: 0.0,
            clock: 0.0,
            size: (80, 24),
            me,
            linked: false,
            focused: true,
            still: false,
            hurry: false,
            copied: None,
            people: None,
            current: None,
            opened: -9.0,
            talks: HashMap::new(),
            offers: Vec::new(),
            transfers: Vec::new(),
            toast: None,
            over: None,
            over_since: -9.0,
            ticket: None,
            loose: Edit::default(),
            slash: 0,
            quit_until: -1.0,
            stale: false,
            asked: false,
            out: Vec::new(),
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Key(k) => self.key(k),
            Event::Paste(p) => self.paste(p),
            Event::Focus(f) => {
                self.focused = f;
                if let (true, Some(id)) = (f, self.current.clone()) {
                    self.note_fresh(&id);
                }
            }
            Event::Resize(w, h) => self.size = (w, h),
            Event::Note(method, params) => self.note(&method, &params),
            Event::Reply(tag, result) => self.reply(tag, result),
            Event::Lost => {
                self.linked = false;
                self.asked = false;
                self.offers.clear();
                // Without the daemon there is no telling.
                self.people.iter_mut().flatten().for_each(|p| p.online = false);
            }
            Event::Linked => {
                self.linked = true;
                self.stale = true;
                self.ask(Tag::Transfers, "transfer/list", json!({}));
                for t in self.talks.values_mut() {
                    (t.loaded, t.loading) = (false, 0);
                    t.late.clear();
                }
                if matches!(self.over, Some(Over::Page { page: Page::Ticket, .. })) {
                    self.ask_slow(Tag::Ticket, "contact/makeTicket", json!({}));
                }
                if let Some(id) = self.current.clone() {
                    self.load(&id);
                }
            }
            Event::Copied(ok) => self.copied = ok,
            Event::Tick => {}
        }
        self.settle();
        std::mem::take(&mut self.out)
    }

    /// What follows from any change: glide, expire, mark read, refresh.
    fn settle(&mut self) {
        let now = self.now;
        for t in &mut self.transfers {
            t.shown += (t.share() - t.shown) * 0.22;
            if self.still || (t.share() - t.shown).abs() < 0.004 {
                t.shown = t.share();
            }
        }
        if self.toast.as_ref().is_some_and(|t| now > t.until) {
            self.toast = None;
        }
        if let Some(id) = self.current.clone() {
            let watched = self.linked && self.focused && self.talks.get(&id).is_some_and(|t| t.loaded && t.up == 0);
            let unread = self.person_mut(&id).filter(|p| p.unread > 0);
            if let (true, Some(p)) = (watched, unread) {
                p.unread = 0;
                self.ask(Tag::Quiet, "msg/markRead", json!({"peer-id": id}));
            }
        }
        if self.stale && !self.asked && self.linked {
            (self.stale, self.asked) = (false, true);
            self.ask(Tag::People, "contact/list", json!({}));
        }
    }

    /// When to draw again by ourselves, in seconds; `None` if nothing moves.
    pub fn next_frame(&self) -> Option<f64> {
        const FAST: f64 = 0.033;
        let now = self.now;
        let since = |t: f64, span: f64| now - t < span;
        let person = self.person();
        let waiting = self.linked && person.is_some_and(|p| p.online)
            && self.talk().is_some_and(|t| t.msgs.iter().rev().take(30).any(|m| m.mine && !m.delivered && m.failed.is_none()));
        let lingering = self.transfers.iter().filter_map(|t| t.ended).map(|e| e + LINGER - now);
        let ends = lingering.chain(self.toast.as_ref().map(|t| t.until - now)).filter(|d| *d > 0.0);
        let next = ends.fold(f64::INFINITY, f64::min) + 0.01;
        if self.still {
            return next.is_finite().then_some(next);
        }
        let moving = since(SPLASH, 0.4)
            || since(self.over_since, 0.3)
            || since(self.opened, 0.6)
            || self.toast.as_ref().is_some_and(|t| since(t.born, 0.4))
            || self.transfers.iter().any(|t| t.shown != t.share())
            || self.offers.iter().any(|o| since(o.born, 0.8))
            || self.people.iter().flatten().any(|p| since(p.moved, 1.0) || since(p.wrote, 1.2))
            || self.talk().is_some_and(|t| t.msgs.last().is_some_and(|m| since(m.born, 0.6)));
        if moving {
            Some(FAST)
        } else if waiting || !self.linked || self.people.is_none() || self.transfers.iter().any(Transfer::active) {
            Some(next.min(0.12))
        } else {
            next.is_finite().then_some(next)
        }
    }

    /// How far along something is that began at `since` and takes `span`.
    pub fn k(&self, since: f64, span: f64) -> f32 {
        if self.still { 1.0 } else { ((self.now - since) / span).clamp(0.0, 1.0) as f32 }
    }

    /// Still starting up. Never longer than it takes, but for one second
    /// that lets the logo arrive; any key ends that.
    pub fn splash(&self) -> bool {
        self.people.is_none() || !(self.still || self.hurry) && self.now < SPLASH
    }

    // ---- looking things up

    pub fn person(&self) -> Option<&Person> {
        self.named(self.current.as_deref()?)
    }

    pub fn named(&self, id: &str) -> Option<&Person> {
        self.people.as_ref()?.iter().find(|p| p.id == id)
    }

    fn person_mut(&mut self, id: &str) -> Option<&mut Person> {
        self.people.as_mut()?.iter_mut().find(|p| p.id == id)
    }

    pub fn talk(&self) -> Option<&Talk> {
        self.talks.get(self.current.as_deref()?)
    }

    pub fn draft(&self) -> &Edit {
        self.talk().map_or(&self.loose, |t| &t.draft)
    }

    fn draft_mut(&mut self) -> &mut Edit {
        match self.current.as_ref().and_then(|id| self.talks.get_mut(id)) {
            Some(t) => &mut t.draft,
            None => &mut self.loose,
        }
    }

    /// The offer the keys act on: the oldest from whoever is in view.
    pub fn offer(&self) -> Option<&Offer> {
        self.offers.iter().find(|o| Some(&o.from) == self.current.as_ref())
    }

    pub fn unread(&self) -> u64 {
        self.people.iter().flatten().map(|p| p.unread).sum::<u64>() + self.offers.len() as u64
    }

    /// Transfers worth a place in the side column.
    pub fn moving(&self) -> impl Iterator<Item = &Transfer> {
        let now = self.now;
        let about_to = |t: &Transfer| t.state == "waiting" && self.named(&t.to).is_some_and(|p| p.online);
        self.transfers.iter().filter(move |t| t.active() || about_to(t) || t.ended.is_some_and(|e| now - e < LINGER))
    }

    /// Commands that fit what is typed so far.
    pub fn slashes(&self) -> Vec<&'static (&'static str, &'static str, &'static str)> {
        let t = &self.draft().text;
        if self.over.is_some() || !t.starts_with('/') || t.contains(char::is_whitespace) {
            return Vec::new();
        }
        COMMANDS.iter().filter(|(name, ..)| name.starts_with(t.as_str())).collect()
    }

    // ---- small actions

    fn ask(&mut self, tag: Tag, method: &'static str, params: Value) {
        self.out.push(Effect::Ask { tag, method, params, slow: false });
    }

    /// Whether there is nobody to ask, saying so.
    fn cut_off(&mut self) -> bool {
        if !self.linked {
            self.warn("Not connected right now. Try again in a moment.");
        }
        !self.linked
    }

    fn ask_slow(&mut self, tag: Tag, method: &'static str, params: Value) {
        self.out.push(Effect::Ask { tag, method, params, slow: true });
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.toast(text.into(), false);
    }

    fn warn(&mut self, text: impl Into<String>) {
        self.toast(text.into(), true);
    }

    fn toast(&mut self, text: String, bad: bool) {
        let read = 2.5 + text.chars().count() as f64 * 0.05;
        self.toast = Some(Toast { text, bad, born: self.now, until: self.now + read });
    }

    fn show(&mut self, over: Over) {
        self.over = Some(over);
        self.over_since = self.now;
    }

    fn prompt(&mut self, what: What) {
        let edit = if what.takes_path() {
            let cwd = std::env::current_dir().ok().and_then(|d| d.to_str().map(text::tilde));
            Edit::new(&format!("{}/", cwd.unwrap_or_else(|| "~".into()).trim_end_matches('/')))
        } else {
            Edit::default()
        };
        self.show(Over::Ask { what, edit, pick: None, pasted: false });
    }

    fn page(&mut self, page: Page) {
        match page {
            Page::Ticket => self.ask_slow(Tag::Ticket, "contact/makeTicket", json!({})),
            Page::Transfers => self.ask(Tag::Transfers, "transfer/list", json!({})),
            Page::Help => {}
        }
        self.show(Over::Page { page, up: 0 });
    }

    fn load(&mut self, id: &str) {
        let t = self.talks.entry(id.to_string()).or_default();
        t.limit = t.limit.max(PAGE);
        t.loading += 1;
        let limit = t.limit;
        self.ask(Tag::Talk(id.to_string()), "msg/history", json!({"peer-id": id, "limit": limit}));
        self.ask(Tag::Saved(id.to_string()), "file/list", json!({"peer-id": id}));
    }

    pub fn open(&mut self, id: &str) {
        if self.current.as_deref() == Some(id) {
            return;
        }
        if let Some(old) = self.current.take().and_then(|c| self.talks.get_mut(&c)) {
            (old.fresh, old.up) = (None, 0);
        }
        let started = !self.talks.contains_key(id);
        self.current = Some(id.to_string());
        self.opened = self.now;
        self.slash = 0;
        let unread = self.named(id).map_or(0, |p| p.unread);
        let loose = if started { std::mem::take(&mut self.loose) } else { Edit::default() };
        let t = self.talks.entry(id.to_string()).or_default();
        t.unread_then = unread;
        if t.draft.text.is_empty() {
            t.draft = loose;
        }
        if t.loaded {
            self.note_fresh(id);
        } else if self.linked {
            self.load(id);
        }
    }

    /// Remember where the new messages begin, before they count as read.
    fn note_fresh(&mut self, id: &str) {
        let unread = self.named(id).map_or(0, |p| p.unread);
        let Some(t) = self.talks.get_mut(id).filter(|t| t.loaded) else { return };
        let n = std::mem::take(&mut t.unread_then).max(unread) as usize;
        if n > 0 {
            let theirs = t.msgs.iter().filter(|m| !m.mine && m.kind != "file-declined").rev();
            t.fresh = theirs.take(n).last().map(|m| m.id.clone());
        }
    }

    fn step(&mut self, by: isize) {
        let Some(people) = self.people.as_ref().filter(|p| !p.is_empty()) else { return };
        let at = people.iter().position(|p| Some(&p.id) == self.current.as_ref());
        let next = at.map_or(0, |i| (i as isize + by).clamp(0, people.len() as isize - 1) as usize);
        let id = people[next].id.clone();
        self.open(&id);
    }

    /// The next person, after the one in view, with something new.
    fn next_new(&mut self) {
        let people = self.people.as_deref().unwrap_or_default();
        let at = people.iter().position(|p| Some(&p.id) == self.current.as_ref()).map_or(0, |i| i + 1);
        let has = |p: &&Person| Some(&p.id) != self.current.as_ref()
            && (p.unread > 0 || self.offers.iter().any(|o| o.from == p.id));
        match people[at..].iter().chain(&people[..at]).find(has).map(|p| p.id.clone()) {
            Some(id) => self.open(&id),
            None => self.say("Nothing new"),
        }
    }

    fn scroll(&mut self, by: isize) {
        let Some(id) = self.current.clone() else { return };
        let (rows, height) = ui::extent(self);
        let most = rows.saturating_sub(height);
        let linked = self.linked;
        let Some(t) = self.talks.get_mut(&id) else { return };
        t.up = (t.up as isize).saturating_add(by).clamp(0, most as isize) as usize;
        if by > 0 && t.up == most && !t.all && t.loaded && linked {
            t.limit = t.limit.saturating_mul(2);
            t.loaded = false;
            self.load(&id);
        }
    }

    fn answer(&mut self, id: String, accept: bool, dir: &str) {
        let mut params = json!({"id": id, "accept": accept});
        if !dir.is_empty() {
            params["dir"] = json!(paths::expand(dir));
        }
        self.ask(Tag::Quiet, "file/respond", params);
    }

    /// F2, F3, F4. With no offer in view, go to one first instead.
    fn answer_key(&mut self, key: u8) {
        let Some(id) = self.offer().map(|o| o.id.clone()) else {
            match self.offers.first().map(|o| o.from.clone()) {
                Some(from) => self.open(&from),
                None => self.say("No file is waiting for an answer"),
            }
            return;
        };
        match key {
            2 => self.answer(id, true, ""),
            3 => self.prompt(What::SaveOffer { id }),
            _ => self.answer(id, false, ""),
        }
    }

    fn send_file(&mut self, to: String, path: &str) {
        let path = paths::expand(path);
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.say(format!("Preparing {}", text::line(&name)));
        self.ask_slow(Tag::Say(""), "blob/send", json!({"to": to, "path": path}));
    }

    // ---- keys

    fn key(&mut self, k: KeyEvent) {
        self.hurry = true;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        let alt = k.modifiers.contains(KeyModifiers::ALT) && !k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('q') if ctrl => return self.out.push(Effect::Quit),
            KeyCode::Char('c') if ctrl => {
                if self.over.is_some() {
                    return self.key_over(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
                }
                if self.now < self.quit_until {
                    self.out.push(Effect::Quit);
                } else {
                    self.quit_until = self.now + 3.0;
                    self.say("Press Ctrl+C again to close gossip");
                }
                return;
            }
            KeyCode::Char('k') if ctrl => return self.show(Over::Find { edit: Edit::default(), pick: 0 }),
            KeyCode::Char('n') if ctrl => return self.prompt(What::Ticket),
            KeyCode::Char('t') if ctrl => return self.page(Page::Ticket),
            KeyCode::Char('o') if ctrl => return self.act(Action::SendFile),
            KeyCode::F(1) => return self.page(Page::Help),
            _ => {}
        }
        if self.over.is_some() {
            return self.key_over(k);
        }
        let page = ui::extent(self).1.saturating_sub(2).max(1) as isize;
        match k.code {
            KeyCode::F(n @ 2..=4) => self.answer_key(n),
            KeyCode::Up | KeyCode::Down if alt || ctrl => self.step(if k.code == KeyCode::Up { -1 } else { 1 }),
            KeyCode::PageUp => self.scroll(page),
            KeyCode::PageDown => self.scroll(-page),
            KeyCode::Home if ctrl => self.scroll(isize::MAX),
            KeyCode::End if ctrl => self.scroll(isize::MIN + 1),
            KeyCode::Esc => {
                self.toast = None;
                self.scroll(isize::MIN + 1);
            }
            KeyCode::Tab | KeyCode::BackTab => match self.slashes().get(self.slash).copied() {
                Some((name, args, _)) => {
                    *self.draft_mut() = Edit::new(&format!("{name}{}", if args.is_empty() { "" } else { " " }));
                    self.slash = 0;
                }
                None => self.next_new(),
            },
            KeyCode::Up | KeyCode::Down => {
                let down = k.code == KeyCode::Down;
                let n = self.slashes().len();
                if n > 0 {
                    self.slash = (self.slash + if down { 1 } else { n - 1 }) % n;
                } else if !self.draft_mut().vertical(down) {
                    // Terminals also turn the mouse wheel into these keys.
                    self.scroll(if down { -1 } else { 1 });
                }
            }
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => self.draft_mut().insert("\n"),
            KeyCode::Char('j') if ctrl => self.draft_mut().insert("\n"),
            KeyCode::Enter => self.enter(),
            _ => {
                if self.draft_mut().key(k) {
                    self.slash = 0;
                }
            }
        }
    }

    fn paste(&mut self, p: String) {
        let p = text::clean(&p.replace("\r\n", "\n").replace('\r', "\n"));
        // The frame of our own ticket page, if it was selected there.
        let p = if p.trim_start_matches(['│', ' ']).starts_with("gossip:") { p.replace('│', " ") } else { p };
        // One that was copied off a screen may have come apart into lines.
        let p = if is_ticket(&p) { p.split_whitespace().collect() } else { p };
        if let Some(Over::Find { edit, .. } | Over::Ask { edit, .. }) = &mut self.over {
            return edit.insert(p.trim());
        }
        self.over = None;
        // A ticket is for adding someone, and a dropped file is for sending;
        // Esc puts either into the message instead.
        let what = match self.current.clone() {
            _ if !self.draft().text.is_empty() => None,
            _ if is_ticket(&p) => Some(What::Ticket),
            Some(to) => paths::dropped(&p).map(|_| What::SendFile { to }),
            None => None,
        };
        match what {
            Some(what) => self.show(Over::Ask { what, edit: Edit::new(p.trim()), pick: None, pasted: true }),
            None => self.draft_mut().insert(&p),
        }
    }

    fn enter(&mut self) {
        let typed = self.draft().text.clone();
        if typed.starts_with('/') {
            let whole = match self.slashes().get(self.slash) {
                Some((name, args, _)) if typed != *name && args.is_empty() => name.to_string(),
                _ => typed,
            };
            return self.command(&whole);
        }
        let message = typed.trim_end().trim_start_matches('\n');
        if message.trim().is_empty() {
            return;
        }
        let Some(to) = self.current.clone() else {
            return self.say("Choose someone first: Ctrl+K finds them, Ctrl+N adds them");
        };
        if !self.linked {
            return self.warn("Not connected right now. Your message is kept here.");
        }
        // A leading space only says "not a command".
        let message = if message.starts_with(" /") { &message[1..] } else { message }.to_string();
        self.draft_mut().take();
        if let Some(t) = self.talks.get_mut(&to) {
            t.up = 0;
            t.back.clear();
        }
        self.ask(Tag::Sent { to: to.clone(), text: message.clone() }, "msg/send", json!({"to": to, "body": message}));
    }

    fn command(&mut self, line: &str) {
        let mut done = true;
        let command = parse_command(line);
        let asks = match &command {
            Command::Add(what, _) | Command::File(what) | Command::SaveDir(what) | Command::Export(what) => !what.is_empty(),
            Command::Allow(_) | Command::Block(_) | Command::Ask(_) | Command::Files(_) | Command::Downloads => true,
            _ => false,
        };
        if asks && self.cut_off() {
            return;
        }
        match command {
            Command::Empty | Command::Say(_) => {}
            Command::Help => self.page(Page::Help),
            Command::Id => self.act(Action::MyId),
            Command::Quit => self.act(Action::Quit),
            Command::Ticket => self.page(Page::Ticket),
            Command::Add(ticket, _) if ticket.is_empty() => self.prompt(What::Ticket),
            Command::Add(ticket, name) => self.add(&ticket, name.as_deref().unwrap_or("")),
            Command::Contacts => self.show(Over::Find { edit: Edit::default(), pick: 0 }),
            Command::To(who) if who.is_empty() => self.show(Over::Find { edit: Edit::default(), pick: 0 }),
            Command::To(who) => done = self.with(&who, |app, id| app.open(&id)),
            Command::Remove(who) => done = self.with(&who, |app, id| app.act(Action::Remove(id))),
            Command::Allow(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "accept"))),
            Command::Block(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "reject"))),
            Command::Ask(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "ask"))),
            Command::File(path) if path.is_empty() => self.act(Action::SendFile),
            Command::File(path) => match self.current.clone() {
                Some(to) => self.send_file(to, &path),
                None => self.say("Choose someone first with Ctrl+K"),
            },
            Command::Transfers => self.page(Page::Transfers),
            Command::Downloads => self.ask(Tag::Say("Received files are saved to {downloads-dir}"), "status", json!({})),
            Command::SaveDir(dir) if dir.is_empty() => self.prompt(What::Downloads),
            Command::SaveDir(dir) => self.set_downloads(&dir),
            Command::Export(path) if path.is_empty() => self.prompt(What::Backup),
            Command::Export(path) => self.back_up(&path),
            Command::Files(rule) => match ["accept", "reject", "ask"].into_iter().find(|r| *r == rule.trim()) {
                Some(rule) => self.act(Action::FilesFromAll(rule)),
                None if rule.trim().is_empty() => self.ask(Tag::Say("Files from everyone {files.default}"), "status", json!({})),
                None => {
                    done = false;
                    self.warn("Use /files accept, /files reject or /files ask");
                }
            },
            Command::Accept(rest) => {
                let (first, dir) = rest.split_once(char::is_whitespace).unwrap_or((&rest, ""));
                if self.offers.iter().any(|o| o.id == first) {
                    self.answer(first.to_string(), true, dir.trim());
                } else if let Some(id) = self.offer().map(|o| o.id.clone()) {
                    self.answer(id, true, &rest);
                } else {
                    self.answer_key(2);
                }
            }
            Command::Decline(id) => {
                let id = if id.is_empty() { self.offer().map(|o| o.id.clone()) } else { Some(id) };
                match id {
                    Some(id) => self.answer(id, false, ""),
                    None => self.answer_key(4),
                }
            }
            Command::History(n) => {
                if let Some(id) = self.current.clone() {
                    let t = self.talks.entry(id.clone()).or_default();
                    t.limit = t.limit.max(n);
                    self.load(&id);
                }
            }
            Command::Unknown(c) => {
                done = false;
                self.warn(format!("There is no {c} command (F1 lists them). To send it as text, put a space first."));
            }
        }
        if done {
            // Where the command was typed; opening someone may have moved us.
            self.slash = 0;
            for e in self.talks.values_mut().map(|t| &mut t.draft).chain([&mut self.loose]) {
                if e.text == line || (e.text.starts_with('/') && line.starts_with(&e.text)) {
                    e.take();
                }
            }
        }
    }

    /// Do something with the contact called `who` (the one in view if empty).
    fn with(&mut self, who: &str, f: impl FnOnce(&mut Self, String)) -> bool {
        if let (true, Some(id)) = (who.is_empty(), self.current.clone()) {
            f(self, id);
            return true;
        }
        let list = json!(self.people.iter().flatten().map(|p| json!({"id": p.id, "name": p.name})).collect::<Vec<_>>());
        match pick_contact(&list, who) {
            Ok((id, _)) => f(self, id),
            Err(e) => {
                self.warn(e);
                return false;
            }
        }
        true
    }

    fn add(&mut self, ticket: &str, name: &str) {
        let mut params = json!({"ticket": ticket.trim()});
        if !name.trim().is_empty() {
            params["name"] = json!(name.trim());
        }
        self.say("Adding them…");
        self.ask(Tag::Added, "contact/addTicket", params);
    }

    fn set_downloads(&mut self, dir: &str) {
        self.ask(Tag::Say("Received files are now saved to {downloads-dir}"), "config/setDownloadsDir", json!({"path": paths::expand(dir)}));
    }

    fn back_up(&mut self, path: &str) {
        self.ask_slow(Tag::Say("Your profile is backed up in {path}. Keep it private: it is your identity."), "profile/export", json!({"path": paths::expand(path)}));
    }

    pub fn act(&mut self, action: Action) {
        if matches!(action, Action::Files(..) | Action::FilesFromAll(_)) && self.cut_off() {
            return;
        }
        match action {
            Action::Open(id) => self.open(&id),
            Action::Add => self.prompt(What::Ticket),
            Action::SendFile => match self.current.clone() {
                Some(to) => self.prompt(What::SendFile { to }),
                None => self.say("Choose someone first with Ctrl+K"),
            },
            Action::Page(p) => self.page(p),
            Action::Files(id, rule) => {
                let name = self.named(&id).map_or(String::new(), |p| p.name.clone());
                let done = match rule {
                    "accept" => format!("Files from {name} are saved without asking"),
                    "reject" => format!("Files from {name} are not accepted, and they aren't told"),
                    _ => format!("You are asked about each file from {name}"),
                };
                self.stale = true;
                self.ask(Tag::Done(done), "config/setContactFilePolicy", json!({"id": id, "policy": rule}));
            }
            Action::FilesFromAll(rule) => self.ask(Tag::Say("Files from everyone {default}"), "config/setFilePolicy", json!({"default": rule})),
            Action::Remove(id) => self.prompt(What::Remove { id }),
            Action::Downloads => self.prompt(What::Downloads),
            Action::Backup => self.prompt(What::Backup),
            Action::MyId => {
                self.out.push(Effect::Copy(self.me.clone()));
                self.say(format!("Your id, copied: {}", self.me));
            }
            Action::Quit => self.out.push(Effect::Quit),
        }
    }

    // ---- what lies over the conversation

    /// People and things to do that fit `query`, best first.
    pub fn choices(&self, query: &str) -> Vec<Choice> {
        let mut all: Vec<Choice> = Vec::new();
        let mut add = |name: String, note: String, action| all.push(Choice { name, note, online: None, action });
        let person = self.person();
        if let Some(p) = person {
            add(format!("Send {} a file", p.name), "Ctrl+O".into(), Action::SendFile);
        }
        add("Add someone".into(), "Ctrl+N".into(), Action::Add);
        add("My ticket".into(), "Ctrl+T".into(), Action::Page(Page::Ticket));
        add("Files on their way".into(), String::new(), Action::Page(Page::Transfers));
        add("Help".into(), "F1".into(), Action::Page(Page::Help));
        if let Some(p) = person {
            for (rule, what) in [("ask", "ask me each time"), ("accept", "save without asking"), ("reject", "don't accept")] {
                let now = if p.files == rule { "now".into() } else { String::new() };
                add(format!("Files from {}: {what}", p.name), now, Action::Files(p.id.clone(), rule));
            }
        }
        add("Where received files go".into(), String::new(), Action::Downloads);
        add("Back up my profile".into(), String::new(), Action::Backup);
        add("My id".into(), String::new(), Action::MyId);
        if let Some(p) = person {
            add(format!("Remove {}", p.name), String::new(), Action::Remove(p.id.clone()));
        }
        add("Close gossip".into(), "Ctrl+Q".into(), Action::Quit);
        let people = self.people.iter().flatten().map(|p| Choice {
            name: p.name.clone(),
            note: match &p.last {
                _ if p.unread > 0 => format!("{} new", p.unread),
                Some(l) => format!("last message {}", ui::when(l.ts, self.clock)),
                None => String::new(),
            },
            online: Some(p.online),
            action: Action::Open(p.id.clone()),
        });
        let q = query.trim().to_lowercase();
        let mut hits: Vec<(u8, Choice)> = people.chain(all).filter_map(|c| Some((fit(&c.name.to_lowercase(), &q)?, c))).collect();
        hits.sort_by_key(|(rank, _)| *rank);
        hits.into_iter().map(|(_, c)| c).collect()
    }

    fn key_over(&mut self, k: KeyEvent) {
        let Some(over) = self.over.take() else { return };
        match over {
            Over::Page { page, up } => {
                let most = ui::page_overflow(self, page) as isize;
                let by = match k.code {
                    KeyCode::Up => -1,
                    KeyCode::Down => 1,
                    KeyCode::PageUp => -10,
                    KeyCode::PageDown | KeyCode::Char(' ') => 10,
                    _ => return,
                };
                self.over = Some(Over::Page { page, up: (up as isize + by).clamp(0, most) as usize });
            }
            Over::Find { mut edit, mut pick } => {
                let n = self.choices(&edit.text).len();
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        if let Some(c) = self.choices(&edit.text).into_iter().nth(pick) {
                            self.act(c.action);
                        }
                        return;
                    }
                    KeyCode::Up | KeyCode::BackTab => pick = (pick + n.max(1) - 1) % n.max(1),
                    KeyCode::Down | KeyCode::Tab => pick = (pick + 1) % n.max(1),
                    _ if edit.key(k) => pick = 0,
                    _ => {}
                }
                self.over = Some(Over::Find { edit, pick });
            }
            Over::Ask { what, mut edit, mut pick, pasted } => {
                let list = if what.takes_path() { paths::complete(&edit.text) } else { Vec::new() };
                let fill = |edit: &mut Edit, e: &paths::Entry| {
                    let dir = paths::split(&edit.text).0.to_string();
                    *edit = Edit::new(&format!("{dir}{}{}", e.name, if e.dir { "/" } else { "" }));
                };
                match k.code {
                    KeyCode::Esc => {
                        if pasted {
                            self.draft_mut().insert(&edit.text);
                        }
                        return;
                    }
                    KeyCode::Tab => {
                        if let Some(e) = list.get(pick.unwrap_or(0)) {
                            fill(&mut edit, e);
                            pick = None;
                        }
                    }
                    KeyCode::Down if !list.is_empty() => pick = Some(pick.map_or(0, |p| (p + 1) % list.len())),
                    KeyCode::Up if !list.is_empty() => pick = Some(pick.map_or(0, |p| p + list.len() - 1) % list.len()),
                    KeyCode::Enter => {
                        let chosen = pick.and_then(|p| list.get(p));
                        if let Some(e) = chosen {
                            fill(&mut edit, e);
                            if e.dir {
                                self.over = Some(Over::Ask { what, edit, pick: None, pasted });
                                return;
                            }
                        }
                        return self.submit(what, edit, pasted);
                    }
                    _ if edit.key(k) => pick = None,
                    _ => {}
                }
                self.over = Some(Over::Ask { what, edit, pick, pasted });
            }
        }
    }

    fn submit(&mut self, what: What, edit: Edit, pasted: bool) {
        let typed = edit.text.trim().to_string();
        let again = |app: &mut Self, what, why: &str| {
            app.over = Some(Over::Ask { what, edit: edit.clone(), pick: None, pasted });
            app.warn(why);
        };
        if self.cut_off() {
            self.over = Some(Over::Ask { what, edit, pick: None, pasted });
            return;
        }
        match what {
            What::Ticket => {
                let (ticket, name) = typed.split_once(char::is_whitespace).unwrap_or((&typed, ""));
                if !ticket.starts_with("gossip:") {
                    again(self, What::Ticket, "A ticket starts with gossip: and is one long line");
                } else if name.trim().is_empty() {
                    self.prompt(What::Name { ticket: ticket.into() });
                } else {
                    self.add(ticket, name);
                }
            }
            What::Name { ticket } => self.add(&ticket, &typed),
            What::SendFile { to } => {
                if !paths::expand(&typed).exists() {
                    return again(self, What::SendFile { to }, "There is no such file or folder");
                }
                self.send_file(to, &typed);
            }
            What::SaveOffer { id } => self.answer(id, true, &typed),
            What::Downloads => self.set_downloads(&typed),
            What::Backup => {
                if paths::expand(&typed).is_dir() {
                    return again(self, What::Backup, "Add a file name, like gossip-backup");
                }
                self.back_up(&typed);
            }
            What::Remove { id } => {
                let name = self.named(&id).map_or(String::new(), |p| p.name.clone());
                if !typed.eq_ignore_ascii_case(&name) {
                    return again(self, What::Remove { id }, &format!("Type {name} to remove them, or press Esc"));
                }
                self.ask(Tag::Removed(id.clone()), "contact/remove", json!({"id": id}));
            }
        }
    }

    // ---- the daemon

    fn reply(&mut self, tag: Tag, result: Result<Value, String>) {
        if tag == Tag::People {
            self.asked = false;
        }
        if let Tag::Talk(t) = &tag {
            let t = self.talks.entry(t.clone()).or_default();
            t.loading = t.loading.saturating_sub(1);
        }
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                match tag {
                    // Give the text back rather than losing it.
                    Tag::Sent { to, text } => {
                        self.talks.entry(to).or_default().give_back(&text);
                    }
                    Tag::People | Tag::Transfers | Tag::Talk(_) | Tag::Saved(_) if !self.linked => return,
                    // An older daemon doesn't keep read marks.
                    Tag::Quiet if e.starts_with("unknown method") => return,
                    _ => {}
                }
                return self.warn(e);
            }
        };
        match tag {
            Tag::People => self.set_people(&v),
            Tag::Transfers => {
                for t in v.as_array().into_iter().flatten() {
                    self.set_transfer(t, true);
                }
            }
            Tag::Talk(id) => self.set_talk(&id, &v),
            Tag::Saved(id) => {
                let files = v.as_array().into_iter().flatten().filter(|f| f["direction"] == "received");
                let saved = files.filter_map(|f| Some((s(f, "id"), f["path"].as_str()?.to_string())));
                self.talks.entry(id).or_default().saved.extend(saved);
            }
            Tag::Ticket => {
                let ticket = s(&v, "ticket");
                if matches!(self.over, Some(Over::Page { page: Page::Ticket, .. })) {
                    self.out.push(Effect::Copy(ticket.clone()));
                }
                self.ticket = Some((ticket, v["warning"].as_str().map(str::to_string)));
            }
            Tag::Added => {
                let (id, name) = (s(&v, "id"), text::line(&s(&v, "name")));
                self.stale = true;
                self.open(&id);
                match v["warning"].as_str() {
                    Some(w) => self.warn(format!("Added {name}. {w}")),
                    None => self.say(format!("Added {name}. Messages arrive once they have added you too.")),
                }
            }
            Tag::Removed(id) => {
                self.talks.remove(&id);
                self.stale = true;
                self.people.iter_mut().for_each(|p| p.retain(|p| p.id != id));
                if self.current.take_if(|c| *c == id).is_some() {
                    if let Some(next) = self.people.iter().flatten().next().map(|p| p.id.clone()) {
                        self.open(&next);
                    }
                }
                self.say(format!("Removed {}. Your history with them is kept.", text::line(&s(&v, "name"))));
            }
            Tag::Say("") => match v["status"].as_str() {
                Some("waiting") => self.say(format!("{} will be sent when they come online", text::line(&s(&v, "name")))),
                _ => self.toast = None,
            },
            Tag::Say(template) => {
                let (before, rest) = template.split_once('{').unwrap_or((template, ""));
                let (field, after) = rest.split_once('}').unwrap_or(("", ""));
                let value = field.split('.').fold(&v, |v, k| &v[k]).as_str().unwrap_or("");
                let value = match value {
                    "accept" => "are saved without asking".into(),
                    "reject" => "are not accepted, and they aren't told".into(),
                    "ask" => "are saved once you say so".into(),
                    v => text::tilde(v),
                };
                self.say(format!("{before}{value}{after}"));
            }
            Tag::Done(said) => self.say(said),
            Tag::Sent { .. } | Tag::Quiet => {}
        }
    }

    fn set_people(&mut self, v: &Value) {
        let first = self.people.is_none();
        let old: HashMap<String, Person> = self.people.take().into_iter().flatten().map(|p| (p.id.clone(), p)).collect();
        let mut people: Vec<Person> = v.as_array().into_iter().flatten().map(|c| {
            let id = s(c, "id");
            let was = old.get(&id);
            let (online, unread) = (c["online"] == true, c["unread"].as_u64().unwrap_or(0));
            let l = &c["last"];
            Person {
                name: text::line(&s(c, "name")),
                path: c["path"].as_str().map(str::to_string),
                undelivered: c["undelivered"].as_u64().unwrap_or(0),
                turned_away: c["turned-away"] == true,
                files: s(c, "files"),
                last: l.is_object().then(|| Last { kind: s(l, "kind"), body: s(l, "body"), ts: l["ts"].as_f64().unwrap_or(0.0), mine: l["mine"] == true }),
                moved: match was {
                    Some(p) if p.online == online => p.moved,
                    None if first && !online => -9.0,
                    _ => self.now,
                },
                wrote: match was {
                    Some(p) if unread <= p.unread => p.wrote,
                    None if first => -9.0,
                    _ => self.now,
                },
                id,
                online,
                unread,
            }
        }).collect();
        // Whoever wrote last is on top.
        people.sort_by(|a, b| {
            let ts = |p: &Person| p.last.as_ref().map_or(0.0, |l| l.ts);
            ts(b).total_cmp(&ts(a)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        // Removed by another client: whatever is being typed was for them, so
        // nobody else is opened in their place.
        if let Some(gone) = self.current.take_if(|c| !people.iter().any(|p| p.id == *c)) {
            if let Some(p) = old.get(&gone) {
                self.warn(format!("{} is no longer among your contacts", p.name));
            }
        }
        let nobody = people.is_empty();
        let top = people.first().filter(|_| old.is_empty()).map(|p| p.id.clone());
        self.people = Some(people);
        if let (None, Some(id)) = (&self.current, top) {
            self.open(&id);
        }
        // Someone new here needs their own ticket before anything else.
        if nobody && self.ticket.is_none() {
            self.ask_slow(Tag::Ticket, "contact/makeTicket", json!({}));
        }
    }

    fn set_talk(&mut self, id: &str, v: &Value) {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
        let t = self.talks.entry(id.to_string()).or_default();
        let born: HashMap<(String, bool), f64> = t.msgs.iter().map(|m| ((m.id.clone(), m.mine), m.born)).collect();
        t.all = (list.len() as u32) < t.limit;
        t.msgs = list.iter().filter(|m| shown(&s(m, "kind"))).map(|m| {
            let mine = m["from"] != id;
            let mid = s(m, "id");
            Msg {
                born: born.get(&(mid.clone(), mine)).copied().unwrap_or(-9.0),
                id: mid,
                mine,
                kind: s(m, "kind"),
                body: s(m, "body"),
                ts: m["ts"].as_f64().unwrap_or(0.0),
                delivered: m["delivered"] != false,
                failed: m["failed"].as_str().map(text::line),
            }
        }).collect();
        t.loaded = true;
        // What came since we asked may be missing from the answer.
        let late = if t.loading == 0 { std::mem::take(&mut t.late) } else { t.late.clone() };
        for m in late {
            if !t.msgs.iter().any(|o| o.id == m.id && o.mine == m.mine) {
                t.msgs.push(m);
            }
        }
        if self.current.as_deref() == Some(id) {
            self.note_fresh(id);
        }
    }

    fn set_transfer(&mut self, v: &Value, listed: bool) {
        let id = s(v, "id");
        let (state, sent) = (s(v, "state"), v["sent"].as_u64().unwrap_or(0));
        let over = matches!(state.as_str(), "done" | "failed");
        let i = self.transfers.iter().position(|t| t.id == id).unwrap_or_else(|| {
            self.transfers.push(Transfer {
                id,
                to: s(v, "to"),
                to_name: text::line(&s(v, "to-name")),
                name: text::line(&s(v, "name")),
                size: 0,
                sent: 0,
                state: String::new(),
                error: String::new(),
                started: v["started"].as_f64().unwrap_or(0.0),
                from: None,
                // One that was over before we came is not news.
                ended: (listed && over).then_some(-99.0),
                shown: if listed { 1.0 } else { 0.0 },
            });
            self.transfers.len() - 1
        });
        let now = self.now;
        let t = &mut self.transfers[i];
        (t.size, t.sent, t.error) = (v["size"].as_u64().unwrap_or(0), sent, s(v, "error"));
        if state == "sending" && t.from.is_none() {
            t.from = Some((now, sent));
        }
        t.ended = if over { t.ended.or(Some(now)) } else { None };
        t.state = state;
    }

    fn arrived(&mut self, with: &str, mine: bool, p: &Value) {
        self.stale = true;
        let (id, kind) = (s(p, "id"), s(p, "kind"));
        let msg = Msg { id: id.clone(), mine, kind: kind.clone(), body: s(p, "body"), ts: p["ts"].as_f64().unwrap_or(0.0), delivered: !mine, failed: None, born: self.now };
        let Some(t) = self.talks.get_mut(with).filter(|_| shown(&kind)) else { return };
        if t.loading > 0 {
            t.late.push(msg.clone());
        }
        if !t.loaded || t.msgs.iter().any(|m| m.id == id && m.mine == mine) {
            return;
        }
        let up = t.up;
        let reading = up > 0 && self.current.as_deref() == Some(with);
        let before = if reading { ui::extent(self).0 } else { 0 };
        self.talks.get_mut(with).expect("just seen").msgs.push(msg);
        // Someone reading further up keeps their place.
        if reading {
            let grown = ui::extent(self).0.saturating_sub(before);
            self.talks.get_mut(with).expect("just seen").up = up + grown;
        }
    }

    /// A file for `to` got there, or never will: the history says which.
    fn settled(&mut self, to: &str) {
        self.stale = true;
        if self.talks.get(to).is_some_and(|t| t.loaded) {
            self.load(to);
        }
    }

    fn note(&mut self, method: &str, p: &Value) {
        match method {
            "msg/received" => self.arrived(&s(p, "from"), false, p),
            "msg/sent" => self.arrived(&s(p, "to"), true, p),
            "msg/delivered" => {
                self.stale = true;
                let id = s(p, "msg-id");
                if let Some(t) = self.talks.get_mut(&s(p, "to")) {
                    // A file has only arrived once its bytes have.
                    let sent = t.msgs.iter_mut().chain(&mut t.late).filter(|m| m.mine && m.id == id && m.kind != "file");
                    sent.for_each(|m| m.delivered = true);
                }
            }
            "msg/read" | "peer/presence" | "queue/update" | "contact/changed" => self.stale = true,
            "transfer/update" => {
                self.set_transfer(p, false);
                if p["state"] == "done" {
                    self.settled(&s(p, "to"));
                }
            }
            "transfer/failed" => {
                self.settled(&s(p, "to"));
                self.warn(format!("Could not send {}: {}", text::line(&s(p, "name")), text::line(&s(p, "error"))));
            }
            "file/incoming" => {
                let id = s(p, "id");
                if !self.offers.iter().any(|o| o.id == id) {
                    self.offers.push(Offer {
                        id,
                        from: s(p, "from"),
                        from_name: text::line(&s(p, "from-name")),
                        name: text::line(&s(p, "name")),
                        size: p["size"].as_u64().unwrap_or(0),
                        born: self.now,
                    });
                }
            }
            "file/answered" => self.offers.retain(|o| o.id != s(p, "id")),
            "file/received" => {
                let (from, name) = (s(p, "from"), text::line(&s(p, "name")));
                self.say(format!("Saved {name} to {}", text::tilde(&s(p, "path"))));
                self.ask(Tag::Saved(from.clone()), "file/list", json!({"peer-id": from}));
            }
            "log" => {
                if let Some(m) = p["message"].as_str() {
                    self.warn(text::line(m));
                }
            }
            _ => {}
        }
    }
}

/// A ticket and nothing else.
fn is_ticket(s: &str) -> bool {
    s.trim_start().starts_with("gossip:") && s.trim().lines().all(|l| !l.trim().contains(char::is_whitespace))
}

/// How well `name` fits what was typed; lower is better.
fn fit(name: &str, q: &str) -> Option<u8> {
    if q.is_empty() || name.starts_with(q) {
        return Some(0);
    }
    if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) {
        return Some(1);
    }
    if name.contains(q) {
        return Some(2);
    }
    let mut letters = name.chars();
    q.chars().filter(|c| !c.is_whitespace()).all(|c| letters.any(|l| l == c)).then_some(3)
}
