//! Files between devices: what is on its way, what came, and sending more.
//! The blobs are those of `everyone`, one for each account; `ui::files` draws
//! the rest.

use super::*;

/// How many are listed.
const MOST: u32 = 50;
/// How many moments of a transfer are kept, and how far apart they are.
pub const MOMENTS: usize = 45;
const EVERY: f64 = 0.24;

/// One file or folder that somebody sent, with what became of it.
#[derive(Default)]
pub struct File {
    pub key: String,
    /// What to call it by when it is ours, and when we are asked about it.
    pub transfer: String,
    pub offer: String,
    pub mine: bool,
    /// The account at the other end.
    pub with: String,
    pub from: String,
    pub to: String,
    pub name: String,
    /// "package", or "folder, 3 files".
    pub kind: String,
    pub package: bool,
    pub size: u64,
    pub so_far: u64,
    pub state: String,
    pub error: String,
    pub unpacked: bool,
    /// What of it was not unpacked, and why.
    pub left_out: Vec<String>,
    pub gone: bool,
    pub paths: Vec<String>,
    pub ts: f64,
    /// When it had how much.
    pub moments: Vec<(f64, u64)>,
}

impl File {
    pub fn moving(&self) -> bool {
        matches!(self.state.as_str(), "sending" | "arriving")
    }

    /// Whether it can still be held back here.
    pub fn ours_to_stop(&self) -> bool {
        self.mine && !matches!(self.state.as_str(), "done" | "failed" | "stopped" | "declined" | "missing")
    }

    /// How much of it is there, while that is not all or nothing.
    pub fn share(&self) -> Option<f32> {
        let part = self.moving() || matches!(self.state.as_str(), "waiting" | "paused") && self.so_far > 0;
        (part && self.size > 0).then(|| (self.so_far as f64 / self.size as f64).clamp(0.0, 1.0) as f32)
    }

    fn at(&mut self, now: f64, so_far: u64) {
        self.so_far = so_far;
        if self.moments.last().is_none_or(|(at, _)| now - at > EVERY) {
            self.moments.push((now, so_far));
            let old = self.moments.len().saturating_sub(MOMENTS);
            self.moments.drain(..old);
        }
    }

    /// Bytes in a second, over the last few.
    pub fn speed(&self, now: f64) -> Option<u64> {
        let last = self.moments.last()?;
        let first = self.moments.iter().find(|(at, _)| now - at < 4.0)?;
        let time = last.0 - first.0;
        (time > 0.4).then(|| (last.1.saturating_sub(first.1) as f64 / time) as u64)
    }
}

/// Sending something to those who were chosen.
pub struct Form {
    pub to: Vec<String>,
    pub path: Edit,
    pub package: bool,
    /// Leave out what .gitignore names.
    pub ignored: bool,
    pub say: Edit,
    pub line: Line,
    /// What `file/look` said, and about which path.
    pub about: Option<(String, Value)>,
    /// The path that is being packed, how much of it is, and which packing
    /// that is.
    pub packing: Option<(String, u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    What,
    As,
    Without,
    Say,
}

impl Form {
    pub fn folder(&self) -> bool {
        !self.path.text.trim().is_empty() && paths::expand(&self.path.text).is_dir()
    }

    pub fn lines(&self) -> Vec<Line> {
        match (self.folder(), self.package) {
            (false, _) => vec![Line::What, Line::Say],
            (_, false) => vec![Line::What, Line::As, Line::Say],
            _ => vec![Line::What, Line::As, Line::Without, Line::Say],
        }
    }

    fn step(&mut self, by: isize) {
        let lines = self.lines();
        let at = lines.iter().position(|l| *l == self.line).unwrap_or(0) as isize;
        self.line = lines[(at + by).rem_euclid(lines.len() as isize) as usize];
    }

    /// What could follow what is typed.
    pub fn rest(&self) -> Option<String> {
        let (dir, part) = paths::split(&self.path.text);
        let whole = !dir.is_empty() && self.path.at == self.path.text.len();
        let found = paths::complete(&self.path.text).into_iter().next().filter(|_| whole && !part.is_empty())?;
        Some(format!("{}{}", found.name.get(part.len()..)?, if found.dir { "/" } else { "" })).filter(|r| r != "/")
    }

    /// Files and bytes that would go.
    pub fn amount(&self) -> Option<(u64, u64)> {
        let (path, v) = self.about.as_ref()?;
        let v = if self.package && self.ignored { &v["kept"] } else { v };
        (*path == full(&self.path.text)).then(|| (v["files"].as_u64().unwrap_or(0), v["size"].as_u64().unwrap_or(0)))
    }
}

fn full(path: &str) -> String {
    let path = paths::expand(path).display().to_string();
    match path.trim_end_matches(std::path::MAIN_SEPARATOR) {
        "" => path,
        short => short.to_string(),
    }
}

#[derive(Default)]
pub struct Files {
    /// The newest first.
    pub list: Vec<File>,
    pub loaded: bool,
    pub pick: usize,
    /// The one that is looked at closely, and what is inside.
    pub look: Option<(String, Option<Value>)>,
    /// Offers that can wait.
    later: Vec<String>,
    pub form: Option<Form>,
    /// The cursor goes to the newest one, once that is known.
    newest: bool,
    /// When an offer was answered: the same key doesn't answer the next.
    answered: Option<f64>,
    asked: bool,
    stale: bool,
}

/// Packages from `p` unpacked without asking, or not any more: what to call,
/// and what it says then.
pub fn set_unpack(p: &Person) -> (&'static str, Value, String) {
    let said = if p.unpacks { "saved as they come" } else { "unpacked without asking" };
    ("contact/setUnpack", json!({"id": p.id, "on": !p.unpacks}), format!("Packages from {} are {said}", p.name))
}

impl Files {
    /// gossipd is another one now. What was typed is still ours.
    pub(super) fn start_again(&mut self) {
        let (mut form, later) = (self.form.take(), std::mem::take(&mut self.later));
        form.iter_mut().for_each(|f| f.packing = None);
        *self = Files { form, later, ..Files::default() };
    }

    pub fn picked(&self) -> Option<&File> {
        self.list.get(self.pick)
    }

    pub fn looked_at(&self) -> Option<(&File, Option<&Value>)> {
        let (key, inside) = self.look.as_ref()?;
        Some((self.list.iter().find(|f| f.key == *key)?, inside.as_ref()))
    }

    /// The one the keys act on.
    pub fn at_hand(&self) -> Option<&File> {
        self.looked_at().map(|(f, _)| f).or(self.picked())
    }

    /// The offer the keys act on.
    pub fn offer(&self) -> Option<&File> {
        self.looked_at().map(|(f, _)| f).filter(|f| f.state == "asked" && self.form.is_none())
    }

    /// How full the blob of `id` is.
    pub fn fill(&self, id: &str, me: &str) -> Option<f32> {
        let its = |f: &&File| f.moving() && if f.mine { f.with == id } else { id == me };
        self.list.iter().find(its)?.share()
    }

    /// Something happened to one of them. Whether that is all there is to know.
    fn hear(&mut self, method: &str, p: &Value, now: f64) -> bool {
        let state = s(p, "state");
        let found = match method {
            "transfer/update" => self.list.iter_mut().find(|f| f.transfer == s(p, "id") && !f.transfer.is_empty()),
            "transfer/arriving" => self.list.iter_mut().find(|f| f.key == s(p, "key")),
            _ => None,
        };
        let Some(f) = found.filter(|_| !matches!(state.as_str(), "done" | "failed" | "stopped" | "declined" | "missing")) else { return false };
        f.at(now, p["sent"].as_u64().or(p["so-far"].as_u64()).unwrap_or(0));
        f.size = p["size"].as_u64().unwrap_or(f.size);
        f.state = state;
        true
    }
}

impl App {
    /// From messages to files and back.
    pub(super) fn turn_page(&mut self) {
        let Some(e) = &mut self.everyone else { return self.show_everyone() };
        let files = e.files.is_none();
        let (recent, edit) = (std::mem::take(&mut e.recent), std::mem::take(&mut e.edit));
        *e = Everyone::default();
        (e.opened, e.recent, e.edit) = (self.now, recent, edit);
        if files {
            e.files = Some(Files::default());
            self.ask_files();
        }
    }

    pub fn files(&self) -> Option<&Files> {
        self.everyone.as_ref()?.files.as_ref()
    }

    fn files_mut(&mut self) -> Option<&mut Files> {
        self.everyone.as_mut()?.files.as_mut()
    }

    /// Once at a time: what comes meanwhile is asked for afterwards.
    pub(super) fn ask_files(&mut self) {
        let Some(f) = self.files_mut() else { return };
        f.stale = f.asked;
        if !std::mem::replace(&mut f.asked, true) {
            self.ask(Tag::Files, "file/recent", json!({"limit": MOST}));
        }
    }

    pub(super) fn hear_of_files(&mut self, method: &str, p: &Value) {
        let now = self.now;
        let Some(f) = self.files_mut() else { return };
        let about = method == "contact/changed" || method.starts_with("file/") || method.starts_with("transfer/") || method.starts_with("msg/") && p["kind"] == "file";
        if method == "file/packing" {
            if let Some((_, read, _)) = f.form.as_mut().and_then(|f| f.packing.as_mut()).filter(|p2| p2.0 == s(p, "path")) {
                *read = p["read"].as_u64().unwrap_or(0);
            }
        } else if about && !f.hear(method, p, now) && method != "transfer/progress" {
            self.ask_files();
        }
    }

    pub(super) fn set_files(&mut self, v: &Value) {
        let mut list: Vec<File> = v.as_array().into_iter().flatten().rev().map(|v| self.file(v)).collect();
        let now = self.now;
        let Some(f) = self.files_mut() else { return };
        (f.asked, f.loaded) = (false, true);
        let picked = f.picked().map(|p| p.key.clone()).filter(|_| !std::mem::take(&mut f.newest));
        for new in &mut list {
            if let Some(old) = f.list.iter_mut().find(|o| o.key == new.key) {
                new.moments = std::mem::take(&mut old.moments);
            }
            if new.moving() {
                new.at(now, new.so_far);
            }
        }
        f.list = list;
        // The cursor stays on the same one, or else on the newest.
        f.pick = picked.and_then(|key| f.list.iter().position(|n| n.key == key)).unwrap_or(0);
        if f.looked_at().is_none() {
            f.look = None;
        }
        let ask = f.list.iter().find(|n| n.state == "asked" && !f.later.contains(&n.key)).map(|n| n.key.clone());
        if let (Some(key), None) = (ask, &f.look) {
            self.look_at(key);
        }
        if self.files().is_some_and(|f| f.stale) {
            self.ask_files();
        }
    }

    fn file(&self, v: &Value) -> File {
        let mine = v["mine"] == true;
        let (from, to) = self.ends(v);
        let end = if mine { &to } else { &from };
        let agent = if mine { &from } else { &to };
        let body = text::line(&s(v, "body"));
        // Folders say in their name how many files they have.
        let count = body.strip_suffix(')').and_then(|b| b.rsplit_once(" (")).filter(|(_, n)| n.ends_with(" files") || n.ends_with(" file"));
        let package = v["package"] == true;
        let (name, mut kind) = match count {
            Some((name, n)) => (name.trim_end_matches('/').to_string(), format!("folder, {n}")),
            None => (body.clone(), if package { "package" } else { "file" }.into()),
        };
        // An agent at either end.
        let theirs = if mine { s(v, "to-name") } else { s(v, "from-name") };
        if end.contains('/') {
            // Whose agent it is, the list says already.
            let name = text::line(self.called(end, &theirs));
            kind += &format!(", {} {}", if mine { "for" } else { "by" }, name.rsplit('/').next().unwrap_or(""));
        } else if agent.contains('/') {
            kind += &format!(", {} {}", if mine { "by" } else { "for" }, self.called(agent, agent.rsplit('/').next().unwrap_or("")));
        }
        File {
            key: s(v, "key"),
            transfer: s(v, "transfer-id"),
            offer: s(v, "offer-id"),
            mine,
            with: account(end).to_string(),
            from: from.clone(),
            to: to.clone(),
            name,
            kind,
            package,
            size: v["size"].as_u64().unwrap_or(0),
            so_far: v["so-far"].as_u64().unwrap_or(0),
            state: s(v, "state"),
            error: text::line(&s(v, "error")),
            unpacked: v["unpacked"] == true || v["there"] == "unpacked",
            left_out: v["left-out"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(text::line)).collect(),
            gone: v["gone"] == true,
            paths: v["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect(),
            ts: v["ts"].as_f64().unwrap_or(0.0),
            moments: Vec::new(),
        }
    }

    fn look_at(&mut self, key: String) {
        let Some(f) = self.files_mut() else { return };
        let Some(file) = f.list.iter().find(|n| n.key == key) else { return };
        // gossip has it as long as it is on offer or on its way.
        let ask = match file.paths.first() {
            _ if !file.package || file.unpacked || file.gone => None,
            _ if file.state == "asked" => Some(json!({"id": file.offer})),
            _ if file.ours_to_stop() && !file.transfer.is_empty() => Some(json!({"id": file.transfer})),
            Some(path) => Some(json!({"path": path})),
            None => None,
        };
        f.look = Some((key.clone(), None));
        if let Some(what) = ask {
            self.ask_slow(Tag::Inside(key), "file/inside", what);
        }
    }

    pub(super) fn set_inside(&mut self, key: String, v: Value) {
        if let Some((_, inside)) = self.files_mut().and_then(|f| f.look.as_mut()).filter(|(k, _)| *k == key) {
            *inside = Some(v);
        }
    }

    pub(super) fn set_about(&mut self, path: String, v: Value) {
        if let Some(form) = self.files_mut().and_then(|f| f.form.as_mut()) {
            form.about = Some((path, v));
        }
    }

    /// Whom we wait for, or who waits for us.
    pub fn there(&self, id: &str) -> bool {
        self.named(id).is_some_and(|p| p.online)
    }

    // ---- by hand

    /// Whether the key was for the files.
    pub(super) fn key_files(&mut self, k: KeyEvent) -> bool {
        let now = self.now;
        let Some(e) = &mut self.everyone else { return false };
        let Some(f) = &mut e.files else { return false };
        if f.form.is_some() {
            self.key_form(k);
            return true;
        }
        let n = f.list.len();
        if let Some(o) = f.offer() {
            let (id, with, key) = (o.offer.clone(), o.with.clone(), o.key.clone());
            if matches!(k.code, KeyCode::F(2..=5)) && f.answered.is_some_and(|at| now - at < 0.7) {
                return true;
            }
            let (accept, unpack) = match k.code {
                KeyCode::F(2) => (true, false),
                KeyCode::F(3) if o.package => (true, true),
                KeyCode::F(4) => (false, false),
                KeyCode::F(5) if o.package => (true, true),
                KeyCode::Esc => {
                    f.later.push(key);
                    f.look = None;
                    return true;
                }
                _ => return !matches!(k.code, KeyCode::Left | KeyCode::Right | KeyCode::Tab),
            };
            if self.cut_off() {
                return true;
            }
            if k.code == KeyCode::F(5) {
                let said = format!("Packages from {} are unpacked without asking", self.names(&[with.clone()], 30));
                self.ask(Tag::Done(said), "contact/setUnpack", json!({"id": with, "on": true}));
            }
            self.ask(Tag::Say(""), "file/respond", json!({"id": id, "accept": accept, "unpack": unpack}));
            let Some(f) = self.files_mut() else { return true };
            (f.look, f.answered) = (None, Some(now));
            f.list.iter_mut().filter(|n| n.key == key).for_each(|n| n.state = if accept { "saving" } else { "declined" }.into());
            return true;
        }
        match k.code {
            KeyCode::Up | KeyCode::Down if n > 0 && f.look.is_none() => f.pick = if k.code == KeyCode::Down { (f.pick + 1) % n } else { (f.pick + n - 1) % n },
            KeyCode::Up | KeyCode::Down => {}
            KeyCode::Esc if f.look.is_some() => f.look = None,
            KeyCode::Char('s') => self.start_form(None),
            KeyCode::Enter if !e.tank.chosen.is_empty() => self.start_form(None),
            KeyCode::Enter => {
                if let Some(key) = f.picked().map(|p| p.key.clone()).filter(|_| f.look.is_none()) {
                    self.look_at(key);
                }
            }
            KeyCode::Char(c @ ('p' | 'x' | 'o')) => self.act_on_file(c),
            KeyCode::F(5) => match self.device() {
                Some(p) => {
                    let (method, params, said) = set_unpack(p);
                    self.act(Action::Call(method, params, said));
                }
                None => self.say("Choose the device first: with ← → and Space, or a loop round it"),
            },
            _ => return false,
        }
        true
    }

    /// The device at hand: the one that is chosen, or that the cursor is on,
    /// or that the picked file goes to or comes from.
    pub fn device(&self) -> Option<&Person> {
        let e = self.everyone.as_ref()?;
        let id = match &e.tank.chosen[..] {
            [] => e.at.as_ref().or(e.files.as_ref()?.at_hand().map(|f| &f.with))?,
            [one] => one,
            _ => return None,
        };
        self.named(id).filter(|p| p.id != self.me)
    }

    fn act_on_file(&mut self, key: char) {
        let Some(f) = self.files().and_then(|f| f.at_hand()) else { return };
        let (id, name, state) = (f.transfer.clone(), f.name.clone(), f.state.clone());
        if key == 'o' {
            return match f.paths.first().filter(|_| !f.gone) {
                Some(path) => {
                    // In words too: a file manager may not be at hand.
                    let place = text::tilde(path);
                    self.out.push(Effect::Show(path.clone()));
                    self.say(place);
                }
                None => self.say(format!("{name} is not on this computer")),
            };
        }
        let over = match state.as_str() {
            "here" => Some(format!("{name} is here already")),
            "done" => Some(format!("{name} is there already")),
            "failed" | "stopped" | "declined" | "missing" => Some(format!("{name} is not on its way")),
            _ if !f.mine => Some(format!("{} sends it, and only they can hold it back", self.called(&f.from, &f.from))),
            _ => None,
        };
        if let Some(why) = over {
            return self.say(why);
        }
        if self.cut_off() {
            return;
        }
        let method = match (key, state.as_str()) {
            ('x', _) => "transfer/stop",
            (_, "paused") => "transfer/resume",
            _ => "transfer/pause",
        };
        self.ask(Tag::Say(""), method, json!({"id": id}));
    }

    /// Send something to those who are chosen, or whom the cursor is on.
    pub(super) fn start_form(&mut self, path: Option<&str>) {
        let Some(e) = &self.everyone else { return };
        let to: Vec<String> = if e.tank.chosen.is_empty() { e.at.iter().cloned().collect() } else { e.tank.chosen.clone() };
        if to.is_empty() {
            return self.say("Choose who it is for first: draw a loop round them, or use ← → and Space");
        }
        let here = || std::env::current_dir().ok().and_then(|d| d.to_str().map(text::tilde)).unwrap_or_else(|| "~".into());
        let path = path.map_or_else(|| format!("{}/", here().trim_end_matches('/')), str::to_string);
        let form = Form { to, path: Edit::new(&path), package: true, ignored: true, say: Edit::default(), line: Line::What, about: None, packing: None };
        if let Some(f) = self.files_mut() {
            f.form = Some(form);
        }
    }

    fn key_form(&mut self, k: KeyEvent) {
        let Some(form) = self.files_mut().and_then(|f| f.form.as_mut()) else { return };
        if form.packing.is_some() && k.code != KeyCode::Esc {
            return;
        }
        let was = form.line;
        match k.code {
            KeyCode::Esc => {
                if let Some(f) = self.files_mut() {
                    f.form = None;
                }
                return;
            }
            KeyCode::Enter => return self.send_form(),
            KeyCode::Tab | KeyCode::Right if was == Line::What && form.rest().is_some() => {
                let rest = form.rest().unwrap_or_default();
                form.path.insert(&rest);
            }
            KeyCode::Down | KeyCode::Tab => form.step(1),
            KeyCode::Up | KeyCode::BackTab => form.step(-1),
            _ => match form.line {
                Line::What => drop(form.path.key(k)),
                Line::Say => drop(form.say.key(k)),
                Line::As if matches!(k.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) => form.package = !form.package,
                Line::Without if k.code == KeyCode::Char(' ') => form.ignored = !form.ignored,
                _ => {}
            },
        }
        // How much that is, once it is clear what.
        let path = full(&form.path.text);
        if was == Line::What && form.line != was && form.folder() && form.about.as_ref().is_none_or(|(p, _)| *p != path) {
            self.ask_slow(Tag::About(path.clone()), "file/look", json!({"path": path}));
        }
    }

    pub(super) fn paste_files(&mut self, p: &str) {
        if let Some(form) = self.files_mut().and_then(|f| f.form.as_mut()) {
            match form.line {
                Line::Say => form.say.insert(p),
                _ if paths::dropped(p).is_some() => form.path = Edit::new(p.trim()),
                _ => form.path.insert(p.trim()),
            }
        } else if paths::dropped(p).is_some() {
            self.start_form(Some(p.trim()));
        }
    }

    fn send_form(&mut self) {
        let Some(form) = self.files().and_then(|f| f.form.as_ref()) else { return };
        let (path, folder, ignored) = (full(&form.path.text), form.folder(), form.ignored);
        if form.path.text.trim().is_empty() || !paths::expand(&form.path.text).exists() {
            return self.warn("There is no such file or folder");
        }
        let pack = folder && form.package;
        if self.cut_off() {
            return;
        }
        if !pack {
            return self.send_files(&path);
        }
        self.packs += 1;
        let n = self.packs;
        self.ask_slow(Tag::Packed(n), "file/pack", json!({"path": path, "ignored": ignored}));
        if let Some(form) = self.files_mut().and_then(|f| f.form.as_mut()) {
            form.packing = Some((path, 0, n));
        }
    }

    /// Packing number `n` is done, unless `result` says why not. Nothing is
    /// sent if it was given up meanwhile.
    pub(super) fn packed(&mut self, n: u64, result: Result<Value, String>) {
        let form = self.files_mut().and_then(|f| f.form.as_mut());
        let Some(form) = form.filter(|f| f.packing.as_ref().is_some_and(|p| p.2 == n)) else { return };
        form.packing = None;
        match result {
            Ok(v) => self.send_files(&s(&v, "path")),
            Err(e) => self.warn(e),
        }
    }

    fn send_files(&mut self, path: &str) {
        let now = self.now;
        let Some(f) = self.files_mut() else { return };
        let Some(form) = f.form.take() else { return };
        f.newest = true;
        let say = form.say.text.trim().to_string();
        for to in form.to {
            self.ask_slow(Tag::Say(""), "blob/send", json!({"to": to, "path": path}));
            if !say.is_empty() {
                self.ask(Tag::Sent { to: to.clone(), text: say.clone() }, "msg/send", json!({"to": to, "body": say}));
            }
        }
        if let Some(e) = &mut self.everyone {
            e.tank.choose(Vec::new(), now);
        }
    }
}
