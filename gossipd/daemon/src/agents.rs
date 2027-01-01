//! The person's agents. They share the account: a connection that logs in as
//! an agent writes under its name, and may only do and hear what concerns it.
//! Anyone in a conversation has an address: `gsp1-…` is the person, and
//! `gsp1-…/claude` an agent of theirs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gossipd_core::log::{agent_name_ok, LogEntry};
use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::groups;
use crate::state::{msg_id, now_ts, Shared};
use crate::store::{Contact, Store, View};
use crate::sync::{PeerInfo, WireMsg};

/// The account of an address, and the agent's name ("" for the person).
pub fn split(address: &str) -> (&str, &str) {
    address.split_once('/').unwrap_or((address, ""))
}

pub fn address(account: &str, agent: &str) -> String {
    if agent.is_empty() { account.to_string() } else { format!("{account}/{agent}") }
}

/// What an agent may ask for. The rest is the person's: reading other chats,
/// removing contacts, settings, stopping gossip.
pub fn may(method: &str) -> bool {
    matches!(
        method,
        "init" | "identity/get" | "status" | "agent/update" | "client/gone" | "msg/send" | "msg/history"
            | "msg/unread" | "blob/send" | "contact/list" | "contact/addTicket" | "contact/makeTicket"
    )
}

/// A session of one of our agents that is connected now.
#[derive(Clone, Default)]
pub struct Live {
    pub agent: String,
    pub since: f64,
    /// `{"state": "waiting", "with": address}`, or null.
    pub doing: Value,
    /// It is told of new messages, even when it does nothing.
    pub listening: bool,
    /// The process of Claude Code it runs in.
    pub claude: Option<u64>,
}

impl Live {
    /// Whether it would take in at once what `from` writes to it.
    pub fn listens(&self, from: &str) -> bool {
        let with = &self.doing["with"];
        self.listening || !self.doing.is_null() && (with.is_null() || with == from)
    }
}

/// How far an agent of ours has read what one address wrote to it, and when
/// it got there (0 if that was before it began to say so).
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Read {
    pub upto: u64,
    pub ts: f64,
}

/// What an agent says about itself. `folder` stays on this computer.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    pub about: String,
    pub program: String,
    pub folder: String,
}

/// What a contact tells us about an agent of theirs.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theirs {
    pub name: String,
    pub about: String,
    pub program: String,
    pub online: bool,
}

/// Most agents we remember of one contact, and the longest thing they may say
/// about one: contacts choose both.
const MOST_AGENTS: usize = 64;
/// Those who wrote to us are remembered beyond that, or nobody would see what
/// they wrote. Each costs its person a message.
const MOST_WRITERS: usize = 1000;
const MOST_CHARS: usize = 200;

fn short(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MOST_CHARS).collect()
}

impl About {
    /// This, with what `params` has to add.
    fn with(mut self, params: &Value) -> Self {
        for (key, field) in [("about", &mut self.about), ("program", &mut self.program), ("folder", &mut self.folder)] {
            if let Some(s) = params[key].as_str() {
                *field = short(s);
            }
        }
        self
    }
}

fn about(store: &Store, agent: &str) -> About {
    let row = store.agents().into_iter().find(|a| a.name == agent);
    row.and_then(|a| serde_json::from_str(&a.info).ok()).unwrap_or_default()
}

fn reads_key(agent: &str) -> String {
    format!("read-by:{agent}")
}

/// How far `agent` has read, by who wrote. `None` if it has never said.
pub fn reads(store: &Store, agent: &str) -> Option<HashMap<String, Read>> {
    serde_json::from_str(&store.meta_get(&reads_key(agent))?).ok()
}

/// `agent` has read this far. How far it had before, for each of them.
fn has_read(store: &Store, agent: &str, said: &serde_json::Map<String, Value>) -> HashMap<String, u64> {
    let known = reads(store, agent);
    let ts = if known.is_some() { now_ts() } else { 0.0 };
    let mut all = known.unwrap_or_default();
    let was = said.keys().filter_map(|from| Some((from.clone(), all.get(from)?.upto))).collect();
    for (from, upto) in said {
        let Some(upto) = upto.as_u64() else { continue };
        if all.get(from).is_none_or(|r| r.upto < upto) {
            all.insert(from.clone(), Read { upto, ts });
        }
    }
    store.meta_set(&reads_key(agent), &serde_json::to_string(&all).unwrap_or_default());
    was
}

/// Whose messages `agent` may read, and how far it has read them.
fn writers(shared: &Shared, store: &Store, agent: &str, reads: &HashMap<String, Read>) -> Vec<([u8; 32], String, u64)> {
    let (me, groups) = (address(&shared.my_id, agent), groups::all(store));
    let known: HashSet<[u8; 32]> = store.contacts().iter().map(|c| c.master_pub).chain([shared.my_master]).collect();
    let mut all = store.writers_to(&shared.my_master, agent);
    all.retain(|(author, _)| known.contains(author));
    let all = all.into_iter().filter_map(|(author, by)| {
        let from = address(&account_of(&author), &by);
        let upto = reads.get(&from).map_or(0, |r| r.upto);
        (!groups::keep_apart(&groups, &shared.my_id, &me, &from)).then_some((author, by, upto))
    });
    all.collect()
}

/// How many messages `agent` could read and has not. `None` if it doesn't say
/// what it reads.
pub fn behind(shared: &Shared, store: &Store, agent: &str) -> Option<u64> {
    let writers = writers(shared, store, agent, &reads(store, agent)?);
    Some(writers.iter().map(|w| store.told_since(&shared.my_master, agent, w)).sum())
}

/// Most messages an agent is given at once, the newest.
const MOST_UNREAD: usize = 1000;

/// These messages. An agent that never said what it read has read as far as
/// `since` says, or else everything until now.
pub fn unread(shared: &Shared, store: &Store, agent: &str, since: &Value) -> Vec<LogEntry> {
    let begin = || {
        let upto_now = || {
            let all = store.writers_to(&shared.my_master, agent).into_iter();
            all.map(|(author, by)| (address(&account_of(&author), &by), json!(store.frontier(&author, &shared.my_master)))).collect()
        };
        has_read(store, agent, &since.as_object().cloned().unwrap_or_else(upto_now));
        reads(store, agent).unwrap_or_default()
    };
    let reads = reads(store, agent).unwrap_or_else(begin);
    store.told(&shared.my_master, agent, &writers(shared, store, agent, &reads), MOST_UNREAD)
}

fn their_key(contact_id: &str) -> String {
    format!("agents:{contact_id}")
}

pub fn theirs(store: &Store, contact_id: &str) -> Vec<Theirs> {
    store.meta_get(&their_key(contact_id)).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// `client` works for our agent `name` from now on.
pub fn joined(shared: &Arc<Shared>, client: u64, name: &str, params: &Value) {
    let live = Live { agent: name.to_string(), since: now_ts(), claude: params["claude"].as_u64(), ..Default::default() };
    shared.agents.lock().unwrap().insert(client, live);
    update(shared, client, params);
}

/// An agent tells more about itself, what it is doing, or how far it has read;
/// how far it had read before is the answer to that.
pub fn update(shared: &Arc<Shared>, client: u64, params: &Value) -> HashMap<String, u64> {
    let name = {
        let mut live = shared.agents.lock().unwrap();
        let Some(l) = live.get_mut(&client) else { return HashMap::new() };
        if let Some(doing) = params.get("doing") {
            l.doing = doing.clone();
        }
        if let Some(on) = params["listening"].as_bool() {
            l.listening = on;
        }
        l.agent.clone()
    };
    let was = {
        let store = shared.store.lock().unwrap();
        let info = about(&store, &name).with(params);
        store.agent_set(&name, &serde_json::to_string(&info).unwrap_or_default(), now_ts());
        params["read"].as_object().map(|said| has_read(&store, &name, said)).unwrap_or_default()
    };
    changed(shared, &name);
    was
}

/// `client` has disconnected.
pub fn left(shared: &Arc<Shared>, client: u64) {
    let Some(l) = shared.agents.lock().unwrap().remove(&client) else { return };
    {
        let store = shared.store.lock().unwrap();
        let info = serde_json::to_string(&about(&store, &l.agent)).unwrap_or_default();
        store.agent_set(&l.agent, &info, now_ts());
    }
    changed(shared, &l.agent);
}

/// Tell the apps, and any contact who is told something new.
fn changed(shared: &Arc<Shared>, agent: &str) {
    shared.notifier.notify("contact/changed", json!({"id": address(&shared.my_id, agent)}));
    crate::sessions::changed(shared);
    tell_contacts(shared);
}

pub fn tell_contacts(shared: &Arc<Shared>) {
    {
        let mut told = shared.told.lock().unwrap();
        let list = ours(shared);
        if *told == list {
            return;
        }
        *told = list;
    }
    let links: Vec<_> = shared.conns.lock().unwrap().clone().into_iter().collect();
    for (_, conn) in links.into_iter().filter(|(id, _)| shared.knows_agents(id)) {
        tokio::spawn(tell(shared.clone(), conn));
    }
}

/// Send our agents over this link, and again if they change meanwhile. One list
/// at a time: an older one that arrived after a newer one would stay.
async fn tell(shared: Arc<Shared>, conn: Connection) {
    let link = conn.stable_id();
    {
        let mut telling = shared.telling.lock().unwrap();
        if let Some(again) = telling.get_mut(&link) {
            *again = true;
            return;
        }
        telling.insert(link, false);
    }
    loop {
        let list = ours(&shared);
        let taken_in = async {
            let (mut send, mut recv) = conn.open_bi().await.ok()?;
            crate::sync::write_msg(&mut send, &WireMsg::Agents { list }).await.ok()?;
            send.finish().ok()?;
            // They close their end once they are done with it.
            recv.read_to_end(64).await.ok()
        };
        tokio::time::timeout(Duration::from_secs(10), taken_in).await.ok();
        let mut telling = shared.telling.lock().unwrap();
        // With the next link they are told anyway.
        if telling.get(&link) != Some(&true) || conn.close_reason().is_some() {
            telling.remove(&link);
            return;
        }
        telling.insert(link, false);
    }
}

/// Our agents, as contacts get to see them.
pub fn ours(shared: &Shared) -> Vec<Theirs> {
    let online: Vec<String> = shared.agents.lock().unwrap().values().map(|l| l.agent.clone()).collect();
    let store = shared.store.lock().unwrap();
    let rows = store.agents().into_iter().map(|a| {
        let info: About = serde_json::from_str(&a.info).unwrap_or_default();
        Theirs { online: online.contains(&a.name), name: a.name, about: info.about, program: info.program }
    });
    let mut rows: Vec<Theirs> = rows.collect();
    rows.sort_by_key(|a| !a.online);
    rows.truncate(MOST_AGENTS);
    rows
}

/// `peer` told us which agents they have. Others we have talked to are gone,
/// but what was said is not.
pub fn told(shared: &Shared, peer: &PeerInfo, list: Vec<Theirs>) {
    let mut list: Vec<Theirs> = list
        .into_iter()
        .filter(|a| agent_name_ok(&a.name))
        .take(MOST_AGENTS)
        .map(|a| Theirs { about: short(&a.about), program: short(&a.program), ..a })
        .collect();
    let (known, talked) = {
        let store = shared.store.lock().unwrap();
        (theirs(&store, &peer.id), store.agents_of(&shared.my_master, &peer.master))
    };
    for name in talked.into_iter().take(MOST_WRITERS) {
        if !list.iter().any(|a| a.name == name) {
            let was = known.iter().find(|a| a.name == name).cloned().unwrap_or_default();
            list.push(Theirs { name, online: false, ..was });
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list.dedup_by(|a, b| a.name == b.name);
    remember(shared, &peer.id, &list);
}

/// `agent` of `peer` wrote to us, so it exists.
pub fn met(shared: &Shared, peer: &PeerInfo, agent: &str) {
    let mut list = theirs(&shared.store.lock().unwrap(), &peer.id);
    if agent.is_empty() || list.len() >= MOST_WRITERS || list.iter().any(|a| a.name == agent) {
        return;
    }
    list.push(Theirs { name: agent.to_string(), online: true, ..Default::default() });
    list.sort_by(|a, b| a.name.cmp(&b.name));
    remember(shared, &peer.id, &list);
}

fn remember(shared: &Shared, contact_id: &str, list: &[Theirs]) {
    let new = serde_json::to_string(list).unwrap_or_default();
    {
        let store = shared.store.lock().unwrap();
        // Removed meanwhile: keep nothing about them.
        if store.contact(contact_id).is_none() || store.meta_get(&their_key(contact_id)).as_deref() == Some(&new) {
            return;
        }
        store.meta_set(&their_key(contact_id), &new);
    }
    shared.notifier.notify("contact/changed", json!({"id": contact_id}));
}

/// The two addresses of a message. One for an agent we don't have is for the
/// person, who would otherwise never see it.
pub fn parties(shared: &Shared, store: &Store, contact_id: &str, mine: bool, by: &str, to: &str) -> (String, String) {
    if mine {
        (address(&shared.my_id, by), address(contact_id, to))
    } else {
        let to = if store.has_agent(to) { to } else { "" };
        (address(contact_id, by), address(&shared.my_id, to))
    }
}

/// The same, for number `seq` of what we sent `contact_id` or they sent us.
pub fn parties_of(shared: &Shared, contact_id: &str, mine: bool, seq: Option<u64>) -> (String, String) {
    let store = shared.store.lock().unwrap();
    let labels = store.contact(contact_id).zip(seq).and_then(|(c, seq)| {
        let (author, recipient) = if mine { (shared.my_master, c.master_pub) } else { (c.master_pub, shared.my_master) };
        store.labels(&author, &recipient, seq)
    });
    let (by, to) = labels.unwrap_or_default();
    parties(shared, &store, contact_id, mine, &by, &to)
}

/// What the person calls `address`.
pub fn name_of(shared: &Shared, store: &Store, address: &str) -> String {
    let (account, agent) = split(address);
    if account == shared.my_id {
        return if agent.is_empty() { store.meta_get("display_name").unwrap_or_default() } else { agent.to_string() };
    }
    // Removed since: enough of the id to tell them apart.
    let person = store.contact(account).map_or_else(|| account.chars().take(12).collect::<String>() + "\u{2026}", |c| c.name);
    self::address(&person, agent)
}

/// Whose key this is. Not looked up: they may have been removed since.
fn account_of(master: &[u8; 32]) -> String {
    ed25519_dalek::VerifyingKey::from_bytes(master).map(|key| gossipd_core::identity::node_id(&key)).unwrap_or_default()
}

/// A message as every client gets it. `key` is unique, unlike `id`, which
/// only is so between two accounts in one direction.
pub fn message(shared: &Shared, store: &Store, e: &LogEntry) -> Value {
    let mine = e.author == shared.my_master;
    let other = account_of(if mine { &e.recipient } else { &e.author });
    let (from, to) = parties(shared, store, &other, mine, &e.by, &e.to);
    let held = groups::apart(store, &shared.my_id, &from, &to) && store.held(e);
    let mut msg = json!({
        "id": msg_id(e.seq),
        "key": format!("{}>{}:{}", split(&from).0, split(&to).0, e.seq),
        "from-name": name_of(shared, store, &from),
        "to-name": name_of(shared, store, &to),
        "from": from,
        "to": to,
        "kind": e.kind,
        "body": crate::blob::declined_text(e).unwrap_or_else(|| e.body.clone()),
        "ts": e.ts.clamp(0.0, now_ts()),
    });
    if held {
        msg["held"] = json!(true);
    }
    msg
}

/// Author, recipient and number of the message with this `key`; see `message`.
/// Also when it is with someone who has been removed since.
pub fn by_key(shared: &Shared, key: &str) -> Option<([u8; 32], [u8; 32], u64)> {
    let (from, rest) = key.split_once('>')?;
    let (to, seq) = rest.split_once(':')?;
    let account = |id| Some(overheard(shared, "", id)?.peer);
    Some((account(from)?, account(to)?, seq.parse().ok()?))
}

/// The message with this `key`, if it is about a file.
pub fn file(shared: &Shared, store: &Store, key: &str) -> Option<LogEntry> {
    let (author, recipient, seq) = by_key(shared, key)?;
    store.entry(&author, &recipient, seq).filter(|e| e.kind == "file")
}

/// Whom the client that is `me` ("" for the person) may see at `address`, and
/// how: the messages, the contact (none for our own account).
pub fn view<'a>(shared: &Shared, store: &Store, me: &'a str, address: &'a str) -> Option<(View<'a>, Option<Contact>)> {
    let (account, agent) = split(address);
    if !me.is_empty() && groups::apart(store, &shared.my_id, &self::address(&shared.my_id, me), address) {
        return None;
    }
    if account == shared.my_id {
        let itself = me == agent;
        return (!itself).then_some((View { ours: me, peer: shared.my_master, theirs: agent }, None));
    }
    let contact = store.contact(account)?;
    Some((View { ours: me, peer: contact.master_pub, theirs: agent }, Some(contact)))
}

/// What `ours`, an agent of the person who asks, and `address` said to each
/// other. Also when that is no contact any more.
pub fn overheard<'a>(shared: &Shared, ours: &'a str, address: &'a str) -> Option<View<'a>> {
    let (account, theirs) = split(address);
    let peer = if account == shared.my_id { shared.my_master } else { gossipd_core::identity::parse_node_id(account)?.to_bytes() };
    Some(View { ours, peer, theirs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(split("gsp1-a"), ("gsp1-a", ""));
        assert_eq!(split("gsp1-a/claude"), ("gsp1-a", "claude"));
        for a in ["gsp1-a", "gsp1-a/claude"] {
            let (account, agent) = split(a);
            assert_eq!(address(account, agent), a);
        }
    }

    #[test]
    fn agents_may_not_act_as_the_person() {
        for method in ["group/list", "group/set", "look/set", "msg/recent", "msg/markRead", "contact/remove", "file/respond", "file/list", "file/recent", "transfer/list", "transfer/pause", "transfer/resume", "transfer/stop", "shutdown",
                       "profile/export", "profile/import", "identity/setName", "config/setDownloadsDir",
                       "config/setFilePolicy", "config/setContactFilePolicy", "peer/disconnect", "doc/list", "made/up"] {
            assert!(!may(method), "{method}");
        }
    }

    #[test]
    fn what_is_said_about_agents_is_kept_short() {
        let a = About::default().with(&json!({"about": "x".repeat(5000), "program": "Claude\n\u{1b}[2J Code"}));
        assert_eq!((a.about.len(), a.program.as_str()), (MOST_CHARS, "Claude[2J Code"));
        assert_eq!(a.clone().with(&json!({"folder": "/x"})).program, a.program);
    }
}
