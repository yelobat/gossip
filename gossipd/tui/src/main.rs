use std::io::{BufRead, Write};

use chrono::{Local, TimeZone};
use gossip_client::serde_json::{json, Value};
use gossip_client::{Client, Notification};

enum Command {
    Help,
    Id,
    Ticket,
    Add(String, Option<String>),
    Contacts,
    Remove(String),
    To(String),
    History(u32),
    File(String),
    Quit,
    Say(String),
    Downloads,
    Transfers,
    SaveDir(String),
    Export(String),
    Files(String),
    Allow(String),
    Block(String),
    Ask(String),
    Accept(String),
    Decline(String),
    Empty,
    Unknown(String),
}

fn parse_command(line: &str) -> Command {
    let line = line.trim();
    if line.is_empty() {
        return Command::Empty;
    }
    if !line.starts_with('/') {
        return Command::Say(line.to_string());
    }
    let mut parts = line.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    match cmd {
        "/help" | "/h" | "/?" => Command::Help,
        "/id" => Command::Id,
        "/ticket" => Command::Ticket,
        "/contacts" | "/c" => Command::Contacts,
        "/quit" | "/q" | "/exit" => Command::Quit,
        "/to" => Command::To(rest.to_string()),
        "/remove" => Command::Remove(rest.to_string()),
        "/file" => Command::File(rest.to_string()),
        "/downloads" => Command::Downloads,
        "/transfers" => Command::Transfers,
        "/savedir" => Command::SaveDir(rest.to_string()),
        "/export" => Command::Export(rest.to_string()),
        "/files" => Command::Files(rest.to_string()),
        "/allow" => Command::Allow(rest.to_string()),
        "/block" => Command::Block(rest.to_string()),
        "/ask" => Command::Ask(rest.to_string()),
        "/accept" => Command::Accept(rest.to_string()),
        "/decline" => Command::Decline(rest.to_string()),
        "/history" => Command::History(rest.parse().unwrap_or(20)),
        "/add" => {
            let mut a = rest.splitn(2, char::is_whitespace);
            let ticket = a.next().unwrap_or("").to_string();
            let name = a.next().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
            Command::Add(ticket, name)
        }
        other => Command::Unknown(other.to_string()),
    }
}

fn hhmm(ts: f64) -> String {
    match Local.timestamp_opt(ts as i64, 0).single() {
        Some(dt) => dt.format("%H:%M").to_string(),
        None => "--:--".to_string(),
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

struct Args {
    data_dir: String,
    daemon_cmd: Vec<String>,
    name: String,
    import: Option<String>,
    max_attempts: Option<u32>,
    /// `--relay <url|public>`, repeatable.
    relays: Vec<String>,
}

fn resolve_args() -> Args {
    let mut args = std::env::args().skip(1);
    let mut data_dir = env_or("GOSSIP_DATA_DIR", &gossip_client::default_data_dir());
    let mut daemon = env_or("GOSSIPD", &gossip_client::default_daemon());
    let mut name = std::env::var("GOSSIP_NAME").unwrap_or_default();
    let mut import = None;
    let mut max_attempts = std::env::var("GOSSIP_MAX_ATTEMPTS").ok().and_then(|v| v.parse().ok());
    let mut relays = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" => {
                println!("gossip {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("{USAGE}\n\n{HELP}");
                std::process::exit(0);
            }
            "--relay" => relays.extend(args.next()),
            "--data-dir" => data_dir = args.next().unwrap_or(data_dir),
            "--daemon" => daemon = args.next().unwrap_or(daemon),
            "--name" => name = args.next().unwrap_or(name),
            "--import" => import = args.next(),
            "--max-attempts" => max_attempts = args.next().and_then(|v| v.parse().ok()),
            other => {
                eprintln!("gossip: unknown option {other} (see gossip --help)");
                std::process::exit(2);
            }
        }
    }
    Args { data_dir, daemon_cmd: vec![daemon], name, import, max_attempts, relays }
}

const USAGE: &str = "\
usage: gossip [options]
  --name <name>        what your contacts see
  --relay public       also reach contacts on other networks (or --relay <url>)
  --data-dir <dir>     use another profile
  --import <file>      restore a profile saved with /export
  --daemon <path>      the gossipd to run
  --max-attempts <n>   give up redialling a contact after n tries (default: never)
  --version, --help";

const HELP: &str = "\
commands:
  /ticket            print your ticket (share it to be added)
  /add <ticket> [nm] add a contact from their ticket
  /contacts          list contacts (* = online)
  /remove <name|id>  forget a contact (your history with them is kept)
  /to <name|id>      set who you are talking to
  /history [n]       show last n messages with current contact
  /file <path>       send a file or folder to current contact
  /downloads         show where received files are saved
  /transfers         outgoing files and folders: to whom, state, progress
  /savedir <path>    change where received files are saved
  /files             show the file-accept policy
  /files accept|reject|ask   set default for all incoming files
  /allow|/block|/ask <name>  per-contact: accept, reject (they aren't told), or ask each file
  /accept <id> [dir]         accept an offered file (optionally saving elsewhere)
  /decline <id>              decline an offered file (its sender is told)
  /export <path>     save your whole profile (identity + history) to a file
  /id                show your node id
  /quit              stop the daemon and exit
  <text>             send a chat message to current contact";

fn main() {
    let Args { data_dir, daemon_cmd, name, import, max_attempts, relays } = resolve_args();

    if let Some(archive) = import {
        if std::path::Path::new(&format!("{data_dir}/identity.key")).exists() {
            eprintln!("gossip: {data_dir} already has a profile; import into a fresh --data-dir");
            std::process::exit(1);
        }
        match gossip_client::import_profile(&archive, &data_dir) {
            Ok(node) => println!("gossip: imported profile {node} into {data_dir}"),
            Err(e) => {
                eprintln!("gossip: import failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // The daemon logs to this terminal, in between what you type.
    if std::env::var_os("RUST_LOG").is_none() {
        std::env::set_var("RUST_LOG", "gossipd=warn");
    }
    let control = format!("{data_dir}/gossip.port");
    let (client, notifications) = match Client::connect_or_spawn(&control, &daemon_cmd) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gossip: cannot reach or start daemon {:?}: {e}", daemon_cmd[0]);
            std::process::exit(1);
        }
    };

    let mut init_params = json!({"data-dir": data_dir, "display-name": name});
    if let Some(n) = max_attempts {
        init_params["backoff"] = json!({"max-attempts": n});
    }
    if !relays.is_empty() {
        init_params["transport"] = json!({"allow-relays": true, "relay-urls": relays});
    }
    let init = client
        .request("init", init_params)
        .unwrap_or_else(|e| fatal(&e));
    let node_id = init["node-id"].as_str().unwrap_or("?").to_string();
    println!("gossip: up as {node_id}");
    println!("data-dir: {data_dir}");
    println!("type /help for commands, /ticket to share your address\n");

    std::thread::spawn(move || notification_printer(notifications));

    let mut target: Option<(String, String)> = None;
    let stdin = std::io::stdin();
    prompt(&target);
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        match parse_command(&line) {
            Command::Empty => {}
            Command::Help => println!("{HELP}"),
            Command::Id => println!("{node_id}"),
            Command::Quit => break,
            Command::Ticket => match client.request("contact/makeTicket", json!({})) {
                Ok(v) => {
                    println!("{}", v["ticket"].as_str().unwrap_or("?"));
                    v["warning"].as_str().inspect(|w| warn(w));
                }
                Err(e) => warn(&e),
            },
            Command::Add(ticket, name) => {
                let params = match name {
                    Some(n) => json!({"ticket": ticket, "name": n}),
                    None => json!({"ticket": ticket}),
                };
                match client.request("contact/addTicket", params) {
                    Ok(v) => {
                        let (id, nm) = (v["id"].as_str().unwrap_or("?"), v["name"].as_str().unwrap_or("?"));
                        println!("added {nm} ({id})");
                        v["warning"].as_str().inspect(|w| warn(w));
                        target = Some((id.to_string(), nm.to_string()));
                    }
                    Err(e) => warn(&e),
                }
            }
            Command::Contacts => match client.request("contact/list", json!({})) {
                Ok(v) => print_contacts(&v),
                Err(e) => warn(&e),
            },
            Command::To(who) => match resolve_contact(&client, &who) {
                Ok(c) => {
                    println!("talking to {}", c.1);
                    target = Some(c);
                }
                Err(e) => warn(&e),
            },
            Command::Remove(who) => {
                let removed = resolve_contact(&client, &who)
                    .and_then(|c| client.request("contact/remove", json!({"id": c.0})).map(|_| c));
                match removed {
                    Ok((id, name)) => {
                        println!("removed {name} ({id}); /add their ticket to bring them back");
                        target = target.filter(|t| t.0 != id);
                    }
                    Err(e) => warn(&e),
                }
            }
            Command::History(n) => match &target {
                Some((id, _)) => match client
                    .request("msg/history", json!({"peer-id": id, "limit": n}))
                {
                    Ok(v) => print_history(&v),
                    Err(e) => warn(&e),
                },
                None => warn("set a contact first with /to <name>"),
            },
            Command::Say(body) => match &target {
                Some((id, _)) => {
                    if let Err(e) = client.request("msg/send", json!({"to": id, "body": body})) {
                        warn(&e);
                    }
                }
                None => warn("set a contact first with /to <name>"),
            },
            Command::File(path) => match &target {
                Some((id, _)) => match client.request("blob/send", json!({"to": id, "path": path})) {
                    Ok(v) if v["status"] == "waiting" => {
                        println!("{} will send when they come online", v["name"].as_str().unwrap_or(&path))
                    }
                    Ok(v) => println!("sending {}", v["name"].as_str().unwrap_or(&path)),
                    Err(e) => warn(&e),
                },
                None => warn("set a contact first with /to <name>"),
            },
            Command::Transfers => match client.request("transfer/list", json!({})) {
                Ok(v) => print_transfers(&v),
                Err(e) => warn(&e),
            },
            Command::Downloads => match client.request("status", json!({})) {
                Ok(v) => println!("files are saved to: {}", v["downloads-dir"].as_str().unwrap_or("?")),
                Err(e) => warn(&e),
            },
            Command::SaveDir(path) => {
                match client.request("config/setDownloadsDir", json!({"path": path})) {
                    Ok(v) => println!("files now saved to: {}", v["downloads-dir"].as_str().unwrap_or("?")),
                    Err(e) => warn(&e),
                }
            }
            Command::Files(rest) => handle_files(&client, rest.trim()),
            Command::Allow(name) => set_contact_policy(&client, &name, "accept"),
            Command::Block(name) => set_contact_policy(&client, &name, "reject"),
            Command::Ask(name) => set_contact_policy(&client, &name, "ask"),
            Command::Accept(rest) => {
                let (id, dir) = rest.split_once(char::is_whitespace).unwrap_or((&rest, ""));
                respond_file(&client, id, true, dir.trim())
            }
            Command::Decline(id) => respond_file(&client, &id, false, ""),
            Command::Export(path) if path.is_empty() => warn("usage: /export <path>"),
            Command::Export(path) => match client.request("profile/export", json!({"path": path})) {
                Ok(v) => println!("exported profile to {}", v["path"].as_str().unwrap_or(&path)),
                Err(e) => warn(&e),
            },
            Command::Unknown(c) => warn(&format!("unknown command {c} (try /help)")),
        }
        prompt(&target);
    }

    client.request("shutdown", json!({})).ok();
}

fn print_transfers(list: &serde_json::Value) {
    let items = list.as_array().map(Vec::as_slice).unwrap_or_default();
    if items.is_empty() {
        return println!("no outgoing transfers yet");
    }
    for t in items.iter().rev() {
        let (size, sent) = (t["size"].as_u64().unwrap_or(0), t["sent"].as_u64().unwrap_or(0));
        let state = t["state"].as_str().unwrap_or("?");
        let detail = match state {
            "failed" => t["error"].as_str().unwrap_or("").to_string(),
            "sending" | "done" => format!("{}% of {} bytes", sent * 100 / size.max(1), size),
            _ => String::new(),
        };
        println!(
            "  {:<12} {:<32} {:<9} {detail}",
            t["to-name"].as_str().unwrap_or("?"),
            t["name"].as_str().unwrap_or("?"),
            state
        );
    }
}

fn handle_files(client: &Client, arg: &str) {
    if arg.is_empty() {
        match client.request("status", json!({})) {
            Ok(v) => println!("files: default={}", v["files"]["default"].as_str().unwrap_or("?")),
            Err(e) => warn(&e),
        }
        return;
    }
    if !matches!(arg, "accept" | "reject" | "ask") {
        return warn("usage: /files [accept|reject|ask]");
    }
    match client.request("config/setFilePolicy", json!({"default": arg})) {
        Ok(v) => println!("file policy: default={}", v["default"].as_str().unwrap_or("?")),
        Err(e) => warn(&e),
    }
}

fn respond_file(client: &Client, id: &str, accept: bool, dir: &str) {
    let mut params = json!({"id": id, "accept": accept});
    if !dir.is_empty() {
        params["dir"] = json!(dir);
    }
    match client.request("file/respond", params) {
        Ok(_) => println!("{} {id}", if accept { "accepted" } else { "declined" }),
        Err(e) => warn(&e),
    }
}

fn set_contact_policy(client: &Client, name: &str, policy: &str) {
    match resolve_contact(client, name) {
        Ok((id, nm)) => {
            match client.request("config/setContactFilePolicy", json!({"id": id, "policy": policy})) {
                Ok(_) => println!("files from {nm}: {policy}"),
                Err(e) => warn(&e),
            }
        }
        Err(e) => warn(&e),
    }
}

fn resolve_contact(client: &Client, who: &str) -> Result<(String, String), String> {
    pick_contact(&client.request("contact/list", json!({}))?, who)
}

/// The one contact `who` names, by name or by (the start of) their id.
fn pick_contact(list: &Value, who: &str) -> Result<(String, String), String> {
    let who_l = who.to_lowercase();
    let hits: Vec<(String, String)> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["id"].as_str()?.to_string(), c["name"].as_str()?.to_string())))
        // Every id starts with "gsp1-", so that much names nobody.
        .filter(|(id, name)| name.eq_ignore_ascii_case(who) || (who.len() > 5 && id.starts_with(&who_l)))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.clone()),
        [] if who.is_empty() => Err("which contact? give a name or an id".into()),
        [] => Err(format!("no contact matching {who:?}")),
        _ => Err(format!("{who:?} matches several contacts; use an id from /contacts")),
    }
}

fn print_contacts(v: &Value) {
    let Some(list) = v.as_array() else { return };
    if list.is_empty() {
        println!("no contacts yet, share /ticket or /add one");
        return;
    }
    for c in list {
        println!("{}", contact_line(c));
    }
}

fn contact_line(c: &Value) -> String {
    let dot = if c["online"].as_bool() == Some(true) { "*" } else { " " };
    let mut line = format!("{dot} {}  {}", c["name"].as_str().unwrap_or("?"), c["id"].as_str().unwrap_or("?"));
    if let Some(n @ 1..) = c["undelivered"].as_u64() {
        line += &format!("  ({n} not delivered yet)");
    }
    if c["turned-away"] == true {
        line += "  (hasn't added you back)";
    }
    line
}

fn print_history(v: &Value) {
    let Some(list) = v.as_array() else { return };
    for m in list {
        let who = m["from-name"].as_str().unwrap_or("?");
        let ts = m["ts"].as_f64().unwrap_or(0.0);
        println!("[{}] {who}: {}", hhmm(ts), body_text(m));
    }
}

fn body_text(m: &Value) -> String {
    let body = m["body"].as_str().unwrap_or("");
    if m["kind"].as_str() == Some("file") {
        format!("[file] {body}")
    } else {
        body.to_string()
    }
}

fn notification_printer(rx: std::sync::mpsc::Receiver<Notification>) {
    for n in rx {
        match n.method.as_str() {
            "msg/received" => {
                let who = n.params["from-name"].as_str().unwrap_or("?");
                let ts = n.params["ts"].as_f64().unwrap_or(0.0);
                println!("\n[{}] {who}: {}", hhmm(ts), body_text(&n.params));
            }
            "msg/sent" => {
                let to = n.params["to-name"].as_str().unwrap_or("?");
                let ts = n.params["ts"].as_f64().unwrap_or(0.0);
                println!("\n[{}] you -> {to}: {}", hhmm(ts), body_text(&n.params));
            }
            "log" => {
                if let Some(m) = n.params["message"].as_str() {
                    println!("\n* {m}");
                }
            }
            "transfer/progress" if n.params["percent"].as_i64() == Some(100) => {
                println!("\n* sent {}", n.params["name"].as_str().unwrap_or("file"));
            }
            "transfer/failed" => println!(
                "\n! could not send {}: {}",
                n.params["name"].as_str().unwrap_or("?"),
                n.params["error"].as_str().unwrap_or("?")
            ),
            "file/received" => println!(
                "\n* saved {} from {} to {}",
                n.params["name"].as_str().unwrap_or("?"),
                n.params["from-name"].as_str().unwrap_or("?"),
                n.params["path"].as_str().unwrap_or("?")
            ),
            "file/incoming" => {
                let (who, name, id) = (
                    n.params["from-name"].as_str().unwrap_or("?"),
                    n.params["name"].as_str().unwrap_or("?"),
                    n.params["id"].as_str().unwrap_or("?"),
                );
                println!(
                    "\n* {who} wants to send you '{name}' ({} bytes) - /accept {id} [dir] or /decline {id}",
                    n.params["size"].as_u64().unwrap_or(0)
                );
            }
            "file/declined" => {
                println!(
                    "\n· declined file {} from {}",
                    n.params["name"].as_str().unwrap_or("?"),
                    n.params["from-name"].as_str().unwrap_or("?")
                );
            }
            _ => {}
        }
        std::io::stdout().flush().ok();
    }
}

fn prompt(target: &Option<(String, String)>) {
    match target {
        Some((_, name)) => print!("{name}> "),
        None => print!("(no contact)> "),
    }
    std::io::stdout().flush().ok();
}

fn warn(msg: &str) {
    println!("gossip: {msg}");
}

fn fatal(msg: &str) -> Value {
    eprintln!("gossip: {msg}");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_and_plain_text() {
        assert!(matches!(parse_command("  "), Command::Empty));
        assert!(matches!(parse_command("hello there"), Command::Say(s) if s == "hello there"));
        assert!(matches!(parse_command("/to bob"), Command::To(s) if s == "bob"));
        assert!(matches!(parse_command("/history"), Command::History(20)));
        assert!(matches!(parse_command("/history 5"), Command::History(5)));
        match parse_command("/add gossip:abc alice") {
            Command::Add(t, Some(n)) => {
                assert_eq!(t, "gossip:abc");
                assert_eq!(n, "alice");
            }
            _ => panic!("expected add with name"),
        }
        assert!(matches!(parse_command("/add gossip:abc"), Command::Add(_, None)));
        assert!(matches!(parse_command("/nope"), Command::Unknown(_)));
        assert!(matches!(parse_command("/remove bob"), Command::Remove(s) if s == "bob"));
    }

    #[test]
    fn a_contact_is_never_guessed() {
        let list = json!([{"id": "gsp1-abc1", "name": "Bob"}, {"id": "gsp1-abd2", "name": "eve"},
                          {"id": "gsp1-xyz3", "name": "Eve"}]);
        let id = |who: &str| pick_contact(&list, who).map(|c| c.0);
        assert_eq!(id("bob").unwrap(), "gsp1-abc1");
        assert_eq!(id("gsp1-xyz3").unwrap(), "gsp1-xyz3");
        assert_eq!(id("gsp1-abd").unwrap(), "gsp1-abd2");
        for unclear in ["", "g", "gsp1-ab", "eve", "carol"] {
            assert!(id(unclear).is_err(), "{unclear:?} picked {:?}", id(unclear));
        }
    }

    #[test]
    fn contacts_show_what_has_not_arrived() {
        let line = |c: Value| contact_line(&c);
        let c = json!({"id": "gsp1-a", "name": "bob", "online": true, "undelivered": 0, "turned-away": false});
        assert_eq!(line(c.clone()), "* bob  gsp1-a");
        let with = |k: &str, v: Value| { let mut c = c.clone(); c[k] = v; c };
        assert_eq!(line(with("undelivered", json!(2))), "* bob  gsp1-a  (2 not delivered yet)");
        assert_eq!(line(with("turned-away", json!(true))), "* bob  gsp1-a  (hasn't added you back)");
    }
}
