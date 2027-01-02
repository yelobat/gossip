//! The sessions of Claude Code on this computer, as they go on.

use std::cell::RefCell;

use super::*;

/// So many rows of each are kept, as gossipd does.
const MOST_ROWS: usize = 400;

/// What a conversation with a session is called, before the id of it.
pub const VIEW: &str = "session:";

pub struct Session {
    pub id: String,
    pub name: String,
    pub folder: String,
    /// `working`, `asks` or `idle`; `ended` if it is only here to be read, and
    /// `not connected` while nobody can tell.
    pub state: String,
    /// What it does, or said last.
    pub last: String,
    pub ts: f64,
    /// The address of the agent that runs in it.
    pub agent: Option<String>,
    /// What it wants to do and may not without asking, and since when.
    pub ask: Option<Ask>,
    pub asked_at: f64,
    /// What is written here goes into it.
    takes: bool,
    /// In how many terminals it goes on, if this is the newest.
    pub windows: u64,
    /// What is in it, once it is here; and whether it was asked for.
    pub seen: Option<Seen>,
    asked: bool,
}

#[derive(Default)]
pub struct Seen {
    pub rows: Vec<Did>,
    /// The reply as far as it is written, and as it was drawn last.
    pub writing: String,
    pub laid: RefCell<Option<ui::Laid>>,
    /// What was written here and has not gone in yet.
    pub waiting: Vec<String>,
    /// Its commands, as they are typed, and what each does.
    pub commands: Vec<(String, String)>,
}

/// Something somebody said or did.
pub struct Did {
    pub key: String,
    /// `you`, `claude`, `tool` or `note`.
    pub who: String,
    pub tool: String,
    pub text: String,
    /// What went into a tool, and came out of it.
    pub input: String,
    pub result: String,
    pub failed: bool,
    pub ts: f64,
    /// As it was drawn last.
    pub laid: RefCell<Option<ui::Laid>>,
}

impl Did {
    /// "Bash: Run the tests"
    pub fn line(&self) -> String {
        named(&self.tool, &self.text)
    }
}

pub(super) fn named(tool: &str, text: &str) -> String {
    let text = text::line(text);
    match (tool, &text[..]) {
        ("", _) => text,
        (_, "") => tool.into(),
        _ => format!("{tool}: {text}"),
    }
}

impl Seen {
    fn take(&mut self, v: &Value) {
        if v["fresh"] == true {
            self.rows.clear();
            self.waiting.clear();
        }
        if v["fresh"] == true || v["written"] == true {
            self.writing.clear();
        }
        if let Some(all) = v["waiting"].as_array() {
            self.waiting = all.iter().filter_map(|w| w.as_str().map(str::to_string)).collect();
        }
        if let Some(all) = v["commands"].as_array() {
            self.commands = all.iter().map(|c| (format!("/{}", text::line(c[0].as_str().unwrap_or(""))), text::line(c[1].as_str().unwrap_or("")))).collect();
        }
        for r in v["rows"].as_array().into_iter().flatten() {
            let did = Did {
                key: s(r, "key"),
                who: s(r, "who"),
                tool: text::line(&s(r, "tool")),
                text: s(r, "text"),
                input: s(r, "input"),
                result: s(r, "result"),
                failed: r["failed"] == true,
                ts: r["ts"].as_f64().unwrap_or(0.0),
                laid: RefCell::default(),
            };
            match self.rows.iter_mut().rev().find(|o| o.key == did.key) {
                Some(old) => *old = did,
                None => self.rows.push(did),
            }
        }
        self.laid = RefCell::default();
        for more in [&v["writing"], &v["write"]] {
            self.writing += more.as_str().unwrap_or("");
        }
    }
}

impl App {
    /// The session in view.
    pub fn reading(&self) -> Option<&Session> {
        self.session(self.current.as_deref()?.strip_prefix(VIEW)?)
    }

    /// Whether one can write in the conversation in view. What is written
    /// already stays there, whatever becomes of the session.
    pub fn writes_here(&self) -> bool {
        self.reading().is_none_or(|s| s.no().is_none() || !self.draft().text.is_empty())
    }

    /// What is typed in the session in view goes into it, also its commands.
    pub(super) fn enter_session(&mut self) {
        let Some(s) = self.reading() else { return };
        let (id, no) = (s.id.clone(), s.no());
        let typed = self.draft().text.trim_end().trim_start_matches('\n').to_string();
        // Filled in first: what it does can't be taken back.
        let fill = self.slashes().get(self.slash).map(|c| c.0.to_string()).filter(|c| *c != typed);
        match (fill, no) {
            _ if typed.trim().is_empty() => {}
            (_, Some(no)) => self.warn(no),
            (Some(command), _) => {
                *self.draft_mut() = Edit::new(&format!("{command} "));
                self.slash = 0;
            }
            _ if !self.linked => self.warn("Not connected right now. Your message is kept here."),
            _ => {
                self.draft_mut().take();
                if let Some(t) = self.current.as_ref().and_then(|id| self.talks.get_mut(id)) {
                    t.up = 0;
                    t.back.clear();
                }
                self.tell(format!("{VIEW}{id}"), typed);
            }
        }
    }

    /// A message to somebody, or what one writes to a session.
    pub(super) fn tell(&mut self, to: String, text: String) {
        let (method, params) = match to.strip_prefix(VIEW) {
            Some(id) => ("session/send", json!({"id": id, "text": text})),
            None => ("msg/send", json!({"to": to, "body": text})),
        };
        self.ask(Tag::Sent { name: self.names(std::slice::from_ref(&to), usize::MAX), to, text }, method, params);
    }

    /// `text` was not sent: it is where one writes to them, also to a session
    /// that is gone by now.
    pub(super) fn returned(&mut self, to: String, name: &str, text: &str) {
        if let Some(id) = to.strip_prefix(VIEW).filter(|id| self.session(id).is_none()) {
            self.set_session(&json!({"id": id, "name": name, "state": ENDED}));
        }
        self.talks.entry(to).or_default().give_back(text);
    }

    pub(super) fn stop_sessions(&mut self, ids: &[String]) {
        let (mut stop, mut names, mut said) = (Vec::new(), Vec::new(), Vec::new());
        for s in ids.iter().filter_map(|id| self.session(id)) {
            match s.no() {
                Some(no) => said.push(no),
                None if s.state == "idle" => said.push(format!("{} does nothing now", s.name)),
                None => {
                    stop.push(s.id.clone());
                    names.push(s.name.clone());
                }
            }
        }
        if stop.is_empty() {
            return self.warn(said.join(". "));
        }
        if self.cut_off() {
            return;
        }
        said.insert(0, format!("Told {} to stop", join(&names, usize::MAX)));
        for id in stop {
            self.ask(Tag::Done(said.join(". ")), "session/stop", json!({"id": id}));
        }
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn keeps_session(&self, s: &Session) -> bool {
        let has = |w: &str| [&s.name, &s.folder, &s.last].iter().any(|t| t.to_lowercase().contains(&w.to_lowercase()));
        matches!(&self.status.only, None) || matches!(&self.status.only, Some(Only::Words(w)) if has(w)) || s.agent.as_ref().is_some_and(|a| self.keeps(a))
    }

    pub(super) fn set_sessions(&mut self, v: &Value) {
        self.sessions_known = true;
        let list = v.as_array().map_or(&[][..], |l| l);
        // Its helper links again a moment after us: until then it isn't over.
        let soon = self.sessions_settle().is_some();
        let gone = self.sessions.iter_mut().filter(|o| !list.iter().any(|v| v["id"] == o.id));
        gone.filter(|o| !(soon && o.state == AWAY)).for_each(Session::end);
        list.iter().for_each(|v| self.set_session(v));
    }

    /// In how many seconds those not heard of since we linked are over.
    pub(super) fn sessions_settle(&self) -> Option<f64> {
        let left = self.linked_at + SETTLE - self.now;
        (self.linked && left > 0.0 && self.sessions.iter().any(|s| s.state == AWAY)).then_some(left)
    }

    /// Whoever reads further up in the session in view has the same on the first
    /// line after `change`, which is told whether somebody does.
    pub(super) fn keeping_place(&mut self, change: impl FnOnce(&mut Self, bool)) {
        let reads = self.reading().is_some() && self.talk().is_some_and(|t| t.up > 0);
        let place = reads.then(|| ui::place(self)).flatten();
        change(self, place.is_some());
        let up = place.map(|place| ui::up_to(self, &place));
        if let (Some(up), Some(t)) = (up, self.current.as_ref().and_then(|id| self.talks.get_mut(id))) {
            t.up = up;
        }
    }

    fn in_view(&self, id: &str) -> bool {
        self.current.as_deref().and_then(|v| v.strip_prefix(VIEW)) == Some(id)
    }

    fn set_session(&mut self, v: &Value) {
        let ask = &v["ask"];
        let mut new = Session {
            id: s(v, "id"),
            name: text::line(&s(v, "name")),
            folder: text::line(&s(v, "folder")),
            state: text::line(&s(v, "state")),
            last: text::line(&s(v, "last")),
            ts: v["ts"].as_f64().unwrap_or(0.0),
            agent: v["agent"].as_str().map(str::to_string),
            ask: ask.is_object().then(|| Ask::read(ask)),
            asked_at: self.now,
            takes: v["takes"] == true,
            windows: v["windows"].as_u64().unwrap_or(1),
            seen: None,
            asked: false,
        };
        let set = |app: &mut Self, _| match app.sessions.iter_mut().find(|o| o.id == new.id) {
            Some(old) => {
                (new.seen, new.asked) = (old.seen.take(), old.asked);
                if old.ask.as_ref().map(|a| a.id) == new.ask.as_ref().map(|a| a.id) {
                    new.asked_at = old.asked_at;
                }
                *old = new;
            }
            None => app.sessions.push(new),
        };
        if self.in_view(v["id"].as_str().unwrap_or("")) { self.keeping_place(set) } else { set(self, false) }
        self.sessions.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
    }

    /// What is in the session `id`, all of it or what is new.
    pub(super) fn set_seen(&mut self, id: &str, v: &Value, all: bool) {
        let set = |app: &mut Self, further_up: bool| {
            let Some(s) = app.sessions.iter_mut().find(|s| s.id == id) else { return };
            if all {
                s.seen = Some(Seen::default());
            }
            // Without the rest, what is new says little: that is on its way.
            let Some(seen) = &mut s.seen else { return };
            seen.take(v);
            if !further_up {
                let over = seen.rows.len().saturating_sub(MOST_ROWS);
                seen.rows.drain(..over);
            }
        };
        if self.in_view(id) { self.keeping_place(set) } else { set(self, false) }
    }

    pub(super) fn hear_of_sessions(&mut self, method: &str, p: &Value) {
        match method {
            "session/changed" => self.set_session(p),
            "session/approving" => self.approving = p["on"] == true,
            "session/rows" => self.set_seen(&s(p, "id"), p, false),
            "session/gone" => self.keeping_place(|app, _| app.sessions.iter_mut().filter(|o| p["id"] == o.id).for_each(Session::end)),
            "session/lost" => {
                let name = text::line(&s(p, "name"));
                self.returned(format!("{VIEW}{}", s(p, "id")), &name, &s(p, "text"));
                self.warn(format!("{name} ended before it got what you wrote. It is kept there"));
            }
            _ => {}
        }
    }

    /// Without the daemon there is no telling what they do.
    pub(super) fn end_sessions(&mut self) {
        for s in self.sessions.iter_mut().filter(|s| s.here()) {
            s.end();
            s.state = AWAY.into();
        }
    }

    /// The daemon has to be asked again for all it knows of them.
    pub(super) fn forget_sessions(&mut self) {
        self.sessions_known = false;
        self.sessions.iter_mut().for_each(|s| s.asked = false);
    }

    /// Be told what goes on in those that are open, and in no others.
    pub(super) fn follow_sessions(&mut self) {
        let view = self.current.clone();
        let read = |s: &Session| view.as_deref().and_then(|v| v.strip_prefix(VIEW)) == Some(&s.id);
        // What one wrote to it, or writes just now, may be nowhere else.
        let writes = |s: &Session| {
            let to = format!("{VIEW}{}", s.id);
            self.talks.get(&to).is_some_and(|t| !t.draft.text.is_empty()) || matches!(&self.over, Some(Over::Ask { what: What::Tell { to: all }, .. }) if all.contains(&to))
        };
        self.sessions.retain(|s| s.here() || read(s) || writes(s));
        if !self.linked || !self.sessions_known {
            return;
        }
        if self.sessions_settle().is_none() {
            self.sessions.iter_mut().filter(|s| s.state == AWAY).for_each(Session::end);
        }
        let mut asks = Vec::new();
        for s in self.sessions.iter_mut().filter(|s| s.here()) {
            let wanted = read(s) || writes(s) || self.status.open(&format!("c:{}", s.id));
            if wanted != std::mem::replace(&mut s.asked, wanted) {
                asks.push((s.id.clone(), wanted));
            }
            if !wanted {
                s.seen = None;
            }
        }
        for (id, on) in asks {
            self.ask(if on { Tag::Session(id.clone()) } else { Tag::Quiet }, "session/watch", json!({"id": id, "on": on}));
        }
    }

    /// The newest code or address in the session, and the ones before.
    pub(super) fn said_in_session(&self) -> Vec<&str> {
        let rows = self.reading().and_then(|s| s.seen.as_ref()).map_or(&[][..], |s| &s.rows);
        rows.iter().rev().filter(|r| r.who == "claude").map(|r| &r.text[..]).collect()
    }
}

const ENDED: &str = "ended";
const AWAY: &str = "not connected";
/// The helpers of the sessions link again within so many seconds.
const SETTLE: f64 = 5.0;

impl Session {
    pub fn ended(&self) -> bool {
        self.state == ENDED
    }

    /// Whether we are told what goes on in it.
    pub fn here(&self) -> bool {
        self.state != ENDED && self.state != AWAY
    }

    /// Why nothing can be written to it, if so.
    pub fn no(&self) -> Option<String> {
        match self.takes {
            _ if self.ended() => Some(format!("{} ended", self.name)),
            true => None,
            false => Some(format!("{} runs with an older version of gossip. Start it again to write to it here", self.name)),
        }
    }

    fn end(&mut self) {
        (self.state, self.ask, self.agent, self.asked) = (ENDED.into(), None, None, false);
    }
}
