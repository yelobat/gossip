//! Groups, and the names and colours things have here.

use super::menu::{choice, menu};
use super::*;

pub struct Group {
    pub name: String,
    /// Our agents in it talk only to the others in it, and to us.
    pub only: bool,
    pub members: Vec<String>,
}

/// What gossipd calls the colours of `Theme::label`.
pub(super) const COLOURS: [&str; 6] = ["blue", "pink", "teal", "amber", "green", "violet"];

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

impl App {
    /// What someone is called here. Who is gone, or never was a contact, has
    /// only the `name` that came with what they said.
    pub fn called<'a>(&'a self, id: &str, name: &'a str) -> &'a str {
        match self.named(id) {
            _ if id == self.me => "You",
            Some(p) => &p.name,
            None => name,
        }
    }

    pub fn names(&self, ids: &[String], max: usize) -> String {
        join(&ids.iter().map(|id| id.strip_prefix(VIEW).and_then(|id| self.session(id)).map_or_else(|| self.called(id, id).to_string(), |s| s.name.clone())).collect::<Vec<_>>(), max)
    }

    pub fn group_of(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.members.iter().any(|m| m == id))
    }

    pub(super) fn set_groups(&mut self, v: &Value) {
        let members = |g: &Value| g["members"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect();
        let group = |g: &Value| Group { name: text::line(&s(g, "name")), only: g["only"] == true, members: members(g) };
        self.groups = v.as_array().into_iter().flatten().map(group).collect();
    }

    pub(super) fn set_labels(&mut self, v: &Value) {
        let colour = |l: &Value| COLOURS.iter().position(|c| l["colour"] == **c).unwrap_or(0);
        self.labels = v["labels"].as_array().into_iter().flatten().map(|l| (text::line(&s(l, "name")), colour(l))).collect();
        let names = |v: &Value| v.as_array().into_iter().flatten().filter_map(|n| n.as_str().map(text::line)).collect();
        self.labelled = v["on"].as_object().into_iter().flatten().map(|(id, v)| (id.clone(), names(v))).collect();
    }

    /// What can be done with a group.
    pub(super) fn group_menu(&self, g: &Group) -> Over {
        let set = |change: Value, said: String| {
            let mut params = json!({"name": g.name});
            params.as_object_mut().expect("an object").extend(change.as_object().cloned().unwrap_or_default());
            Action::Call("group/set", params, said)
        };
        let here: Vec<String> = g.members.iter().filter(|m| self.named(m).is_some()).cloned().collect();
        let ours: Vec<String> = here.iter().filter(|m| account(m) == self.me).cloned().collect();
        let mut list = vec![choice('w', "Write to all of them", "", Action::Prompt(What::Tell { to: here.clone() }))];
        // It can only hold agents of ours.
        if g.only || !ours.is_empty() {
            let (who, talk) = (self.names(&ours, 30), if ours.len() == 1 { "talks" } else { "talk" });
            list.push(match g.only {
                false => choice('o', "Only among themselves", "off", set(json!({"only": true}), format!("{who} now {talk} only to others in {}, and to you", g.name))),
                true => choice('o', "Only among themselves", "on", set(json!({"only": false}), format!("The agents in {} can talk to everyone again", g.name))),
            });
        }
        list.push(choice('n', "Another name", "", Action::Prompt(What::Rename { group: g.name.clone() })));
        let end = if g.only { "its agents can talk to everyone again" } else { "everyone in it stays" };
        list.push(choice('x', "Break up", "", set(json!({"members": []}), format!("{} is broken up; {end}", g.name))));
        menu(format!("{}: {}", g.name, self.names(&here, 44)), list)
    }

    /// Put `ids` into the group `name`, with those who are in it already.
    pub(super) fn group(&mut self, name: &str, ids: Vec<String>) {
        let lower = name.to_lowercase();
        let (name, mut members, only) = match self.groups.iter().find(|g| g.name.to_lowercase() == lower) {
            Some(g) => (g.name.clone(), g.members.clone(), g.only),
            None => (name.to_string(), Vec::new(), false),
        };
        // Everybody is in one group at most, so a limit may begin or end here.
        let held = |id: &&String| self.group_of(id).is_some_and(|g| g.only);
        let ours = ids.iter().filter(|id| account(id) == self.me && !members.contains(id));
        let who: Vec<String> = ours.filter(|id| only || held(id)).cloned().collect();
        let (names, talk) = (self.names(&who, 30), if who.len() == 1 { "talks" } else { "talk" });
        let said = match only {
            _ if who.is_empty() => String::new(),
            true => format!("{names} now {talk} only to others in {name}, and to you"),
            false => format!("{names} can talk to everyone again"),
        };
        members.extend(ids.into_iter().filter(|id| !members.contains(id)).collect::<Vec<_>>());
        self.ask(if said.is_empty() { Tag::Say("") } else { Tag::Done(said) }, "group/set", json!({"name": name, "members": members}));
        self.status.marked.clear();
    }
}
