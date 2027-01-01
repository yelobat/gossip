//! What the app knows and how it reacts. No drawing, no waiting: events go
//! in, and what should be done about them comes out.

use std::collections::HashMap;

use gossip_client::serde_json::{json, Value};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::edit::Edit;
use crate::plain::{parse_command, pick_contact, Command};
use crate::theme::Theme;
use crate::{paths, rich, text, ui};

mod answer;
mod files;
mod groups;
mod menu;
mod sessions;
mod status;
mod talks;
mod trust;
pub use answer::{about_approving, Answer, Ask, Reply};
pub use files::{File, Form, Picture};
pub use groups::{join, Group};
#[cfg(test)]
pub use menu::letters;
pub use sessions::{Did, Session, VIEW};
pub use status::{Only, Status};
pub use talks::Pair;
use groups::COLOURS;
pub use trust::Grant;

/// How much of a conversation is loaded at first; scrolling up doubles it.
const PAGE: u32 = 200;
/// So many messages of all conversations are asked for at once.
const RECENT: u32 = 200;
/// gossipd gives no more at once.
pub const MOST: u32 = 1000;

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
    Ask { tag: Tag, method: &'static str, params: Value },
    Copy(String),
    /// Open a file with the system's program for it, or show where it is.
    Show(String),
    Quit,
}

/// Why something was asked, so the answer finds its place.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    People,
    /// Who talks with whom.
    Pairs,
    /// Who the person here is.
    Me,
    Talk(String),
    /// Messages of all conversations: the last ones, those before them, and
    /// those with these words.
    Recent,
    Older,
    Found(String),
    Groups,
    Labels,
    Trust,
    Files,
    /// Whether what they ask may be allowed here.
    Approving,
    /// Those of Claude Code, and what is in one.
    Sessions,
    Session(String),
    /// A small picture of the file with this key.
    Picture(String),
    /// What is inside the file with this key.
    Inside(String),
    /// How much is in the folder at this path, and that it is packed.
    About(String),
    /// Which packing it was, as the same folder may be packed twice.
    Packed(u64),
    Saved(String),
    Ticket,
    Added,
    Removed(String),
    Sent { to: String, name: String, text: String },
    /// An answer to what `name` asks, with what one wrote for it.
    Answered { to: String, name: String, words: String, done: String },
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
    pub from: String,
}

/// What is known about an agent, of ours or of a contact.
#[derive(Default)]
pub struct Agent {
    pub about: String,
    pub program: String,
    /// The rest only of ours: where it works, since when, when it was last
    /// here, and how many messages it sent and got.
    pub folder: String,
    pub since: Option<f64>,
    pub sessions: u64,
    pub sent: u64,
    pub received: u64,
    /// It waits for a message, from this address or (empty) from anyone.
    pub waiting: Option<String>,
    /// Whether it is told of new messages when it does nothing. `None`: this
    /// gossipd doesn't know.
    pub listening: Option<bool>,
    /// The last message of ours that it has read, and when. 0: it had that
    /// before it first said so, if it ever read it.
    pub read: Option<(u64, f64)>,
    /// How many messages it has not read. `None`: it doesn't say.
    pub behind: Option<u64>,
}

impl Agent {
    /// How many messages it has yet to read, if any.
    pub fn missed(&self) -> Option<u64> {
        self.behind.filter(|n| *n > 0)
    }
}

/// An address is an account, and for an agent a slash and its name.
pub fn account(id: &str) -> &str {
    id.split('/').next().unwrap_or_default()
}

pub struct Person {
    pub id: String,
    /// What they are called here, or else their own.
    pub name: String,
    pub real: String,
    pub online: bool,
    pub path: Option<String>,
    pub unread: u64,
    pub undelivered: u64,
    pub turned_away: bool,
    /// Their gossip is too old for what agents write or get.
    pub outdated: bool,
    /// Whether their packages are unpacked without asking.
    pub unpacks: bool,
    pub files: String,
    /// `None` for a person.
    pub agent: Option<Agent>,
    /// One of our own agents.
    pub own: bool,
    pub last: Option<Last>,
}

#[derive(Clone)]
pub struct Msg {
    /// Its number among what one account wrote to another.
    pub seq: u64,
    /// Unlike its number, unique.
    pub key: String,
    pub from: String,
    pub from_name: String,
    pub to: String,
    pub to_name: String,
    /// Written by the person at this screen.
    pub mine: bool,
    /// On its way from here: by them, or by an agent of theirs.
    pub sent: bool,
    pub kind: String,
    pub body: String,
    pub ts: f64,
    pub delivered: bool,
    /// The agent it is for did not get it, because of its group.
    pub held: bool,
    /// Why a file of ours will not get there.
    pub failed: Option<String>,
}

#[derive(Default)]
pub struct Talk {
    pub msgs: Vec<Msg>,
    pub loaded: bool,
    limit: u32,
    /// Nothing older is left.
    pub all: bool,
    pub draft: Edit,
    /// How many pieces of code were copied, from the newest back.
    pub copied: usize,
    /// Between two agents of ours: write to the second, not to the first.
    pub to_other: bool,
    /// Rows scrolled up from the newest.
    pub up: usize,
    /// In a session: what went into the tools and came out is shown.
    pub whole: bool,
    /// The first message that was new when the conversation was opened.
    pub fresh: Option<String>,
    unread_then: u64,
    /// Where received files were saved, by message key.
    pub saved: HashMap<String, String>,
    /// Histories asked for and not here yet, and what arrived meanwhile.
    loading: u32,
    late: Vec<Msg>,
    /// Unsent messages that are back at the start of the draft.
    back: String,
}

impl Talk {
    /// Between two agents of ours, what is written goes to whoever spoke last;
    /// but not to somebody else once it is begun.
    fn aim(&mut self, id: &str) {
        if self.draft.text.is_empty() {
            self.to_other = self.msgs.iter().rfind(|m| m.kind != "note").is_some_and(|m| m.from == talks::sides(id).1);
        }
    }

    /// The daemon did not take `text`: put it before what is being written,
    /// after any that came back earlier.
    fn give_back(&mut self, text: &str) {
        let Some(rest) = self.draft.text.strip_prefix(&self.back) else {
            self.back.clear();
            return self.give_back(text);
        };
        // Whoever went on writing at the end of those has that line whole.
        let line = if self.back.is_empty() { 0 } else { rest.find('\n').unwrap_or(rest.len()) };
        let (more, rest) = rest.split_at(line);
        let (more, rest) = (more.to_string(), rest.trim_start_matches('\n').to_string());
        self.back += &more;
        // And goes on where they were.
        let (at, left) = (self.draft.at, self.draft.text.len() - self.draft.at);
        let before = !self.back.is_empty() && at < self.back.len();
        if !self.back.is_empty() {
            self.back.push('\n');
        }
        self.back.push_str(text);
        self.draft = Edit::new(&if rest.is_empty() { self.back.clone() } else { format!("{}\n{rest}", self.back) });
        self.draft.at = if before { at } else { self.draft.text.len() - left.min(rest.len()) };
    }
}

pub struct Toast {
    pub text: String,
    pub bad: bool,
    pub until: f64,
    /// When it was said what came of something.
    told: Option<f64>,
}

/// What is asked at the bottom of the screen.
pub enum Over {
    Find { edit: Edit, pick: usize },
    Ask { what: What, edit: Edit, pick: Option<usize>, pasted: bool },
    Pick { title: String, list: Vec<Choice>, pick: usize },
    /// Whether `id` may give our `agent` work; and until when they could as
    /// this was opened.
    Trust { agent: String, id: String, until: Option<f64>, pick: usize },
    Send(Form),
    /// What a session asks.
    Answer(Answer),
    /// What it means to allow things here; and what one wanted to allow.
    Switch { then: Option<Box<Answer>>, pick: usize },
    /// What one was answering is over, with what to say of it.
    Gone(String),
    Page { page: Page, up: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Ticket,
    Name { ticket: String },
    /// To these, or to whoever is chosen then.
    SendFile { to: Vec<String> },
    /// The same message to each.
    Tell { to: Vec<String> },
    /// Of the page, show only this.
    Only,
    MyName,
    SaveOffer { id: String },
    Downloads,
    Backup,
    Remove { id: String },
    Group { ids: Vec<String> },
    Rename { group: String },
    NewLabel { ids: Vec<String> },
    RenameLabel { name: String },
    Called { id: String },
    /// How long `id` may give our `agent` work; and until when they could as
    /// this was asked.
    Trust { agent: String, id: String, until: Option<f64> },
    /// One's own answer to a question of Claude's.
    Own(Box<Answer>),
    /// What Claude should do instead.
    Instead(Box<Answer>),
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
    Agent,
    Listen,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Open(String),
    /// Back to the page with everything.
    Status,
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
    Prompt(What),
    /// Save an offered file; `always` do so with those of this account
    /// ("accept"), or unpack them ("unpack").
    Accept { id: String, with: String, unpack: bool, always: &'static str },
    Labels,
    ChangeLabel(String),
    /// Put these into the group.
    Group(String, Vec<String>),
    AboutGroup(String),
    /// Whether somebody may give our agent work: its name, and who.
    Trust(String, String),
    /// `F5`.
    AskTrust,
    /// Whether one may allow here what Claude asks to do.
    Approving(bool),
    /// To what a session asks; only in the box that shows it.
    Reply(Reply),
    /// Ask gossipd for this, and say so once it is done.
    Call(&'static str, Value, String),
}

pub struct Choice {
    /// The key that chooses it.
    pub key: char,
    pub name: String,
    /// Also found by this.
    pub also: String,
    pub note: String,
    /// Somebody: whether they are there.
    pub online: Option<bool>,
    pub colour: Option<usize>,
    pub action: Action,
}

pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("/add", "<ticket> [name]", "add someone from their ticket"),
    ("/ticket", "", "show your ticket, to be added"),
    ("/agent", "", "let an agent write here"),
    ("/to", "<name>", "talk to someone"),
    ("/status", "", "everything: who, what was said, and files"),
    ("/file", "<path>", "send a file or folder"),
    ("/accept", "[folder]", "save the offered file"),
    ("/decline", "", "decline the offered file"),
    ("/files", "accept|reject|ask", "what to do with files from everyone"),
    ("/allow", "<name>", "save their files without asking"),
    ("/ask", "<name>", "ask about each of their files"),
    ("/block", "<name>", "take no files from them (they aren't told)"),
    ("/remove", "<name>", "forget a contact or an agent"),
    ("/contacts", "", "find someone"),
    ("/history", "[n]", "load the last n messages"),
    ("/downloads", "", "where received files are saved"),
    ("/savedir", "<folder>", "save received files there"),
    ("/export", "<file>", "back up your whole profile"),
    ("/id", "", "show your id"),
    ("/help", "", "keys and commands"),
    ("/quit", "", "close gossip"),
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
        "chat" => crate::rich::plain(body),
        _ => body.to_string(),
    }
}

pub struct App {
    /// Seconds since the app started, and since 1970.
    pub now: f64,
    /// How many folders were packed.
    packs: u64,
    pub clock: f64,
    pub size: (u16, u16),
    /// What it was drawn in last.
    pub theme: Theme,
    pub me: String,
    /// What the person is called.
    pub name: String,
    pub linked: bool,
    /// Since when, or the last time.
    linked_at: f64,
    pub focused: bool,
    /// The colour behind pictures, if there can be any.
    pub paper: Option<[u8; 3]>,
    /// Did the last copy work? `None`: the terminal was asked, and doesn't say.
    pub copied: Option<bool>,
    /// `None` until the first answer.
    pub people: Option<Vec<Person>>,
    /// Whoever said something last first.
    pub pairs: Option<Vec<Pair>>,
    /// Who may give our agents work. `None` until it is known.
    pub trust: Option<Vec<Grant>>,
    pub groups: Vec<Group>,
    /// By name; and whether gossipd has told us which there are.
    pub sessions: Vec<Session>,
    sessions_known: bool,
    /// Each with its colour, and what has which.
    pub labels: Vec<(String, usize)>,
    /// Whether the person wants to allow here what Claude asks to do.
    pub approving: bool,
    pub labelled: HashMap<String, Vec<String>>,
    pub status: Status,
    /// The conversation in view. None: the page with everything.
    pub current: Option<String>,
    pub talks: HashMap<String, Talk>,
    /// The last messages of all conversations, the newest last, and whether
    /// there are no older ones.
    pub recent: Vec<Msg>,
    pub recent_all: bool,
    older_asked: bool,
    /// The same with the words that were asked for.
    pub found: Option<Vec<Msg>>,
    /// The newest first.
    pub files: Vec<File>,
    pub files_all: bool,
    files_limit: u32,
    files_asked: bool,
    files_stale: bool,
    /// What is inside packages, and small pictures, by the key of the file.
    pub inside: HashMap<String, Value>,
    pub pictures: Vec<Picture>,
    pub toast: Option<Toast>,
    pub over: Option<Over>,
    pub ticket: Option<(String, Option<String>)>,
    /// What starts an agent of ours, for Claude Code.
    pub agent_command: String,
    /// Where `gossip-mcp` is, if Claude Code would not find it by its name.
    pub mcp_missing: Option<String>,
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
            packs: 0,
            clock: 0.0,
            size: (80, 24),
            theme: Theme::Mono,
            me,
            name: "You".into(),
            linked: false,
            linked_at: 0.0,
            focused: true,
            paper: None,
            copied: None,
            people: None,
            pairs: None,
            trust: None,
            groups: Vec::new(),
            sessions: Vec::new(),
            sessions_known: false,
            labels: Vec::new(),
            approving: false,
            labelled: HashMap::new(),
            status: Status::default(),
            current: None,
            talks: HashMap::new(),
            recent: Vec::new(),
            recent_all: true,
            older_asked: false,
            found: None,
            files: Vec::new(),
            files_all: true,
            files_limit: 0,
            files_asked: false,
            files_stale: false,
            inside: HashMap::new(),
            pictures: Vec::new(),
            toast: None,
            over: None,
            ticket: None,
            agent_command: String::new(),
            mcp_missing: None,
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
            Event::Resize(w, h) => self.keeping_place(|app, _| app.size = (w, h)),
            Event::Note(method, params) => self.note(&method, &params),
            Event::Reply(tag, result) => self.reply(tag, result),
            Event::Lost => {
                self.linked = false;
                self.asked = false;
                // Without the daemon there is no telling.
                self.people.iter_mut().flatten().for_each(|p| p.online = false);
                self.end_sessions();
                if let Some(Over::Send(form)) = &mut self.over {
                    form.packing = None;
                }
            }
            Event::Linked => {
                self.linked = true;
                self.linked_at = self.now;
                (self.files_asked, self.older_asked) = (false, false);
                // What changed meanwhile did not change now.
                self.trust = None;
                self.refresh();
                for t in self.talks.values_mut() {
                    (t.loaded, t.loading) = (false, 0);
                    t.late.clear();
                }
                if matches!(self.over, Some(Over::Page { page: Page::Ticket, .. })) {
                    self.ask(Tag::Ticket, "contact/makeTicket", json!({}));
                }
                if let Some(id) = self.current.clone().filter(|id| !id.starts_with(VIEW)) {
                    self.load(&id);
                }
            }
            Event::Copied(ok) => self.copied = ok,
            Event::Tick => {}
        }
        self.settle();
        std::mem::take(&mut self.out)
    }

    /// Ask for all that is on the page.
    fn refresh(&mut self) {
        self.stale = true;
        self.ask(Tag::Me, "identity/get", json!({}));
        self.ask(Tag::Groups, "group/list", json!({}));
        self.ask(Tag::Labels, "label/list", json!({}));
        self.ask(Tag::Trust, "trust/list", json!({}));
        self.ask(Tag::Recent, "msg/recent", json!({"limit": RECENT}));
        self.forget_sessions();
        self.ask(Tag::Sessions, "session/list", json!({}));
        self.ask(Tag::Approving, "session/approving", json!({}));
        self.ask_files();
    }

    /// What follows from any change: expire, mark read, refresh.
    fn settle(&mut self) {
        if self.toast.as_ref().is_some_and(|t| self.now > t.until) {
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
        self.still_asked();
        self.follow_sessions();
        self.slash = self.slash.min(self.slashes().len().saturating_sub(1));
        if self.stale && !self.asked && self.linked {
            (self.stale, self.asked) = (false, true);
            self.ask(Tag::People, "contact/list", json!({}));
            self.ask(Tag::Pairs, "conversation/list", json!({}));
        }
    }

    /// When to draw again by ourselves, in seconds; `None` if nothing changes.
    pub fn next_frame(&self) -> Option<f64> {
        let ends = self.toast.as_ref().map(|t| t.until - self.now).filter(|d| *d > 0.0);
        self.time_runs().chain(ends).chain(self.sessions_settle()).min_by(f64::total_cmp).map(|d| d + 0.01)
    }

    // ---- looking things up

    pub fn person(&self) -> Option<&Person> {
        self.named(self.current.as_deref()?)
    }

    /// An agent of ours is open that runs, but isn't told of new messages.
    pub fn deaf(&self) -> bool {
        self.person().is_some_and(|p| p.own && p.online && p.agent.as_ref().is_some_and(|a| a.listening == Some(false)))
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

    /// The offer the keys act on: the oldest in the conversation in view.
    pub fn offer(&self) -> Option<&File> {
        self.offers().find(|f| Some(self.page_of(&f.from, &f.to)) == self.current)
    }

    /// Who sent this and to whom; what the daemon leaves out is us.
    fn ends(&self, p: &Value) -> (String, String) {
        let or_me = |a: String| if a.is_empty() { self.me.clone() } else { a };
        (or_me(s(p, "from")), or_me(s(p, "to")))
    }

    fn msg(&self, m: &Value) -> Msg {
        let (from, to) = self.ends(m);
        Msg {
            seq: s(m, "id").strip_prefix('m').and_then(|n| n.parse().ok()).unwrap_or(0),
            key: m["key"].as_str().map_or_else(|| format!("{from}:{}", s(m, "id")), str::to_string),
            from_name: text::line(&s(m, "from-name")),
            to_name: text::line(&s(m, "to-name")),
            mine: from == self.me,
            sent: account(&from) == self.me,
            // Between us and our agents nothing has to travel.
            delivered: m["delivered"].as_bool().unwrap_or(account(&from) != self.me || account(&to) == self.me),
            held: m["held"] == true,
            from,
            to,
            kind: s(m, "kind"),
            body: s(m, "body"),
            ts: m["ts"].as_f64().unwrap_or(0.0),
            failed: m["failed"].as_str().map(text::line),
        }
    }

    pub fn unread(&self) -> u64 {
        self.people.iter().flatten().map(|p| p.unread).sum::<u64>() + self.offers().count() as u64
    }

    /// Commands that fit what is typed so far.
    pub fn slashes(&self) -> Vec<(&str, &str, &str)> {
        let t = &self.draft().text;
        if self.over.is_some() || !t.starts_with('/') || t.contains(char::is_whitespace) {
            return Vec::new();
        }
        if let Some(s) = self.reading() {
            let all = s.seen.iter().flat_map(|s| &s.commands).filter(|(name, _)| name.starts_with(t.as_str()));
            let mut all: Vec<_> = all.map(|(name, what)| (&name[..], "", &what[..])).collect();
            all.sort_by_key(|c| c.0 != t);
            return all;
        }
        COMMANDS.iter().filter(|(name, ..)| name.starts_with(t.as_str())).copied().collect()
    }

    // ---- small actions

    fn ask(&mut self, tag: Tag, method: &'static str, params: Value) {
        self.out.push(Effect::Ask { tag, method, params });
    }

    /// Whether there is nobody to ask, saying so.
    fn cut_off(&mut self) -> bool {
        if !self.linked {
            self.warn("Not connected right now. Try again in a moment.");
        }
        !self.linked
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.toast(text.into(), false);
    }

    fn warn(&mut self, text: impl Into<String>) {
        self.toast(text.into(), true);
    }

    fn toast(&mut self, text: String, bad: bool) {
        let read = 2.5 + text.chars().count() as f64 * 0.05;
        self.toast = Some(Toast { text, bad, until: self.now + read, told: None });
    }

    /// What came of something. For several things at once, such as all that were
    /// marked, it is said together.
    fn told(&mut self, text: String, bad: bool) {
        let before = self.toast.take().filter(|t| t.told.is_some_and(|at| self.now - at < 0.5) && t.text != text);
        match before {
            Some(t) => self.toast(format!("{}. {text}", t.text), t.bad || bad),
            None => self.toast(text, bad),
        }
        self.toast.as_mut().into_iter().for_each(|t| t.told = Some(self.now));
    }

    fn show(&mut self, over: Over) {
        self.over = Some(over);
    }

    fn prompt(&mut self, what: What) {
        let edit = if what.takes_path() {
            let cwd = std::env::current_dir().ok().and_then(|d| d.to_str().map(text::tilde));
            Edit::new(&format!("{}/", cwd.unwrap_or_else(|| "~".into()).trim_end_matches('/')))
        } else {
            Edit::new(match &what {
                What::Rename { group } => group,
                What::RenameLabel { name } => name,
                What::MyName => &self.name,
                What::Called { id } => self.named(id).filter(|p| p.name != p.real).map_or("", |p| &p.name),
                _ => "",
            })
        };
        self.show(Over::Ask { what, edit, pick: None, pasted: false });
    }

    fn page(&mut self, page: Page) {
        match page {
            Page::Ticket => self.ask(Tag::Ticket, "contact/makeTicket", json!({})),
            Page::Agent => self.out.push(Effect::Copy(self.agent_command.clone())),
            Page::Listen => self.out.push(Effect::Copy(ui::PLUGIN.into())),
            Page::Help => {}
        }
        self.show(Over::Page { page, up: 0 });
    }

    fn load(&mut self, id: &str) {
        let t = self.talks.entry(id.to_string()).or_default();
        t.limit = t.limit.max(PAGE);
        t.loading += 1;
        let limit = t.limit;
        let mut which = Self::which(id);
        self.ask(Tag::Saved(id.to_string()), "file/list", which.clone());
        which["limit"] = json!(limit);
        self.ask(Tag::Talk(id.to_string()), "msg/history", which);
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
        self.slash = 0;
        let unread = self.named(id).map_or(0, |p| p.unread);
        let loose = if started { std::mem::take(&mut self.loose) } else { Edit::default() };
        let t = self.talks.entry(id.to_string()).or_default();
        (t.unread_then, t.copied) = (unread, 0);
        t.aim(id);
        if t.draft.text.is_empty() {
            t.draft = loose;
        }
        if t.loaded {
            self.note_fresh(id);
        } else if self.linked && !id.starts_with(VIEW) {
            self.load(id);
        }
    }

    /// Remember where the new messages begin, before they count as read.
    fn note_fresh(&mut self, id: &str) {
        let unread = self.named(id).map_or(0, |p| p.unread);
        let Some(t) = self.talks.get_mut(id).filter(|t| t.loaded) else { return };
        let n = std::mem::take(&mut t.unread_then).max(unread) as usize;
        if n > 0 {
            let theirs = t.msgs.iter().filter(|m| m.to == self.me && m.kind != "file-declined").rev();
            t.fresh = theirs.take(n).last().map(|m| m.key.clone());
        }
    }

    /// Back to the page with everything, to the line it was on.
    fn leave(&mut self) {
        if let Some(old) = self.current.take().and_then(|c| self.talks.get_mut(&c)) {
            (old.fresh, old.up) = (None, 0);
        }
    }

    /// The next conversation with something new, if any.
    fn next_new(&mut self) {
        let away = |id: &String| Some(id) != self.current.as_ref();
        let offers = self.offers().map(|f| self.page_of(&f.from, &f.to));
        let unread = self.people.iter().flatten().filter(|p| p.unread > 0).map(|p| p.id.clone());
        let next = offers.chain(unread).find(away);
        match next {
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
        t.up = (t.up.min(most) as isize).saturating_add(by).clamp(0, most as isize) as usize;
        if by > 0 && t.up == most && !t.all && t.loaded && linked {
            t.limit = t.limit.saturating_mul(2);
            t.loaded = false;
            self.load(&id);
        }
    }

    fn answer(&mut self, id: String, accept: bool, dir: &str) {
        if self.cut_off() {
            return;
        }
        let name = self.offers().find(|o| o.offer == id).map_or("it", |o| &o.name);
        let tag = if accept { Tag::Quiet } else { Tag::Done(format!("Declined {name}")) };
        let mut params = json!({"id": id, "accept": accept});
        if !dir.is_empty() {
            params["dir"] = json!(paths::expand(dir));
        }
        self.ask(tag, "file/respond", params);
    }

    /// F2, F3, F4. With no offer in view, go to one first instead.
    fn answer_key(&mut self, key: u8) {
        if let Some(id) = self.reading().filter(|s| s.ask.is_some()).map(|s| s.id.clone()) {
            match key {
                4 => drop(self.refuse_sessions(&[id])),
                _ => self.answer_session(&[id]),
            }
            return;
        }
        let Some(id) = self.offer().map(|o| o.offer.clone()) else {
            let first = self.offers().next().map(|f| self.page_of(&f.from, &f.to));
            match first {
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

    // ---- keys

    fn key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        let alt = k.modifiers.contains(KeyModifiers::ALT) && !k.modifiers.contains(KeyModifiers::CONTROL);
        // These leave what one is at, and with it what was written there.
        let leaves = matches!(k.code, KeyCode::Char('k' | 'n' | 't' | 'o') if ctrl) || matches!(k.code, KeyCode::F(1 | 6));
        if leaves && self.writes_in_a_box() {
            return self.say("Finish what you write first. Esc drops it");
        }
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
            KeyCode::Char('x') if ctrl && self.over.is_none() && self.reading().is_some() => {
                let id = self.reading().map(|s| s.id.clone()).unwrap_or_default();
                return self.stop_sessions(&[id]);
            }
            KeyCode::Char('y') if ctrl && self.over.is_none() && self.current.is_some() => return self.copy(),
            KeyCode::F(1) => return self.page(Page::Help),
            KeyCode::F(6) => {
                self.over = None;
                return self.leave();
            }
            _ => {}
        }
        if self.over.is_some() {
            return self.key_over(k);
        }
        if self.current.is_none() && !matches!(k.code, KeyCode::F(2..=4)) {
            if !ctrl {
                self.key_status(k);
            }
            return;
        }
        let page = ui::extent(self).1.saturating_sub(2).max(1) as isize;
        let reading = self.reading().is_some();
        let no = self.reading().filter(|_| !self.writes_here()).and_then(|s| s.no());
        match k.code {
            KeyCode::Tab | KeyCode::BackTab if reading && self.slashes().is_empty() => {
                self.keeping_place(|app, _| {
                    let t = app.current.as_ref().and_then(|id| app.talks.get_mut(id));
                    t.into_iter().for_each(|t| t.whole = !t.whole);
                });
            }
            KeyCode::Home if reading && self.draft().text.is_empty() => self.scroll(isize::MAX),
            KeyCode::End if reading && self.draft().text.is_empty() => self.scroll(isize::MIN + 1),
            KeyCode::Char(_) | KeyCode::Enter if no.is_some() => self.say(no.unwrap_or_default()),
            KeyCode::F(n @ 2..=4) => self.answer_key(n),
            KeyCode::F(5) if reading => self.refresh(),
            KeyCode::F(5) => self.ask_trust(),
            KeyCode::F(8) if self.deaf() => self.page(Page::Listen),
            KeyCode::PageUp => self.scroll(page),
            KeyCode::PageDown => self.scroll(-page),
            KeyCode::Home if ctrl => self.scroll(isize::MAX),
            KeyCode::End if ctrl => self.scroll(isize::MIN + 1),
            KeyCode::Esc => {
                self.toast = None;
                self.leave();
            }
            KeyCode::Tab | KeyCode::BackTab => match self.slashes().get(self.slash).map(|(name, args, _)| format!("{name}{}", if args.is_empty() { "" } else { " " })) {
                Some(line) => {
                    *self.draft_mut() = Edit::new(&line);
                    self.slash = 0;
                }
                None if self.turn_round() => {}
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

    /// The newest code or address in the conversation; again, the one before.
    fn copy(&mut self) {
        let (Some(id), session) = (&self.current, self.said_in_session()) else { return };
        let Some(t) = self.talks.get(id) else { return };
        let said = || t.msgs.iter().rev().filter(|m| m.kind == "chat").map(|m| &m.body[..]).chain(session.iter().copied());
        let all = || said().flat_map(|body| rich::copies(body).into_iter().rev());
        let Some(what) = all().nth(t.copied).or_else(|| all().next()) else {
            return self.say("There is no code or link to copy here");
        };
        // Past the oldest it starts over.
        let copied = if all().nth(t.copied).is_some() { t.copied + 1 } else { 1 };
        self.talks.entry(self.current.clone().unwrap_or_default()).or_default().copied = copied;
        self.say(format!("Copied: {}", text::clip(&text::line(&what), 60)));
        self.out.push(Effect::Copy(what));
    }

    fn paste(&mut self, p: String) {
        let p = text::safe(&p.replace("\r\n", "\n").replace('\r', "\n"), "\t");
        // The frame of our own ticket page, if it was selected there.
        let p = if p.trim_start_matches(['│', ' ']).starts_with("gossip:") { p.replace('│', " ") } else { p };
        // One that was copied off a screen may have come apart into lines.
        let p = if is_ticket(&p) { p.split_whitespace().collect() } else { p };
        if let Some(Over::Find { edit, .. } | Over::Ask { edit, .. }) = &mut self.over {
            return edit.insert(text::clean(&p).trim());
        }
        if matches!(&self.over, Some(Over::Answer(_) | Over::Switch { .. } | Over::Gone(_))) {
            return self.say("To write an answer of your own, press its letter first");
        }
        if let Some(Over::Send(form)) = &mut self.over {
            if paths::dropped(&p).is_some() && form.packing.is_none() {
                let (to, path) = (std::mem::take(&mut form.to), p.trim().to_string());
                self.start_form(vec![path], to);
            }
            return;
        }
        self.over = None;
        if self.current.is_none() {
            return match (is_ticket(&p), paths::dropped(&p)) {
                (true, _) => self.show(Over::Ask { what: What::Ticket, edit: Edit::new(p.trim()), pick: None, pasted: false }),
                (_, Some(_)) => self.start_form(vec![p.trim().to_string()], Vec::new()),
                _ => self.say("Press r first to write to somebody"),
            };
        }
        if let Some(s) = self.reading() {
            return match s.no().filter(|_| !self.writes_here()) {
                Some(no) => self.say(no),
                // Whatever it is, it is for Claude.
                None => self.draft_mut().insert(&p),
            };
        }
        // A ticket is for adding someone, and a dropped file is for sending;
        // Esc puts either into the message instead.
        let what = match self.person().map(|p| p.id.clone()) {
            _ if !self.draft().text.is_empty() => None,
            _ if is_ticket(&p) => Some(What::Ticket),
            // An agent on this computer only needs to know where it is.
            Some(to) => paths::dropped(&p).filter(|_| account(&to) != self.me).map(|_| What::SendFile { to: vec![to] }),
            None => None,
        };
        match what {
            Some(what) => self.show(Over::Ask { what, edit: Edit::new(p.trim()), pick: None, pasted: true }),
            None => self.draft_mut().insert(&p),
        }
    }

    fn enter(&mut self) {
        if self.reading().is_some() {
            return self.enter_session();
        }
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
        let Some(to) = self.writes_to().map(|p| p.id.clone()) else {
            return self.say("Nobody gets what is written here");
        };
        if !self.linked {
            return self.warn("Not connected right now. Your message is kept here.");
        }
        // A leading space only says "not a command".
        let message = if message.starts_with(" /") { &message[1..] } else { message }.to_string();
        self.draft_mut().take();
        if let Some(t) = self.current.as_ref().and_then(|id| self.talks.get_mut(id)) {
            t.up = 0;
            t.back.clear();
        }
        // The answer will be in the conversation with them.
        self.open(&to);
        self.tell(to, message);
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
            Command::Agent => self.page(Page::Agent),
            Command::Add(ticket, _) if ticket.is_empty() => self.prompt(What::Ticket),
            Command::Add(ticket, name) => self.add(&ticket, name.as_deref().unwrap_or("")),
            Command::Contacts => self.show(Over::Find { edit: Edit::default(), pick: 0 }),
            Command::To(who) if who.is_empty() => self.show(Over::Find { edit: Edit::default(), pick: 0 }),
            Command::Everyone => self.leave(),
            Command::To(who) => done = self.with(&who, |app, id| app.open(&id)),
            Command::Remove(who) => done = self.with(&who, |app, id| app.act(Action::Remove(id))),
            Command::Allow(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "accept"))),
            Command::Block(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "reject"))),
            Command::Ask(who) => done = self.with(&who, |app, id| app.act(Action::Files(id, "ask"))),
            Command::File(path) if path.is_empty() => self.act(Action::SendFile),
            Command::File(path) => match self.person().map(|p| p.id.clone()) {
                Some(to) => self.start_form(vec![path], vec![to]),
                None => self.start_form(vec![path], Vec::new()),
            },
            Command::Transfers => self.leave(),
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
                if self.offers().any(|o| o.offer == first) {
                    self.answer(first.to_string(), true, dir.trim());
                } else if let Some(id) = self.offer().map(|o| o.offer.clone()) {
                    self.answer(id, true, &rest);
                } else {
                    self.answer_key(2);
                }
            }
            Command::Decline(id) => {
                let id = if id.is_empty() { self.offer().map(|o| o.offer.clone()) } else { Some(id) };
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
            let ours = self.talks.iter_mut().filter(|(id, _)| !id.starts_with(VIEW));
            for e in ours.map(|(_, t)| &mut t.draft).chain([&mut self.loose]) {
                if e.text == line || (e.text.starts_with('/') && line.starts_with(&e.text)) {
                    e.take();
                }
            }
        }
    }

    /// Do something with the contact called `who` (the one in view if empty).
    fn with(&mut self, who: &str, f: impl FnOnce(&mut Self, String)) -> bool {
        if let (true, Some(id)) = (who.is_empty(), self.person().map(|p| p.id.clone())) {
            f(self, id);
            return true;
        }
        let list = json!(self.people.iter().flatten().map(|p| json!({"id": p.id, "name": p.real, "label": p.name})).collect::<Vec<_>>());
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
        self.ask(Tag::Say("Your profile is backed up in {path}. Keep it private: it is your identity."), "profile/export", json!({"path": paths::expand(path)}));
    }

    pub fn act(&mut self, action: Action) {
        if matches!(action, Action::Files(..) | Action::FilesFromAll(_)) && self.cut_off() {
            return;
        }
        match action {
            Action::Open(id) => self.open(&id),
            Action::Status => self.leave(),
            Action::Approving(true) => self.show(Over::Switch { then: None, pick: 1 }),
            Action::Approving(false) => self.approve(false),
            Action::Reply(_) => {}
            Action::Add => self.prompt(What::Ticket),
            Action::SendFile => match self.person().map(|p| p.id.clone()) {
                Some(to) if account(&to) == self.me => self.say("Your agents are on this computer: just tell them where the file is"),
                Some(to) => self.prompt(What::SendFile { to: vec![to] }),
                None => self.prompt(What::SendFile { to: Vec::new() }),
            },
            Action::Page(p) => self.page(p),
            Action::Files(id, rule) => {
                // Whoever of theirs sends them.
                let id = account(&id).to_string();
                if id == self.me {
                    return self.say("That is for people: agents on this computer send you no files");
                }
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
            Action::Remove(id) => match self.named(&id) {
                Some(p) if p.agent.is_some() && !p.own => {
                    let owner = self.named(account(&id)).map_or("them", |p| &p.name);
                    self.say(format!("{owner}'s agents come and go with {owner}"));
                }
                _ => self.prompt(What::Remove { id }),
            },
            Action::Downloads => self.prompt(What::Downloads),
            Action::Backup => self.prompt(What::Backup),
            Action::MyId => {
                self.out.push(Effect::Copy(self.me.clone()));
                self.say(format!("Your id, copied: {}", self.me));
            }
            Action::Quit => self.out.push(Effect::Quit),
            Action::Prompt(what) => self.prompt(what),
            Action::Accept { id, with, unpack, always } => {
                if self.cut_off() {
                    return;
                }
                let name = self.called(&with, "them").to_string();
                match always {
                    "accept" => self.ask(Tag::Done(format!("Files from {name} are saved without asking")), "config/setContactFilePolicy", json!({"id": with, "policy": "accept"})),
                    "unpack" => self.ask(Tag::Done(format!("Packages from {name} are unpacked without asking")), "contact/setUnpack", json!({"id": with, "on": true})),
                    _ => {}
                }
                self.ask(Tag::Quiet, "file/respond", json!({"id": id, "accept": true, "unpack": unpack}));
            }
            Action::Labels if self.labels.is_empty() => self.say("There are no labels any more"),
            Action::Labels => self.show(self.all_labels()),
            Action::ChangeLabel(name) => self.show(self.change_label(&name)),
            Action::Group(name, ids) => {
                if !self.cut_off() {
                    self.group(&name, ids);
                }
            }
            Action::AboutGroup(name) => {
                if let Some(menu) = self.groups.iter().find(|g| g.name == name).map(|g| self.group_menu(g)) {
                    self.show(menu);
                }
            }
            Action::Trust(agent, id) => self.show_trust(agent, id),
            Action::AskTrust => self.ask_trust(),
            Action::Call(method, params, said) => {
                if !self.cut_off() {
                    self.ask(if said.is_empty() { Tag::Say("") } else { Tag::Done(said) }, method, params);
                }
            }
        }
    }

    // ---- what lies over the conversation

    /// People and things to do that fit `query`, best first.
    pub fn choices(&self, query: &str) -> Vec<Choice> {
        let mut all: Vec<Choice> = Vec::new();
        let mut add = |name: String, note: &str, action| all.push(menu::choice(' ', name, note, action));
        let person = self.person();
        if let Some(p) = person.filter(|p| !p.own) {
            add(format!("Send {} a file", p.name), "Ctrl+O", Action::SendFile);
        }
        if self.current.is_some() {
            add("Everything, on one page".into(), "Esc", Action::Status);
        }
        add("Add someone".into(), "Ctrl+N", Action::Add);
        add("My ticket".into(), "Ctrl+T", Action::Page(Page::Ticket));
        add("Add an agent".into(), "", Action::Page(Page::Agent));
        add("Make agents answer by themselves".into(), "", Action::Page(Page::Listen));
        add("Help".into(), "F1", Action::Page(Page::Help));
        if let Some(p) = person.filter(|p| p.agent.is_none()) {
            for (rule, what) in [("ask", "ask me each time"), ("accept", "save without asking"), ("reject", "don't accept")] {
                add(format!("Files from {}: {what}", p.name), if p.files == rule { "now" } else { "" }, Action::Files(p.id.clone(), rule));
            }
        }
        if person.is_some() || self.overheard().is_some() {
            add("Who may give work".into(), "F5", Action::AskTrust);
        }
        if let Some(p) = person {
            add(format!("Another name for {}", p.name), "", Action::Prompt(What::Called { id: p.id.clone() }));
        }
        add("Where received files go".into(), "", Action::Downloads);
        add("Back up my profile".into(), "", Action::Backup);
        add("My id".into(), "", Action::MyId);
        if let Some(p) = person.filter(|p| p.own || p.agent.is_none()) {
            add(format!("{} {}", if p.own { "Forget" } else { "Remove" }, p.name), "", Action::Remove(p.id.clone()));
        }
        add("Close gossip".into(), "Ctrl+Q", Action::Quit);
        let last = |ts: f64| format!("last message {}", ui::when(ts, self.clock));
        let people = self.people.iter().flatten().map(|p| Choice {
            also: p.real.clone(),
            online: Some(p.online),
            ..menu::choice(' ', p.name.clone(), if p.unread > 0 { format!("{} new", p.unread) } else { p.last.as_ref().map_or(String::new(), |l| last(l.ts)) }, Action::Open(p.id.clone()))
        });
        let talks = self.pairs.iter().flatten().filter(|c| !c.ours.is_empty()).map(|c| {
            let name = format!("{} and {}", self.ours(&c.ours).map_or(&c.ours, |p| &p.name), self.called(&c.with, &c.with_name));
            menu::choice(' ', name, last(c.last.ts), Action::Open(c.id.clone()))
        });
        let sessions = self.sessions.iter().map(|s| menu::choice(' ', s.name.clone(), &format!("session, {}", s.state), Action::Open(format!("{VIEW}{}", s.id))));
        let q = query.trim().to_lowercase();
        let mut hits: Vec<(u8, Choice)> = people.chain(sessions).chain(talks).chain(all).filter_map(|c| Some((fit(&c.name.to_lowercase(), &q).or_else(|| fit(&c.also.to_lowercase(), &q))?, c))).collect();
        hits.sort_by_key(|(rank, _)| *rank);
        hits.into_iter().map(|(_, c)| c).collect()
    }

    /// Something is written for what is asked at the bottom, and only there.
    fn writes_in_a_box(&self) -> bool {
        match &self.over {
            Some(Over::Ask { what: What::Own(_) | What::Instead(_) | What::Tell { .. }, edit, .. }) if !edit.text.trim().is_empty() => true,
            Some(Over::Ask { what: What::Own(a), .. }) => !a.own.is_empty(),
            Some(Over::Answer(a)) => !a.own.is_empty(),
            _ => false,
        }
    }

    fn key_over(&mut self, k: KeyEvent) {
        let writes = matches!(&self.over, Some(Over::Ask { .. } | Over::Find { .. }));
        if !writes && matches!(k.code, KeyCode::Char(_)) && k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            // Ctrl+G is no "g": whoever presses it means something else.
            return;
        }
        let Some(over) = self.over.take() else { return };
        match over {
            Over::Gone(said) => {
                if !matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
                    self.over = Some(Over::Gone(said));
                }
            }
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
            Over::Send(form) => self.key_form(k, form),
            Over::Answer(a) => self.key_answer(k, a),
            Over::Switch { then, pick } => self.key_switch(k, then, pick),
            Over::Pick { title, mut list, mut pick } => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Char(c) => {
                        if let Some(i) = list.iter().position(|o| o.key == c && c != ' ') {
                            return self.act(list.swap_remove(i).action);
                        }
                    }
                    KeyCode::Enter => return self.act(list.swap_remove(pick).action),
                    KeyCode::Up | KeyCode::BackTab => pick = (pick + list.len() - 1) % list.len(),
                    KeyCode::Down | KeyCode::Tab => pick = (pick + 1) % list.len(),
                    _ => {}
                }
                self.over = Some(Over::Pick { title, list, pick });
            }
            Over::Trust { agent, id, until, mut pick } => {
                let mut list = self.trust_panel(&agent, &id, until).2;
                pick = pick.min(list.len() - 1);
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Char(c) => {
                        if let Some(i) = list.iter().position(|o| o.key == c) {
                            return self.act(list.swap_remove(i).action);
                        }
                    }
                    KeyCode::Enter => return self.act(list.swap_remove(pick).action),
                    KeyCode::Up | KeyCode::BackTab => pick = (pick + list.len() - 1) % list.len(),
                    KeyCode::Down | KeyCode::Tab => pick = (pick + 1) % list.len(),
                    _ => {}
                }
                self.over = Some(Over::Trust { agent, id, until, pick });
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
                        if let What::Own(a) | What::Instead(a) = what {
                            self.over = Some(Over::Answer(*a));
                        }
                        return;
                    }
                    KeyCode::Tab if what == What::Only => {
                        if let Some(name) = self.names_like(&edit.text).into_iter().next() {
                            edit = Edit::new(&name);
                        }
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
        if what != What::Only && self.cut_off() {
            self.over = Some(Over::Ask { what, edit, pick: None, pasted });
            return;
        }
        match what {
            What::Only => self.show_only(&typed),
            What::Tell { to } if typed.is_empty() => again(self, What::Tell { to }, "Write something first, or press Esc"),
            What::Tell { to } => {
                self.status.marked.clear();
                // One ordinary message to each: they aren't told about each other.
                for to in to {
                    self.tell(to, typed.clone());
                }
            }
            what @ (What::Own(_) | What::Instead(_)) if typed.is_empty() => again(self, what, "Write something first, or press Esc"),
            What::Own(a) => self.own_words(*a, &typed),
            What::Instead(a) => self.instead(*a, typed),
            What::MyName if typed.is_empty() => again(self, What::MyName, "Type a name, or press Esc"),
            What::MyName => {
                self.ask(Tag::Done(format!("Others see you as {typed} from now on")), "identity/setName", json!({"name": typed}));
                self.ask(Tag::Me, "identity/get", json!({}));
            }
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
                self.start_form(vec![typed], to);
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
            what @ (What::Group { .. } | What::Rename { .. }) if typed.is_empty() => again(self, what, "Give the group a name, or press Esc"),
            What::Group { ids } => self.group(&typed, ids),
            What::Rename { group } => self.ask(Tag::Say(""), "group/set", json!({"name": group, "rename": typed})),
            what @ (What::NewLabel { .. } | What::RenameLabel { .. }) if typed.is_empty() => again(self, what, "Type the label, or press Esc"),
            What::NewLabel { ids } => self.ask(Tag::Say(""), "label/set", json!({"name": typed, "add": ids})),
            What::RenameLabel { name } => self.ask(Tag::Say(""), "label/set", json!({"name": name, "rename": typed})),
            What::Called { id } => self.ask(Tag::Say(""), "look/set", json!({"ids": [id], "label": typed})),
            What::Trust { agent, id, until } => {
                if let Err(e) = self.trust_for(&agent, &id, until, &typed) {
                    again(self, What::Trust { agent, id, until }, &e);
                }
            }
        }
    }

    // ---- the daemon

    fn reply(&mut self, tag: Tag, result: Result<Value, String>) {
        if tag == Tag::People {
            self.asked = false;
        }
        if let Tag::Packed(n) = tag {
            return self.packed(n, result);
        }
        match (&tag, &result) {
            (Tag::Inside(key), Err(e)) => return drop(self.inside.insert(key.clone(), json!({"error": e}))),
            (Tag::Picture(key), _) => return self.set_picture(key.clone(), result),
            (Tag::Files, Err(_)) => self.files_asked = false,
            (Tag::Older, Err(_)) => self.older_asked = false,
            _ => {}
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
                    Tag::Sent { to, name, text } => {
                        self.returned(to, &name, &text);
                        return self.warn(format!("Not sent to {name}: {e}"));
                    }
                    Tag::Answered { to, name, words, .. } => {
                        let kept = if words.is_empty() { "" } else { ". What you wrote is kept there" };
                        if !words.is_empty() {
                            self.returned(to, &name, &words);
                        }
                        return self.told(format!("{name}: {e}{kept}"), true);
                    }
                    _ if !self.linked && !matches!(tag, Tag::Say(_) | Tag::Done(_) | Tag::Added | Tag::Removed(_) | Tag::Ticket) => return,
                    // An older daemon doesn't keep read marks.
                    Tag::Pairs if e.starts_with("unknown method") => return self.set_pairs(&json!([])),
                    Tag::Sessions => return self.set_sessions(&json!([])),
                    Tag::Approving => return self.approving = false,
                    // It ended just now; we are told so.
                    Tag::Session(_) if e.contains("gone") => return,
                    Tag::Quiet | Tag::Session(_) | Tag::Recent | Tag::Older | Tag::Files | Tag::Groups | Tag::Labels | Tag::Trust | Tag::About(_) if e.starts_with("unknown method") => return,
                    _ => {}
                }
                return self.warn(e);
            }
        };
        match tag {
            Tag::People => self.set_people(&v),
            Tag::Pairs => self.set_pairs(&v),
            Tag::Me => {
                self.name = text::line(&s(&v, "display-name"));
            }
            Tag::Talk(id) => self.set_talk(&id, &v),
            Tag::Recent => {
                let msgs = self.read_messages(&v);
                // What came since we asked is newer.
                let since: Vec<Msg> = std::mem::take(&mut self.recent).into_iter().filter(|m| msgs.last().is_none_or(|l| m.ts > l.ts) && msgs.iter().all(|o| o.key != m.key)).collect();
                self.recent_all = v.as_array().is_none_or(|a| a.len() < RECENT as usize);
                self.recent = msgs;
                self.recent.extend(since);
            }
            Tag::Older => {
                self.older_asked = false;
                self.recent_all = v.as_array().is_none_or(|a| a.len() < RECENT as usize);
                let mut msgs = self.read_messages(&v);
                msgs.retain(|m| self.recent.iter().all(|o| o.key != m.key));
                self.recent.splice(..0, msgs);
            }
            Tag::Found(words) => {
                if self.status.only == Some(Only::Words(words)) {
                    self.found = Some(self.read_messages(&v));
                }
            }
            Tag::Groups => self.set_groups(&v),
            Tag::Labels => self.set_labels(&v),
            Tag::Sessions => self.set_sessions(&v),
            Tag::Approving => self.approving = v["on"] == true,
            Tag::Session(id) => self.set_seen(&id, &v, true),
            Tag::Trust => self.set_trust(&v),
            Tag::Files => self.set_files(&v),
            Tag::Inside(key) => drop(self.inside.insert(key, v)),
            Tag::About(path) => {
                if let Some(Over::Send(form)) = &mut self.over {
                    if form.folder() == Some(&path) {
                        form.about = Some(v);
                    }
                }
            }
            Tag::Saved(id) => {
                let files = v.as_array().into_iter().flatten().filter(|f| f["direction"] == "received");
                let saved = files.filter_map(|f| Some((s(f, "key"), f["path"].as_str()?.to_string())));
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
                self.status.next = Some(format!("p:{id}"));
                match v["warning"].as_str() {
                    Some(w) => self.warn(format!("Added {name}. {w}")),
                    None => self.say(format!("Added {name}. Messages arrive once they have added you too.")),
                }
            }
            Tag::Removed(id) => {
                self.talks.remove(&id);
                self.stale = true;
                self.people.iter_mut().for_each(|p| p.retain(|p| p.id != id));
                self.current.take_if(|c| *c == id);
                let name = text::line(&s(&v, "name"));
                self.say(match account(&id) == self.me {
                    true => format!("Forgot {name}. It is back as soon as it runs again."),
                    false => format!("Removed {name}. Your history with them is kept."),
                });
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
            Tag::Done(said) | Tag::Answered { done: said, .. } => self.told(said, false),
            Tag::Sent { .. } | Tag::Packed(_) | Tag::Picture(_) | Tag::Quiet => {}
        }
    }

    fn set_people(&mut self, v: &Value) {
        let old: HashMap<String, Person> = self.people.take().into_iter().flatten().map(|p| (p.id.clone(), p)).collect();
        let mut people: Vec<Person> = v.as_array().into_iter().flatten().map(|c| {
            let id = s(c, "id");
            let (online, unread) = (c["online"] == true, c["unread"].as_u64().unwrap_or(0));
            let l = &c["last"];
            let (real, label) = (text::line(&s(c, "name")), text::line(&s(c, "label")));
            Person {
                name: if label.is_empty() { real.clone() } else { label },
                real,
                path: c["path"].as_str().map(str::to_string),
                undelivered: c["undelivered"].as_u64().unwrap_or(0),
                turned_away: c["turned-away"] == true,
                outdated: c["outdated"] == true,
                unpacks: c["unpacks"] == true,
                files: s(c, "files"),
                own: c["mine"] == true,
                agent: (c["kind"] == "agent").then(|| Agent {
                    about: text::line(&s(c, "about")),
                    program: text::line(&s(c, "program")),
                    folder: text::line(&s(c, "folder")),
                    since: c["since"].as_f64(),
                    sessions: c["sessions"].as_u64().unwrap_or(0),
                    sent: c["sent"].as_u64().unwrap_or(0),
                    received: c["received"].as_u64().unwrap_or(0),
                    listening: c["listening"].as_bool(),
                    read: c["read"]["upto"].as_u64().map(|upto| (upto, c["read"]["ts"].as_f64().unwrap_or(0.0))),
                    behind: c["behind"].as_u64(),
                    waiting: (c["doing"]["state"] == "waiting").then(|| s(&c["doing"], "with")),
                }),
                last: l.is_object().then(|| Last {
                    kind: s(l, "kind"),
                    body: s(l, "body"),
                    ts: l["ts"].as_f64().unwrap_or(0.0),
                    mine: l["mine"] == true,
                    from: s(l, "from"),
                }),
                id,
                online,
                unread,
            }
        }).collect();
        // Our agents first, those that run on top; then people, with their
        // agents below them. Otherwise whoever wrote last.
        let ts = |p: &Person| p.last.as_ref().map_or(0.0, |l| l.ts);
        let mut groups: HashMap<String, (f64, String)> = HashMap::new();
        for p in &people {
            let g = groups.entry(account(&p.id).into()).or_insert((0.0, String::new()));
            g.0 = g.0.max(ts(p));
            if p.agent.is_none() {
                g.1 = p.name.to_lowercase();
            }
        }
        people.sort_by(|a, b| {
            let (ga, gb) = (&groups[account(&a.id)], &groups[account(&b.id)]);
            let groups = if a.own && b.own { std::cmp::Ordering::Equal } else { gb.0.total_cmp(&ga.0).then_with(|| ga.1.cmp(&gb.1)).then_with(|| account(&a.id).cmp(account(&b.id))) };
            let on = |p: &Person| p.agent.is_some() && !p.online;
            b.own.cmp(&a.own).then(groups)
                .then(a.agent.is_some().cmp(&b.agent.is_some()))
                .then(on(a).cmp(&on(b)))
                .then_with(|| ts(b).total_cmp(&ts(a)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        // Removed by another client: whatever is being typed was for them, so
        // nobody else is opened in their place.
        if let Some(gone) = self.current.take_if(|c| !c.contains('|') && !c.starts_with(VIEW) && !people.iter().any(|p| p.id == *c)) {
            if let Some(p) = old.get(&gone) {
                self.warn(format!("{} is no longer among your contacts", p.name));
            }
        }
        self.people = Some(people);
    }

    fn set_talk(&mut self, id: &str, v: &Value) {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
        let msgs: Vec<Msg> = list.iter().filter(|m| shown(&s(m, "kind"))).map(|m| self.msg(m)).collect();
        let t = self.talks.entry(id.to_string()).or_default();
        t.all = (list.len() as u32) < t.limit;
        let first = t.msgs.is_empty();
        // Only we know of the lines about trust, and when they were.
        for note in std::mem::replace(&mut t.msgs, msgs).into_iter().filter(|m| m.kind == "note") {
            let after = t.msgs.iter().position(|m| m.ts > note.ts).unwrap_or(t.msgs.len());
            t.msgs.insert(after, note);
        }
        if first {
            t.aim(id);
        }
        t.loaded = true;
        // What came since we asked may be missing from the answer.
        let late = if t.loading == 0 { std::mem::take(&mut t.late) } else { t.late.clone() };
        for m in late {
            if !t.msgs.iter().any(|o| o.key == m.key) {
                t.msgs.push(m);
            }
        }
        if self.current.as_deref() == Some(id) {
            self.note_fresh(id);
        }
    }

    fn read_messages(&self, v: &Value) -> Vec<Msg> {
        v.as_array().into_iter().flatten().map(|m| self.msg(m)).filter(|m| shown(&m.kind)).collect()
    }

    /// Something was said, by whomever to whomever.
    fn arrived(&mut self, p: &Value) {
        self.stale = true;
        let msg = self.msg(p);
        if !shown(&msg.kind) {
            return;
        }
        if self.recent.iter().rev().take(RECENT as usize).all(|m| m.key != msg.key) {
            self.recent.push(msg.clone());
        }
        let with = self.page_of(&msg.from, &msg.to);
        let Some(t) = self.talks.get_mut(&with) else { return };
        if t.loading > 0 {
            t.late.push(msg.clone());
        }
        if !t.loaded || t.msgs.iter().any(|m| m.key == msg.key) {
            return;
        }
        let up = t.up;
        let reading = up > 0 && self.current.as_ref() == Some(&with);
        let before = if reading { ui::extent(self).0 } else { 0 };
        let t = self.talks.get_mut(&with).expect("just seen");
        t.msgs.push(msg);
        t.copied = 0;
        // Someone reading further up keeps their place.
        if reading {
            let grown = ui::extent(self).0.saturating_sub(before);
            self.talks.get_mut(&with).expect("just seen").up = up + grown;
        }
    }

    /// A file got there, or never will: the history says which.
    fn settled(&mut self, p: &Value) {
        self.stale = true;
        let (from, to) = self.ends(p);
        let page = self.page_of(&from, &to);
        if self.talks.get(&page).is_some_and(|t| t.loaded) {
            self.load(&page);
        }
    }

    fn note(&mut self, method: &str, p: &Value) {
        self.hear_of_files(method, p);
        self.hear_of_sessions(method, p);
        match method {
            "msg/received" | "msg/sent" => self.arrived(p),
            "msg/delivered" => {
                self.stale = true;
                let (from, to) = self.ends(p);
                let key = p["key"].as_str().map_or_else(|| format!("{from}:{}", s(p, "msg-id")), str::to_string);
                self.recent.iter_mut().rev().filter(|m| m.key == key).for_each(|m| m.delivered = true);
                let page = self.page_of(&from, &to);
                if let Some(t) = self.talks.get_mut(&page) {
                    // A file has only arrived once its bytes have.
                    let sent = t.msgs.iter_mut().chain(&mut t.late).filter(|m| m.key == key && m.kind != "file");
                    sent.for_each(|m| m.delivered = true);
                }
            }
            "contact/changed" => {
                self.stale = true;
                let by = text::line(&s(p, "added-by"));
                if !by.is_empty() {
                    self.say(format!("{by} added {} to your contacts", text::line(&s(p, "name"))));
                }
            }
            "group/changed" => self.ask(Tag::Groups, "group/list", json!({})),
            "label/changed" => self.set_labels(p),
            "trust/changed" => self.ask(Tag::Trust, "trust/list", json!({})),
            "msg/read" | "peer/presence" | "queue/update" => self.stale = true,
            "transfer/update" => {
                if p["state"] == "done" {
                    self.settled(p);
                }
            }
            "transfer/failed" => {
                self.settled(p);
                self.warn(format!("Could not send {}: {}", text::line(&s(p, "name")), text::line(&s(p, "error"))));
            }
            "file/incoming" => self.stale = true,
            "file/answered" => self.files.iter_mut().filter(|f| f.state == "asked" && f.offer == s(p, "id")).for_each(|f| f.state = "saving".into()),
            "file/received" => {
                let (from, to) = self.ends(p);
                let without = match p["left-out"].as_array().map_or(0, |a| a.len()) {
                    0 => "",
                    1 => "; 1 thing in it was left out",
                    n => &format!("; {n} things in it were left out"),
                };
                self.say(format!("Saved {} to {}{without}", text::line(&s(p, "name")), text::tilde(&s(p, "path"))));
                let page = self.page_of(&from, &to);
                let which = Self::which(&page);
                self.ask(Tag::Saved(page), "file/list", which);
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
