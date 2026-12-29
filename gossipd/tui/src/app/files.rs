//! Files between devices: what came, what is on its way, and sending more.

use super::*;

/// How many are asked for at first.
const MANY: u32 = 200;
/// How many moments of a transfer are kept, and how far apart they are.
const MOMENTS: usize = 45;
const EVERY: f64 = 0.24;
/// So many pictures are kept.
const PICTURES: usize = 20;
/// The largest a picture is drawn, in columns and in half rows.
const WIDE: u64 = 48;
const HIGH: u64 = 32;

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
    pub from_name: String,
    pub to_name: String,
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

    /// Whether something is still to happen to it, other than an answer.
    pub fn under_way(&self) -> bool {
        self.moving() || matches!(self.state.as_str(), "preparing" | "waiting" | "paused" | "saving" | "coming")
    }

    /// Where it is on this computer, if it is.
    pub fn here(&self) -> Option<&String> {
        self.paths.first().filter(|_| !self.gone)
    }

    /// Who it goes to, or comes from.
    pub fn other(&self) -> &str {
        if self.mine { &self.to } else { &self.from }
    }

    /// Whether it can still be held back here.
    pub fn ours_to_stop(&self) -> bool {
        self.mine && !matches!(self.state.as_str(), "done" | "failed" | "stopped" | "declined" | "missing")
    }

    /// Percent of it that are there, while that is not all or nothing.
    pub fn share(&self) -> Option<u64> {
        let part = self.moving() || matches!(self.state.as_str(), "waiting" | "paused") && self.so_far > 0;
        (part && self.size > 0).then(|| (self.so_far as u128 * 100 / self.size as u128).min(100) as u64)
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

/// A small picture of a file, or why there is none.
pub struct Picture {
    pub key: String,
    pub seen: Result<Seen, String>,
}

pub struct Seen {
    pub width: usize,
    /// The size of the whole picture.
    pub of: (u64, u64),
    pub pixels: Vec<[u8; 3]>,
    /// What is behind it.
    pub on: [u8; 3],
}

/// Sending something, before it goes.
pub struct Form {
    pub to: Vec<String>,
    pub paths: Vec<String>,
    /// A folder goes as one package.
    pub package: bool,
    /// Leave out what .gitignore names.
    pub ignored: bool,
    /// What `file/look` said about the folder.
    pub about: Option<Value>,
    /// How much was read to pack it, and which packing that is.
    pub packing: Option<(u64, u64)>,
}

impl Form {
    /// The folder, if that is all there is to send.
    pub fn folder(&self) -> Option<&str> {
        match &self.paths[..] {
            [one] => Some(&one[..]).filter(|p| paths::expand(p).is_dir()),
            _ => None,
        }
    }

    /// Files and bytes that would go.
    pub fn amount(&self) -> Option<(u64, u64)> {
        let v = self.about.as_ref()?;
        let v = if self.package && self.ignored { &v["kept"] } else { v };
        Some((v["files"].as_u64()?, v["size"].as_u64()?))
    }
}

fn full(path: &str) -> String {
    let path = paths::expand(path).display().to_string();
    match path.trim_end_matches(std::path::MAIN_SEPARATOR) {
        "" => path,
        short => short.to_string(),
    }
}

impl App {
    /// Files that wait for the person's answer, the oldest first.
    pub fn offers(&self) -> impl Iterator<Item = &File> {
        self.files.iter().rev().filter(|f| f.state == "asked")
    }

    pub fn file(&self, key: &str) -> Option<&File> {
        self.files.iter().find(|f| f.key == key)
    }

    /// Once at a time: what comes meanwhile is asked for afterwards.
    pub(super) fn ask_files(&mut self) {
        self.files_stale = self.files_asked;
        if !std::mem::replace(&mut self.files_asked, true) {
            let limit = self.files_limit.max(MANY);
            self.ask(Tag::Files, "file/recent", json!({"limit": limit}));
        }
    }

    pub(super) fn older_files(&mut self) {
        self.files_limit = (self.files_limit.max(MANY) * 2).min(MOST);
        self.ask_files();
    }

    pub(super) fn hear_of_files(&mut self, method: &str, p: &Value) {
        let about = method.starts_with("file/") || method.starts_with("transfer/") || method.starts_with("msg/") && p["kind"] == "file";
        if method == "file/packing" {
            if let Some(Over::Send(Form { packing: Some((read, _)), .. })) = &mut self.over {
                *read = p["read"].as_u64().unwrap_or(0);
            }
        } else if about && !self.moved(method, p) && method != "transfer/progress" {
            self.ask_files();
        }
    }

    /// Something happened to a file. Whether that is all there is to know.
    fn moved(&mut self, method: &str, p: &Value) -> bool {
        let (now, state) = (self.now, s(p, "state"));
        let found = match method {
            "transfer/update" => self.files.iter_mut().find(|f| f.transfer == s(p, "id") && !f.transfer.is_empty()),
            "transfer/arriving" => self.files.iter_mut().find(|f| f.key == s(p, "key")),
            _ => None,
        };
        let Some(f) = found.filter(|_| !matches!(state.as_str(), "done" | "failed" | "stopped" | "declined" | "missing")) else { return false };
        f.at(now, p["sent"].as_u64().or(p["so-far"].as_u64()).unwrap_or(0));
        f.size = p["size"].as_u64().unwrap_or(f.size);
        f.state = state;
        true
    }

    pub(super) fn set_files(&mut self, v: &Value) {
        let mut list: Vec<File> = v.as_array().into_iter().flatten().rev().map(|v| self.read_file(v)).collect();
        self.files_asked = false;
        self.files_all = list.len() < self.files_limit.max(MANY) as usize || list.len() >= MOST as usize;
        for new in &mut list {
            if let Some(old) = self.files.iter_mut().find(|o| o.key == new.key) {
                new.moments = std::mem::take(&mut old.moments);
            }
            if new.moving() {
                new.at(self.now, new.so_far);
            }
        }
        // Of these there is something to see now.
        let open = |f: &&File| f.here().is_some() && self.status.open(&format!("f:{}", f.key));
        let new = list.iter().filter(open).filter(|f| self.file(&f.key).is_some_and(|old| old.here().is_none()));
        let new: Vec<String> = new.map(|f| f.key.clone()).collect();
        self.files = list;
        new.iter().for_each(|key| self.look_at(key));
        if self.files_stale {
            self.ask_files();
        }
    }

    fn read_file(&self, v: &Value) -> File {
        let mine = v["mine"] == true;
        let (from, to) = self.ends(v);
        let body = text::line(&s(v, "body"));
        // Folders say in their name how many files they have.
        let count = body.strip_suffix(')').and_then(|b| b.rsplit_once(" (")).filter(|(_, n)| n.ends_with(" files") || n.ends_with(" file"));
        let package = v["package"] == true;
        let (name, kind) = match count {
            Some((name, n)) => (name.to_string(), format!("folder, {n}")),
            None => (body.clone(), if package { "package" } else { "file" }.into()),
        };
        File {
            key: s(v, "key"),
            transfer: s(v, "transfer-id"),
            offer: s(v, "offer-id"),
            mine,
            with: account(if mine { &to } else { &from }).to_string(),
            from,
            to,
            from_name: text::line(&s(v, "from-name")),
            to_name: text::line(&s(v, "to-name")),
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

    /// What there is to see of a file that was opened.
    pub(super) fn look_at(&mut self, key: &str) {
        let Some(f) = self.file(key) else { return };
        // gossip has it as long as it is on offer or on its way.
        let inside = match f.here() {
            _ if !f.package || f.unpacked || self.inside.contains_key(key) => None,
            _ if f.state == "asked" => Some(json!({"id": f.offer})),
            _ if f.ours_to_stop() && !f.transfer.is_empty() => Some(json!({"id": f.transfer})),
            Some(path) => Some(json!({"path": path})),
            None => None,
        };
        let name = f.name.to_lowercase();
        let picture = [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| name.ends_with(e)) && f.here().is_some();
        if let Some(what) = inside {
            self.ask_slow(Tag::Inside(key.into()), "file/inside", what);
        }
        let seen = self.pictures.iter().any(|p| p.key == key);
        if let (None, true, false) = (self.paper, picture, seen) {
            self.pictures.push(Picture { key: key.into(), seen: Err("this terminal has too few colours".into()) });
        } else if let (Some(paper), true, false) = (self.paper, picture, seen) {
            let width = (self.size.0 as u64).saturating_sub(16).clamp(1, WIDE);
            self.ask_slow(Tag::Picture(key.into()), "file/preview", json!({"key": key, "width": width, "height": HIGH, "as": "rgb", "on": paper}));
        }
    }

    pub(super) fn set_picture(&mut self, key: String, v: Result<Value, String>) {
        let read = |v: Value| {
            let of = |k: &str| v[k].as_u64().filter(|n| (1..=1600).contains(n));
            let (width, height) = (of("width")?, of("height")?);
            let data = data_encoding::BASE64.decode(v["data"].as_str()?.as_bytes()).ok()?;
            let pixels: Vec<[u8; 3]> = data.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
            let whole = (v["of"][0].as_u64()?, v["of"][1].as_u64()?);
            (pixels.len() as u64 == width * height).then_some(Seen { width: width as usize, of: whole, pixels, on: self.paper.unwrap_or_default() })
        };
        let seen = v.and_then(|v| read(v).ok_or_else(|| "it can't be read".into()));
        let seen = seen.map_err(|e| text::line(e.strip_prefix("no preview: ").unwrap_or(&e)));
        self.pictures.push(Picture { key, seen });
        let old = self.pictures.len().saturating_sub(PICTURES);
        self.pictures.drain(..old);
    }

    // ---- by hand

    /// Pause or go on (`z`), or stop (`x`).
    pub(super) fn hold(&mut self, key: char, keys: &[String]) {
        let mut why = None;
        let mut did = false;
        for k in keys {
            let Some(f) = self.file(k) else { continue };
            let (id, name, state) = (f.transfer.clone(), f.name.clone(), f.state.clone());
            why = match state.as_str() {
                _ if f.ours_to_stop() => None,
                "asked" => Some(format!("{name} waits for your answer: a accepts it, d declines it")),
                _ if !f.under_way() => Some(format!("{name} is not on its way")),
                _ => Some(format!("{} sends {name}, and only they can hold it back", self.called(&f.from, &f.from_name))),
            };
            if why.is_some() {
                continue;
            }
            if self.cut_off() {
                return;
            }
            let method = match (key, state.as_str()) {
                ('x', _) => "transfer/stop",
                (_, "paused") => "transfer/resume",
                _ => "transfer/pause",
            };
            did = true;
            self.ask(Tag::Say(""), method, json!({"id": id}));
        }
        match why {
            Some(why) if !did => self.say(why),
            None if !did => self.say("Choose a transfer first"),
            _ => {}
        }
        if did && key == 'x' {
            self.status.marked.clear();
        }
    }

    /// Send something: what and to whom, as far as that is known.
    pub fn start_form(&mut self, paths: Vec<String>, to: Vec<String>) {
        let form = Form { to, paths, package: true, ignored: true, about: None, packing: None };
        if let Some(path) = form.folder() {
            self.ask_slow(Tag::About(path.into()), "file/look", json!({"path": full(path)}));
        }
        self.show(Over::Send(form));
    }

    /// Who can be sent something, each with a key.
    pub fn takers(&self) -> Vec<(char, &Person)> {
        let mut list: Vec<&Person> = self.people.iter().flatten().filter(|p| !p.own).collect();
        list.sort_by_cached_key(|p| (p.agent.is_some(), p.name.to_lowercase()));
        // ponytail: as many as there are keys; for others there is `s` on their line
        let keys = menu::letters(list.iter().map(|p| &p.name[..]), "qf");
        keys.into_iter().zip(list).filter_map(|(key, p)| Some((key?, p))).collect()
    }

    pub(super) fn key_form(&mut self, k: KeyEvent, mut form: Form) {
        if form.packing.is_some() {
            // Esc gives it up; nothing else does anything now.
            if k.code != KeyCode::Esc {
                self.over = Some(Over::Send(form));
            }
            return;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Enter => return self.send_form(form),
            KeyCode::Char('f') => return self.prompt(What::SendFile { to: form.to }),
            KeyCode::Char('1') if form.folder().is_some() => form.package = !form.package,
            KeyCode::Char('2') if form.folder().is_some() && form.package => form.ignored = !form.ignored,
            KeyCode::Char(c) => {
                if let Some((_, p)) = self.takers().into_iter().find(|(key, _)| *key == c) {
                    match form.to.iter().position(|t| *t == p.id) {
                        Some(i) => drop(form.to.remove(i)),
                        None => form.to.push(p.id.clone()),
                    }
                }
            }
            _ => {}
        }
        self.over = Some(Over::Send(form));
    }

    fn send_form(&mut self, mut form: Form) {
        let why = if form.paths.is_empty() {
            Some("Choose a file or folder first, with f")
        } else if form.to.is_empty() {
            Some("Choose who gets it first, by the letter before their name")
        } else {
            None
        };
        if let Some(why) = why {
            self.warn(why);
        }
        if why.is_some() || self.cut_off() {
            self.over = Some(Over::Send(form));
            return;
        }
        let Some(path) = form.folder().filter(|_| form.package).map(full) else {
            let paths = form.paths.iter().map(|p| full(p)).collect();
            return self.send_files(paths, form.to);
        };
        self.packs += 1;
        self.ask_slow(Tag::Packed(self.packs), "file/pack", json!({"path": path, "ignored": form.ignored}));
        form.packing = Some((0, self.packs));
        self.over = Some(Over::Send(form));
    }

    /// Packing number `n` is done, unless `result` says why not. Nothing is
    /// sent if it was given up meanwhile.
    pub(super) fn packed(&mut self, n: u64, result: Result<Value, String>) {
        match &mut self.over {
            Some(Over::Send(form)) if form.packing.is_some_and(|p| p.1 == n) => {
                form.packing = None;
                match result {
                    Ok(v) => {
                        let to = std::mem::take(&mut form.to);
                        self.over = None;
                        self.send_files(vec![s(&v, "path")], to);
                    }
                    Err(e) => self.warn(e),
                }
            }
            _ => {}
        }
    }

    fn send_files(&mut self, paths: Vec<String>, to: Vec<String>) {
        self.status.marked.clear();
        self.say(format!("Preparing it for {}", self.names(&to, 60)));
        for to in to {
            let what = match &paths[..] {
                [one] => json!({"to": to, "path": one}),
                _ => json!({"to": to, "paths": paths}),
            };
            self.ask_slow(Tag::Say(""), "blob/send", what);
        }
    }
}
