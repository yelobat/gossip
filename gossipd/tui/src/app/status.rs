//! The page with everything: where the cursor is, what is marked, what is
//! open, and what the keys do there. `page` says what is on it.

use std::collections::BTreeSet;

use super::*;
use crate::page::{self, Line, On, FEW};

/// Only what has to do with this is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Only {
    Label(String),
    Group(String),
    Person(String),
    /// Messages, files and people with these words.
    Words(String),
}

#[derive(Default)]
pub struct Status {
    /// The line with the cursor: which thing it is about, and which of its
    /// lines. So it stays there when something arrives above it.
    pub at: String,
    pub sub: usize,
    pub marked: BTreeSet<String>,
    /// All that was marked is gone, and whoever marked it doesn't know yet.
    lost: bool,
    /// When the cursor went to another line because its own was gone.
    fell: Option<f64>,
    /// Where to go as soon as it is there.
    pub(super) next: Option<String>,
    /// What was opened or closed by hand.
    fold: HashMap<String, bool>,
    shown: HashMap<String, usize>,
    pub only: Option<Only>,
    /// The page as it was before only some of it was shown.
    whole: Option<Box<Status>>,
    /// What there was the last time, in order, and in which section.
    seen: Vec<(String, String)>,
    row: usize,
    /// The first line in view.
    pub top: usize,
}

impl Status {
    pub fn open(&self, id: &str) -> bool {
        let section = id.starts_with("s:") || id.starts_with("g:");
        let usual = section && (self.only.is_some() || !matches!(id, "s:files" | "s:messages"));
        self.fold.get(id).copied().unwrap_or(usual)
    }

    pub fn shown(&self, section: &str) -> usize {
        self.shown.get(section).copied().unwrap_or(FEW)
    }
}

/// Whether the cursor can be on it.
fn stands(l: &Line) -> bool {
    l.on != On::Nothing && !l.cells.is_empty()
}

impl App {
    // ---- what is shown

    /// Whether somebody is shown now.
    pub fn keeps(&self, id: &str) -> bool {
        let is = |who: &str| match &self.status.only {
            None => true,
            Some(Only::Label(l)) => self.labelled.get(who).is_some_and(|has| has.contains(l)),
            Some(Only::Group(g)) => self.groups.iter().any(|o| o.name == *g && o.members.iter().any(|m| m == who)),
            Some(Only::Person(p)) => p == who,
            Some(Only::Words(w)) => self.named(who).is_some_and(|p| [&p.name, &p.real].iter().any(|n| n.to_lowercase().contains(&w.to_lowercase()))),
        };
        is(id) || is(account(id))
    }

    pub fn keeps_file(&self, f: &File) -> bool {
        match &self.status.only {
            None => true,
            Some(Only::Words(w)) => f.name.to_lowercase().contains(&w.to_lowercase()),
            Some(Only::Label(l)) if self.labelled.get(&f.key).is_some_and(|has| has.contains(l)) => true,
            _ => self.keeps(&f.from) || self.keeps(&f.to),
        }
    }

    /// The messages that are shown now, the newest first.
    pub fn messages(&self) -> Vec<&Msg> {
        match (&self.found, &self.status.only) {
            (Some(found), Some(Only::Words(_))) => found.iter().rev().collect(),
            (_, only) => self.recent.iter().rev().filter(|m| m.kind != "file" && (only.is_none() || self.keeps(&m.from) || self.keeps(&m.to))).collect(),
        }
    }

    /// The labels on somebody or on a file, with their colours.
    pub fn labels_of(&self, id: &str) -> Vec<(&str, usize)> {
        let has = self.labelled.get(id).map_or(&[][..], |l| l);
        self.labels.iter().filter(|(name, _)| has.contains(name)).map(|(name, c)| (&name[..], *c)).collect()
    }

    /// At most `most` messages from or to `id`, the newest first.
    pub fn said(&self, id: &str, most: usize) -> Vec<&Msg> {
        let about = |m: &&Msg| (m.from == id || m.to == id) && m.kind != "note";
        // Those of all conversations, and of the one with the person.
        let own = self.talks.get(id).map_or(&[][..], |t| &t.msgs);
        let mut all: Vec<&Msg> = self.recent.iter().rev().filter(about).take(most).chain(own.iter().rev().filter(about).take(most)).collect();
        all.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        let mut keys = std::collections::HashSet::new();
        all.retain(|m| keys.insert(&m.key));
        all.truncate(most);
        all
    }

    pub fn message(&self, key: &str) -> Option<&Msg> {
        self.recent.iter().chain(self.found.iter().flatten()).find(|m| m.key == key)
    }

    // ---- the cursor

    /// The lines as they are now, with the cursor on the same thing as
    /// before. If that is gone it is on the next one in the same section.
    pub fn steady(&mut self) -> Vec<Line> {
        let lines = page::lines(self, self.size.0);
        let s = &mut self.status;
        let there = |id: &String| lines.iter().any(|l| l.id == *id && stands(l));
        if let Some(id) = s.next.take_if(|id| there(id)) {
            (s.at, s.sub) = (id, 0);
        }
        let moved = !there(&s.at);
        if moved {
            s.sub = 0;
            let old = s.seen.iter().position(|(id, _)| *id == s.at);
            if old.is_some() {
                s.fell = Some(self.now);
            }
            let near = old.and_then(|i| {
                let section = &s.seen[i].1;
                let with = |o: &&(String, String)| o.1 == *section && o.0 != *section;
                let after = s.seen[i..].iter().take_while(with);
                let before = s.seen[..i].iter().rev().take_while(with);
                after.chain(before).map(|o| &o.0).find(|id| there(id)).or(Some(section).filter(|id| there(id)))
            });
            s.at = near.cloned().or_else(|| lines.iter().find(|l| stands(l)).map(|l| l.id.clone())).unwrap_or_default();
        }
        let first = lines.iter().position(|l| l.id == s.at).unwrap_or(0);
        let rows = lines[first..].iter().take_while(|l| l.id == s.at).count();
        s.sub = s.sub.min(rows.saturating_sub(1));
        while s.sub > 0 && !stands(&lines[first + s.sub]) {
            s.sub -= 1;
        }
        // What arrived above moves the view along, not the cursor in it.
        let row = first + s.sub;
        s.top = (s.top + row).saturating_sub(s.row);
        s.row = row;
        let any = !s.marked.is_empty();
        s.marked.retain(|id| there(id));
        s.lost |= any && s.marked.is_empty();
        s.seen.clear();
        for l in lines.iter().filter(|l| stands(l)) {
            if s.seen.last().is_none_or(|(id, _)| *id != l.id) {
                s.seen.push((l.id.clone(), l.section.clone()));
            }
        }
        lines
    }

    /// The line with the cursor.
    pub fn row(&self) -> usize {
        self.status.row
    }

    fn go_to(&mut self, lines: &[Line], row: usize) {
        let Some(l) = lines.get(row) else { return };
        let first = lines.iter().position(|o| o.id == l.id).unwrap_or(row);
        (self.status.at, self.status.sub, self.status.row) = (l.id.clone(), row - first, row);
    }

    /// `by` lines on, of those that `fits`.
    fn step(&mut self, lines: &[Line], by: isize, fits: impl Fn(&Line) -> bool) {
        let rows: Vec<usize> = (0..lines.len()).filter(|i| fits(&lines[*i])).collect();
        let here = self.status.row;
        let next = match by > 0 {
            true => rows.iter().filter(|r| **r > here).nth(by as usize - 1).or(rows.last().filter(|r| **r > here)),
            false => rows.iter().rev().filter(|r| **r < here).nth(-by as usize - 1).or(rows.first().filter(|r| **r < here)),
        };
        if let Some(row) = next {
            self.go_to(lines, *row);
        }
    }

    // ---- what the keys act on

    /// What is marked, or else what the cursor is on.
    fn chosen(&self, lines: &[Line]) -> Vec<On> {
        let marked = &self.status.marked;
        let mut all: Vec<On> = Vec::new();
        for l in lines.iter().filter(|l| marked.contains(&l.id)) {
            if !all.contains(&l.on) {
                all.push(l.on.clone());
            }
        }
        if all.is_empty() {
            all.extend(lines.get(self.status.row).map(|l| l.on.clone()));
        }
        all
    }

    /// The addresses of those it is about.
    fn who(&self, on: &[On]) -> Vec<String> {
        self.reached(on, false)
    }

    /// With `sessions`, one that takes what is written here stands for itself.
    fn reached(&self, on: &[On], sessions: bool) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for on in on {
            let ids = match on {
                On::Person(id) => vec![id.clone()],
                On::Session(id) if sessions && self.session(id).is_some_and(|s| s.no().is_none()) => {
                    all.push(format!("{VIEW}{id}"));
                    continue;
                }
                On::Session(id) => self.session(id).and_then(|s| s.agent.clone()).into_iter().collect(),
                On::File(key) => self.file(key).map(|f| f.other().to_string()).into_iter().collect(),
                On::Message(key) => self.message(key).map(|m| if m.mine { m.to.clone() } else { m.from.clone() }).into_iter().collect(),
                On::Section(id) => match id.strip_prefix("g:") {
                    Some(name) => self.groups.iter().find(|g| g.name == name).map_or(Vec::new(), |g| g.members.clone()),
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
            for id in ids {
                if !all.contains(&id) && self.named(&id).is_some() {
                    all.push(id);
                }
            }
        }
        all
    }

    /// `who`, or a word about why there is nobody.
    fn somebody(&mut self, on: &[On], sessions: bool) -> Option<Vec<String>> {
        let who = self.reached(on, sessions);
        if who.is_empty() {
            self.say(match on {
                [On::Session(_)] => "That session has to be used in its terminal: no agent of gossip runs in it",
                _ => "Go to the line of somebody first, or mark several with m",
            });
        }
        Some(who).filter(|w| !w.is_empty())
    }

    fn fold(&mut self, lines: &[Line]) {
        let Some(l) = lines.get(self.status.row) else { return };
        if let On::More(section) = &l.on {
            self.older(section.clone());
            // On to the first that is new here, unless it has yet to come.
            if let Some(before) = self.status.row.checked_sub(1).map(|r| lines[r].id.clone()) {
                (self.status.at, self.status.sub) = (before.clone(), 0);
                let lines = self.steady();
                self.step(&lines, 1, |l| stands(l) && l.id != before);
            }
            return;
        }
        let (id, on) = (l.id.clone(), l.on.clone());
        let open = !self.status.open(&id);
        self.status.fold.insert(id, open);
        self.status.sub = 0;
        if open {
            match on {
                On::Person(id) if self.linked && !self.talks.get(&id).is_some_and(|t| t.loaded) => self.load(&id),
                On::File(key) => self.look_at(&key),
                _ => {}
            }
        }
    }

    /// All sections are closed, or as they are at first.
    fn fold_all(&mut self, lines: &[Line]) {
        let sections: Vec<(String, bool)> = lines.iter().filter(|l| matches!(l.on, On::Section(_))).map(|l| (l.id.clone(), l.open == Some(true))).collect();
        let any = sections.iter().any(|(_, open)| *open);
        self.status.fold.retain(|id, _| !sections.iter().any(|(s, _)| s == id));
        if any {
            self.status.fold.extend(sections.into_iter().map(|(id, _)| (id, false)));
        }
    }

    fn older(&mut self, section: String) {
        let few = self.status.shown(&section);
        let (have, all) = match section.as_str() {
            "s:files" => (self.files.iter().filter(|f| !f.under_way() && f.state != "asked" && self.keeps_file(f)).count(), self.files_all),
            _ => (self.messages().len(), self.recent_all || self.found.is_some()),
        };
        self.status.shown.insert(section.clone(), few + 4 * FEW);
        if few + 4 * FEW > have && !all && !self.cut_off() {
            if section == "s:files" { self.older_files() } else { self.older_messages() }
        }
    }

    pub(super) fn older_messages(&mut self) {
        if let (Some(first), false) = (self.recent.first().map(|m| m.key.clone()), std::mem::replace(&mut self.older_asked, true)) {
            self.ask(Tag::Older, "msg/recent", json!({"before": first, "limit": RECENT}));
        }
    }

    /// `/`: only what has to do with `typed`. Nothing: everything again.
    pub(super) fn show_only(&mut self, typed: &str) {
        let typed = typed.trim();
        if let Some(whole) = self.status.whole.take() {
            self.status = *whole;
        }
        self.found = None;
        if typed.is_empty() {
            return;
        }
        let same = |name: &str| name.to_lowercase() == typed.to_lowercase();
        let label = self.labels.iter().find(|(name, _)| same(name)).map(|(name, _)| Only::Label(name.clone()));
        let group = || self.groups.iter().find(|g| same(&g.name)).map(|g| Only::Group(g.name.clone()));
        let person = || self.people.iter().flatten().find(|p| same(&p.name)).map(|p| Only::Person(p.id.clone()));
        let only = label.or_else(group).or_else(person).unwrap_or_else(|| Only::Words(typed.into()));
        if let Only::Words(words) = &only {
            self.found = Some(Vec::new());
            self.ask(Tag::Found(words.clone()), "msg/search", json!({"text": words, "limit": MOST}));
        }
        // What they look for may be older than what is here.
        if !self.files_all && self.linked {
            self.files_limit = MOST;
            self.ask_files();
        }
        let whole = std::mem::take(&mut self.status);
        self.status = Status { only: Some(only), whole: Some(Box::new(whole)), ..Default::default() };
    }

    /// Names that `typed` could become, for `/`.
    pub fn names_like(&self, typed: &str) -> Vec<String> {
        let typed = typed.trim().to_lowercase();
        let all = self.labels.iter().map(|(l, _)| l.clone()).chain(self.groups.iter().map(|g| g.name.clone())).chain(self.people.iter().flatten().map(|p| p.name.clone()));
        all.filter(|n| n.to_lowercase().starts_with(&typed)).collect()
    }

    // ---- by hand

    pub(super) fn key_status(&mut self, k: KeyEvent) {
        let lines = self.steady();
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let section = |l: &Line| matches!(l.on, On::Section(_));
        let page = (self.size.1 as isize - 4).max(1);
        self.status.next = None;
        match k.code {
            KeyCode::Char('n') | KeyCode::Down if alt => return self.step(&lines, 1, section),
            KeyCode::Char('p') | KeyCode::Up if alt => return self.step(&lines, -1, section),
            KeyCode::Char('n') | KeyCode::Down => return self.step(&lines, 1, stands),
            KeyCode::Char('p') | KeyCode::Up => return self.step(&lines, -1, stands),
            KeyCode::PageDown | KeyCode::Char(' ') => return self.step(&lines, page, stands),
            KeyCode::PageUp => return self.step(&lines, -page, stands),
            KeyCode::Home => return self.step(&lines, isize::MIN + 1, stands),
            KeyCode::End => return self.step(&lines, isize::MAX, stands),
            KeyCode::Tab => return self.fold(&lines),
            KeyCode::BackTab => return self.fold_all(&lines),
            KeyCode::Esc => {
                self.toast = None;
                return;
            }
            KeyCode::F(8) => return self.page(Page::Listen),
            // Alt+x means something else to whoever presses it.
            KeyCode::Char(_) if alt => return,
            // They mean what they marked, not what the cursor happens to be on.
            KeyCode::Char(c) if !"muU/g?q".contains(c) && std::mem::take(&mut self.status.lost) => {
                return self.say("What you marked is not on the page any more");
            }
            _ => {}
        }
        let on = self.chosen(&lines);
        let files: Vec<String> = on.iter().filter_map(|on| if let On::File(key) = on { Some(key.clone()) } else { None }).collect();
        match k.code {
            KeyCode::Enter => self.visit(&lines),
            KeyCode::Char('m') => {
                if let Some(l) = lines.get(self.row()).filter(|l| matches!(l.on, On::Person(_) | On::Session(_) | On::File(_) | On::Message(_))) {
                    self.status.marked.insert(l.id.clone());
                    self.status.lost = false;
                    let id = l.id.clone();
                    self.step(&lines, 1, |l| stands(l) && l.id != id);
                }
            }
            KeyCode::Char('u') => {
                if let Some(l) = lines.get(self.row()) {
                    self.status.marked.remove(&l.id);
                    let id = l.id.clone();
                    self.step(&lines, 1, |l| stands(l) && l.id != id);
                }
            }
            KeyCode::Char('U') => {
                self.status.marked.clear();
                self.status.lost = false;
            }
            KeyCode::Char('s') => self.start_sending(&on, &files),
            KeyCode::Char('r') => match &on[..] {
                [On::Session(id)] if self.session(id).is_some_and(|s| s.agent.is_none() && s.no().is_some()) => {
                    let no = self.session(id).and_then(|s| s.no());
                    self.say(no.unwrap_or_default());
                }
                _ => {
                    if let Some(to) = self.somebody(&on, true) {
                        self.prompt(What::Tell { to });
                    }
                }
            },
            // It can't be taken back, and wasn't meant for the next one.
            KeyCode::Char('d' | 'x') if self.status.marked.is_empty() && self.status.fell.is_some_and(|t| self.now - t < 1.0) => {
                self.status.fell = Some(self.now);
                self.say("What you pointed at is gone");
            }
            KeyCode::Char('a') if !self.that_ask(&on).is_empty() => {
                let ids = self.that_ask(&on);
                self.answer_session(&ids);
            }
            KeyCode::Char('d') if !self.that_ask(&on).is_empty() || files.iter().any(|key| self.file(key).is_some_and(|f| f.state == "asked")) => {
                let asked = files.iter().filter_map(|key| self.file(key)).filter(|f| f.state == "asked");
                let (ids, sessions): (Vec<String>, _) = (asked.map(|f| f.offer.clone()).collect(), self.that_ask(&on));
                // These first: if they can't be refused now, nothing happens.
                if sessions.is_empty() || self.refuse_sessions(&sessions) {
                    self.status.marked.clear();
                    ids.into_iter().for_each(|id| self.answer(id, false, ""));
                }
            }
            // The menu says which file it is: they may not have pointed at one.
            KeyCode::Char('a' | 'd') => match self.first_offer(&files) {
                Some(f) => {
                    let menu = self.accepting(f);
                    self.show(menu);
                }
                None => self.say("No file is waiting for an answer"),
            },
            KeyCode::Char('x') if on.iter().any(|on| matches!(on, On::Session(_))) => {
                let ids: Vec<String> = on.iter().filter_map(|on| if let On::Session(id) = on { Some(id.clone()) } else { None }).collect();
                self.status.marked.clear();
                self.stop_sessions(&ids);
                if !files.is_empty() {
                    self.hold('x', &files);
                }
            }
            KeyCode::Char(c @ ('z' | 'x')) => self.hold(c, &files),
            KeyCode::Char('l') => {
                let mut ids = files;
                ids.extend(self.who(&on.iter().filter(|on| !matches!(on, On::File(_))).cloned().collect::<Vec<_>>()));
                match ids.is_empty() {
                    true => self.say("Go to somebody or to a file first"),
                    false => {
                        let menu = self.labelling(ids);
                        self.show(menu);
                    }
                }
            }
            KeyCode::Char('M') => {
                if let [On::Section(id)] = &on[..] {
                    if let Some(g) = id.strip_prefix("g:").and_then(|name| self.groups.iter().find(|g| g.name == name)) {
                        let menu = self.group_menu(g);
                        return self.show(menu);
                    }
                }
                if let Some(ids) = self.somebody(&on, false) {
                    let menu = self.grouping(ids);
                    self.show(menu);
                }
            }
            KeyCode::Char('t') | KeyCode::F(5) => {
                if let Some(who) = self.somebody(&on, false) {
                    self.trust_with(&who[0]);
                }
            }
            KeyCode::Char('/') if self.status.only.is_some() => self.show_only(""),
            KeyCode::Char('/') => self.prompt(What::Only),
            KeyCode::Char('c') => {
                let menu = self.contacts_menu(self.who(&on).first().cloned());
                self.show(menu);
            }
            KeyCode::Char(',') => {
                let menu = self.settings_menu(self.who(&on).first().cloned());
                self.show(menu);
            }
            KeyCode::Char('y') => self.copy_line(&on),
            KeyCode::Char('k') => match self.who(&on).into_iter().next() {
                Some(id) if matches!(on[0], On::Person(_)) => self.act(Action::Remove(id)),
                _ => self.say("Go to the line of a contact or an agent first"),
            },
            KeyCode::Char('g') => {
                self.refresh();
                self.say("Asked for everything again");
            }
            KeyCode::Char('?') => self.page(Page::Help),
            KeyCode::Char('q') => self.out.push(Effect::Quit),
            _ => {}
        }
    }

    /// The offer at hand, or else the oldest one.
    fn first_offer(&self, files: &[String]) -> Option<&File> {
        let asked = |f: &&File| f.state == "asked";
        match files.first() {
            Some(_) => files.iter().filter_map(|key| self.file(key)).find(asked),
            None => self.offers().next(),
        }
    }

    fn visit(&mut self, lines: &[Line]) {
        let Some(l) = lines.get(self.row()) else { return };
        match l.on.clone() {
            On::Section(_) | On::More(_) => self.fold(lines),
            On::Person(id) => self.open(&id),
            On::Session(id) => self.open(&format!("{VIEW}{id}")),
            On::Message(key) => {
                if let Some(page) = self.message(&key).map(|m| self.page_of(&m.from, &m.to)) {
                    self.open(&page);
                }
            }
            On::File(key) => {
                let Some(f) = self.file(&key) else { return };
                match f.here().cloned() {
                    _ if f.state == "asked" => {
                        let menu = self.accepting(f);
                        self.show(menu);
                    }
                    Some(path) => {
                        // In words too: there may be nothing to open it with.
                        let place = text::tilde(&path);
                        self.out.push(Effect::Show(path));
                        self.say(place);
                    }
                    None if f.gone => self.say(format!("{} is not there any more", f.name)),
                    None => self.say(format!("{} is not on this computer", f.name)),
                }
            }
            On::Nothing => {}
        }
    }

    fn start_sending(&mut self, on: &[On], files: &[String]) {
        let paths: Vec<String> = files.iter().filter_map(|key| self.file(key)?.here().cloned()).collect();
        if !files.is_empty() && paths.is_empty() {
            return self.say("That file is not on this computer");
        }
        if !paths.is_empty() {
            // Not back to whoever sent it, unless they are chosen.
            return self.start_form(paths, Vec::new());
        }
        let mut to = self.who(on);
        let some = !to.is_empty();
        to.retain(|id| account(id) != self.me);
        if some && to.is_empty() {
            return self.say("Your agents are on this computer: just tell them where the file is");
        }
        self.prompt(What::SendFile { to });
    }

    fn copy_line(&mut self, on: &[On]) {
        let what = match &on[0] {
            On::Person(id) => Some(id.clone()),
            On::File(key) => self.file(key).map(|f| f.paths.first().unwrap_or(&f.name).clone()),
            // The code or link in it, or else all of it.
            On::Message(key) => self.message(key).map(|m| rich::copies(&m.body).pop().unwrap_or_else(|| m.body.clone())),
            _ => None,
        };
        match what {
            Some(what) => {
                self.say(format!("Copied: {}", text::clip(&text::line(&what), 60)));
                self.out.push(Effect::Copy(what));
            }
            None => self.say("There is nothing to copy on this line"),
        }
    }
}
