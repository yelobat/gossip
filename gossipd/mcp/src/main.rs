//! gossip-mcp: let a running agent session write through its person's gossip
//! account, under its own name.
//! See README.md.

mod config;
mod inbox;
mod mcp;
mod outbox;
mod seen;
mod tools;
mod trust;

use std::sync::mpsc::Receiver;
use std::sync::Arc;

use gossip_client::{Client, Notification};
use serde_json::json;

use crate::config::{Command, Config};
use crate::inbox::{cap, Entry, Inbox};
use crate::mcp::Out;
use crate::seen::{seq_of, Seen};
use crate::tools::Ctx;

/// Log to stderr. Not `eprintln!`: that panics once the session that reads
/// our stderr is gone.
fn log(msg: impl std::fmt::Display) {
    use std::io::Write;
    writeln!(std::io::stderr(), "gossip-mcp: {msg}").ok();
}

fn fatal(msg: &str) -> ! {
    log(msg);
    std::process::exit(1);
}

/// How long a daemon we started outlives its last client (so a restart can
/// reattach) before it shuts down and everyone shows offline.
const IDLE_EXIT_MS: &str = "1500";

/// Join the person's account, starting its daemon if it isn't running. One we
/// start stops by itself once nothing is attached (GOSSIPD_IDLE_EXIT_MS), so no
/// session ever has to decide whether it may stop a daemon others use.
fn start(cfg: &Config) -> Result<(Client, Receiver<Notification>, String), String> {
    // Asked for a ticket, it is only a way in, and not an agent at work.
    let unlisted = cfg.command == Command::PrintTicket;
    let dir = if unlisted { cfg.data_dir.clone().into() } else { cfg.agent_dir() };
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let control = format!("{}/gossip.port", cfg.data_dir);
    let inherit = std::process::Stdio::inherit;
    let (client, notes) = Client::connect_or_spawn_logging(&control, &cfg.daemon_cmd, Some(&cfg.name), inherit)
        .map_err(|e| format!("cannot reach or start daemon {:?}: {e}", cfg.daemon_cmd[0]))?;
    let folder = std::env::current_dir().unwrap_or_default();
    let mut params = json!({"data-dir": cfg.data_dir, "folder": folder.to_string_lossy(), "unlisted": unlisted});
    if !cfg.about.is_empty() {
        params["about"] = json!(cfg.about);
    }
    if !cfg.transport_json().is_null() {
        params["transport"] = cfg.transport_json();
    }
    let me = client.request("init", params)?;
    warn_ignored_transport(cfg, &client);
    Ok((client, notes, me["node-id"].as_str().unwrap_or_default().to_string()))
}

/// `init` on a daemon that is already up keeps its transport, so flags given
/// to a later session would silently do nothing. Say so.
fn warn_ignored_transport(cfg: &Config, client: &Client) {
    if cfg.transport_json().is_null() {
        return;
    }
    let Ok(st) = client.request("status", json!({})) else { return };
    let mut differ = Vec::new();
    let relays_on = !st["relay"].as_str().unwrap_or("").starts_with("disabled");
    if relays_on != !cfg.relays.is_empty() {
        differ.push("relay");
    }
    if (st["tor"] != "off") != cfg.tor {
        differ.push("tor");
    }
    if st["advertised-addrs"] != json!(cfg.advertise) {
        differ.push("advertise");
    }
    if !differ.is_empty() {
        log(format!(
            "gossip is already running with different {} settings; \
             they apply once every app and agent that uses it has exited",
            differ.join("/")
        ));
    }
}

pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Show a message to the session: inbox now, channel push now or later.
fn chat_entry(from: String, from_id: String, msg_id: &str, body: &str, ts: f64, trusted: bool) -> Entry {
    Entry {
        trusted,
        kind: None,
        // Daemon ids repeat across contacts (per-pair sequence numbers).
        msg_id: Some(format!("{from_id}/{msg_id}")),
        from,
        from_id,
        text: cap(body),
        ts,
        files: vec![],
        pushed: true,
    }
}

fn push_channel(out: &Out, e: &Entry) {
    let id = e.msg_id.clone().unwrap_or_default();
    let trusted = if e.trusted { "true" } else { "false" };
    if let Some(kind) = &e.kind {
        // From gossip itself (a failed transfer, trust ending), or about what
        // a contact wants.
        let mut meta = vec![("from", e.from.as_str()), ("kind", kind)];
        if !e.from_id.is_empty() {
            meta.extend([("from_id", e.from_id.as_str()), ("trusted", trusted)]);
        }
        out.channel(&e.text, &meta);
    } else if e.files.is_empty() {
        out.channel(
            &e.text,
            &[("from", &e.from), ("from_id", &e.from_id), ("msg_id", &id), ("trusted", trusted)],
        );
    } else {
        out.channel(
            &format!("sent you files: {}", e.files.join(", ")),
            &[("from", &e.from), ("from_id", &e.from_id), ("kind", "files"), ("trusted", trusted)],
        );
    }
}

/// A note from gossip itself to the session (channel + inbox).
fn note(ctx: &Ctx, out: &Out, kind: &str, text: String) {
    let e = Entry {
        msg_id: None,
        from: "gossip".into(),
        from_id: String::new(),
        text,
        ts: now(),
        files: vec![],
        pushed: true,
        trusted: false,
        kind: Some(kind.into()),
    };
    push_channel(out, &e);
    ctx.inbox.push(e);
}

/// Who the local user trusts right now, and noticing when that ends.
struct TrustWatch {
    file: trust::TrustFile,
    agent: String,
    /// The local user themselves.
    owner: String,
    /// Grants active at the last check, to tell when one ends.
    active: std::sync::Mutex<std::collections::HashMap<String, trust::Grant>>,
}

impl TrustWatch {
    fn new(cfg: &Config, owner: &str) -> Self {
        let file = trust::TrustFile::new(&cfg.agent_dir());
        let now = now();
        let active = file.load().into_iter().filter(|(_, g)| now < g.until).collect();
        Self { file, agent: cfg.name.clone(), owner: owner.into(), active: std::sync::Mutex::new(active) }
    }

    fn trusted(&self, id: &str, msg_ts: f64) -> bool {
        id == self.owner || trust::is_trusted(&self.file.load(), id, msg_ts, now())
    }

    /// Whether this is a trusted contact dropping its own trust.
    fn drops_trust(&self, id: &str, trusted: bool, body: &str) -> bool {
        trusted && id != self.owner && is_self_revoke(body)
    }

    /// Grants that ended since the last check: (id, name, reason). An
    /// unreadable file (a half-saved edit) proves nothing ended: messages
    /// meanwhile count as untrusted (fail closed), but nobody is told
    /// "revoked" for a blip.
    fn ended(&self) -> Vec<(String, String, &'static str)> {
        let now = now();
        let Ok(current) = self.file.try_load() else {
            return Vec::new();
        };
        let mut active = self.active.lock().unwrap();
        let mut out = Vec::new();
        for (id, g) in active.iter() {
            match current.get(id) {
                None => out.push((id.clone(), g.name.clone(), "revoked")),
                Some(c) if now >= c.until => out.push((id.clone(), g.name.clone(), "expired")),
                Some(_) => {}
            }
        }
        *active = current.into_iter().filter(|(_, g)| now < g.until).collect();
        out
    }


    /// Tell the session and the contact about every grant that ended.
    fn announce(&self, ctx: &Ctx, out: &Out) {
        for (id, name, why) in self.ended() {
            let name = trust::printable(&name);
            note(ctx, out, "trust_ended", format!("trust for {name} ended: {why}"));
            let body = format!("Your trust with {} ended ({why}).", self.agent);
            ctx.client.request("msg/send", json!({"to": id, "kind": "chat", "body": body})).ok();
        }
    }
}

/// End the trust in contacts who were removed, wherever that was done, and
/// also if they have been added again since.
fn drop_removed(file: &trust::TrustFile, client: &Client) {
    let grants = file.load();
    if grants.is_empty() {
        return;
    }
    let Ok(list) = client.request("contact/list", json!({})) else { return };
    let Some(rows) = list.as_array() else { return };
    let account = |id: &str| id.split('/').next().unwrap_or_default().to_string();
    for (id, grant) in grants {
        // Our own agents have no row for their account, only their own.
        let row = rows.iter().find(|c| c["id"].as_str().is_some_and(|c| account(c) == account(&id)));
        if row.is_none_or(|c| c["added"].as_f64().is_some_and(|added| added > grant.since)) {
            file.revoke(&id).ok();
        }
    }
}

/// Drop a contact's trust at its own request. If that can't be saved, the
/// contact must not believe it worked: tell it (and return the error).
fn self_revoke(ctx: &Ctx, watch: &TrustWatch, id: &str) -> Result<(), String> {
    watch.file.revoke(id).map(|_| ()).map_err(|e| {
        let body = format!(
            "Your request to revoke your trust with {} could not be saved ({e}). It is still in effect; ask its owner to revoke it.",
            watch.agent
        );
        ctx.client.request("msg/send", json!({"to": id, "kind": "chat", "body": body})).ok();
        e
    })
}

/// Exactly what a trusted contact sends to drop its own trust.
fn is_self_revoke(body: &str) -> bool {
    body.trim().eq_ignore_ascii_case("revoke my trust")
}

/// Chat messages from contacts newer than what `seen` recorded, oldest
/// first, marking them seen. A brand-new agent records the current state
/// instead of replaying old history.
fn catch_up(ctx: &Ctx, seen: &Seen, watch: &TrustWatch) -> Vec<Entry> {
    let fresh = !seen.known();
    let contacts = ctx.client.request("contact/list", json!({})).unwrap_or_default();
    let mut backlog = Vec::new();
    for c in contacts.as_array().into_iter().flatten() {
        let (id, name) = (c["id"].as_str().unwrap_or_default(), c["name"].as_str().unwrap_or_default());
        let history = ctx
            .client
            .request("msg/history", json!({"peer-id": id, "limit": 1000}))
            .unwrap_or_default();
        for m in history.as_array().into_iter().flatten() {
            let msg_id = m["id"].as_str().unwrap_or_default();
            if m["from"] != id || m["kind"] != "chat" {
                continue;
            }
            let Some(seq) = seq_of(msg_id) else { continue };
            if seen.mark(id, seq) && !fresh {
                let body = m["body"].as_str().unwrap_or_default();
                let ts = m["ts"].as_f64().unwrap_or(0.0);
                let trusted = watch.trusted(id, ts);
                if watch.drops_trust(id, trusted, body) {
                    // Success is announced by the trust check; failure too.
                    if let Err(e) = self_revoke(ctx, watch, id) {
                        backlog.push(Entry {
                            kind: Some("trust_ended".into()),
                            from: "gossip".into(),
                            from_id: String::new(),
                            text: format!("could not revoke trust for {} as they asked: {e}", trust::printable(name)),
                            ..chat_entry(String::new(), String::new(), "", "", now(), false)
                        });
                    }
                    continue;
                }
                backlog.push(chat_entry(name.into(), id.into(), msg_id, body, ts, trusted));
            }
        }
    }
    seen.touch();
    backlog
}

/// A contact's name, or its id if it has none.
fn name_of(ctx: &Ctx, id: &str) -> String {
    tools::contact_row(ctx, id)["name"].as_str().unwrap_or(id).to_string()
}

/// Daemon notifications → inbox entries + channel pushes.
fn pump(notes: Receiver<Notification>, ctx: Arc<Ctx>, seen: Arc<Seen>, watch: Arc<TrustWatch>, out: Out) {
    for n in notes {
        watch.announce(&ctx, &out);
        let p = &n.params;
        // We hear of what we send, too.
        let to_us = p["to"] == ctx.me;
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let (from, from_id) = (s("from-name"), s("from"));
        match n.method.as_str() {
            "msg/received" if to_us && p["kind"] == "chat" => {
                let msg_id = s("id");
                // Skip what catch-up already delivered.
                if seq_of(&msg_id).is_some_and(|seq| !seen.mark(&from_id, seq)) {
                    continue;
                }
                let (body, ts) = (s("body"), p["ts"].as_f64().unwrap_or(0.0));
                let trusted = watch.trusted(&from_id, ts);
                if watch.drops_trust(&from_id, trusted, &body) {
                    // Only ever drops access; not passed on as an instruction.
                    if let Err(e) = self_revoke(&ctx, &watch, &from_id) {
                        note(&ctx, &out, "trust_ended", format!(
                            "could not revoke trust for {} as they asked: {e}", trust::printable(&from)));
                    }
                    watch.announce(&ctx, &out);
                    continue;
                }
                let e = chat_entry(from, from_id, &msg_id, &body, ts, trusted);
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            "file/incoming" if to_us => {
                // The name is theirs to choose; quoted, it has no line breaks.
                let name: String = s("name").chars().take(200).collect();
                let e = Entry {
                    msg_id: None,
                    from,
                    from_id,
                    text: format!("wants to send you {name:?}; your local user has to accept it in gossip first"),
                    ts: now(),
                    files: vec![],
                    pushed: true,
                    trusted: false,
                    kind: Some("file_offered".into()),
                };
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            "file/received" if to_us => {
                let files: Vec<String> = p["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                let names: Vec<String> = files
                    .iter()
                    .map(|f| std::path::Path::new(f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into()))
                    .collect();
                let trusted = watch.trusted(&from_id, now());
                let left = match p["left-out"].as_array().map_or(0, |l| l.len()) {
                    0 => String::new(),
                    n => format!(" (unpacked, but {n} of what is in it could not be)"),
                };
                let e = Entry {
                    msg_id: None,
                    from,
                    from_id,
                    text: format!("sent you files: {}{left}", names.join(", ")),
                    ts: now(),
                    files,
                    pushed: true,
                    trusted,
                    kind: None,
                };
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            "msg/delivered" => {
                let to = s("to");
                let late = seq_of(&s("msg-id")).and_then(|seq| ctx.outbox.delivered(&to, seq));
                if let Some(n) = late {
                    let what = if n == 1 { "message that was".into() } else { format!("{n} messages that were") };
                    note(&ctx, &out, "delivered", format!("{} has now received the {what} queued", name_of(&ctx, &to)));
                }
            }
            "transfer/failed" => {
                // Otherwise the agent would believe its file arrived.
                let who = name_of(&ctx, &s("to"));
                note(&ctx, &out, "transfer_failed", format!("sending {} to {who} failed: {}", s("name"), s("error")));
            }
            _ => {}
        }
    }
    // The daemon went away (crashed or was killed). Every later request
    // would hang, so end the session.
    log("daemon exited; ending this session");
    std::process::exit(1);
}

/// `--print-ticket`: bring the account up and print its ticket. The daemon
/// stops by itself once nothing else is attached.
fn print_ticket(cfg: &Config, client: &Client) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while cfg.tor && client.request("status", json!({})).is_ok_and(|s| s["tor"] == "bootstrapping") {
        if std::time::Instant::now() > end {
            fatal("tor did not bootstrap within 120s");
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    match client.request("contact/makeTicket", json!({})) {
        Ok(t) => {
            if let Some(w) = t["warning"].as_str() {
                log(w);
            }
            println!("{}", t["ticket"].as_str().unwrap_or_default())
        }
        Err(e) => fatal(&e),
    }
}

/// `2026-11-29 09:15 UTC` for unix seconds (no date crate).
fn utc(ts: f64) -> String {
    let secs = ts.max(0.0) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

fn left(secs: f64) -> String {
    let m = (secs.max(0.0) / 60.0).round() as i64;
    match m {
        0..=59 => format!("{m}m left"),
        60..=2879 => format!("{}h{:02}m left", m / 60, m % 60),
        _ => format!("{}d left", m / 1440),
    }
}

/// `trust --list`: the file only, no daemon needed.
fn trust_list(cfg: &Config) {
    let grants = trust::TrustFile::new(&cfg.agent_dir())
        .try_load()
        .unwrap_or_else(|e| fatal(&format!("trust file is unreadable ({e}); nobody is trusted until it's fixed")));
    if grants.is_empty() {
        println!("nobody is trusted by {}", cfg.name);
    }
    let now = now();
    let mut rows: Vec<_> = grants.into_iter().collect();
    rows.sort_by(|a, b| a.1.until.total_cmp(&b.1.until));
    for (id, g) in rows {
        let state = if now < g.until { left(g.until - now) } else { "expired".into() };
        println!("{} ({id}) until {} ({state})", trust::printable(&g.name), utc(g.until));
    }
}

/// `trust <contact> --for <d>` (secs = Some) or `revoke <contact>` (None).
/// `client` is the account's daemon, or None if it isn't running: then only a
/// contact id works (names live in the daemon), and we never start the daemon
/// ourselves (it would go online with this shell's transport settings, e.g.
/// without Tor).
fn trust_cmd(cfg: &Config, client: Option<&Client>, query: &str, secs: Option<f64>) {
    let Some(client) = client else {
        if !query.starts_with("gsp1-") {
            fatal("gossip isn't running, so contact names can't be looked up; start it, or give the contact's id (gsp1-...)");
        }
        let label = trust::TrustFile::new(&cfg.agent_dir())
            .load()
            .get(query)
            .map_or_else(|| query.to_string(), |g| g.name.clone());
        return apply_trust(cfg, query, &label, secs);
    };
    let c = find_contact(client, query);
    // Trusted anew after they were removed, it starts now.
    drop_removed(&trust::TrustFile::new(&cfg.agent_dir()), client);
    apply_trust(cfg, &c.id, &c.name, secs);
}

/// Not a tool on purpose: a message could talk the agent into removing `luke`
/// and adding someone else as `luke`, for the local user to trust.
fn remove_cmd(cfg: &Config, client: Option<&Client>, query: &str) {
    let Some(client) = client else {
        fatal(&format!("gossip isn't running; start it, then remove {query}"));
    };
    let c = find_contact(client, query);
    // First, so whatever happens next no agent trusts them any more.
    let theirs = format!("{}/", c.id);
    let agents = std::fs::read_dir(cfg.agent_dir().with_file_name("")).into_iter().flatten().flatten();
    for trust in agents.map(|agent| trust::TrustFile::new(&agent.path())) {
        for id in trust.load().into_keys().filter(|id| *id == c.id || id.starts_with(&theirs)) {
            trust.revoke(&id).unwrap_or_else(|e| fatal(&e));
        }
    }
    client.request("contact/remove", json!({"id": c.id})).unwrap_or_else(|e| fatal(&e));
    println!("removed {} ({})", trust::printable(&c.name), c.id);
}

fn find_contact(client: &Client, query: &str) -> tools::Contact {
    let list = client.request("contact/list", json!({})).unwrap_or_else(|e| fatal(&e));
    let contacts: Vec<tools::Contact> = list
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| tools::Contact {
            id: c["id"].as_str().unwrap_or_default().into(),
            name: c["name"].as_str().unwrap_or_default().into(),
            online: c["online"].as_bool().unwrap_or(false),
        })
        .collect();
    tools::resolve_contact(&contacts, query).unwrap_or_else(|e| fatal(&e))
}

fn apply_trust(cfg: &Config, id: &str, name: &str, secs: Option<f64>) {
    let c = tools::Contact { id: id.to_string(), name: name.to_string(), online: false };
    let file = trust::TrustFile::new(&cfg.agent_dir());
    match secs {
        Some(secs) => {
            let g = file.grant(&c.id, &c.name, secs, now()).unwrap_or_else(|e| fatal(&e));
            println!("trusted {} ({}) until {} ({})", trust::printable(&c.name), c.id, utc(g.until), left(g.until - now()));
        }
        None => match file.revoke(&c.id).unwrap_or_else(|e| fatal(&e)) {
            true => println!("revoked {} ({})", trust::printable(&c.name), c.id),
            false => println!("{} was not trusted", trust::printable(&c.name)),
        },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return println!("{}", config::USAGE);
    }
    if args.iter().any(|a| a == "--version") {
        return println!("gossip-mcp {}", env!("CARGO_PKG_VERSION"));
    }
    let cfg = config::parse(&args, &|k| std::env::var(k).ok()).unwrap_or_else(|e| fatal(&e));
    if std::env::var_os("GOSSIPD_IDLE_EXIT_MS").is_none() {
        // Still single-threaded here; inherited by the daemon we may spawn.
        std::env::set_var("GOSSIPD_IDLE_EXIT_MS", IDLE_EXIT_MS);
    }
    if cfg.command == Command::TrustList {
        return trust_list(&cfg);
    }
    if matches!(cfg.command, Command::Trust { .. } | Command::Revoke { .. } | Command::Remove { .. }) {
        if !cfg.agent_dir().is_dir() {
            let known = std::fs::read_dir(cfg.agent_dir().with_file_name("")).into_iter().flatten().flatten();
            let known: Vec<String> = known.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            fatal(&format!(
                "no agent {} in {} (known: {}); check --name and --data-dir, or start the agent once first",
                cfg.name,
                cfg.data_dir,
                if known.is_empty() { "none".into() } else { known.join(", ") }
            ));
        }
        // Only ever attach to a running daemon; see trust_cmd.
        let control = format!("{}/gossip.port", cfg.data_dir);
        let client = Client::connect(&control).ok().map(|(c, _notes)| c);
        return match &cfg.command {
            Command::Trust { contact, secs } => trust_cmd(&cfg, client.as_ref(), contact, Some(*secs)),
            Command::Revoke { contact } => trust_cmd(&cfg, client.as_ref(), contact, None),
            Command::Remove { contact } => remove_cmd(&cfg, client.as_ref(), contact),
            _ => unreachable!(),
        };
    }
    let (client, notes, owner) = start(&cfg).unwrap_or_else(|e| fatal(&e));
    if cfg.command == Command::PrintTicket {
        return print_ticket(&cfg, &client);
    }
    let ctx = Arc::new(Ctx {
        client,
        me: format!("{owner}/{}", cfg.name),
        inbox: Inbox::new(),
        outbox: Default::default(),
        trust: trust::TrustFile::new(&cfg.agent_dir()),
    });
    let out = Out::new(Box::new(std::io::stdout()));
    let seen = Arc::new(Seen::load(cfg.agent_dir().join("seen.json")));
    // Before the pump starts, so its duplicate check covers the backlog.
    let watch = Arc::new(TrustWatch::new(&cfg, &owner));
    drop_removed(&watch.file, &ctx.client);
    let backlog = catch_up(&ctx, &seen, &watch);
    for e in &backlog {
        // Not pushed yet: that waits for the client's `initialized`.
        ctx.inbox.push(Entry { pushed: false, ..e.clone() });
    }
    {
        let (ctx, seen, watch, out) = (ctx.clone(), seen.clone(), watch.clone(), out.clone());
        std::thread::spawn(move || pump(notes, ctx, seen, watch, out));
    }
    {
        // Notice trust ending even when no message arrives.
        let every = std::env::var("GOSSIP_AGENT_TRUST_CHECK_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30u64)
            .max(1);
        let (ctx, watch, out) = (ctx.clone(), watch.clone(), out.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(every));
            drop_removed(&watch.file, &ctx.client);
            watch.announce(&ctx, &out);
        });
    }
    let call_ctx = ctx.clone();
    let (ready_out, ready_ctx, ready_watch) = (out.clone(), ctx.clone(), watch.clone());
    mcp::serve(
        std::io::stdin().lock(),
        out,
        tools::tool_list(),
        Arc::new(move |name, args| tools::call(&call_ctx, name, args)),
        Box::new(move |program| {
            if !program.is_empty() {
                ready_ctx.client.request("agent/update", json!({"program": program})).ok();
            }
            // Trust may have ended since the backlog was gathered.
            let backlog: Vec<Entry> = backlog
                .into_iter()
                .map(|mut e| {
                    e.trusted = ready_watch.trusted(&e.from_id, e.ts);
                    e
                })
                .collect();
            backlog.iter().for_each(|e| push_channel(&ready_out, e));
            let ids: Vec<String> = backlog.iter().filter_map(|e| e.msg_id.clone()).collect();
            ready_ctx.inbox.mark_pushed(&ids);
        }),
    );
    // stdin closed: the session is over. Exiting drops our control
    // connection. A daemon that nothing else uses then goes offline by itself
    // after the idle grace (the same happens if we're killed).
    std::process::exit(0); // even if a `wait` call is still blocked
}
