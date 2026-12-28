//! Arranging everyone: groups, labels and colours.

use super::*;

pub struct Group {
    pub name: String,
    /// Our agents in it talk only to the others in it, and to us.
    pub only: bool,
    pub members: Vec<String>,
}

/// What gossipd calls the colours of `Theme::person`.
const COLOURS: [&str; 6] = ["blue", "pink", "teal", "amber", "green", "violet"];

/// Which colour someone has: `chosen`, or else always the same.
pub(super) fn colour_of(id: &str, chosen: &str) -> usize {
    let any = || id.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) as usize % COLOURS.len();
    COLOURS.iter().position(|c| *c == chosen).unwrap_or_else(any)
}

pub(super) fn choice(name: impl Into<String>, note: &str, action: Action) -> Choice {
    Choice { name: name.into(), also: String::new(), note: note.into(), who: None, colour: None, action }
}

impl App {
    pub fn colour(&self, id: &str) -> usize {
        self.named(id).map_or_else(|| colour_of(id, ""), |p| p.colour)
    }

    /// What someone is called here. Who is gone, or never was a contact, has
    /// only the `name` that came with what they said.
    pub fn called<'a>(&'a self, id: &str, name: &'a str) -> &'a str {
        match self.named(id) {
            _ if id == self.me => "You",
            Some(p) => &p.name,
            None => name,
        }
    }

    pub fn group_of(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.members.iter().any(|m| m == id))
    }

    pub(super) fn set_groups(&mut self, v: &Value) {
        let members = |g: &Value| g["members"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect();
        let group = |g: &Value| Group { name: text::line(&s(g, "name")), only: g["only"] == true, members: members(g) };
        self.groups = v.as_array().into_iter().flatten().map(group).collect();
    }

    /// `g`, `l` or `c` on the page of everyone: for those who are chosen, or
    /// else for the one at the cursor.
    pub(super) fn arrange(&mut self, key: char) {
        let Some(e) = &self.everyone else { return };
        let ids = if e.tank.chosen.is_empty() { e.at.iter().cloned().collect() } else { e.tank.chosen.clone() };
        let Some(first) = ids.first().cloned() else { return self.say("Choose someone first") };
        match key {
            'c' => self.act(Action::Colours(ids)),
            'l' if ids.len() > 1 => self.say("Everyone needs their own label: choose one of them"),
            'l' => self.prompt(What::Label { id: first }),
            _ => match self.group_of(&first).filter(|g| ids.iter().all(|id| g.members.contains(id))) {
                Some(g) => self.show(self.group_menu(g, &ids)),
                None => self.prompt(What::Group { ids }),
            },
        }
    }

    fn group_menu(&self, g: &Group, ids: &[String]) -> Over {
        let set = |change: Value, said: String| {
            let mut params = json!({"name": g.name});
            params.as_object_mut().expect("an object").extend(change.as_object().cloned().unwrap_or_default());
            Action::Call("group/set", params, said)
        };
        let here: Vec<String> = g.members.iter().filter(|m| self.named(m).is_some()).cloned().collect();
        let ours: Vec<String> = here.iter().filter(|m| account(m) == self.me).cloned().collect();
        let mut list = vec![choice("Write to all of them", "", Action::Choose(here.clone()))];
        // It can only hold agents of ours.
        if g.only || !ours.is_empty() {
            let (who, talk) = (self.names(&ours, 30), if ours.len() == 1 { "talks" } else { "talk" });
            list.push(match g.only {
                false => choice("Only among themselves", "off", set(json!({"only": true}), format!("{who} now {talk} only to others in {}, and to you", g.name))),
                true => choice("Only among themselves", "on", set(json!({"only": false}), format!("The agents in {} can talk to everyone again", g.name))),
            });
        }
        list.push(choice("Another name", "", Action::Prompt(What::Rename { group: g.name.clone() })));
        if ids.len() < here.len() {
            let left: Vec<&String> = g.members.iter().filter(|m| !ids.contains(m)).collect();
            let who = self.names(ids, 30);
            let free = if g.only && ids.iter().any(|id| account(id) == self.me) { ", and can talk to everyone again" } else { "" };
            list.push(choice(format!("Take {who} out"), "", set(json!({"members": left}), format!("{who} left {}{free}", g.name))));
        }
        let end = if g.only { "its agents can talk to everyone again" } else { "everyone in it stays" };
        list.push(choice("Break up", "", set(json!({"members": []}), format!("{} is broken up; {end}", g.name))));
        Over::Pick { title: format!("{}: {}", g.name, self.names(&here, 44)), list, pick: 0 }
    }

    pub(super) fn colours(&self, ids: Vec<String>) -> Over {
        let title = format!("A colour for {}", self.names(&ids, 40));
        let named = |colour: &str| colour[..1].to_uppercase() + &colour[1..];
        let call = |colour: &str| Action::Call("look/set", json!({"ids": ids, "colour": colour}), String::new());
        let mut list: Vec<Choice> = COLOURS.iter().enumerate().map(|(i, c)| Choice { colour: Some(i), ..choice(named(c), "", call(c)) }).collect();
        list.push(choice("Automatic", "", call("")));
        Over::Pick { title, list, pick: 0 }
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
        self.choose(Vec::new());
    }

    /// Choose `ids` to write to; nobody lets go of those who are.
    pub(super) fn choose(&mut self, mut ids: Vec<String>) {
        let now = self.now;
        let Some(e) = &mut self.everyone else { return };
        ids.retain(|id| e.tank.find(id).is_some());
        e.writing = !ids.is_empty();
        e.tank.choose(ids, now);
    }
}
