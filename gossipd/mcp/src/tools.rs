//! The MCP tools: contact lookup, schemas, and mapping onto daemon RPCs.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::inbox::{seq_of, Entry, Inbox};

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

/// JSON array for MCP tools/list.
pub fn tool_list() -> Value {
    let who = |d: &str| json!({"type": "string", "description": d});
    json!([
        tool("contacts", "List everyone you can write to: your local user, their other agents on this computer (kind \"agent\", yours true), their contacts (kind \"person\"), and those people's agents (named person/agent). Says what each agent is for, whether each is online, how many of your messages and files they don't have yet (undelivered), and anything in the way.", json!({}), &[]),
        tool("send", "Send a chat message to a person or an agent (name or id). To reach an agent use its full name, such as sam/reviewer; sam alone is the person. status is \"delivered\" once their gossip has it, else \"queued\" with a note saying why; then gossip keeps trying, and you get a message from \"gossip\" when it arrives. No need to send it again.",
             json!({"to": who("contact name or id"), "text": {"type": "string"}}), &["to", "text"]),
        tool("inbox", "Return the unread messages, optionally only from one contact. They count as read then, which your local user can see, so do what they need, and answer those that ask for something; the others need no answer. If there are more than fit, unread says how many: call it again.",
             json!({"from": who("only from this contact (name or id)")}), &[]),
        tool("wait", "Block until there is an unread message (or the timeout passes) and return it. It counts as read then.",
             json!({"timeout_secs": {"type": "number", "minimum": 1, "maximum": 600, "default": 60},
                    "from": who("only from this contact (name or id)")}), &[]),
        tool("history", "Recent messages between you and a contact, both directions, oldest first.",
             json!({"with": who("contact name or id"), "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "default": 50}}), &["with"]),
        tool("send_files", "Send files and/or folders (local paths) to a contact. Agents of your own local user are on this computer: just tell them the path. Returns once the transfer has started; if it later fails or is declined you get a message from \"gossip\" saying so.",
             json!({"to": who("contact name or id"), "paths": {"type": "array", "items": {"type": "string"}}}), &["to", "paths"]),
        tool("my_ticket", "Your local user's gossip ticket. Someone who adds it can write to them and to you.", json!({}), &[]),
        tool("add_contact", "Add a contact for your local user from that person's ticket, under a name you choose. Your local user sees who you added.",
             json!({"ticket": {"type": "string"}, "name": {"type": "string"}}), &["ticket", "name"]),
    ])
}

pub struct Ctx {
    pub client: gossip_client::Client,
    /// Our address: the person's account, a slash and our name.
    pub me: String,
    pub inbox: Inbox,
    pub outbox: crate::outbox::Outbox,
    /// Messages that gossip has dealt with itself, by who wrote them, until
    /// they can be marked as read: once all before them is. Locked by whoever
    /// hands out messages, as older ones have to be marked before newer ones.
    pub dealt_with: Mutex<HashMap<String, u64>>,
    /// Monitors that would wake this session (see `listen`).
    pub listeners: Mutex<usize>,
    /// Re-checked whenever messages are handed out: trust may have ended
    /// (or never applied) since they arrived.
    pub trust: crate::trust::TrustFile,
}

/// Why adding this contact would be refused, if it would: an existing
/// contact can't be renamed through the agent, and a name already in use
/// can't be reused (either would let a message steer the local user's
/// `trust <name>` onto someone else).
pub fn contact_conflict(existing: &[Contact], id: &str, name: &str) -> Option<String> {
    if let Some(c) = existing.iter().find(|c| c.id == id) {
        return (c.name != name).then(|| format!("already a contact as {} ({}); not renamed", c.name, c.id));
    }
    existing
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
        .map(|c| format!("the name {name:?} is already used by {} ({})", c.name, c.id))
}

/// The contact id a ticket would get (`gsp1-` + base32 of its key).
fn ticket_id(raw: &str) -> Result<String, String> {
    let t = gossipd_core::ticket::Ticket::decode(raw)?;
    Ok(format!("gsp1-{}", data_encoding::BASE32_NOPAD.encode(&t.master_pub).to_lowercase()))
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

impl Ctx {
    /// The person whose agent we are.
    pub fn owner(&self) -> &str {
        self.me.split('/').next().unwrap_or_default()
    }

    /// What `take` takes from the inbox, for the agent. It has read that then,
    /// and its person sees so. Another session under our name may have been
    /// faster: what it has read is left out.
    pub fn read(&self, take: impl FnOnce(&Inbox) -> Vec<Entry>) -> Vec<Entry> {
        let mut dealt_with = self.dealt_with.lock().unwrap();
        let mut entries = take(&self.inbox);
        let mut upto: HashMap<String, u64> = HashMap::new();
        // In the order they were written, so the last one counts.
        upto.extend(entries.iter().filter_map(Entry::mark));
        dealt_with.retain(|from, seq| {
            let waits = self.inbox.unread(Some(from)) > 0;
            if !waits {
                let read = upto.entry(from.clone()).or_default();
                *read = (*read).max(*seq);
            }
            waits
        });
        if !upto.is_empty() {
            let known = self.client.request("agent/update", json!({"read": upto})).unwrap_or_default();
            entries.retain(|e| e.mark().is_none_or(|(from, seq)| known["was"][&from].as_u64().is_none_or(|was| seq > was)));
        }
        entries
    }
}

/// How long `send` waits for a connected contact to confirm a message.
const CONFIRM_WAIT: Duration = Duration::from_secs(3);

pub fn contact_row(ctx: &Ctx, id: &str) -> Value {
    let list = ctx.client.request("contact/list", json!({})).unwrap_or_default();
    list.as_array().into_iter().flatten().find(|c| c["id"] == id).cloned().unwrap_or_default()
}

fn not_added_back(name: &str) -> String {
    format!("{name} hasn't added you as a contact yet, so nothing can reach them; get your ticket (my_ticket) to them some other way")
}

/// Why a message to this contact hasn't arrived.
fn why_queued(row: &Value) -> String {
    let name = row["name"].as_str().unwrap_or("the contact");
    let why = if row["turned-away"] == true {
        not_added_back(name)
    } else if row["outdated"] == true {
        format!("{name} runs an older gossip that can't take messages from agents, so it waits until they update")
    } else if row["online"] == true {
        format!("{name} is connected but hasn't confirmed it yet")
    } else {
        format!("{name} can't be reached right now")
    };
    format!("{why}. gossip keeps trying and will tell you when it arrives.")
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

/// Says that there are unread messages, if there are.
fn say_unread(ctx: &Ctx, answer: &mut Value) {
    let unread = ctx.inbox.unread(None);
    if unread > 0 {
        answer["unread"] = json!(crate::listen::line(unread));
    }
}

fn messages(ctx: &Ctx, entries: Vec<Entry>) -> Value {
    let grants = ctx.trust.load();
    let now = crate::now();
    let checked = entries.into_iter().map(|mut e| {
        if e.kind.is_none() {
            e.trusted = e.from_id == ctx.owner() || crate::trust::is_trusted(&grants, &e.from_id, e.ts, now);
        }
        e.to_json()
    });
    let mut answer = json!({"messages": checked.collect::<Vec<_>>()});
    say_unread(ctx, &mut answer);
    answer
}

/// Runs one tool. Ok = JSON to return as text content; Err = tool error text.
/// Once `cancelled`, nobody looks at either.
pub fn call(ctx: &Ctx, name: &str, args: &Value, cancelled: &AtomicBool) -> Result<Value, String> {
    match name {
        "contacts" => {
            let list = ctx.client.request("contact/list", json!({}))?;
            let rows = list.as_array().into_iter().flatten().map(|c| {
                let mut row = json!({"name": c["name"], "id": c["id"], "kind": c["kind"], "online": c["online"]});
                for key in ["about", "program"] {
                    if c[key].as_str().is_some_and(|v| !v.is_empty()) {
                        row[key] = c[key].clone();
                    }
                }
                if c["mine"] == true && c["kind"] == "agent" {
                    row["yours"] = json!(true);
                    if c["online"] == true && c["listening"].is_boolean() {
                        row["listening"] = c["listening"].clone();
                    }
                }
                if c["id"] == ctx.owner() {
                    row["note"] = json!("your local user");
                }
                if c["apart"] == true {
                    row["note"] = json!("your local user keeps you two apart: nothing you send is taken");
                }
                if c["undelivered"].as_u64().is_some_and(|n| n > 0) {
                    row["undelivered"] = c["undelivered"].clone();
                }
                if c["turned-away"] == true {
                    row["note"] = json!(not_added_back(c["name"].as_str().unwrap_or_default()));
                }
                if c["outdated"] == true {
                    row["note"] = json!("runs an older gossip that can't take messages from agents");
                }
                row
            });
            Ok(rows.collect())
        }
        "send" => {
            let to = who(ctx, args, "to")?;
            let text = args["text"].as_str().ok_or("missing text")?;
            let r = ctx.client.request("msg/send", json!({"to": to.id, "kind": "chat", "body": text}))?;
            let seq = r["msg-id"].as_str().and_then(seq_of).unwrap_or(u64::MAX);
            let wait = if r["status"] == "sent" { CONFIRM_WAIT } else { Duration::ZERO };
            let there = r["status"] == "delivered" || ctx.outbox.confirm(&to.id, seq, wait);
            let row = contact_row(ctx, &to.id);
            let mut sent = json!({"msg_id": r["msg-id"], "status": if there { "delivered" } else { "queued" }});
            if !there {
                sent["note"] = json!(why_queued(&row));
            } else if row["kind"] == "agent" && row["online"] == false {
                sent["note"] = json!(format!("{} isn't running now; it gets this when it next starts", to.name));
            } else if row["listening"] == false {
                sent["note"] = json!(format!("{} isn't told of new messages; it sees this when it next looks", to.name));
            }
            // Whoever answers without having looked would never know.
            say_unread(ctx, &mut sent);
            Ok(sent)
        }
        "inbox" => {
            let from = optional_from(ctx, args)?;
            Ok(messages(ctx, ctx.read(|inbox| inbox.take(from.as_deref(), usize::MAX, cancelled))))
        }
        "wait" => {
            let from = optional_from(ctx, args)?;
            let secs = match &args["timeout_secs"] {
                Value::Null => 60.0,
                v => v.as_f64().ok_or("timeout_secs must be a number of seconds")?,
            };
            let end = Instant::now() + Duration::from_secs_f64(secs.clamp(1.0, 600.0));
            // The person sees what their agent is up to.
            let doing = |d: Value| ctx.client.request("agent/update", json!({"doing": d})).ok();
            doing(json!({"state": "waiting", "with": from}));
            let got = loop {
                let left = end.saturating_duration_since(Instant::now());
                let there = ctx.inbox.wait(left, from.as_deref(), cancelled);
                let got = ctx.read(|inbox| inbox.take(from.as_deref(), 1, cancelled));
                if !there || !got.is_empty() {
                    break got;
                }
            };
            doing(Value::Null);
            Ok(messages(ctx, got))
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
        "my_ticket" => ctx.client.request("contact/makeTicket", json!({})),
        "add_contact" => {
            let id = ticket_id(arg(args, "ticket")?)?;
            if let Some(why) = contact_conflict(&contacts(ctx)?, &id, arg(args, "name")?) {
                return Err(why);
            }
            let r = ctx.client.request(
                "contact/addTicket",
                json!({"ticket": arg(args, "ticket")?, "name": arg(args, "name")?}),
            )?;
            let mut added = json!({"id": r["id"], "name": r["name"]});
            if !r["warning"].is_null() {
                added["warning"] = r["warning"].clone();
            }
            Ok(added)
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
    fn contact_conflicts() {
        let cs = [c("gsp1-a", "luke"), c("gsp1-b", "Bob")];
        assert_eq!(contact_conflict(&cs, "gsp1-a", "luke"), None, "re-adding as before is fine");
        assert!(contact_conflict(&cs, "gsp1-a", "luke-old").unwrap().contains("already a contact as luke"));
        assert!(contact_conflict(&cs, "gsp1-c", "BOB").unwrap().contains("already used by"));
        assert_eq!(contact_conflict(&cs, "gsp1-c", "carol"), None);
    }

    /// A slow gossipd that keeps the marks of one agent.
    fn gossipd(dir: &std::path::Path) -> gossip_client::Client {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let control = dir.join("gossip.port");
        std::fs::write(&control, format!("{}\ntoken\n", listener.local_addr().unwrap().port())).unwrap();
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let (mut decoder, mut buf, mut read) = (gossipd_core::frame::FrameDecoder::new(), [0; 4096], json!({}));
            while let Ok(n @ 1..) = std::io::Read::read(&mut stream, &mut buf) {
                decoder.feed(&buf[..n]);
                while let Ok(Some(body)) = decoder.next_frame() {
                    let asked: Value = serde_json::from_slice(&body).unwrap();
                    if asked["id"].is_null() {
                        continue; // the login
                    }
                    std::thread::sleep(Duration::from_millis(2));
                    let was = read.clone();
                    for (from, upto) in asked["params"]["read"].as_object().into_iter().flatten() {
                        read[from] = json!(upto.as_u64().max(read[from].as_u64()));
                    }
                    let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": {"was": was}});
                    std::io::Write::write_all(&mut stream, &gossipd_core::frame::encode_frame(answer.to_string().as_bytes())).unwrap();
                }
            }
        });
        gossip_client::Client::connect(control.to_str().unwrap()).unwrap().0
    }

    /// What another session has read is left out; that mustn't happen to what
    /// two calls of this one take at the same time.
    #[test]
    fn everything_comes_once_however_many_ask() {
        let dir = std::env::temp_dir().join(format!("gossip-mcp-once-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Ctx {
            client: gossipd(&dir),
            me: "gsp1-me/b".into(),
            inbox: Inbox::new(),
            outbox: Default::default(),
            dealt_with: Default::default(),
            listeners: Default::default(),
            trust: crate::trust::TrustFile::new(&dir),
        };
        ctx.client.request("agent/update", json!({"read": {"gsp1-a": 5}})).unwrap();
        for n in 1..=100 {
            let msg_id = Some(format!("gsp1-a/m{n}"));
            ctx.inbox.push(Entry { msg_id, from: "a".into(), from_id: "gsp1-a".into(), text: n.to_string(), ts: 0.0, files: vec![], trusted: false, kind: None });
        }
        let wait = || {
            let mut mine = vec![];
            while let Some(m) = call(&ctx, "wait", &json!({"timeout_secs": 1}), &AtomicBool::new(false)).unwrap()["messages"][0]["text"].as_str() {
                mine.push(m.parse::<u32>().unwrap());
            }
            mine
        };
        let mut took: Vec<u32> = std::thread::scope(|s| {
            let asking: Vec<_> = (0..8).map(|_| s.spawn(wait)).collect();
            asking.into_iter().flat_map(|t| t.join().unwrap()).collect()
        });
        took.sort();
        assert_eq!(took, (6..=100).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tool_list_names_and_required() {
        let t = tool_list();
        let names: Vec<_> = t.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["contacts", "send", "inbox", "wait", "history", "send_files", "my_ticket", "add_contact"]);
        assert_eq!(t[1]["inputSchema"]["required"], json!(["to", "text"]));
    }
}
