//! `gossip-mcp session`: stands beside a Claude Code session, started by our
//! plugin, and tells a gossip that runs what goes on in it. It never starts
//! gossip, and the session never waits for it.

use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gossip_client::{Client, Notification};
use serde_json::{json, Value};

use crate::config::Config;
use crate::rows::{Session, MOST_ROWS};

/// How often to look whether gossip runs now.
const RETRY: Duration = Duration::from_secs(2);
/// Words that come this close together go out together.
const TOGETHER: Duration = Duration::from_millis(80);
/// A gossip that takes this long to answer is as good as none.
const PATIENCE: Duration = Duration::from_secs(10);

enum Heard {
    Event(Value),
    /// The person wrote to it in gossip, or stops it.
    Order(Notification),
    /// This link to gossip is, by its number.
    Lost(u64),
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn listen(to: Sender<Heard>) {
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        if let Ok(event) = serde_json::from_slice(&line) {
            if to.send(Heard::Event(event)).is_err() {
                return;
            }
        }
    }
    // The session is over, and nobody waits for a gossip that hangs.
    std::process::exit(0);
}

/// Put `news` after what is in `all` already, to go out together.
fn join(all: &mut Value, news: Value) {
    if all.is_null() || news["fresh"] == true {
        let got = all.get("got").filter(|_| news.get("got").is_none()).cloned();
        *all = news;
        if let Some(got) = got {
            all["got"] = got;
        }
        return;
    }
    let (Value::Object(all), Value::Object(news)) = (all, news) else { return };
    if news.contains_key("written") {
        // What was being written is in a row now.
        all.remove("write");
    }
    if news.contains_key("state") {
        all.remove("ask");
    }
    for (key, v) in news {
        match (key.as_str(), all.get_mut(&key), v) {
            ("rows", Some(Value::Array(rows)), Value::Array(more)) => rows.extend(more),
            ("write", Some(Value::String(s)), Value::String(more)) => s.push_str(&more),
            (_, _, v) => {
                all.insert(key, v);
            }
        }
    }
}

pub fn run(cfg: &Config) {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let Some(id) = env("CLAUDE_CODE_SESSION_ID") else {
        return crate::log("this is for our Claude Code plugin, which starts it beside each session");
    };
    let (to, from) = channel();
    let ends = to.clone();
    std::thread::spawn(move || listen(to));
    let mut session = Session::default();
    session.first = (now() * 1000.0) as u64;
    let folder = env("CLAUDE_PROJECT_DIR").unwrap_or_else(|| std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
    session.about.insert("folder".into(), json!(folder));
    session.about.insert("state".into(), json!("idle"));
    // When it was begun or resumed: what was said before has no time.
    session.about.insert("ts".into(), json!(now()));
    let mut login = format!("session:{id}");
    if let Some(pid) = env("CLAUDE_PID").and_then(|p| p.parse::<u64>().ok()) {
        session.about.insert("claude".into(), json!(pid));
        // The same one can go on in two terminals.
        login += &format!("-{pid}");
    }
    follow(&from, &ends, &mut session, &format!("{}/gossip.port", cfg.data_dir), &login);
}

fn follow(from: &Receiver<Heard>, ends: &Sender<Heard>, session: &mut Session, control: &str, login: &str) {
    let (mut link, mut links): (Option<Client>, u64) = (None, 0);
    let mut tried: Option<Instant> = None;
    loop {
        if link.is_none() && tried.is_none_or(|t| t.elapsed() >= RETRY) {
            tried = Some(Instant::now());
            // It may not run, or be an older one that knows no sessions.
            if let Ok((client, notes)) = Client::connect_as(control, Some(login)) {
                links += 1;
                let (ends, n) = (ends.clone(), links);
                std::thread::spawn(move || {
                    notes.iter().filter(|n| matches!(&n.method[..], "session/send" | "session/stop" | "session/answer")).for_each(|n| drop(ends.send(Heard::Order(n))));
                    ends.send(Heard::Lost(n)).ok();
                });
                link = Some(client).filter(|l| l.request_timeout("session/update", session.whole(), PATIENCE).is_ok());
            }
        }
        let mut news = Value::Null;
        let mut next = match link {
            Some(_) => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
            None => from.recv_timeout(RETRY),
        };
        let until = Instant::now() + TOGETHER;
        // No longer than that, however much more there is.
        loop {
            match next {
                Ok(Heard::Event(event)) => {
                    if let Some(new) = session.take(&event, now()) {
                        join(&mut news, new);
                    }
                }
                Ok(Heard::Order(n)) => {
                    let (order, new) = match &n.method[..] {
                        "session/stop" => (Some(json!({"do": "stop"})), Value::Null),
                        "session/answer" => (session.answer(&n.params), session.now_asks().unwrap_or_default()),
                        _ => session.order(n.params["text"].as_str().unwrap_or("")),
                    };
                    if let Some(order) = order {
                        writeln!(std::io::stdout(), "{order}").ok();
                    }
                    if !n.params["n"].is_null() {
                        join(&mut news, json!({"got": n.params["n"]}));
                    }
                    join(&mut news, new);
                }
                Ok(Heard::Lost(n)) => drop(link.take_if(|_| n == links)),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => break,
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            next = from.recv_timeout(left);
        }
        if news["rows"].as_array().is_some_and(|rows| rows.len() > MOST_ROWS) {
            let got = news["got"].take();
            news = session.whole();
            news["got"] = got;
        }
        if !news.is_null() {
            link.take_if(|l| l.request_timeout("session/update", news, PATIENCE).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_that_go_out_together() {
        let join = |list: &[Value]| {
            let mut all = Value::Null;
            list.iter().for_each(|v| super::join(&mut all, v.clone()));
            all
        };
        assert_eq!(join(&[json!({"write": "a"}), json!({"write": "b"})]), json!({"write": "ab"}));
        assert_eq!(
            join(&[json!({"write": "a"}), json!({"rows": [1], "written": true}), json!({"rows": [2]}), json!({"write": "b"})]),
            json!({"rows": [1, 2], "written": true, "write": "b"})
        );
        assert_eq!(join(&[json!({"state": "asks", "ask": {"text": "x"}}), json!({"state": "working"})]), json!({"state": "working"}));
        assert_eq!(join(&[json!({"write": "a"}), json!({"fresh": true, "rows": []})]), json!({"fresh": true, "rows": []}));
        // What it got is said whatever else there is.
        assert_eq!(join(&[json!({"got": 1, "waiting": ["x"]}), json!({"fresh": true, "rows": []})]), json!({"fresh": true, "rows": [], "got": 1}));
        assert_eq!(join(&[json!({"got": 1}), json!({"got": 2})]), json!({"got": 2}));
    }
}
