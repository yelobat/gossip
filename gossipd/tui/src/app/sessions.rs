//! The sessions of Claude Code on this computer, as they go on.

use super::*;

/// So many rows of each are kept, as gossipd does.
const MOST_ROWS: usize = 400;

/// What a conversation with a session is called, before the id of it.
pub const VIEW: &str = "session:";

pub struct Session {
    pub id: String,
    pub name: String,
    pub folder: String,
    /// `working`, `asks` or `idle`; `ended` if it is only here to be read.
    pub state: String,
    /// What it does, or said last.
    pub last: String,
    pub ts: f64,
    /// The address of the agent that runs in it.
    pub agent: Option<String>,
    /// What it wants to do and may not without asking.
    pub ask: Option<Ask>,
    /// What is in it, once it is here; and whether it was asked for.
    pub seen: Option<Seen>,
    asked: bool,
}

pub struct Ask {
    /// "Bash: Run the tests".
    pub line: String,
    pub input: String,
}

#[derive(Default)]
pub struct Seen {
    pub rows: Vec<Did>,
    /// The reply as far as it is written.
    pub writing: String,
}

/// Something somebody said or did.
pub struct Did {
    key: String,
    /// `you`, `claude`, `tool` or `note`.
    pub who: String,
    pub tool: String,
    pub text: String,
    /// What went into a tool, and came out of it.
    pub input: String,
    pub result: String,
    pub failed: bool,
    pub ts: f64,
}

impl Did {
    /// "Bash: Run the tests"
    pub fn line(&self) -> String {
        named(&self.tool, &self.text)
    }
}

fn named(tool: &str, text: &str) -> String {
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
        }
        if v["fresh"] == true || v["written"] == true {
            self.writing.clear();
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
            };
            match self.rows.iter_mut().rev().find(|o| o.key == did.key) {
                Some(old) => *old = did,
                None => self.rows.push(did),
            }
        }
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
        self.sessions.iter_mut().filter(|o| !list.iter().any(|v| v["id"] == o.id)).for_each(Session::end);
        list.iter().for_each(|v| self.set_session(v));
    }

    /// Whoever reads further up in the session `id` sees the same after `change`,
    /// which is told whether somebody does.
    fn keeping_place(&mut self, id: &str, change: impl FnOnce(&mut Self, bool)) {
        let view = format!("{VIEW}{id}");
        let up = self.talks.get(&view).map_or(0, |t| t.up);
        if up == 0 || self.current.as_ref() != Some(&view) {
            return change(self, false);
        }
        let before = ui::extent(self).0;
        change(self, true);
        let now = ui::extent(self);
        let most = now.0.saturating_sub(now.1);
        self.talks.get_mut(&view).expect("it is scrolled").up = (up + now.0).saturating_sub(before).min(most);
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
            ask: ask.is_object().then(|| Ask { line: named(&text::line(&s(ask, "tool")), &s(ask, "text")), input: s(ask, "input") }),
            seen: None,
            asked: false,
        };
        self.keeping_place(&s(v, "id"), |app, _| match app.sessions.iter_mut().find(|o| o.id == new.id) {
            Some(old) => {
                (new.seen, new.asked) = (old.seen.take(), old.asked);
                *old = new;
            }
            None => app.sessions.push(new),
        });
        self.sessions.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
    }

    /// What is in the session `id`, all of it or what is new.
    pub(super) fn set_seen(&mut self, id: &str, v: &Value, all: bool) {
        self.keeping_place(id, |app, further_up| {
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
        });
    }

    pub(super) fn hear_of_sessions(&mut self, method: &str, p: &Value) {
        match method {
            "session/changed" => self.set_session(p),
            "session/rows" => self.set_seen(&s(p, "id"), p, false),
            "session/gone" => self.sessions.iter_mut().filter(|o| p["id"] == o.id).for_each(Session::end),
            _ => {}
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
        self.sessions.retain(|s| s.state != ENDED || read(s));
        if !self.linked || !self.sessions_known {
            return;
        }
        let mut asks = Vec::new();
        for s in self.sessions.iter_mut().filter(|s| s.state != ENDED) {
            let wanted = read(s) || self.status.open(&format!("c:{}", s.id));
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

impl Session {
    fn end(&mut self) {
        (self.state, self.ask, self.agent, self.asked) = (ENDED.into(), None, None, false);
    }
}
