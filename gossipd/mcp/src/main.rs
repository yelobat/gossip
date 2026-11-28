//! gossip-mcp: give a running agent session its own gossip identity.
//! See README.md.

mod config;
mod inbox;
mod mcp;
mod tools;

use std::sync::mpsc::Receiver;
use std::sync::Arc;

use gossip_client::{Client, Notification};
use serde_json::json;

use crate::config::Config;
use crate::inbox::{cap, Entry, Inbox};
use crate::mcp::Out;
use crate::tools::Ctx;

fn fatal(msg: &str) -> ! {
    eprintln!("gossip-mcp: {msg}");
    std::process::exit(1);
}

/// Reach (or start) this agent's daemon and bring its session up. The flag
/// says whether the daemon was already running (another session owns it).
fn start(cfg: &Config) -> Result<(Client, Receiver<Notification>, bool), String> {
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("cannot create {}: {e}", cfg.data_dir))?;
    let control = format!("{}/gossip.port", cfg.data_dir);
    let (attached, (client, notes)) = match Client::connect(&control) {
        Ok(c) => (true, c),
        Err(_) => (
            false,
            Client::connect_or_spawn(&control, &cfg.daemon_cmd)
                .map_err(|e| format!("cannot reach or start daemon {:?}: {e}", cfg.daemon_cmd[0]))?,
        ),
    };
    client.request(
        "init",
        json!({"data-dir": cfg.data_dir, "display-name": cfg.name, "transport": cfg.transport_json()}),
    )?;
    client.request("identity/setName", json!({"name": cfg.name}))?;
    // No human sits beside the agent to answer offers; senders are mutual contacts.
    client.request("config/setFilePolicy", json!({"default": "accept"}))?;
    Ok((client, notes, attached))
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Daemon notifications → inbox entries + channel pushes.
fn pump(notes: Receiver<Notification>, ctx: Arc<Ctx>, out: Out) {
    for n in notes {
        let p = &n.params;
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let (from, from_id) = (s("from-name"), s("from"));
        match n.method.as_str() {
            "msg/received" if p["kind"] == "chat" => {
                let (msg_id, text) = (s("id"), cap(&s("body")));
                out.channel(&text, &[("from", &from), ("from_id", &from_id), ("msg_id", &msg_id)]);
                ctx.inbox.push(Entry {
                    msg_id: Some(msg_id),
                    from,
                    from_id,
                    text,
                    ts: p["ts"].as_f64().unwrap_or(0.0),
                    files: vec![],
                    pushed: true,
                });
            }
            "file/received" => {
                let files: Vec<String> = p["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                out.channel(
                    &format!("sent you files: {}", files.join(", ")),
                    &[("from", &from), ("from_id", &from_id), ("kind", "files")],
                );
                ctx.inbox.push(Entry {
                    msg_id: None,
                    from,
                    from_id,
                    text: format!("sent you files: {}", s("name")),
                    ts: now(),
                    files,
                    pushed: true,
                });
            }
            _ => {}
        }
    }
    // The daemon went away (crashed, or another session on this data-dir
    // shut it down). Every later request would hang, so end the session.
    eprintln!("gossip-mcp: daemon exited; ending this session");
    std::process::exit(1);
}

/// `--print-ticket`: bring the identity up, print its ticket, and stop the
/// daemon again unless a running session owns it.
fn print_ticket(cfg: &Config, client: &Client, notes: &Receiver<Notification>, attached: bool) {
    let stop = || {
        if !attached {
            let _ = client.request("shutdown", json!({}));
        }
    };
    // A running daemon bootstrapped Tor long ago and won't announce it again.
    if cfg.tor && !attached {
        // The ticket only carries the onion address once Tor is ready.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match notes.recv_timeout(left) {
                Ok(n) if n.method == "tor/status" && n.params["state"] == "done" => break,
                Ok(n) if n.method == "tor/status" && n.params["state"] == "failed" => {
                    stop();
                    fatal("tor failed to bootstrap");
                }
                Ok(_) => {}
                Err(_) => {
                    stop();
                    fatal("tor did not bootstrap within 120s");
                }
            }
        }
    }
    let ticket = client.request("contact/makeTicket", json!({}));
    stop();
    match ticket {
        Ok(t) => println!("{}", t["ticket"].as_str().unwrap_or_default()),
        Err(e) => fatal(&e),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = config::parse(&args, &|k| std::env::var(k).ok()).unwrap_or_else(|e| fatal(&e));
    let (client, notes, attached) = start(&cfg).unwrap_or_else(|e| fatal(&e));
    if cfg.print_ticket {
        print_ticket(&cfg, &client, &notes, attached);
        return;
    }
    let ctx = Arc::new(Ctx { client, inbox: Inbox::new() });
    let out = Out::new(Box::new(std::io::stdout()));
    {
        let (ctx, out) = (ctx.clone(), out.clone());
        std::thread::spawn(move || pump(notes, ctx, out));
    }
    let call_ctx = ctx.clone();
    mcp::serve(
        std::io::stdin().lock(),
        out,
        tools::tool_list(),
        Arc::new(move |name, args| tools::call(&call_ctx, name, args)),
    );
    // stdin closed: the session is over, so the agent goes offline with it and
    // peers queue for the next session. ponytail: no signal handling; MCP
    // clients close stdin first, and a SIGKILLed session leaves the daemon up
    // for the next session to attach to.
    let _ = ctx.client.request("shutdown", json!({}));
    std::process::exit(0); // even if a `wait` call is still blocked
}
