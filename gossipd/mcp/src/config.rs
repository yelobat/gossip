//! Command line and environment for one agent.

use serde_json::{json, Value};

#[derive(Debug)]
pub struct Config {
    pub name: String,
    pub data_dir: String,
    pub daemon_cmd: Vec<String>,
    pub relays: Vec<String>,
    pub tor: bool,
    pub advertise: Vec<String>,
    pub print_ticket: bool,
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

fn list(v: Option<String>) -> Vec<String> {
    v.map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// Whether two directory paths name the same place: resolved through the
/// filesystem (symlinks) when both exist, else by lexically removing `.`,
/// `..` and repeated or trailing slashes from absolute forms.
fn same_dir(a: &str, b: &str) -> bool {
    use std::path::{Component, Path, PathBuf};
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    let lexical = |p: &str| {
        let p = std::path::absolute(Path::new(p)).unwrap_or_else(|_| PathBuf::from(p));
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other),
            }
        }
        out
    };
    lexical(a) == lexical(b)
}

/// `env` is a lookup so tests don't touch the process environment.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Config, String> {
    let mut name = env("GOSSIP_AGENT_NAME").unwrap_or_else(|| "agent".into());
    let mut data_dir = env("GOSSIP_AGENT_DATA_DIR");
    let mut relays = list(env("GOSSIP_AGENT_RELAYS"));
    let mut tor = env("GOSSIP_AGENT_TOR").is_some_and(|v| v == "1");
    let mut advertise = list(env("GOSSIP_AGENT_ADVERTISE"));
    let mut print_ticket = false;
    let (mut flag_relays, mut flag_adv) = (Vec::new(), Vec::new());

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
            other => return Err(format!("unknown argument {other}")),
        }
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
    let daemon = env("GOSSIPD").unwrap_or_else(|| "gossipd".into());
    Ok(Config {
        name,
        data_dir,
        daemon_cmd: vec![daemon],
        relays,
        tor,
        advertise,
        print_ticket,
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

    #[test]
    fn print_ticket_flag() {
        assert!(parse(&["--print-ticket".into()], &|_| None).unwrap().print_ticket);
    }
}
