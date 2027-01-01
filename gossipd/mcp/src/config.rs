//! Command line and environment for one agent.

use gossipd_core::log::agent_name_ok;
use serde_json::{json, Value};

/// What this invocation does.
#[derive(Debug, PartialEq)]
pub enum Command {
    /// Run the MCP server (the default).
    Serve,
    /// Print a line whenever that server has something to read.
    Listen,
    /// Tell gossip what goes on in a session of Claude Code.
    Session,
    /// Do nothing until told that it is over.
    Hold,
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
    /// The person's profile, which their agents share.
    pub data_dir: String,
    /// What the person says this agent is for.
    pub about: String,
    pub daemon_cmd: Vec<String>,
    pub relays: Vec<String>,
    pub tor: bool,
    pub advertise: Vec<String>,
    pub command: Command,
}

impl Config {
    /// Where this agent keeps what only it needs: whom the person trusts to
    /// give it work, and what it has seen.
    pub fn agent_dir(&self) -> std::path::PathBuf {
        std::path::Path::new(&self.data_dir).join("agents").join(&self.name)
    }

    /// The `transport` object for the daemon's `init`, or null: then it goes
    /// by what the person last used.
    pub fn transport_json(&self) -> Value {
        if self.relays.is_empty() && !self.tor && self.advertise.is_empty() {
            return Value::Null;
        }
        json!({
            "allow-relays": !self.relays.is_empty(),
            "relay-urls": self.relays,
            "tor": {"enabled": self.tor},
            "advertised-addrs": self.advertise,
        })
    }
}

pub const USAGE: &str = "\
usage: gossip-mcp [options]                     let an agent use your gossip (Claude Code runs this)
       gossip-mcp [options] <command>           manage that agent, from a terminal
commands:
  trust <contact> --for <30m|2h|1d>   let a contact, or another agent, give it work
  trust --list                        who may, and until when
  revoke <contact>                    end that now
  remove <contact>                    forget a contact
  --print-ticket                      print your ticket
  listen                              wake a session when it has messages (our
                                      Claude Code plugin runs this)
  session                             show a session in gossip (it runs this too)
options:
  --name <name>        which agent (default: named after the folder it works in)
  --about <text>       what it is for; you and your contacts see this
  --relay public       also reach contacts on other networks (or --relay <url>)
  --advertise <addr>   an address contacts can reach this machine at
  --tor                connect over Tor
  --data-dir <dir>     where your gossip profile is
  --version, --help";

fn list(v: Option<String>) -> Vec<String> {
    v.map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// `dir` with a leading `~` as a shell reads it: none has seen what a person
/// typed into the settings of a program.
fn at_home(dir: String, env: &dyn Fn(&str) -> Option<String>) -> String {
    let rest = dir.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with(['/', '\\']));
    let home = || env("HOME").or_else(|| env("USERPROFILE"));
    rest.and_then(|rest| Some(home()? + rest)).unwrap_or(dir)
}

/// A name for an agent that works in `folder`.
fn name_for(folder: &std::path::Path) -> String {
    let last = folder.file_name().unwrap_or_default().to_string_lossy();
    let plain = last.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' });
    let name: String = plain.skip_while(|c| *c == '.').take(32).collect();
    if agent_name_ok(&name) { name } else { "agent".into() }
}

/// `env` is a lookup so tests don't touch the process environment.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Config, String> {
    let folder = std::env::current_dir().unwrap_or_default();
    let mut name = env("GOSSIP_AGENT_NAME").unwrap_or_else(|| name_for(&folder));
    let mut about = env("GOSSIP_AGENT_ABOUT").unwrap_or_default();
    let mut data_dir = env("GOSSIP_AGENT_DATA_DIR").or_else(|| env("GOSSIP_DATA_DIR"));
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
            "--about" => about = value()?,
            "--data-dir" => data_dir = Some(at_home(value()?, env)),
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
        ([l], None, false) if l == "listen" => Command::Listen,
        ([s], None, false) if s == "session" => Command::Session,
        ([s], None, false) if s == "hold" => Command::Hold,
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

    if !agent_name_ok(&name) {
        return Err(format!("agent name {name:?}: use up to 32 of a-z, A-Z, 0-9, \".\", \"_\" and \"-\""));
    }
    let data_dir = data_dir.unwrap_or_else(gossip_client::default_data_dir);
    let daemon = env("GOSSIPD").unwrap_or_else(gossip_client::default_daemon);
    Ok(Config {
        name,
        data_dir,
        about,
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
        assert_eq!(c.name, "mcp", "the folder these tests run in");
        assert_eq!(c.data_dir, gossip_client::default_data_dir(), "the person's own account");
        assert_eq!(c.agent_dir(), std::path::Path::new(&c.data_dir).join("agents/mcp"));
        assert_eq!(c.daemon_cmd, vec!["gossipd"]);
        assert_eq!(c.transport_json(), Value::Null);
    }

    #[test]
    fn agents_are_named_after_their_folder() {
        for (folder, name) in [("/work/api", "api"), ("/work/my app", "my-app"), ("/home/x/.config", "config"),
                               ("/", "agent"), ("/work/...", "agent"), ("/work/caf\u{e9}", "caf-")] {
            assert_eq!(name_for(std::path::Path::new(folder)), name);
        }
        assert_eq!(name_for(std::path::Path::new(&format!("/{}", "x".repeat(99)))).len(), 32);
    }

    #[test]
    fn where_the_account_is() {
        let env = |k: &str| (k == "GOSSIP_DATA_DIR").then(|| "/person".to_string());
        assert_eq!(parse(&[], &env).unwrap().data_dir, "/person");
        let env = |k: &str| Some(k.to_string()).filter(|k| k.ends_with("DATA_DIR"));
        assert_eq!(parse(&[], &env).unwrap().data_dir, "GOSSIP_AGENT_DATA_DIR");
        assert_eq!(parse(&argv(&["--data-dir", "/d", "--about", "the api"]), &env).unwrap().data_dir, "/d");
        assert_eq!(parse(&argv(&["--about", "the api"]), &env).unwrap().about, "the api");
        // No shell has seen what somebody typed into a plugin's settings.
        let env = |k: &str| (k == "HOME").then(|| "/home/me".to_string());
        let at = |dir: &str| parse(&argv(&["--data-dir", dir]), &env).unwrap().data_dir;
        assert_eq!((at("~/.emacs.d/gossip"), at("~"), at("~sam/x")), ("/home/me/.emacs.d/gossip".into(), "/home/me".into(), "~sam/x".into()));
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
    fn rejects_path_like_names() {
        for bad in ["..", ".", "a/b", "a\\b", "", "a b", ".x"] {
            let args: Vec<String> = vec!["--name".into(), bad.into()];
            assert!(parse(&args, &|_| None).is_err(), "name {bad:?} accepted");
        }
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
        assert_eq!(parse(&["listen".into()], &|_| None).unwrap().command, Command::Listen);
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
