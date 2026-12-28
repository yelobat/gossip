//! Everyone at once: who talks to whom, and telling several of them.
//! `blobs` moves them, `ui::everyone` draws them.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::*;
use crate::blobs::{Tank, Who, TALK};

/// "claude, docs and sam/rev", or as many as fit in `max` columns.
pub fn join(names: &[String], max: usize) -> String {
    for shown in (1..=names.len()).rev() {
        let left = names.len() - shown;
        let (first, last) = match left {
            0 => (&names[..shown - 1], names[shown - 1].clone()),
            _ => (&names[..shown], format!("{left} more")),
        };
        let all = if first.is_empty() { last } else { format!("{} and {last}", first.join(", ")) };
        if text::width(&all) <= max {
            return all;
        }
    }
    match names {
        [one] => text::clip(one, max),
        _ => text::clip(&format!("{} of them", names.len()), max),
    }
}

/// Said at once to several: one line, not one for each.
const TOGETHER: f64 = 2.0;
/// How long the words of a message stay with those who talk.
pub const WORDS: f64 = 2.6;
/// Messages kept to look back at.
const KEPT: usize = 200;
/// As many blobs as can be told apart.
const MOST: usize = 20;

#[derive(Default)]
pub struct Everyone {
    pub tank: Tank,
    /// Whom the cursor is on.
    pub at: Option<String>,
    /// To those who are chosen.
    pub edit: Edit,
    pub writing: bool,
    /// Of all conversations, the newest last.
    pub recent: Vec<Msg>,
    /// How many there was no room for.
    pub more: usize,
    /// Shows files instead of messages.
    pub files: Option<Files>,
    pub opened: f64,
    /// The message whose words are shown, and since when.
    pub words: Option<(String, f64)>,
    /// Where they fitted last, as the drawing counts places.
    pub place: std::cell::Cell<usize>,
    /// What the mouse draws.
    pub ring: Vec<(f32, f32)>,
    hand: Hand,
    clicked: Option<(String, f64)>,
    /// Who was just told, where they were gathered, and when.
    told: HashMap<String, ((f32, f32), f64)>,
    /// Who wrote to whom, and where that belongs, until both have a place.
    touches: Vec<(String, String, Option<(f32, f32)>)>,
}

/// What the pressed mouse is doing, and where it was pressed.
#[derive(Default)]
enum Hand {
    #[default]
    Free,
    Ring,
    On { id: String, from: (f32, f32), moved: bool },
}

impl Everyone {
    /// What was said last, by whom and to whom, the newest last. With some
    /// chosen, only what is from or to them.
    pub fn lines(&self, most: usize) -> Vec<(&Msg, Vec<&Msg>)> {
        let mut lines: Vec<(&Msg, Vec<&Msg>)> = Vec::new();
        let chosen = &self.tank.chosen;
        for m in self.recent.iter().rev().filter(|m| chosen.is_empty() || chosen.contains(&m.from) || chosen.contains(&m.to)) {
            let full = lines.len() == most;
            match lines.last_mut() {
                Some((first, all)) if first.mine && m.mine && first.body == m.body && first.ts - m.ts < TOGETHER => all.push(m),
                _ if full => break,
                _ => lines.push((m, vec![m])),
            }
        }
        lines.iter_mut().for_each(|(_, all)| all.reverse());
        lines.reverse();
        lines
    }

    fn touch(&mut self, m: &Msg, now: f64) {
        if self.files.is_some() {
            return;
        }
        let told = if m.mine { self.told.remove(&m.to) } else { None };
        let place = told.filter(|(_, at)| now - at < TALK).map(|(place, _)| place);
        self.touches.push((m.from.clone(), m.to.clone(), place));
        self.words = Some((m.key.clone(), now));
        self.place.set(0);
    }

    pub fn arrived(&mut self, m: &Msg, now: f64) {
        if self.recent.iter().any(|o| o.key == m.key) {
            return;
        }
        self.recent.push(m.clone());
        let old = self.recent.len().saturating_sub(KEPT);
        self.recent.drain(..old);
        if m.delivered && !m.held {
            self.touch(m, now);
        }
    }

    pub fn delivered(&mut self, key: &str, now: f64) {
        let Some(i) = self.recent.iter().position(|m| m.key == key && !m.delivered) else { return };
        self.recent[i].delivered = true;
        let m = self.recent[i].clone();
        self.touch(&m, now);
    }
}

impl App {
    /// Whether there is room, and colour, for blobs. Otherwise it is a list.
    pub fn pictured(&self) -> bool {
        !self.flat && self.size.0 >= 80 && self.size.1 >= 24
    }

    pub(super) fn show_everyone(&mut self) {
        if self.everyone.take().is_some() {
            return self.uncovered();
        }
        if self.people.is_none() {
            return;
        }
        self.everyone = Some(Everyone { opened: self.now, ..Default::default() });
        self.ask(Tag::Recent, "msg/recent", json!({"limit": 50}));
    }

    /// The conversation is in view again.
    pub(super) fn uncovered(&mut self) {
        if let Some(id) = self.current.clone() {
            self.note_fresh(&id);
        }
    }

    pub(super) fn set_recent(&mut self, v: &Value) {
        let mut msgs: Vec<Msg> = v.as_array().into_iter().flatten().map(|m| self.msg(m)).filter(|m| shown(&m.kind)).collect();
        let Some(e) = &mut self.everyone else { return };
        // What came since we asked is newer.
        msgs.retain(|m| e.recent.iter().all(|o| o.key != m.key));
        e.recent.splice(..0, msgs);
    }

    /// Who is there, and time.
    pub(super) fn settle_everyone(&mut self) {
        let Some(mut e) = self.everyone.take() else { return };
        let (pictured, me) = (self.pictured(), self.me.clone());
        let mut all: Vec<&Person> = self.people.iter().flatten().collect();
        // `last` leaves out what others said to our agents.
        let mut said: HashMap<&str, f64> = HashMap::new();
        for m in &e.recent {
            said.insert(&m.from, m.ts);
            said.insert(&m.to, m.ts);
        }
        // Files go from device to device, whoever sends them.
        if let Some(f) = &e.files {
            all.retain(|p| p.agent.is_none());
            said.clear();
            said.extend(f.list.iter().rev().map(|f| (f.with.as_str(), if f.moving() { f64::MAX / 1e4 } else { f.ts })));
        }
        let ts = |p: &Person| p.last.as_ref().map_or(0.0, |l| l.ts).max(said.get(p.id.as_str()).copied().unwrap_or(0.0));
        let chosen = |p: &Person| e.tank.chosen.contains(&p.id);
        all.sort_by_cached_key(|p| (!chosen(p), !p.online, std::cmp::Reverse((ts(p) * 1000.0) as i64), p.id.clone()));
        let (w, h) = ui::tank_area(self).filter(|_| pictured).map_or((100.0, 60.0), |r| (r.width as f32, r.height as f32 * 2.0));
        let who = |n: usize| {
            let group = |id: &str| self.group_of(id).map(|g| g.name.clone());
            let mut who: Vec<Who> = all[..n].iter().map(|p| Who { id: p.id.clone(), agent: p.agent.is_some(), here: p.own, group: group(&p.id) }).collect();
            // Always in the same place, and those of a group after each other.
            let area = |w: &Who| (if w.group.is_some() { 1 } else if w.here { 0 } else { 2 }, w.group.clone());
            who.sort_by(|a, b| area(a).cmp(&area(b)).then_with(|| a.id.cmp(&b.id)));
            who.insert(0, Who { id: me.clone(), agent: false, here: true, group: None });
            who
        };
        let mut n = all.len();
        if pictured {
            n = n.min(MOST - 1);
            while n > 1 && Tank::room(&who(n), w, h).1 < 3.0 {
                n -= 1;
            }
        }
        e.more = all.len() - n;
        e.tank.still = self.still || !pictured;
        e.tank.set(&who(n), w, h, self.now);
        e.at.take_if(|at| e.tank.find(at).is_none());
        e.writing &= !e.tank.chosen.is_empty();
        for (from, to, place) in std::mem::take(&mut e.touches) {
            e.tank.said(&from, &to, self.now, place);
        }
        // In a list nobody has a place.
        if pictured {
            e.tank.advance(self.now);
        }
        self.everyone = Some(e);
    }

    /// When the page has to be drawn again, if nothing else happens.
    pub(super) fn everyone_changes(&self) -> Option<f64> {
        let e = self.everyone.as_ref()?;
        let words = e.words.as_ref().map(|(_, at)| at + WORDS - self.now).filter(|left| *left > 0.0);
        words.into_iter().chain(e.tank.changes(self.now)).min_by(f64::total_cmp)
    }

    /// "claude, docs and sam/rev", or as many as fit in `max` columns.
    pub fn names(&self, ids: &[String], max: usize) -> String {
        join(&ids.iter().map(|id| self.called(id, id).to_string()).collect::<Vec<_>>(), max)
    }

    // ---- by hand

    pub(super) fn key_everyone(&mut self, k: KeyEvent) {
        let now = self.now;
        let me = self.me.clone();
        if self.files().is_some() && self.key_files(k) {
            return;
        }
        if let KeyCode::F(n @ 7..=9) = k.code {
            return self.arrange(['g', 'l', 'c'][n as usize - 7]);
        }
        let Some(e) = &mut self.everyone else { return };
        if e.writing {
            let alt = k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
            match k.code {
                KeyCode::Esc => e.writing = false,
                KeyCode::Enter if alt => e.edit.insert("\n"),
                KeyCode::Char('j') if k.modifiers == KeyModifiers::CONTROL => e.edit.insert("\n"),
                KeyCode::Enter => self.tell(),
                _ => drop(e.edit.key(k)),
            }
            return;
        }
        let others: Vec<String> = e.tank.blobs.iter().filter(|b| b.id != me).map(|b| b.id.clone()).collect();
        let at = e.at.as_ref().and_then(|at| others.iter().position(|o| o == at));
        let n = others.len();
        match k.code {
            KeyCode::Right | KeyCode::Down | KeyCode::Tab if n > 0 => e.at = Some(others[at.map_or(0, |i| (i + 1) % n)].clone()),
            KeyCode::Left | KeyCode::Up | KeyCode::BackTab if n > 0 => e.at = Some(others[at.map_or(n - 1, |i| (i + n - 1) % n)].clone()),
            KeyCode::Char(' ') => {
                if let Some(at) = &e.at {
                    e.tank.toggle(at, now);
                }
            }
            KeyCode::Char('a') => {
                let all = if e.tank.chosen.len() == n { Vec::new() } else { others };
                e.tank.choose(all, now);
            }
            KeyCode::Char(key @ ('g' | 'l' | 'c')) => self.arrange(key),
            KeyCode::Enter if !e.tank.chosen.is_empty() => e.writing = true,
            KeyCode::Enter => {
                if let Some(at) = e.at.clone() {
                    self.open(&at);
                }
            }
            KeyCode::Esc if !e.tank.chosen.is_empty() => e.tank.choose(Vec::new(), now),
            KeyCode::Esc => self.show_everyone(),
            _ => {}
        }
    }

    pub(super) fn paste_everyone(&mut self, p: &str) {
        if self.files().is_some() {
            return self.paste_files(p);
        }
        let Some(e) = &mut self.everyone else { return };
        if e.tank.chosen.is_empty() {
            return self.say("Choose who it is for first");
        }
        e.writing = true;
        e.edit.insert(p);
    }

    /// One ordinary message to each: they aren't told about each other.
    fn tell(&mut self) {
        let Some(e) = &mut self.everyone else { return };
        let text = e.edit.text.trim_end().trim_start_matches('\n').to_string();
        if text.trim().is_empty() {
            return;
        }
        if !self.linked {
            return self.warn("Not connected right now. Your message is kept here.");
        }
        e.edit.take();
        // A second Enter must not open somebody.
        (e.writing, e.at) = (false, None);
        let to = e.tank.chosen.clone();
        e.told = to.iter().map(|id| (id.clone(), (e.tank.hold(), self.now))).collect();
        e.tank.choose(Vec::new(), self.now);
        for to in to {
            self.ask(Tag::Told { to: to.clone(), text: text.clone() }, "msg/send", json!({"to": to, "body": text}));
        }
    }

    /// `to` was not told: choose them again, with the words, if nothing else
    /// was begun. Or else the words wait in their conversation.
    pub(super) fn not_told(&mut self, to: String, text: String, why: &str) {
        let now = self.now;
        self.warn(format!("{}: {why}", self.names(&[to.clone()], 40)));
        let fresh = |e: &&mut Everyone| {
            e.tank.find(&to).is_some() && (e.edit.text == text && e.writing || e.edit.text.is_empty() && e.tank.chosen.is_empty())
        };
        let Some(e) = self.everyone.as_mut().filter(fresh) else {
            return self.talks.entry(to).or_default().give_back(&text);
        };
        if !e.tank.chosen.contains(&to) {
            e.tank.toggle(&to, now);
        }
        (e.edit, e.writing) = (Edit::new(&text), true);
    }

    pub(super) fn mouse(&mut self, m: MouseEvent) {
        if self.over.is_some() || !self.pictured() {
            return;
        }
        let Some(area) = ui::tank_area(self) else { return };
        let (now, me) = (self.now, self.me.clone());
        if m.kind == MouseEventKind::Down(MouseButton::Left) {
            if m.row + 1 == self.size.1 {
                let code = match ui::key_at(self, m.column) {
                    Some("Enter") => KeyCode::Enter,
                    Some("Esc") => KeyCode::Esc,
                    Some("Tab") => KeyCode::Tab,
                    Some("Space") => KeyCode::Char(' '),
                    Some(f) if f.len() == 2 => KeyCode::F(f.as_bytes()[1] - b'0'),
                    Some(c) if c.len() == 1 => KeyCode::Char(c.as_bytes()[0] as char),
                    _ => return,
                };
                return self.key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            if ui::tab_at(self, m.column, m.row) {
                return self.turn_page();
            }
            if let Some(name) = ui::group_at(self, m.column, m.row) {
                let all = self.groups.iter().find(|g| g.name == name).map_or(Vec::new(), |g| g.members.clone());
                return self.choose(all);
            }
        }
        let row = ui::file_at(self, m.column, m.row);
        let Some(e) = &mut self.everyone else { return };
        let files = e.files.is_some();
        if let (Some(f), Some(row), MouseEventKind::Down(MouseButton::Left)) = (&mut e.files, row, m.kind) {
            f.pick = row;
        }
        let p = (m.column as f32 + 0.5 - area.x as f32, (m.row as f32 + 0.5 - area.y as f32) * 2.0);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                e.grab_nothing(now);
                if !area.contains((m.column, m.row).into()) {
                    e.writing = !files && m.row >= area.bottom() && !e.tank.chosen.is_empty();
                    return;
                }
                match e.tank.under(p.0, p.1).map(|b| b.id.clone()) {
                    Some(id) => e.hand = Hand::On { id, from: p, moved: false },
                    None => (e.hand, e.ring) = (Hand::Ring, vec![p]),
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => match &mut e.hand {
                Hand::Free => {}
                Hand::Ring => {
                    let last = e.ring.last().copied().unwrap_or(p);
                    if (p.0 - last.0).hypot(p.1 - last.1) > 0.8 {
                        e.ring.push(p);
                    }
                }
                Hand::On { id, from, moved } => {
                    *moved |= (p.0 - from.0).hypot(p.1 - from.1) > 1.5;
                    if *moved && e.tank.chosen.contains(id) {
                        // The others come along.
                        e.tank.pull(p, now);
                    } else if *moved {
                        let id = id.clone();
                        e.tank.grab(Some((id, p.0, p.1)), now);
                    }
                }
            },
            MouseEventKind::Up(MouseButton::Left) => {
                let ring = std::mem::take(&mut e.ring);
                match std::mem::take(&mut e.hand) {
                    Hand::Ring => {
                        let mut inside = if ring.len() > 2 { e.tank.within(&ring) } else { Vec::new() };
                        inside.retain(|id| *id != me);
                        // A slip of the hand costs nothing: the words stay.
                        e.writing = !files && !inside.is_empty();
                        e.tank.choose(inside, now);
                    }
                    Hand::On { id, moved: false, .. } if id != me => {
                        let twice = e.clicked.take().is_some_and(|(last, at)| last == id && now - at < 0.4);
                        if twice {
                            return self.open(&id);
                        }
                        e.tank.toggle(&id, now);
                        e.writing = !files && !e.tank.chosen.is_empty();
                        e.at = Some(id.clone());
                        e.clicked = Some((id, now));
                    }
                    _ => {}
                }
                e.tank.grab(None, now);
            }
            _ => {}
        }
    }
}

impl Everyone {
    /// The mouse may have been let go of outside the window.
    fn grab_nothing(&mut self, now: f64) {
        self.hand = Hand::Free;
        self.ring.clear();
        self.tank.grab(None, now);
    }
}
