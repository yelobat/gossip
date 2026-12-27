//! Command line and environment for one agent.

use serde_json::{json, Value};

/// What this invocation does.
#[derive(Debug, PartialEq)]
pub enum Command {
    /// Run the MCP server (the default).
    Serve,
    PrintTicket,
    /// Grant or extend trust for a contact (name or id), for `secs`.
    Trust { contact: String, secs: f64 },
    TrustList,
    Revoke { contact: String },
    /// Forget a contact, and their trust.
    Remove { contact: String },
}

#[derive(Debug)]
pub struct Config {
    pub name: String,
    pub data_dir: String,
    pub daemon_cmd: Vec<String>,
    pub relays: Vec<String>,
    pub tor: bool,
    pub advertise: Vec<String>,
    pub command: Command,
}

impl Config {
    /// The `transport` object for the daemon's `init`.
    pub fn transport_json(&self) -> Value {
        json!({
            "allow-relays": !self.relays.is_empty(),
            "relay-urls": self.relays,
            "tor": {"enabled": self.tor},
            "advertised-addrs": self.advertise,
        })
    }
}

pub const USAGE: &str = "\
usage: gossip-mcp [options]                     serve an agent (Claude Code runs this)
       gossip-mcp [options] <command>           manage it, from a terminal
commands:
  trust <contact> --for <30m|2h|1d>   let a contact give the agent work
  trust --list                        who may, and until when
  revoke <contact>                    end that now
  remove <contact>                    forget a contact
  --print-ticket                      print the agent's ticket
options:
  --name <name>        which agent (default: agent)
  --relay public       also reach contacts on other networks (or --relay <url>)
  --advertise <addr>   an address contacts can reach this machine at
  --tor                connect over Tor
  --data-dir <dir>     where the agent's profile is
  --version, --help";

fn list(v: Option<String>) -> Vec<String> {
    v.map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// Whether two directory paths name the same place. Resolves the way the
/// kernel will when we later create and use the dir: component by
/// component, following symlinks as far as the path exists, so
/// `<link-to-human>/missing/..` still lands on the human's dir.
fn same_dir(a: &str, b: &str) -> bool {
    resolve(a) == resolve(b)
}

fn resolve(p: &str) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    let abs = std::path::absolute(Path::new(p)).unwrap_or_else(|_| PathBuf::from(p));
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out = std::fs::canonicalize(&out).unwrap_or(out);
                out.pop();
            }
            other => {
                out.push(other);
                if let Ok(real) = std::fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
}

/// `env` is a lookup so tests don't touch the process environment.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Config, String> {
    let mut name = env("GOSSIP_AGENT_NAME").unwrap_or_else(|| "agent".into());
    let mut data_dir = env("GOSSIP_AGENT_DATA_DIR");
    let mut relays = list(env("GOSSIP_AGENT_RELAYS"));
    let mut tor = match env("GOSSIP_AGENT_TOR").map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("" | "0" | "false" | "no" | "off") => false,
        Some("1" | "true" | "yes" | "on") => true,
        Some(other) => return Err(format!("GOSSIP_AGENT_TOR={other:?}: use 1 or 0")),
    };
    let mut advertise = list(env("GOSSIP_AGENT_ADVERTISE"));
    let mut print_ticket = false;
    let (mut flag_relays, mut flag_adv) = (Vec::new(), Vec::new());
    let (mut words, mut for_secs, mut list) = (Vec::new(), None, false);

    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--name" => name = value()?,
            "--data-dir" => data_dir = Some(value()?),
            "--relay" => flag_relays.push(value()?),
            "--advertise" => flag_adv.push(value()?),
            "--tor" => tor = true,
            "--print-ticket" => print_ticket = true,
            "--for" => for_secs = Some(crate::trust::parse_duration(&value()?)?),
            "--list" => list = true,
            other if !other.starts_with('-') => words.push(other.to_string()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let command = match (words.as_slice(), for_secs, list) {
        ([], None, false) if print_ticket => Command::PrintTicket,
        ([], None, false) => Command::Serve,
        ([t], None, true) if t == "trust" => Command::TrustList,
        ([t, c], Some(secs), false) if t == "trust" => Command::Trust { contact: c.clone(), secs },
        ([t, _], None, false) if t == "trust" => {
            return Err("trust needs --for <duration>, e.g. --for 2h (at most 30d)".into())
        }
        ([r, c], None, false) if r == "revoke" => Command::Revoke { contact: c.clone() },
        ([r, c], None, false) if r == "remove" => Command::Remove { contact: c.clone() },
        _ => {
            return Err(USAGE.into())
        }
    };
    if print_ticket && command != Command::PrintTicket {
        return Err("--print-ticket can't be combined with trust/revoke/remove".into());
    }
    if !flag_relays.is_empty() {
        relays = flag_relays;
    }
    if !flag_adv.is_empty() {
        advertise = flag_adv;
    }

    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(format!("agent name {name:?} must be a plain word (it names a directory)"));
    }
    let data_dir = data_dir.unwrap_or_else(|| {
        format!("{}/agents/{name}", gossip_client::default_data_dir())
    });
    let human = [Some(gossip_client::default_data_dir()), env("GOSSIP_DATA_DIR")];
    if human.iter().flatten().any(|h| same_dir(h, &data_dir)) {
        return Err(format!(
            "{data_dir} is the human's gossip profile; give the agent its own --data-dir"
        ));
    }
    let daemon = env("GOSSIPD").unwrap_or_else(gossip_client::default_daemon);
    Ok(Config {
        name,
        data_dir,
        daemon_cmd: vec![daemon],
        relays,
        tor,
        advertise,
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = parse(&[], &|k| (k == "HOME").then(|| "/h".into())).unwrap();
        assert_eq!(c.name, "agent");
        assert!(c.data_dir.ends_with("/agents/agent"));
        assert_eq!(c.daemon_cmd, vec!["gossipd"]);
        assert_eq!(c.transport_json()["allow-relays"], false);
    }

    #[test]
    fn flags_beat_env() {
        let args: Vec<String> = [
            "--name", "bot", "--relay", "https://r1", "--relay", "https://r2", "--tor",
            "--advertise", "1.2.3.4:5",
        ]
        .map(String::from)
        .to_vec();
        let c = parse(&args, &|k| match k {
            "GOSSIP_AGENT_NAME" => Some("envbot".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(c.name, "bot");
        assert_eq!(
            c.transport_json(),
            serde_json::json!({"allow-relays": true, "relay-urls": ["https://r1","https://r2"],
                               "tor": {"enabled": true}, "advertised-addrs": ["1.2.3.4:5"]})
        );
    }

    #[test]
    fn env_lists_are_comma_separated() {
        let c = parse(&[], &|k| match k {
            "GOSSIP_AGENT_RELAYS" => Some("https://a,https://b".into()),
            "GOSSIP_AGENT_TOR" => Some("1".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(c.relays, vec!["https://a", "https://b"]);
        assert!(c.tor);
    }

    #[test]
    fn ignores_human_data_dir_env() {
        let c = parse(&[], &|k| (k == "GOSSIP_DATA_DIR").then(|| "/human".into())).unwrap();
        assert_ne!(c.data_dir, "/human");
    }

    #[test]
    fn refuses_human_dir() {
        let args: Vec<String> = ["--data-dir", "/human/"].map(String::from).to_vec();
        let e = parse(&args, &|k| (k == "GOSSIP_DATA_DIR").then(|| "/human".into())).unwrap_err();
        assert!(e.contains("human's gossip profile"), "{e}");
        let args: Vec<String> = vec!["--data-dir".into(), gossip_client::default_data_dir()];
        assert!(parse(&args, &|_| None).is_err());
    }

    #[test]
    fn rejects_path_like_names() {
        for bad in ["..", ".", "a/b", "a\\b", ""] {
            let args: Vec<String> = vec!["--name".into(), bad.into()];
            assert!(parse(&args, &|_| None).is_err(), "name {bad:?} accepted");
        }
    }

    #[test]
    fn refuses_human_dir_spelled_differently() {
        let human = gossip_client::default_data_dir();
        for spelled in [format!("{human}/."), format!("{human}/agents/.."), format!("{human}//")] {
            let args: Vec<String> = vec!["--data-dir".into(), spelled.clone()];
            assert!(parse(&args, &|_| None).is_err(), "{spelled} accepted");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_to_human_dir_through_a_missing_component() {
        let tmp = std::env::temp_dir().join(format!("gossip-mcp-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let human = tmp.join("human");
        std::fs::create_dir_all(&human).unwrap();
        let link = tmp.join("link");
        std::os::unix::fs::symlink(&human, &link).unwrap();
        let h = human.to_string_lossy().to_string();
        let env = move |k: &str| (k == "GOSSIP_DATA_DIR").then(|| h.clone());
        for spelled in [link.clone(), link.join("agents/.."), link.join("missing/../.")] {
            let args = vec!["--data-dir".to_string(), spelled.to_string_lossy().into()];
            assert!(parse(&args, &env).is_err(), "{} accepted", spelled.display());
        }
        let fine = vec!["--data-dir".to_string(), link.join("agents/bot").to_string_lossy().into()];
        assert!(parse(&fine, &env).is_ok());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn tor_env_accepts_common_truthy_words_and_rejects_junk() {
        for yes in ["1", "true", "yes", "on", "YES"] {
            let c = parse(&[], &|k| (k == "GOSSIP_AGENT_TOR").then(|| yes.to_string())).unwrap();
            assert!(c.tor, "{yes}");
        }
        for no in ["0", "false", "no", "off", ""] {
            let c = parse(&[], &|k| (k == "GOSSIP_AGENT_TOR").then(|| no.to_string())).unwrap();
            assert!(!c.tor, "{no}");
        }
        assert!(parse(&[], &|k| (k == "GOSSIP_AGENT_TOR").then(|| "banana".to_string())).is_err());
    }

    #[test]
    fn print_ticket_flag() {
        assert_eq!(parse(&["--print-ticket".into()], &|_| None).unwrap().command, Command::PrintTicket);
    }

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn trust_subcommands() {
        let none = |_: &str| None;
        assert_eq!(parse(&argv(&[]), &none).unwrap().command, Command::Serve);
        assert_eq!(
            parse(&argv(&["trust", "luke", "--for", "2h"]), &none).unwrap().command,
            Command::Trust { contact: "luke".into(), secs: 7200.0 }
        );
        let c = parse(&argv(&["--name", "bot", "revoke", "luke"]), &none).unwrap();
        assert_eq!((c.name.as_str(), c.command), ("bot", Command::Revoke { contact: "luke".into() }));
        assert_eq!(parse(&argv(&["trust", "--list"]), &none).unwrap().command, Command::TrustList);
        let c = parse(&argv(&["trust", "luke", "--for", "1h", "--name", "bot"]), &none).unwrap();
        assert_eq!(c.name, "bot", "options after the subcommand still apply");
        let e = parse(&argv(&["trust", "luke"]), &none).unwrap_err();
        assert!(e.contains("--for"), "{e}");
        assert!(parse(&argv(&["trust", "luke", "--for", "9d9"]), &none).is_err());
        assert!(parse(&argv(&["revoke"]), &none).is_err());
        assert!(parse(&argv(&["trust", "--for", "1h"]), &none).is_err(), "trust needs a contact");
    }
}
