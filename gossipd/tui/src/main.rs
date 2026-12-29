mod app;
mod edit;
mod page;
mod paths;
mod plain;
mod rich;
mod run;
#[cfg(test)]
mod status_tests;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod ui;

use std::io::IsTerminal;

use gossip_client::serde_json::{json, Value};
use gossip_client::Client;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

pub struct Args {
    pub data_dir: String,
    pub daemon_cmd: Vec<String>,
    pub name: String,
    pub import: Option<String>,
    pub max_attempts: Option<u32>,
    /// `--relay <url|public>`, repeatable.
    pub relays: Vec<String>,
    pub plain: bool,
    pub still: bool,
}

impl Args {
    pub fn control_file(&self) -> String {
        format!("{}/gossip.port", self.data_dir)
    }

    pub fn init_params(&self) -> Value {
        let mut params = json!({"data-dir": self.data_dir, "display-name": self.name});
        if let Some(n) = self.max_attempts {
            params["backoff"] = json!({"max-attempts": n});
        }
        if !self.relays.is_empty() {
            params["transport"] = json!({"allow-relays": true, "relay-urls": self.relays});
        }
        params
    }
}

fn resolve_args() -> Args {
    let mut args = std::env::args().skip(1);
    let mut a = Args {
        data_dir: env_or("GOSSIP_DATA_DIR", &gossip_client::default_data_dir()),
        daemon_cmd: vec![env_or("GOSSIPD", &gossip_client::default_daemon())],
        name: std::env::var("GOSSIP_NAME").unwrap_or_default(),
        import: None,
        max_attempts: std::env::var("GOSSIP_MAX_ATTEMPTS").ok().and_then(|v| v.parse().ok()),
        relays: Vec::new(),
        plain: false,
        still: std::env::var_os("GOSSIP_STILL").is_some_and(|v| !v.is_empty() && v != "0"),
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" => {
                println!("gossip {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("{USAGE}\n\n{}", plain::HELP);
                std::process::exit(0);
            }
            "--plain" => a.plain = true,
            "--still" => a.still = true,
            "--relay" => a.relays.extend(args.next()),
            "--data-dir" => a.data_dir = args.next().unwrap_or(a.data_dir),
            "--daemon" => a.daemon_cmd = args.next().map_or(a.daemon_cmd, |d| vec![d]),
            "--name" => a.name = args.next().unwrap_or(a.name),
            "--import" => a.import = args.next(),
            "--max-attempts" => a.max_attempts = args.next().and_then(|v| v.parse().ok()),
            other => {
                eprintln!("gossip: unknown option {other} (see gossip --help)");
                std::process::exit(2);
            }
        }
    }
    a
}

/// The gossip-mcp next to this program.
fn mcp_beside() -> Option<std::path::PathBuf> {
    let beside = std::env::current_exe().ok()?.with_file_name(format!("gossip-mcp{}", std::env::consts::EXE_SUFFIX));
    beside.is_file().then_some(beside)
}

/// Where gossip-mcp is, if it isn't on `PATH`: the plugin that wakes sessions
/// knows only its name.
fn mcp_missing() -> Option<String> {
    let dirs = std::env::var_os("PATH").unwrap_or_default();
    let name = format!("gossip-mcp{}", std::env::consts::EXE_SUFFIX);
    let found = std::env::split_paths(&dirs).any(|d| d.join(&name).is_file());
    (!found).then(|| mcp_beside().and_then(|p| Some(p.parent()?.display().to_string())).unwrap_or_default())
}

/// What gives a Claude Code session its place in this account.
pub fn agent_command(data_dir: &str) -> String {
    let quote = |s: &str| if s.contains(char::is_whitespace) { format!("\"{s}\"") } else { s.to_string() };
    let program = mcp_beside().map_or("gossip-mcp".into(), |p| p.display().to_string());
    let mut command = format!("claude mcp add gossip -- {}", quote(&program));
    if data_dir != gossip_client::default_data_dir() {
        let dir = std::path::absolute(data_dir).map_or(data_dir.into(), |d| d.display().to_string());
        command += &format!(" --data-dir {}", quote(&dir));
    }
    command
}

const USAGE: &str = "\
usage: gossip [options]
  --name <name>        what your contacts see
  --relay public       also reach contacts on other networks (or --relay <url>)
  --data-dir <dir>     use another profile
  --import <file>      restore a profile saved with /export
  --daemon <path>      the gossipd to run
  --max-attempts <n>   give up redialling a contact after n tries (default: never)
  --plain              one line at a time, for scripts and simple terminals
  --still              no animation (or set GOSSIP_STILL=1)
  --version, --help";

fn fail(msg: &str) -> ! {
    eprintln!("gossip: {msg}");
    std::process::exit(1);
}

fn main() {
    let args = resolve_args();

    if let Some(archive) = &args.import {
        if std::path::Path::new(&format!("{}/identity.key", args.data_dir)).exists() {
            fail(&format!("{} already has a profile; import into a fresh --data-dir", args.data_dir));
        }
        match gossip_client::import_profile(archive, &args.data_dir) {
            Ok(node) => println!("gossip: imported profile {node} into {}", args.data_dir),
            Err(e) => fail(&format!("import failed: {e}")),
        }
    }

    // Only the daemon's own problems: with no internet, a library of ours
    // reports an error every two seconds.
    if std::env::var_os("RUST_LOG").is_none() {
        std::env::set_var("RUST_LOG", "gossipd=warn");
    }

    let screen = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !args.plain && screen && std::env::var("TERM").map_or(true, |t| t != "dumb") {
        if let Err(e) = run::run(args) {
            fail(&e);
        }
        return;
    }

    let (client, notifications) = Client::connect_or_spawn(&args.control_file(), &args.daemon_cmd)
        .unwrap_or_else(|e| fail(&format!("cannot reach or start daemon {:?}: {e}", args.daemon_cmd[0])));
    let client = std::sync::Arc::new(client);
    #[cfg(unix)]
    {
        let client = client.clone();
        run::heed_signals(move || {
            run::leave(Some(client));
            std::process::exit(1);
        });
    }
    let init = client.request("init", args.init_params()).unwrap_or_else(|e| fail(&e));
    init["warning"].as_str().inspect(|w| eprintln!("gossip: {w}"));
    let node_id = init["node-id"].as_str().unwrap_or("?").to_string();
    plain::run(client, notifications, node_id, args.data_dir);
}
