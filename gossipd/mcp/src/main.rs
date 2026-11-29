//! gossip-mcp: give a running agent session its own gossip identity.
//! See README.md.

mod config;
mod inbox;
mod mcp;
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

fn fatal(msg: &str) -> ! {
    eprintln!("gossip-mcp: {msg}");
    std::process::exit(1);
}

/// How long the agent's daemon outlives its last session (so a restart can
/// reattach) before it shuts down and the agent shows offline.
const IDLE_EXIT_MS: &str = "1500";

/// Reach (or start) this agent's daemon and bring its session up. The daemon
/// stops by itself once no session is attached (GOSSIPD_IDLE_EXIT_MS), so no
/// session ever has to decide whether it may stop a daemon others use.
fn start(cfg: &Config) -> Result<(Client, Receiver<Notification>), String> {
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("cannot create {}: {e}", cfg.data_dir))?;
    let control = format!("{}/gossip.port", cfg.data_dir);
    let (client, notes) = Client::connect_or_spawn(&control, &cfg.daemon_cmd)
        .map_err(|e| format!("cannot reach or start daemon {:?}: {e}", cfg.daemon_cmd[0]))?;
    client.request(
        "init",
        json!({"data-dir": cfg.data_dir, "display-name": cfg.name, "transport": cfg.transport_json()}),
    )?;
    // No human sits beside the agent to answer offers; senders are mutual contacts.
    client.request("config/setFilePolicy", json!({"default": "accept"}))?;
    warn_ignored_transport(cfg, &client);
    Ok((client, notes))
}

/// `init` on a daemon that is already up keeps its transport, so flags given
/// to a later session would silently do nothing. Say so.
fn warn_ignored_transport(cfg: &Config, client: &Client) {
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
        eprintln!(
            "gossip-mcp: this agent's daemon is already running with different {} settings; \
             they apply once every session of {} has exited",
            differ.join("/"),
            cfg.name
        );
    }
}

fn s_of(v: &serde_json::Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Show a message to the session: inbox now, channel push now or later.
fn chat_entry(from: String, from_id: String, msg_id: &str, body: &str, ts: f64) -> Entry {
    Entry {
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
    if e.from_id.is_empty() {
        // From gossip itself (e.g. a failed transfer), not from a contact.
        out.channel(&e.text, &[("from", &e.from), ("kind", "transfer_failed")]);
    } else if e.files.is_empty() {
        out.channel(&e.text, &[("from", &e.from), ("from_id", &e.from_id), ("msg_id", &id)]);
    } else {
        out.channel(
            &format!("sent you files: {}", e.files.join(", ")),
            &[("from", &e.from), ("from_id", &e.from_id), ("kind", "files")],
        );
    }
}

/// Chat messages from contacts newer than what `seen` recorded, oldest
/// first, marking them seen. A brand-new agent records the current state
/// instead of replaying old history.
fn catch_up(ctx: &Ctx, seen: &Seen) -> Vec<Entry> {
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
                backlog.push(chat_entry(name.into(), id.into(), msg_id, body, m["ts"].as_f64().unwrap_or(0.0)));
            }
        }
    }
    seen.touch();
    backlog
}

/// Daemon notifications → inbox entries + channel pushes.
fn pump(notes: Receiver<Notification>, ctx: Arc<Ctx>, seen: Arc<Seen>, out: Out) {
    for n in notes {
        let p = &n.params;
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let (from, from_id) = (s("from-name"), s("from"));
        match n.method.as_str() {
            "msg/received" if p["kind"] == "chat" => {
                let msg_id = s("id");
                // Skip what catch-up already delivered.
                if seq_of(&msg_id).is_some_and(|seq| !seen.mark(&from_id, seq)) {
                    continue;
                }
                let e = chat_entry(from, from_id, &msg_id, &s("body"), p["ts"].as_f64().unwrap_or(0.0));
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            "file/received" => {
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
                let e = Entry {
                    msg_id: None,
                    from,
                    from_id,
                    text: format!("sent you files: {}", names.join(", ")),
                    ts: now(),
                    files,
                    pushed: true,
                };
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            "transfer/failed" => {
                // Otherwise the agent would believe its file arrived.
                let to = s("to");
                let who = ctx
                    .client
                    .request("contact/list", json!({}))
                    .ok()
                    .and_then(|cs| {
                        cs.as_array()?.iter().find(|c| c["id"] == to.as_str()).map(|c| s_of(&c["name"]))
                    })
                    .unwrap_or(to);
                let e = Entry {
                    msg_id: None,
                    from: "gossip".into(),
                    from_id: String::new(),
                    text: format!("sending {} to {who} failed: {}", s("name"), s("error")),
                    ts: now(),
                    files: vec![],
                    pushed: true,
                };
                push_channel(&out, &e);
                ctx.inbox.push(e);
            }
            _ => {}
        }
    }
    // The daemon went away (crashed or was killed). Every later request
    // would hang, so end the session.
    eprintln!("gossip-mcp: daemon exited; ending this session");
    std::process::exit(1);
}

/// `--print-ticket`: bring the identity up and print its ticket. The daemon
/// stops by itself once nothing else is attached.
fn print_ticket(cfg: &Config, client: &Client, notes: &Receiver<Notification>) {
    // Wait only while this daemon's Tor is actually bootstrapping: one that
    // was already up either finished long ago (and won't announce it again)
    // or runs without Tor (already warned about in `start`).
    let tor_state = client.request("status", json!({})).map(|s| s["tor"].clone()).unwrap_or_default();
    if cfg.tor && tor_state == "bootstrapping" {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match notes.recv_timeout(left) {
                Ok(n) if n.method == "tor/status" && n.params["state"] == "done" => break,
                Ok(n) if n.method == "tor/status" && n.params["state"] == "failed" => {
                    fatal("tor failed to bootstrap")
                }
                Ok(_) => {}
                Err(_) => fatal("tor did not bootstrap within 120s"),
            }
        }
    }
    match client.request("contact/makeTicket", json!({})) {
        Ok(t) => println!("{}", t["ticket"].as_str().unwrap_or_default()),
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
    let grants = trust::TrustFile::new(std::path::Path::new(&cfg.data_dir)).load();
    if grants.is_empty() {
        println!("nobody is trusted by {}", cfg.name);
    }
    let now = now();
    let mut rows: Vec<_> = grants.into_iter().collect();
    rows.sort_by(|a, b| a.1.until.total_cmp(&b.1.until));
    for (id, g) in rows {
        let state = if now < g.until { left(g.until - now) } else { "expired".into() };
        println!("{} ({id}) until {} ({state})", g.name, utc(g.until));
    }
}

/// `trust <contact> --for <d>` (secs = Some) or `revoke <contact>` (None).
fn trust_cmd(cfg: &Config, client: &Client, query: &str, secs: Option<f64>) {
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
    let c = tools::resolve_contact(&contacts, query).unwrap_or_else(|e| fatal(&e));
    let file = trust::TrustFile::new(std::path::Path::new(&cfg.data_dir));
    match secs {
        Some(secs) => {
            let g = file.grant(&c.id, &c.name, secs, now()).unwrap_or_else(|e| fatal(&e));
            println!("trusted {} ({}) until {} ({})", c.name, c.id, utc(g.until), left(g.until - now()));
        }
        None => match file.revoke(&c.id).unwrap_or_else(|e| fatal(&e)) {
            true => println!("revoked {} ({})", c.name, c.id),
            false => println!("{} was not trusted", c.name),
        },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = config::parse(&args, &|k| std::env::var(k).ok()).unwrap_or_else(|e| fatal(&e));
    if std::env::var_os("GOSSIPD_IDLE_EXIT_MS").is_none() {
        // Still single-threaded here; inherited by the daemon we may spawn.
        std::env::set_var("GOSSIPD_IDLE_EXIT_MS", IDLE_EXIT_MS);
    }
    if cfg.command == Command::TrustList {
        return trust_list(&cfg);
    }
    let (client, notes) = start(&cfg).unwrap_or_else(|e| fatal(&e));
    match &cfg.command {
        Command::PrintTicket => return print_ticket(&cfg, &client, &notes),
        Command::Trust { contact, secs } => return trust_cmd(&cfg, &client, contact, Some(*secs)),
        Command::Revoke { contact } => return trust_cmd(&cfg, &client, contact, None),
        Command::Serve | Command::TrustList => {}
    }
    let ctx = Arc::new(Ctx { client, inbox: Inbox::new() });
    let out = Out::new(Box::new(std::io::stdout()));
    let seen = Arc::new(Seen::load(std::path::Path::new(&cfg.data_dir).join("mcp-seen.json")));
    // Before the pump starts, so its duplicate check covers the backlog.
    let backlog = catch_up(&ctx, &seen);
    for e in &backlog {
        // Not pushed yet: that waits for the client's `initialized`.
        ctx.inbox.push(Entry { pushed: false, ..e.clone() });
    }
    {
        let (ctx, seen, out) = (ctx.clone(), seen.clone(), out.clone());
        std::thread::spawn(move || pump(notes, ctx, seen, out));
    }
    let call_ctx = ctx.clone();
    let (ready_out, ready_ctx) = (out.clone(), ctx.clone());
    mcp::serve(
        std::io::stdin().lock(),
        out,
        tools::tool_list(),
        Arc::new(move |name, args| tools::call(&call_ctx, name, args)),
        Box::new(move || {
            backlog.iter().for_each(|e| push_channel(&ready_out, e));
            let ids: Vec<String> = backlog.iter().filter_map(|e| e.msg_id.clone()).collect();
            ready_ctx.inbox.mark_pushed(&ids);
        }),
    );
    // stdin closed: the session is over. Exiting drops our control
    // connection; the daemon then goes offline by itself after the idle grace
    // (the same happens if we're killed), and peers queue for the next session.
    std::process::exit(0); // even if a `wait` call is still blocked
}
