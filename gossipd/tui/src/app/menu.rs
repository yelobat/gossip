//! Menus: things to do, each with the key that does it.

use super::*;

/// A key for each name: a letter of it that no other has yet, or else any.
/// Those in `taken` stay free.
pub fn letters<'a>(names: impl Iterator<Item = &'a str>, taken: &str) -> Vec<Option<char>> {
    let mut used: Vec<char> = taken.chars().collect();
    names
        .map(|name| {
            let own = name.chars().map(|c| c.to_ascii_lowercase()).filter(char::is_ascii_alphanumeric);
            let key = own.chain('a'..='z').chain('3'..='9').find(|c| !used.contains(c))?;
            used.push(key);
            Some(key)
        })
        .collect()
}

pub(super) fn choice(key: char, name: impl Into<String>, note: impl Into<String>, action: Action) -> Choice {
    Choice { key, name: name.into(), also: String::new(), note: note.into(), online: None, colour: None, action }
}

/// Those without a key of their own (a space) get one.
pub(super) fn menu(title: impl Into<String>, mut list: Vec<Choice>) -> Over {
    let taken: String = list.iter().map(|c| c.key).chain(['q']).collect();
    let free = letters(list.iter().filter(|c| c.key == ' ').map(|c| &c.name[..]), &taken);
    let without = list.iter_mut().filter(|c| c.key == ' ');
    without.zip(free).for_each(|(c, key)| c.key = key.unwrap_or(' '));
    Over::Pick { title: title.into(), list, pick: 0 }
}

/// Packages from `p` unpacked without asking, or not any more.
fn unpacking(p: &Person) -> Choice {
    let said = if p.unpacks { "saved as they come" } else { "unpacked without asking" };
    let call = Action::Call("contact/setUnpack", json!({"id": p.id, "on": !p.unpacks}), format!("Packages from {} are {said}", p.name));
    choice('u', format!("Unpack packages from {}", p.name), if p.unpacks { "on" } else { "off" }, call)
}

impl App {
    /// What can be done with a file that was offered.
    pub(super) fn accepting(&self, f: &File) -> Over {
        let from = self.called(&f.with, &f.from_name).to_string();
        let yes = |unpack, always| Action::Accept { id: f.offer.clone(), with: f.with.clone(), unpack, always };
        let mut list = vec![choice('a', "Save it", "in the folder for received files", yes(false, "")), choice('e', "Save it somewhere else", "", Action::Prompt(What::SaveOffer { id: f.offer.clone() }))];
        if f.package {
            list.push(choice('u', "Save it and unpack it", "", yes(true, "")));
            list.push(choice('w', format!("Always unpack packages from {from}"), "this one too", yes(true, "unpack")));
        }
        list.push(choice('s', format!("Always save files from {from}"), "this one too", yes(false, "accept")));
        list.push(choice('d', "Decline it", "they are told", Action::Call("file/respond", json!({"id": f.offer, "accept": false}), String::new())));
        menu(format!("{}, {}, from {from}", f.name, text::size(f.size)), list)
    }

    /// What `ids`, people or files, are called.
    fn titled(&self, ids: &[String]) -> String {
        join(&ids.iter().map(|id| self.file(id).map_or_else(|| self.called(id, id).to_string(), |f| f.name.clone())).collect::<Vec<_>>(), 50)
    }

    /// A label goes on all of `ids`, or off them if all have it.
    pub(super) fn labelling(&self, ids: Vec<String>) -> Over {
        let mut list: Vec<Choice> = self.labels.iter().map(|(name, colour)| {
            let has = ids.iter().filter(|id| self.labelled.get(*id).is_some_and(|l| l.contains(name))).count();
            let (note, way) = match has {
                0 => ("", "add"),
                n if n < ids.len() => ("on some", "add"),
                _ => ("on", "remove"),
            };
            Choice { colour: Some(*colour), ..choice(' ', name.clone(), note, Action::Call("label/set", json!({"name": name, (way): ids}), String::new())) }
        }).collect();
        list.push(choice('+', "Another label", "", Action::Prompt(What::NewLabel { ids: ids.clone() })));
        if !self.labels.is_empty() {
            list.push(choice('=', "Rename, colour or delete a label", "", Action::Labels));
        }
        menu(format!("Labels for {}", self.titled(&ids)), list)
    }

    pub(super) fn all_labels(&self) -> Over {
        let list = self.labels.iter().map(|(name, colour)| Choice { colour: Some(*colour), ..choice(' ', name.clone(), "", Action::ChangeLabel(name.clone())) });
        menu("Which label?", list.collect())
    }

    pub(super) fn change_label(&self, name: &str) -> Over {
        let set = |change: Value| {
            let mut params = json!({"name": name});
            params.as_object_mut().expect("an object").extend(change.as_object().cloned().unwrap_or_default());
            Action::Call("label/set", params, String::new())
        };
        let mut list = vec![choice('r', "Rename it", "", Action::Prompt(What::RenameLabel { name: name.into() }))];
        list.extend(COLOURS.iter().enumerate().map(|(i, c)| Choice { colour: Some(i), ..choice(' ', *c, "", set(json!({"colour": c}))) }));
        list.push(choice('x', "Delete it", "from everything that has it", set(json!({"gone": true}))));
        menu(format!("The label {name}"), list)
    }

    /// Where `ids` belong.
    pub(super) fn grouping(&self, ids: Vec<String>) -> Over {
        let mut list: Vec<Choice> = self.groups.iter().map(|g| {
            let all = ids.iter().all(|id| g.members.contains(id));
            match all {
                false => choice(' ', g.name.clone(), if g.only { "its agents talk only to each other" } else { "" }, Action::Group(g.name.clone(), ids.clone())),
                true => choice(' ', g.name.clone(), "in it now", Action::AboutGroup(g.name.clone())),
            }
        }).collect();
        list.push(choice('+', "A new group", "", Action::Prompt(What::Group { ids: ids.clone() })));
        let mut left: Vec<Choice> = self.groups.iter().filter(|g| g.members.iter().any(|m| ids.contains(m))).map(|g| {
            let stay: Vec<&String> = g.members.iter().filter(|m| !ids.contains(m)).collect();
            let free = if g.only && ids.iter().any(|id| account(id) == self.me) { ", and can talk to everyone again" } else { "" };
            let said = format!("{} left {}{free}", self.names(&ids, 30), g.name);
            choice(if ids.len() == 1 { '-' } else { ' ' }, format!("Out of {}", g.name), "", Action::Call("group/set", json!({"name": g.name, "members": stay}), said))
        }).collect();
        list.append(&mut left);
        menu(format!("Move {} to", self.names(&ids, 50)), list)
    }

    /// People: adding, naming, removing. `at` is whom the cursor is on.
    pub(super) fn contacts_menu(&self, at: Option<String>) -> Over {
        let mut list = vec![
            choice('a', "Add somebody by their ticket", "", Action::Add),
            choice('t', "Show my ticket", "to be added", Action::Page(Page::Ticket)),
            choice('g', "Let an agent in", "", Action::Page(Page::Agent)),
            choice('w', "Have messages wake agents", "", Action::Page(Page::Listen)),
            choice('i', "Copy my id", "", Action::MyId),
        ];
        if let Some(p) = at.and_then(|id| self.named(&id)) {
            list.push(choice('n', format!("Another name for {}", p.name), "only you see it", Action::Prompt(What::Called { id: p.id.clone() })));
            if p.own || p.agent.is_none() {
                list.push(choice('k', format!("{} {}", if p.own { "Forget" } else { "Remove" }, p.name), "", Action::Remove(p.id.clone())));
            }
        }
        menu("Contacts and agents", list)
    }

    pub(super) fn settings_menu(&self, at: Option<String>) -> Over {
        let mut list = vec![
            choice('n', "My name", self.name.clone(), Action::Prompt(What::MyName)),
            choice('d', "Folder for received files", "", Action::Downloads),
            choice('b', "Back up my profile", "", Action::Backup),
            choice('c', "Allow here what Claude asks to do", if self.approving { "on" } else { "off" }, Action::Approving(!self.approving)),
            choice('1', "Files from everyone: ask me", "", Action::FilesFromAll("ask")),
            choice('2', "Files from everyone: save them", "", Action::FilesFromAll("accept")),
            choice('3', "Files from everyone: don't take them", "", Action::FilesFromAll("reject")),
        ];
        if let Some(p) = at.and_then(|id| self.named(account(&id))) {
            for (key, rule, what) in [('4', "ask", "ask me"), ('5', "accept", "save them"), ('6', "reject", "don't take them")] {
                let now = if p.files == rule { "now" } else { "" };
                list.push(choice(key, format!("Files from {}: {what}", p.name), now, Action::Files(p.id.clone(), rule)));
            }
            list.push(unpacking(p));
        }
        menu("Settings", list)
    }
}
