//! The Claude Code sessions on this computer, for the person to see as they
//! go on. A helper beside each tells us (`gossip-mcp session`). What is in
//! them stays in memory: never on disk, never for contacts or agents.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{json, Value};

use crate::agents::address;
use crate::state::Shared;
use crate::{inside, ClientHandle};

/// What such a helper logs in as, before the id of its session. No agent can
/// be called that.
const PREFIX: &str = "session:";
/// The last rows of a session that are kept, and the longest reply that is
/// still being written.
const MOST_ROWS: usize = 400;
const MOST_WRITING: usize = 200_000;
const MOST_CHARS: usize = 200;
/// The longest text that somebody can write to one.
const MOST_SENT: usize = 200_000;
/// Whether the person may allow here what Claude asks to do.
pub const APPROVING: &str = "approving";

/// Which session logs in with this name, if one does.
pub fn id_of(login: &str) -> Option<&str> {
    let id = login.strip_prefix(PREFIX)?;
    let plain = (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    plain.then_some(id)
}

/// What its helper may ask for.
pub fn may(method: &str) -> bool {
    matches!(method, "identity/get" | "session/update" | "client/gone")
}

#[derive(Default)]
struct Session {
    id: String,
    /// As it is called in Claude Code, and here: no two are called the same.
    title: String,
    name: String,
    folder: String,
    /// The process of Claude Code it runs in.
    claude: Option<u64>,
    /// In how many terminals the same one goes on, and whether this isn't the newest.
    windows: usize,
    older: bool,
    state: String,
    /// What it asks the person; with an `id` if they can answer it here. And the
    /// one that they answered last.
    ask: Value,
    answered: Option<u64>,
    /// When it was begun or resumed, and when something was said last.
    since: f64,
    ts: f64,
    rows: VecDeque<Value>,
    /// The reply as far as it is written.
    writing: String,
    /// It takes what the person writes here, and what of that has not gone in.
    takes: bool,
    waiting: Value,
    /// What was passed on to its helper, which hasn't said that it got it: the
    /// number, the app that it came from, and the text.
    on_its_way: Vec<(u64, u64, String)>,
    /// Its commands, with what each does.
    commands: Value,
    /// What the person's apps were told last.
    told: Value,
}

/// By the client that tells of it, in the order they began.
#[derive(Default)]
pub struct Sessions {
    all: Vec<(u64, Session)>,
    /// Whether the person may allow things here, once that was looked up.
    approving: Option<bool>,
    /// Who reads along, by client, and in which ones.
    watchers: HashSet<(u64, String)>,
    sent: u64,
}

fn empty(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c.is_control())
}

fn first_line(s: &str) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(MOST_CHARS).collect()
}

fn in_short(row: &Value) -> String {
    let text = first_line(row["text"].as_str().unwrap_or(""));
    match (row["who"].as_str(), row["tool"].as_str()) {
        (Some("you"), _) => format!("you: {text}"),
        (_, Some(tool)) => format!("{tool}: {text}"),
        _ => text,
    }
}

impl Session {
    fn take(&mut self, said: &Value) {
        for (key, field) in [("name", &mut self.title), ("state", &mut self.state)] {
            if let Some(s) = said[key].as_str() {
                *field = first_line(s);
            }
        }
        if let Some(folder) = said["folder"].as_str() {
            self.folder = folder.replace(char::is_control, " ");
        }
        if let Some(pid) = said["claude"].as_u64() {
            self.claude = Some(pid).filter(|pid| *pid > 0);
        }
        if let Some(since) = said["ts"].as_f64() {
            (self.since, self.ts) = (since, self.ts.max(since));
        }
        if said["takes"].is_boolean() {
            self.takes = said["takes"] == true;
        }
        if said["state"].is_string() {
            self.ask = said["ask"].clone();
        }
        if said["fresh"] == true {
            self.rows.clear();
            self.waiting = json!([]);
        }
        if said["waiting"].is_array() {
            self.waiting = said["waiting"].clone();
        }
        if said["commands"].is_array() {
            self.commands = said["commands"].clone();
        }
        if said["fresh"] == true || said["written"] == true {
            self.writing.clear();
        }
        for row in said["rows"].as_array().into_iter().flatten() {
            self.ts = self.ts.max(row["ts"].as_f64().unwrap_or(0.0));
            match self.rows.iter_mut().rev().find(|r| r["key"] == row["key"]) {
                Some(old) => *old = row.clone(),
                None => self.rows.push_back(row.clone()),
            }
            if self.rows.len() > MOST_ROWS {
                self.rows.pop_front();
            }
        }
        if let Some(more) = said["write"].as_str().filter(|_| self.writing.len() < MOST_WRITING) {
            self.writing += more;
        }
    }

    /// The order with what the person said to what it asks. They saw the one that
    /// `said` names, and nothing else is answered by it.
    fn answer(&mut self, said: &Value, may_allow: bool) -> Result<Value, String> {
        let (name, ask) = (&self.name, &self.ask);
        if !ask.is_object() {
            return Err(format!("{name} asks nothing any more"));
        }
        let Some(id) = ask["id"].as_u64() else { return Err(format!("only the terminal that {name} runs in can answer this")) };
        if said["ask"] != id {
            return Err(format!("{name} asks something else now"));
        }
        if self.answered == Some(id) {
            return Err("that was answered already".into());
        }
        let Some(allow) = said["allow"].as_bool() else { return Err("say whether to allow it".into()) };
        let mut order = json!({"ask": id, "allow": allow});
        if allow && ask["kind"] == "question" {
            let (answers, questions) = (said["answers"].as_array(), ask["questions"].as_array().map_or(0, Vec::len));
            let good = |a: &Value| a.as_str().is_some_and(|a| !empty(a) && a.chars().count() <= MOST_SENT);
            let answers = answers.filter(|a| a.len() == questions && a.iter().all(good)).ok_or("that is no answer to each of its questions")?;
            order["answers"] = json!(answers);
        } else if allow {
            if !may_allow {
                return Err("allowing things from gossip is switched off".into());
            }
            let can = match said["always"].as_str() {
                None => said["always"].is_null(),
                Some("session") => ask["always"].is_array(),
                Some("saved") => ask["always"].is_array() && ask["saved"].is_string(),
                _ => false,
            };
            if !can {
                return Err("that can't always be allowed from here".into());
            }
            if !said["always"].is_null() {
                order["always"] = said["always"].clone();
            }
        }
        self.answered = Some(id);
        Ok(order)
    }

    /// What it does, or said last.
    fn last(&self) -> String {
        if self.ask.is_object() {
            return in_short(&self.ask);
        }
        let mut rows = self.rows.iter().rev().filter(|r| r["who"] != "note");
        let said = |r: &&Value| r["who"] == "claude";
        let row = if self.state == "idle" { rows.clone().find(said).or_else(|| rows.next()) } else { rows.next() };
        row.map(in_short).unwrap_or_default()
    }

    /// Which one it is, in whatever terminal.
    fn talk(&self) -> &str {
        self.claude.and_then(|pid| self.id.strip_suffix(&format!("-{pid}"))).unwrap_or(&self.id)
    }

    /// Its line on the page. `agent`: the address of the one that runs in it.
    fn line(&self, agent: Option<String>) -> Value {
        let mut line = json!({"id": self.id, "name": self.name, "folder": self.folder, "state": self.state, "last": self.last(), "ts": self.ts});
        if let Some(agent) = agent {
            line["agent"] = json!(agent);
        }
        if self.takes {
            line["takes"] = json!(true);
        }
        if self.windows > 1 && !self.older {
            line["windows"] = json!(self.windows);
        }
        if self.ask.is_object() {
            line["ask"] = self.ask.clone();
        }
        line
    }
}

impl Sessions {
    /// Give each a name that no other has: the later one gets a number. One that
    /// goes on in several terminals has its name from the newest.
    fn name(&mut self) {
        self.all.sort_by(|(_, a), (_, b)| a.since.total_cmp(&b.since).then_with(|| a.id.cmp(&b.id)));
        let talks: Vec<String> = self.all.iter().map(|(_, s)| s.talk().to_string()).collect();
        let newest = |i: usize| talks.iter().rposition(|t| *t == talks[i]).unwrap_or(i);
        let (older, mut order): (Vec<usize>, Vec<usize>) = (0..talks.len()).partition(|i| newest(*i) != *i);
        order.extend(&older);
        let mut names: HashMap<usize, String> = HashMap::new();
        for i in order {
            let s = &self.all[i].1;
            let folder = s.folder.rsplit(['/', '\\']).find(|p| !p.is_empty()).unwrap_or("Claude");
            let title = match names.get(&newest(i)) {
                Some(name) => format!("older window of {name}"),
                None if s.title.is_empty() => folder.to_string(),
                None => s.title.clone(),
            };
            let taken = |name: &str| names.values().any(|n| n == name);
            let name = (2..).map(|n| format!("{title} {n}")).find(|n| !taken(n)).filter(|_| taken(&title)).unwrap_or(title);
            names.insert(i, name);
        }
        for (i, (_, s)) in self.all.iter_mut().enumerate() {
            s.name = names.remove(&i).unwrap_or_default();
            s.older = older.contains(&i);
            s.windows = talks.iter().filter(|t| **t == talks[i]).count();
        }
    }

    /// Whether `s` isn't shown: an older window that rests, and that nobody reads.
    fn hides(&self, s: &Session) -> bool {
        let waits = s.waiting.as_array().is_some_and(|w| !w.is_empty()) || !s.on_its_way.is_empty();
        s.older && s.state == "idle" && !s.ask.is_object() && !waits && !self.watchers.iter().any(|(_, id)| *id == s.id)
    }
}

/// Tell the person's apps of each whose line has changed.
pub fn changed(shared: &Shared) {
    let agents: HashMap<u64, String> = shared.agents.lock().unwrap().values().filter_map(|l| Some((l.claude?, address(&shared.my_id, &l.agent)))).collect();
    let mut sessions = shared.sessions.lock().unwrap();
    sessions.name();
    for i in 0..sessions.all.len() {
        let s = &sessions.all[i].1;
        let line = if sessions.hides(s) { Value::Null } else { s.line(s.claude.and_then(|pid| agents.get(&pid)).cloned()) };
        if line != s.told {
            match line.is_null() {
                true => shared.notifier.notify("session/gone", json!({"id": s.id})),
                false => shared.notifier.notify("session/changed", line.clone()),
            }
            sessions.all[i].1.told = line;
        }
    }
}

/// The helper `client` of session `id` says what is new. The last one that
/// told everything stands for the session: another has to do so first.
pub fn update(shared: &Shared, client: u64, id: &str, said: &Value) -> Result<Value, String> {
    {
        let mut sessions = shared.sessions.lock().unwrap();
        let at = match sessions.all.iter().position(|(c, _)| *c == client) {
            Some(at) => at,
            None if said["fresh"] != true => return Err("tell everything first, with fresh".into()),
            None => {
                while let Some(old) = sessions.all.iter().position(|(_, s)| s.id == id) {
                    lost(shared, sessions.all.remove(old).1);
                }
                sessions.all.push((client, Session { id: id.into(), state: "idle".into(), ..Default::default() }));
                sessions.all.len() - 1
            }
        };
        sessions.all[at].1.take(said);
        if let Some(got) = said["got"].as_u64() {
            sessions.all[at].1.on_its_way.retain(|(n, ..)| *n > got);
        }
        let mut note = json!({"id": id});
        for key in ["rows", "write", "written", "waiting", "commands", "fresh"] {
            if !said[key].is_null() {
                note[key] = said[key].clone();
            }
        }
        if note.as_object().is_some_and(|n| n.len() > 1) {
            for (watcher, _) in sessions.watchers.iter().filter(|(_, w)| w == id) {
                shared.notifier.notify_client(*watcher, "session/rows", note.clone());
            }
        }
    }
    changed(shared);
    Ok(json!({"ok": true}))
}

pub fn list(shared: &Shared) -> Value {
    shared.sessions.lock().unwrap().all.iter().map(|(_, s)| &s.told).filter(|told| !told.is_null()).cloned().collect()
}

/// `client` reads along in the session `id`, until it says `on: false`.
pub fn watch(shared: &Shared, client: u64, params: &Value) -> Result<Value, String> {
    let seen = read(shared, client, params);
    changed(shared);
    seen
}

fn read(shared: &Shared, client: u64, params: &Value) -> Result<Value, String> {
    let id = params["id"].as_str().unwrap_or("");
    let mut sessions = shared.sessions.lock().unwrap();
    let who = (client, id.to_string());
    if params["on"] == false {
        sessions.watchers.remove(&who);
        return Ok(json!({"ok": true}));
    }
    let (_, s) = sessions.all.iter().find(|(_, s)| s.id == id).ok_or("that session is gone")?;
    let seen = json!({"id": id, "rows": s.rows, "writing": s.writing, "waiting": s.waiting, "commands": s.commands});
    sessions.watchers.insert(who);
    Ok(seen)
}

/// Whoever `app` is: what Claude started doesn't speak for the person.
fn by_the_person(shared: &Shared, app: &ClientHandle) -> Result<(), String> {
    let mut known: Vec<u64> = shared.sessions.lock().unwrap().all.iter().filter_map(|(_, s)| s.claude).collect();
    known.extend(shared.agents.lock().unwrap().values().filter_map(|l| l.claude));
    let Some(claude) = inside::started_by(app.conn(), &known)? else { return Ok(()) };
    let sessions = shared.sessions.lock().unwrap();
    let name = sessions.all.iter().find(|(_, s)| s.claude == Some(claude)).map_or("a Claude session", |(_, s)| &s.name);
    Err(format!("this was started by {name}, and only you can do that: use gossip in a terminal of your own, or Emacs. If this is one, {name} started the Emacs or tmux it is in"))
}

/// Whether the person may allow things here, after they said so if they did.
pub fn approving(shared: &Shared, app: &ClientHandle, params: &Value) -> Result<Value, String> {
    let before = {
        let mut sessions = shared.sessions.lock().unwrap();
        *sessions.approving.get_or_insert_with(|| shared.store.lock().unwrap().meta_get(APPROVING).is_some_and(|v| v == "yes"))
    };
    let Some(on) = params["on"].as_bool() else { return Ok(json!({"on": before})) };
    by_the_person(shared, app)?;
    let saved = shared.store.lock().unwrap().try_meta_set(APPROVING, if on { "yes" } else { "no" });
    // Off is off, also if that can't be saved.
    if !on || saved.is_ok() {
        shared.sessions.lock().unwrap().approving = Some(on);
        shared.notifier.notify("session/approving", json!({"on": on}));
    }
    match saved {
        Ok(()) => Ok(json!({"on": on})),
        Err(e) if on => Err(format!("that can't be saved, so it stays off: {e}")),
        Err(e) => Err(format!("it is off now, but that can't be saved: the next time gossip starts it is on again: {e}")),
    }
}

/// The person writes to a session, stops what it does or answers what it asks:
/// its helper passes that on. What came of it is in what the helper tells then.
pub fn order(shared: &Shared, app: &ClientHandle, method: &str, params: &Value) -> Result<Value, String> {
    let may_allow = method == "session/answer" && approving(shared, app, &json!({}))?["on"] == true;
    by_the_person(shared, app)?;
    let mut sessions = shared.sessions.lock().unwrap();
    let n = sessions.sent + 1;
    let (helper, s) = sessions.all.iter_mut().find(|(_, s)| params["id"] == s.id).ok_or("that session is gone")?;
    if !s.takes {
        return Err(format!("{} runs with an older version of gossip. Start it again to write to it here", s.name));
    }
    let text = params["text"].as_str().unwrap_or("").trim_end();
    if text.chars().count() > MOST_SENT {
        return Err(format!("that is too long: {MOST_SENT} letters at most"));
    }
    match method {
        "session/stop" if s.state == "idle" => return Err(format!("{} does nothing now", s.name)),
        "session/stop" => shared.notifier.notify_client(*helper, method, json!({})),
        "session/send" if empty(text) => return Err("there is nothing in it".into()),
        "session/send" => {}
        _ => shared.notifier.notify_client(*helper, method, s.answer(params, may_allow)?),
    }
    // Also with a no: what to do instead.
    if method == "session/send" || method == "session/answer" && params["allow"] == false && !empty(text) {
        s.on_its_way.push((n, app.id(), text.to_string()));
        shared.notifier.notify_client(*helper, "session/send", json!({"n": n, "text": text}));
        sessions.sent = n;
    }
    Ok(json!({"ok": true}))
}

/// `s` is gone: what its helper never got goes back to those who wrote it.
fn lost(shared: &Shared, s: Session) {
    for (_, app, text) in s.on_its_way {
        shared.notifier.notify_client(app, "session/lost", json!({"id": s.id, "name": s.name, "text": text}));
    }
}

/// `client` has disconnected.
pub fn left(shared: &Shared, client: u64) {
    let gone = {
        let mut sessions = shared.sessions.lock().unwrap();
        sessions.watchers.retain(|(c, _)| *c != client);
        let at = sessions.all.iter().position(|(c, _)| *c == client);
        let gone = at.map(|at| {
            let s = sessions.all.remove(at).1;
            let id = s.id.clone();
            lost(shared, s);
            id
        });
        sessions.watchers.retain(|(_, id)| Some(id) != gone.as_ref());
        gone
    };
    if let Some(id) = gone {
        shared.notifier.notify("session/gone", json!({"id": id}));
    }
    changed(shared);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_logs_in_as_a_session() {
        assert_eq!(id_of("session:8d2628b0-ef32"), Some("8d2628b0-ef32"));
        for not in ["claude", "session:", "session:a/b", "session:a b"] {
            assert_eq!(id_of(not), None, "{not}");
        }
        assert!(!gossipd_core::log::agent_name_ok("session:a"));
    }

    #[test]
    fn a_helper_may_only_tell() {
        for method in ["session/list", "session/watch", "session/send", "session/stop", "session/answer", "session/approving", "msg/send", "agent/update", "init", "shutdown", "made/up"] {
            assert!(!may(method), "{method}");
        }
    }

    #[test]
    fn no_two_have_the_same_name() {
        let mut all = Sessions::default();
        for (i, (title, folder)) in [("a", "/x"), ("a", "/x"), ("a 2", "/x"), ("", "/home/me/Bridge/"), ("", ""), ("a", "/y")].iter().enumerate() {
            all.all.push((i as u64, Session { id: i.to_string(), title: title.to_string(), folder: folder.to_string(), ..Default::default() }));
        }
        all.name();
        assert_eq!(all.all.iter().map(|(_, s)| &s.name[..]).collect::<Vec<_>>(), ["a", "a 2", "a 2 2", "Bridge", "Claude", "a 3"]);
    }

    /// After gossipd was started again they link in any order.
    #[test]
    fn the_first_that_began_has_the_plain_name() {
        let mut all = Sessions::default();
        for (i, began) in [20.0, 10.0].iter().enumerate() {
            let mut s = Session { id: i.to_string(), title: "engine".into(), ..Default::default() };
            s.take(&json!({"ts": began, "rows": [{"key": "1", "ts": 30.0 - began}]}));
            all.all.push((i as u64, s));
        }
        all.name();
        let name = |id: &str| all.all.iter().find(|(_, s)| s.id == id).unwrap().1.name.clone();
        assert_eq!((name("0"), name("1")), ("engine 2".into(), "engine".into()));
    }

    /// The same one can go on in two terminals: the newest stands for it.
    #[test]
    fn what_is_open_twice_is_there_once() {
        let window = |id: &str, pid: u64, began: f64, state: &str| {
            let mut s = Session { id: format!("{id}-{pid}"), ..Default::default() };
            s.take(&json!({"folder": "/home/me/gossip", "claude": pid, "ts": began, "state": state}));
            (pid, s)
        };
        let mut all = Sessions { all: vec![window("a", 7, 30.0, "working"), window("a", 5, 10.0, "idle"), window("b", 6, 20.0, "idle")], ..Default::default() };
        let seen = |all: &mut Sessions| -> Vec<(String, String, usize)> {
            all.name();
            all.all.iter().filter(|(_, s)| !all.hides(s)).map(|(_, s)| (s.id.clone(), s.name.clone(), s.windows)).collect()
        };
        let is = |id: &str, name: &str, windows| (id.to_string(), name.to_string(), windows);
        let both = [is("b-6", "gossip", 1), is("a-7", "gossip 2", 2)];
        assert_eq!(seen(&mut all), both);
        // It is there while it does something, asks, has to get something or is read.
        let older = is("a-5", "older window of gossip 2", 2);
        let with = [older.clone(), both[0].clone(), both[1].clone()];
        all.all[0].1.take(&json!({"state": "working"}));
        assert_eq!(seen(&mut all), with);
        all.all[0].1.take(&json!({"state": "idle", "waiting": ["x"]}));
        assert_eq!(seen(&mut all), with);
        all.all[0].1.take(&json!({"waiting": []}));
        assert_eq!(seen(&mut all), both);
        all.all[0].1.on_its_way.push((1, 1, "x".into()));
        assert_eq!(seen(&mut all), with);
        all.all[0].1.on_its_way.clear();
        all.watchers.insert((1, "a-5".into()));
        assert_eq!(seen(&mut all), with);
        all.watchers.clear();
        // Without the newest, it stands for it again.
        all.all.retain(|(_, s)| s.id != "a-7");
        assert_eq!(seen(&mut all), [is("a-5", "gossip", 1), is("b-6", "gossip 2", 1)]);
    }

    /// The name of it is at the end.
    #[test]
    fn a_folder_far_down_has_its_name() {
        let mut s = Session::default();
        s.take(&json!({"folder": format!("/home/me/{}project", "deep/".repeat(100))}));
        let mut all = Sessions { all: vec![(1, s)], ..Default::default() };
        all.name();
        assert_eq!(all.all[0].1.name, "project");
    }

    #[test]
    fn only_the_last_rows_are_kept() {
        let mut s = Session::default();
        for i in 0..MOST_ROWS + 5 {
            s.take(&json!({"rows": [{"key": i.to_string(), "who": "claude", "text": "x", "ts": i}]}));
        }
        assert_eq!((s.rows.len(), &s.rows[0]["key"]), (MOST_ROWS, &json!("5")));
        for _ in 0..30 {
            s.take(&json!({"write": "x".repeat(10_000)}));
        }
        assert_eq!(s.writing.len(), MOST_WRITING);
    }
}
