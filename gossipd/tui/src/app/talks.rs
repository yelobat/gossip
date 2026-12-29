//! The conversations: who talks with whom, and whom one writes to in each.

use super::*;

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
}

/// Which agent of ours (none: the person) talks in conversation `id`, and to
/// which address.
pub fn sides(id: &str) -> (&str, &str) {
    id.split_once('|').unwrap_or(("", id))
}

impl App {
    /// The conversation that has what goes from one address to another. Two
    /// agents of ours are named in order.
    pub fn page_of(&self, from: &str, to: &str) -> String {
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
        let pairs = v.as_array().into_iter().flatten().map(|c| {
            let l = &c["last"];
            let from = self.ends(l).0;
            let last = Last { kind: s(l, "kind"), body: s(l, "body"), ts: l["ts"].as_f64().unwrap_or(0.0), mine: from == self.me, from };
            Pair { id: s(c, "id"), ours: s(c, "as"), with: s(c, "with"), with_name: text::line(&s(c, "with-name")), last, gone: c["gone"] == true }
        });
        self.pairs = Some(pairs.collect());
        if self.current.as_ref().is_some_and(|id| id.contains('|')) && self.overheard().is_none() {
            self.current = None;
            self.say("That conversation is gone");
        }
    }
}
