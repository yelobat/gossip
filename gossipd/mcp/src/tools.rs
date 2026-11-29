//! The MCP tools: contact lookup, schemas, and mapping onto daemon RPCs.

use std::time::Duration;

use serde_json::{json, Value};

use crate::inbox::{Entry, Inbox};

#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub online: bool,
}

/// `query` matches an id exactly, else a name case-insensitively.
/// Err text lists every contact as "name (id)".
pub fn resolve_contact(contacts: &[Contact], query: &str) -> Result<Contact, String> {
    if let Some(c) = contacts.iter().find(|c| c.id == query) {
        return Ok(c.clone());
    }
    let hits: Vec<&Contact> = contacts.iter().filter(|c| c.name.eq_ignore_ascii_case(query)).collect();
    if let [one] = hits.as_slice() {
        return Ok((*one).clone());
    }
    if contacts.is_empty() {
        return Err(format!("no contacts yet; add one with add_contact before using {query:?}"));
    }
    let listed = |cs: &mut dyn Iterator<Item = &Contact>| {
        cs.map(|c| format!("{} ({})", c.name, c.id)).collect::<Vec<_>>().join(", ")
    };
    if hits.is_empty() {
        Err(format!("no contact {query:?}; contacts: {}", listed(&mut contacts.iter())))
    } else {
        Err(format!("{query:?} matches several contacts, use an id: {}", listed(&mut hits.into_iter())))
    }
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description,
           "inputSchema": {"type": "object", "properties": props, "required": required}})
}

const PUSHED_NOTE: &str = "Messages with pushed=true were already shown to you as a channel event; don't answer them twice.";

/// JSON array for MCP tools/list.
pub fn tool_list() -> Value {
    let who = |d: &str| json!({"type": "string", "description": d});
    json!([
        tool("contacts", "List your gossip contacts (people and agents) and whether each is online.", json!({}), &[]),
        tool("send", "Send a chat message to a contact (name or id). Queued if they are offline.",
             json!({"to": who("contact name or id"), "text": {"type": "string"}}), &["to", "text"]),
        tool("inbox", &format!("Return and mark read all unread messages, optionally only from one contact. {PUSHED_NOTE}"),
             json!({"from": who("only from this contact (name or id)")}), &[]),
        tool("wait", &format!("Block until an unread message arrives (or the timeout passes), return it and mark it read. {PUSHED_NOTE}"),
             json!({"timeout_secs": {"type": "number", "minimum": 1, "maximum": 600, "default": 60},
                    "from": who("only from this contact (name or id)")}), &[]),
        tool("history", "Recent messages with a contact, both directions, oldest first.",
             json!({"with": who("contact name or id"), "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "default": 50}}), &["with"]),
        tool("send_files", "Send files and/or folders (local paths) to a contact. Returns once the transfer has started; if it later fails you get a message from \"gossip\" saying so.",
             json!({"to": who("contact name or id"), "paths": {"type": "array", "items": {"type": "string"}}}), &["to", "paths"]),
        tool("my_ticket", "Your gossip ticket. Give it to a person or agent so they can add you as a contact.", json!({}), &[]),
        tool("add_contact", "Add a contact from their ticket, under a name you choose.",
             json!({"ticket": {"type": "string"}, "name": {"type": "string"}}), &["ticket", "name"]),
    ])
}

pub struct Ctx {
    pub client: gossip_client::Client,
    pub inbox: Inbox,
}

fn contacts(ctx: &Ctx) -> Result<Vec<Contact>, String> {
    let list = ctx.client.request("contact/list", json!({}))?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Contact {
            id: c["id"].as_str().unwrap_or_default().into(),
            name: c["name"].as_str().unwrap_or_default().into(),
            online: c["online"].as_bool().unwrap_or(false),
        })
        .collect())
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().filter(|s| !s.is_empty()).ok_or(format!("missing {key}"))
}

fn who(ctx: &Ctx, args: &Value, key: &str) -> Result<Contact, String> {
    resolve_contact(&contacts(ctx)?, arg(args, key)?)
}

fn optional_from(ctx: &Ctx, args: &Value) -> Result<Option<String>, String> {
    match args["from"].as_str().filter(|s| !s.is_empty()) {
        Some(_) => Ok(Some(who(ctx, args, "from")?.id)),
        None => Ok(None),
    }
}

fn messages(entries: Vec<Entry>) -> Value {
    json!({"messages": entries.iter().map(Entry::to_json).collect::<Vec<_>>()})
}

/// Runs one tool. Ok = JSON to return as text content; Err = tool error text.
pub fn call(ctx: &Ctx, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "contacts" => Ok(json!(contacts(ctx)?
            .iter()
            .map(|c| json!({"name": c.name, "id": c.id, "online": c.online}))
            .collect::<Vec<_>>())),
        "send" => {
            let to = who(ctx, args, "to")?;
            let text = args["text"].as_str().ok_or("missing text")?;
            let r = ctx.client.request("msg/send", json!({"to": to.id, "kind": "chat", "body": text}))?;
            Ok(json!({"msg_id": r["msg-id"], "status": r["status"]}))
        }
        "inbox" => Ok(messages(ctx.inbox.take_unread(optional_from(ctx, args)?.as_deref()))),
        "wait" => {
            let from = optional_from(ctx, args)?;
            let secs = match &args["timeout_secs"] {
                Value::Null => 60.0,
                v => v.as_f64().ok_or("timeout_secs must be a number of seconds")?,
            };
            let wait = Duration::from_secs_f64(secs.clamp(1.0, 600.0));
            Ok(messages(ctx.inbox.wait(wait, from.as_deref()).into_iter().collect()))
        }
        "history" => {
            let with = who(ctx, args, "with")?;
            // ponytail: capped at 1000; the daemon reads limit as u32.
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 1000);
            let h = ctx.client.request("msg/history", json!({"peer-id": with.id, "limit": limit}))?;
            Ok(json!(h
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| json!({"from": m["from-name"], "from_id": m["from"], "text": m["body"],
                                "ts": m["ts"], "kind": m["kind"]}))
                .collect::<Vec<_>>()))
        }
        "send_files" => {
            let to = who(ctx, args, "to")?;
            let paths = args["paths"].as_array().filter(|p| !p.is_empty()).ok_or("missing paths")?;
            if !paths.iter().all(Value::is_string) {
                return Err("paths must all be strings".into());
            }
            ctx.client.request("blob/send", json!({"to": to.id, "paths": paths}))
        }
        "my_ticket" => Ok(json!({"ticket": ctx.client.request("contact/makeTicket", json!({}))?["ticket"]})),
        "add_contact" => {
            let r = ctx.client.request(
                "contact/addTicket",
                json!({"ticket": arg(args, "ticket")?, "name": arg(args, "name")?}),
            )?;
            Ok(json!({"id": r["id"], "name": r["name"]}))
        }
        other => Err(format!("unknown tool {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn c(id: &str, name: &str) -> Contact {
        Contact { id: id.into(), name: name.into(), online: true }
    }

    #[test]
    fn resolves_by_id_then_name_case_insensitive() {
        let cs = [c("gsp1-aaa", "Bob"), c("gsp1-bbb", "alice")];
        assert_eq!(resolve_contact(&cs, "gsp1-bbb").unwrap().name, "alice");
        assert_eq!(resolve_contact(&cs, "BOB").unwrap().id, "gsp1-aaa");
    }

    #[test]
    fn unknown_lists_contacts() {
        let e = resolve_contact(&[c("gsp1-aaa", "Bob")], "carol").unwrap_err();
        assert!(e.contains("Bob (gsp1-aaa)"), "{e}");
    }

    #[test]
    fn ambiguous_name_is_error() {
        let e = resolve_contact(&[c("gsp1-a", "bob"), c("gsp1-b", "Bob")], "bob").unwrap_err();
        assert!(e.contains("gsp1-a") && e.contains("gsp1-b"), "{e}");
    }

    #[test]
    fn empty_contacts_says_so() {
        assert!(resolve_contact(&[], "x").unwrap_err().contains("no contacts"));
    }

    #[test]
    fn tool_list_names_and_required() {
        let t = tool_list();
        let names: Vec<_> = t.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["contacts", "send", "inbox", "wait", "history", "send_files", "my_ticket", "add_contact"]);
        assert_eq!(t[1]["inputSchema"]["required"], json!(["to", "text"]));
    }
}
