//! How the person arranges everyone. Groups: who belongs together on their
//! screens, and, if they say so, which of their agents may talk only among
//! themselves. Looks: what someone is called there, and in which colour.
//! Agents can neither see nor change any of it, and contacts aren't told.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents::split;
use crate::store::Store;

const KEY: &str = "groups";
const LONGEST_NAME: usize = 40;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    /// Agents of ours in it talk only to the others in it, and to us.
    pub only: bool,
    /// Addresses. They stay when somebody is forgotten or removed: whoever
    /// comes back is bound as before.
    pub members: Vec<String>,
}

/// What a person typed as a name, on one line.
pub fn words(v: &Value) -> Result<String, String> {
    let name = v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > LONGEST_NAME || name.chars().any(char::is_control) {
        return Err(format!("use at most {LONGEST_NAME} letters"));
    }
    Ok(name)
}

pub fn known(store: &Store, me: &str, address: &str) -> bool {
    let (account, agent) = split(address);
    if account == me { store.has_agent(agent) } else { store.contact(account).is_some() }
}

pub fn all(store: &Store) -> Vec<Group> {
    store.meta_get(KEY).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Whether a group keeps `a` and `b` apart. `me` is our account: the person
/// may talk to everyone, and everyone to them.
pub fn apart(store: &Store, me: &str, a: &str, b: &str) -> bool {
    a != me && b != me && keep_apart(&all(store), me, a, b)
}

/// The same, for whoever asks about many.
pub fn keep_apart(groups: &[Group], me: &str, a: &str, b: &str) -> bool {
    if a == me || b == me {
        return false;
    }
    let binds = |who: &str, other: &str| {
        let holds = |g: &&Group| g.only && g.members.iter().any(|m| m == who) && !g.members.iter().any(|m| m == other);
        split(who).0 == me && groups.iter().any(|g| holds(&g))
    };
    binds(a, b) || binds(b, a)
}

/// Create the group `name`, or change what `params` mentions: `rename`,
/// `only`, `members` (none: it is gone). Everybody is in one group at most.
pub fn set(store: &Store, me: &str, params: &Value) -> Result<Vec<Group>, String> {
    let named = |v: &Value| match words(v)? {
        name if name.is_empty() => Err("a group needs a name".to_string()),
        name => Ok(name),
    };
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let name = named(&params["name"])?;
    let mut groups = all(store);
    let at = groups.iter().position(|g| same(&g.name, &name));
    if at.is_none() && params["members"].as_array().is_none_or(Vec::is_empty) {
        return Err(format!("there is no group {name}"));
    }
    let mut group = at.map_or(Group { name, only: false, members: Vec::new() }, |at| groups.remove(at));
    if !params["rename"].is_null() {
        group.name = named(&params["rename"])?;
        if groups.iter().any(|g| same(&g.name, &group.name)) {
            return Err(format!("there is a group {} already", group.name));
        }
    }
    if let Some(only) = params["only"].as_bool() {
        group.only = only;
    }
    if let Some(members) = params["members"].as_array() {
        let mut new: Vec<String> = Vec::new();
        for m in members {
            let m = m.as_str().unwrap_or_default();
            if !known(store, me, m) && !group.members.iter().any(|old| old == m) {
                return Err(format!("unknown contact or agent {m:?}"));
            }
            if !new.iter().any(|n| n == m) {
                new.push(m.to_string());
            }
        }
        groups.iter_mut().for_each(|g| g.members.retain(|m| !new.contains(m)));
        group.members = new;
    }
    groups.push(group);
    groups.retain(|g| !g.members.is_empty());
    groups.sort_by_key(|g| g.name.to_lowercase());
    store.meta_set(KEY, &serde_json::to_string(&groups).map_err(|e| e.to_string())?);
    Ok(groups)
}

/// Each theme has its own shade of these.
pub const COLOURS: [&str; 6] = ["blue", "pink", "teal", "amber", "green", "violet"];

/// Empty: their own name, and whatever colour they get.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub label: String,
    pub colour: String,
}

pub fn looks(store: &Store) -> BTreeMap<String, Look> {
    store.meta_get("looks").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Give everyone in `params.ids` a `label` or a `colour`, or both.
pub fn set_look(store: &Store, me: &str, params: &Value) -> Result<(), String> {
    let mut looks = looks(store);
    let label = if params["label"].is_null() { None } else { Some(words(&params["label"])?) };
    let colour = params["colour"].as_str();
    if colour.is_some_and(|c| !c.is_empty() && !COLOURS.contains(&c)) {
        return Err(format!("the colours are {}", COLOURS.join(", ")));
    }
    for id in params["ids"].as_array().into_iter().flatten() {
        let id = id.as_str().filter(|id| known(store, me, id)).ok_or_else(|| format!("unknown contact or agent {id}"))?;
        let look = looks.entry(id.to_string()).or_default();
        if let Some(label) = &label {
            look.label.clone_from(label);
        }
        if let Some(colour) = colour {
            look.colour = colour.to_string();
        }
    }
    looks.retain(|_, l| *l != Look::default());
    store.meta_set("looks", &serde_json::to_string(&looks).map_err(|e| e.to_string())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Contact;
    use serde_json::json;

    fn store() -> Store {
        let s = crate::store::tests::store();
        for name in ["claude", "docs", "bot"] {
            s.agent_set(name, "{}", 1.0);
        }
        for id in ["gsp1-sam", "gsp1-mira"] {
            let mut master_pub = [0; 32];
            master_pub[0] = id.len() as u8;
            s.upsert_contact(&Contact {
                id: id.into(), master_pub, name: id[5..].into(), endpoint_id: [0; 32], cert: Vec::new(), addrs: Vec::new(), onion: None,
            });
        }
        s
    }

    #[test]
    fn everybody_is_in_one_group_at_most() {
        let s = store();
        let set = |v: Value| set(&s, "me", &v).map(|all| all.into_iter().map(|g| format!("{} {} {}", g.name, g.only, g.members.join("+"))).collect::<Vec<_>>());
        assert_eq!(set(json!({"name": " the  api ", "members": ["me/claude", "gsp1-sam/rev", "me/claude"]})).unwrap(), ["the api false me/claude+gsp1-sam/rev"]);
        assert_eq!(
            set(json!({"name": "Books", "members": ["me/docs", "me/claude"], "only": true})).unwrap(),
            ["Books true me/docs+me/claude", "the api false gsp1-sam/rev"]
        );
        // The same name is the same group, however it is written.
        assert_eq!(set(json!({"name": "THE API", "only": true})).unwrap()[1], "the api true gsp1-sam/rev");
        assert_eq!(set(json!({"name": "the api", "rename": "The API"})).unwrap()[1], "The API true gsp1-sam/rev");
        assert!(set(json!({"name": "the api", "rename": "books"})).is_err());
        for bad in [json!({}), json!({"name": "  "}), json!({"name": "x"}), json!({"name": "x".repeat(41), "members": ["me/bot"]}),
                    json!({"name": "x\u{7}", "members": ["me/bot"]}), json!({"name": "x", "members": ["me/nobody"]}),
                    json!({"name": "x", "members": ["me"]}), json!({"name": "x", "members": [7]}), json!({"name": "x", "members": ["gsp1-x"]})] {
            assert!(set(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(all(&s).len(), 2, "what is refused changes nothing");
        // Forgotten, it stays bound for when it is back.
        s.agent_remove("docs");
        assert_eq!(set(json!({"name": "books", "members": ["me/docs"]})).unwrap()[0], "Books true me/docs");
        assert_eq!(set(json!({"name": "books", "members": []})).unwrap().len(), 1);
    }

    #[test]
    fn only_among_themselves() {
        let s = store();
        let apart = |a, b| {
            assert_eq!(apart(&s, "me", a, b), apart(&s, "me", b, a));
            apart(&s, "me", a, b)
        };
        set(&s, "me", &json!({"name": "api", "members": ["me/claude", "me/docs", "gsp1-sam/rev"]})).unwrap();
        assert!(!apart("me/claude", "me/bot"), "it only arranges them");
        set(&s, "me", &json!({"name": "api", "only": true})).unwrap();
        for (a, b) in [("me/claude", "me/docs"), ("me/claude", "gsp1-sam/rev"), ("me", "me/claude"), ("me", "gsp1-sam/rev"), ("me/bot", "gsp1-mira")] {
            assert!(!apart(a, b), "{a} {b}");
        }
        for (a, b) in [("me/claude", "me/bot"), ("me/docs", "gsp1-sam"), ("me/claude", "gsp1-mira"), ("me/claude", "gsp1-sam/other")] {
            assert!(apart(a, b), "{a} {b}");
        }
        // Whom sam's agent talks to is not ours to say.
        assert!(!apart("gsp1-sam/rev", "gsp1-mira"));
        assert!(!apart("me/bot", "gsp1-sam/rev"));
    }

    #[test]
    fn looks_are_kept_until_they_are_taken_back() {
        let s = store();
        let set = |v: Value| set_look(&s, "me", &v);
        set(json!({"ids": ["me/claude", "gsp1-sam/rev"], "colour": "teal"})).unwrap();
        set(json!({"ids": ["me/claude"], "label": "  The\n  builder "})).unwrap();
        let look = |id: &str| looks(&s).get(id).map(|l| format!("{}|{}", l.label, l.colour));
        assert_eq!((look("me/claude"), look("gsp1-sam/rev")), (Some("The builder|teal".into()), Some("|teal".into())));
        for bad in [json!({"ids": ["me/claude"], "colour": "mauve"}), json!({"ids": ["me/claude", "me/x"], "label": "x"}),
                    json!({"ids": ["me/claude"], "label": "x".repeat(41)}), json!({"ids": ["me"], "label": "x"})] {
            assert!(set(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(look("me/claude").as_deref(), Some("The builder|teal"));
        set(json!({"ids": ["me/claude"], "label": "", "colour": ""})).unwrap();
        assert_eq!(look("me/claude"), None);
    }
}
