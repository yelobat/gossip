//! The conversations: who talks with whom, and whom one writes to in each.

use super::*;

/// So long after the last message others are still taken to be talking.
const GOING_ON: f64 = 600.0;

/// Two who talk: the person here or an agent of theirs, and somebody else.
pub struct Pair {
    pub id: String,
    /// Our agent's name, or "" for the person.
    pub ours: String,
    pub with: String,
    pub with_name: String,
    pub last: Last,
    /// No contact any more. What was said can still be read.
    pub gone: bool,
    /// When something was said here while the app ran.
    pub wrote: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    NeedsYou,
    GoingOn,
    Earlier,
    Others,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::NeedsYou => "Needs you",
            Section::GoingOn => "Going on now",
            Section::Earlier => "Earlier",
            Section::Others => "Others",
        }
    }
}

/// A line of the list: a conversation, or somebody there is none with yet.
pub struct Entry<'a> {
    pub section: Section,
    pub id: &'a str,
    /// The other one.
    pub person: Option<&'a Person>,
    pub pair: Option<&'a Pair>,
}

/// Which agent of ours (none: the person) talks in conversation `id`, and to
/// which address.
pub fn sides(id: &str) -> (&str, &str) {
    id.split_once('|').unwrap_or(("", id))
}

impl App {
    /// The conversation that has what goes from one address to another. Two
    /// agents of ours are named in order.
    pub(super) fn page_of(&self, from: &str, to: &str) -> String {
        let (a, b) = if account(from) == self.me { (from, to) } else { (to, from) };
        match (a.split_once('/'), b.split_once('/')) {
            (None, _) => b.to_string(),
            _ if b == self.me => a.to_string(),
            (Some((_, one)), Some((me, two))) if me == self.me && two < one => format!("{two}|{a}"),
            (Some((_, one)), _) => format!("{one}|{b}"),
        }
    }

    /// What is asked for to read conversation `id`.
    pub(super) fn which(id: &str) -> Value {
        match sides(id) {
            ("", with) => json!({"peer-id": with}),
            (ours, with) => json!({"peer-id": with, "as": ours}),
        }
    }

    pub fn entries(&self) -> Vec<Entry<'_>> {
        let people: HashMap<&str, &Person> = self.people.iter().flatten().map(|p| (p.id.as_str(), p)).collect();
        let asked = |id: &str| self.offers.iter().any(|o| o.page == id);
        let talks = self.pairs.iter().flatten().filter_map(|c| {
            let person = people.get(c.with.as_str()).copied();
            let section = match &c.ours[..] {
                // Removed a moment ago.
                "" if person.is_none() => return None,
                _ if asked(&c.id) => Section::NeedsYou,
                "" if person.is_some_and(|p| p.unread > 0) => Section::NeedsYou,
                "" => Section::Earlier,
                _ if self.clock - c.last.ts < GOING_ON => Section::GoingOn,
                _ => Section::Earlier,
            };
            Some(Entry { section, id: &c.id, person, pair: Some(c) })
        });
        let met: std::collections::HashSet<&str> = self.pairs.iter().flatten().map(|c| c.id.as_str()).collect();
        let others = self.people.iter().flatten().filter(|p| !met.contains(p.id.as_str())).map(|p| {
            let section = if p.unread > 0 || asked(&p.id) { Section::NeedsYou } else { Section::Others };
            Entry { section, id: &p.id, person: Some(p), pair: None }
        });
        let mut all: Vec<Entry> = talks.chain(others).collect();
        // Each came with the newest first, and stays like that.
        all.sort_by_key(|e| e.section);
        all
    }

    /// When a conversation between others has gone quiet, from now, while the
    /// list can be seen.
    pub(super) fn quiet_in(&self) -> impl Iterator<Item = f64> + '_ {
        let seen = self.focused && self.everyone.is_none();
        let others = self.pairs.iter().flatten().filter(move |c| seen && !c.ours.is_empty());
        others.map(|c| c.last.ts + GOING_ON - self.clock).filter(|d| *d > 0.0)
    }

    /// The conversation of others that is in view.
    pub fn overheard(&self) -> Option<&Pair> {
        let id = self.current.as_deref().filter(|id| id.contains('|'))?;
        self.pairs.iter().flatten().find(|c| c.id == id)
    }

    /// An agent of ours by name.
    pub fn ours(&self, name: &str) -> Option<&Person> {
        self.people.iter().flatten().find(|p| p.own && p.id.split_once('/').is_some_and(|(_, n)| n == name))
    }

    /// Whoever gets what is written here. Of others who talk it is our agent,
    /// never whom it talks to; of two of ours, the one chosen.
    pub fn writes_to(&self) -> Option<&Person> {
        let Some(c) = self.overheard() else { return self.person() };
        let to_other = self.talk().is_some_and(|t| t.to_other) && account(&c.with) == self.me;
        if to_other { self.named(&c.with) } else { self.ours(&c.ours) }
    }

    /// Between two of ours: write to the other one. False anywhere else.
    pub(super) fn turn_round(&mut self) -> bool {
        let both = self.overheard().is_some_and(|c| account(&c.with) == self.me);
        if let (true, Some(t)) = (both, self.current.as_ref().and_then(|id| self.talks.get_mut(id))) {
            t.to_other = !t.to_other;
        }
        both
    }

    pub(super) fn set_pairs(&mut self, v: &Value) {
        let first = self.pairs.is_none();
        let old: HashMap<String, Pair> = self.pairs.take().into_iter().flatten().map(|c| (c.id.clone(), c)).collect();
        let pairs = v.as_array().into_iter().flatten().map(|c| {
            let (id, l) = (s(c, "id"), &c["last"]);
            let from = self.ends(l).0;
            let last = Last {
                kind: s(l, "kind"),
                body: s(l, "body"),
                ts: l["ts"].as_f64().unwrap_or(0.0),
                mine: from == self.me,
                from,
            };
            let wrote = match old.get(&id) {
                Some(was) if was.last.ts == last.ts => was.wrote,
                None if first => -9.0,
                _ => self.now,
            };
            Pair { id, ours: s(c, "as"), with: s(c, "with"), with_name: text::line(&s(c, "with-name")), last, gone: c["gone"] == true, wrote }
        });
        self.pairs = Some(pairs.collect());
        if self.current.as_ref().is_some_and(|id| id.contains('|')) && self.overheard().is_none() {
            self.current = None;
            self.say("That conversation is gone");
        }
        if first && self.current.is_none() {
            // Where something happened last, behind what is in view.
            let top = self.pairs.iter().flatten().next().map(|c| c.id.clone());
            if let Some(id) = top.or_else(|| self.entries().first().map(|e| e.id.to_string())) {
                let page = self.everyone.take();
                self.open(&id);
                self.everyone = page;
            }
        }
    }
}
