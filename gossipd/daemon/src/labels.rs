//! Labels: words in a colour, on people, agents, devices and files, for the
//! person to find them again. Agents can neither see nor change them, and
//! nobody else is told.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::groups::{words, COLOURS};
use crate::store::Store;

const KEY: &str = "labels";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub colour: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Labels {
    pub labels: Vec<Label>,
    /// What has which: by address, and files by the key of their message.
    pub on: BTreeMap<String, Vec<String>>,
}

pub fn all(store: &Store) -> Labels {
    store.meta_get(KEY).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Make the label `name`, or change what `params` mentions: put it on those in
/// `add`, take it off those in `remove`, `rename` it, give it a `colour`, or
/// have it `gone`. `known` says whether there is something with an id.
pub fn set(store: &Store, known: impl Fn(&str) -> bool, params: &Value) -> Result<Labels, String> {
    let named = |v: &Value| match words(v)? {
        name if name.is_empty() => Err("a label needs a name".to_string()),
        name => Ok(name),
    };
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let ids = |v: &Value| v.as_array().into_iter().flatten().map(|id| id.as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
    let mut all = all(store);
    let name = named(&params["name"])?;
    let changes = !params["rename"].is_null() || params["gone"] == true;
    let at = match all.labels.iter().position(|l| same(&l.name, &name)) {
        Some(at) => at,
        None if changes => return Err(format!("there is no label {name}")),
        None => {
            let free = COLOURS.iter().find(|c| !all.labels.iter().any(|l| l.colour == **c));
            let colour = free.unwrap_or(&COLOURS[all.labels.len() % COLOURS.len()]).to_string();
            all.labels.push(Label { name, colour });
            all.labels.len() - 1
        }
    };
    let was = all.labels[at].name.clone();
    if let Some(colour) = params["colour"].as_str() {
        if !COLOURS.contains(&colour) {
            return Err(format!("the colours are {}", COLOURS.join(", ")));
        }
        all.labels[at].colour = colour.to_string();
    }
    if !params["rename"].is_null() {
        let new = named(&params["rename"])?;
        if all.labels.iter().enumerate().any(|(i, l)| i != at && same(&l.name, &new)) {
            return Err(format!("there is a label {new} already"));
        }
        all.on.values_mut().flatten().filter(|l| **l == was).for_each(|l| l.clone_from(&new));
        all.labels[at].name = new;
    }
    let name = all.labels[at].name.clone();
    for id in ids(&params["add"]) {
        if !known(&id) {
            return Err(format!("there is no {id:?} to put a label on"));
        }
        let on = all.on.entry(id).or_default();
        if !on.contains(&name) {
            on.push(name.clone());
        }
    }
    let gone = params["gone"] == true;
    let off = ids(&params["remove"]);
    all.on.iter_mut().filter(|(id, _)| gone || off.contains(id)).for_each(|(_, on)| on.retain(|l| *l != name));
    all.on.retain(|_, on| !on.is_empty());
    if gone {
        all.labels.remove(at);
    }
    store.meta_set(KEY, &serde_json::to_string(&all).map_err(|e| e.to_string())?);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known(id: &str) -> bool {
        ["me/claude", "gsp1-sam", "me>gsp1-sam:7"].contains(&id)
    }

    fn show(l: &Labels) -> String {
        let labels: Vec<_> = l.labels.iter().map(|l| format!("{} {}", l.name, l.colour)).collect();
        let on: Vec<_> = l.on.iter().map(|(id, l)| format!("{id}: {}", l.join("+"))).collect();
        format!("{} | {}", labels.join(", "), on.join(", "))
    }

    #[test]
    fn a_label_goes_on_people_and_files() {
        let s = crate::store::tests::store();
        let set = |v: Value| show(&set(&s, known, &v).unwrap());
        assert_eq!(set(json!({"name": " to  do "})), "to do blue | ", "it may wait for something to go on");
        assert_eq!(set(json!({"name": "TO DO", "add": ["me/claude", "me/claude"]})), "to do blue | me/claude: to do");
        assert_eq!(
            set(json!({"name": "release", "add": ["me>gsp1-sam:7", "me/claude"]})),
            "to do blue, release pink | me/claude: to do+release, me>gsp1-sam:7: release"
        );
        assert_eq!(
            set(json!({"name": "to do", "rename": "later", "colour": "green"})),
            "later green, release pink | me/claude: later+release, me>gsp1-sam:7: release"
        );
        // Only another way to write it.
        assert_eq!(set(json!({"name": "later", "rename": "Later"})).split(" |").next(), Some("Later green, release pink"));
        assert_eq!(set(json!({"name": "release", "remove": ["me/claude", "gsp1-gone"]})), "Later green, release pink | me/claude: Later, me>gsp1-sam:7: release");
        assert_eq!(set(json!({"name": "next"})), "Later green, release pink, next blue | me/claude: Later, me>gsp1-sam:7: release", "a colour not in use");
        assert_eq!(set(json!({"name": "later", "gone": true})), "release pink, next blue | me>gsp1-sam:7: release");
        assert_eq!(show(&all(&s)), "release pink, next blue | me>gsp1-sam:7: release", "kept");
    }

    #[test]
    fn what_is_refused_changes_nothing() {
        let s = crate::store::tests::store();
        set(&s, known, &json!({"name": "a", "add": ["me/claude"]})).unwrap();
        set(&s, known, &json!({"name": "b"})).unwrap();
        let before = all(&s);
        for bad in [json!({}), json!({"name": " "}), json!({"name": "x".repeat(41)}), json!({"name": "x\u{7}"}), json!({"name": "a", "add": ["gsp1-x"]}),
                    json!({"name": "a", "add": [7]}), json!({"name": "a", "rename": "B"}), json!({"name": "a", "rename": ""}), json!({"name": "a", "colour": "mauve"}),
                    json!({"name": "c", "gone": true}), json!({"name": "c", "rename": "d"})] {
            assert!(set(&s, known, &bad).is_err(), "{bad}");
            assert_eq!(all(&s), before, "{bad}");
        }
    }
}
