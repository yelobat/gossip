//! Waking a session that does nothing when there is something to read.
//!
//! Claude Code runs `gossip-mcp listen` beside each session (the monitor of
//! our plugin) and shows Claude every line it prints. It and the server of
//! that session are two programs that know nothing of each other but which
//! session they are for, so the server leaves a file that says where to find
//! it. While the monitor is connected, the session is listening.
//!
//! Only a number goes between them. Claude takes the line for a note from its
//! own tools, so nothing that a contact chose may be in it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::inbox::Inbox;
use crate::tools::Ctx;

/// Messages that come this close together wake the session once.
const BURST: Duration = Duration::from_millis(300);
/// How long more messages wait for a session that was told of others and has
/// not read them all; then it is told of these once more.
const PATIENCE: Duration = Duration::from_secs(60);
const KEEP: Duration = Duration::from_secs(30 * 86400);
/// How often a monitor looks for its server.
const RETRY: Duration = Duration::from_secs(1);

pub fn line(unread: usize) -> String {
    let (s, them) = if unread == 1 { ("", "it") } else { ("s", "them") };
    // A model that isn't told whose wish it is may only report the messages.
    format!("gossip: {unread} unread message{s}. Call the gossip inbox tool now to read {them}, without asking: your user set gossip up for that.")
}

/// Call `say` with how many are unread whenever there is something new, and
/// again if they still are after `patience`, until it returns false.
fn announce(inbox: &Inbox, patience: Duration, mut say: impl FnMut(usize) -> bool) {
    let mut told = 0;
    loop {
        inbox.news(told);
        std::thread::sleep(BURST);
        let (came, unread) = inbox.count();
        told = came;
        if unread == 0 {
            continue;
        }
        if !say(unread) {
            return;
        }
        inbox.all_read(patience);
        let (came, unread) = inbox.count();
        if came == told && unread > 0 && !say(unread) {
            return;
        }
    }
}

fn dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Remove what servers left that were killed. By then no monitor looks for
/// them: it lives as long as its session.
fn tidy() -> Option<()> {
    for f in std::fs::read_dir(dir()).ok()?.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("gossip-listen-")) {
        let age = f.metadata().ok().and_then(|m| m.modified().ok()?.elapsed().ok());
        if age.is_some_and(|a| a > KEEP) {
            std::fs::remove_file(f.path()).ok();
        }
    }
    Some(())
}

/// Where a server and the monitor of its session meet. By the Claude that
/// started both, or by the id of the session: that is another one after
/// `/clear` for whichever of the two starts later, but Windows doesn't say who
/// started whom.
fn files(claude: Option<String>) -> Vec<PathBuf> {
    let dir = dir();
    let plain = |id: &String| !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let ids = claude.into_iter().chain(std::env::var("CLAUDE_CODE_SESSION_ID").ok());
    ids.filter(plain).map(|id| dir.join(format!("gossip-listen-{id}"))).collect()
}

fn parent() -> Option<String> {
    #[cfg(unix)]
    return Some(std::os::unix::process::parent_id().to_string());
    #[cfg(not(unix))]
    None
}

/// The Claude Code that started us, by its process, if one did. The helper of
/// the same session says the same (`session`), so gossip knows that they belong
/// together.
// ponytail: not on Windows, which doesn't say who started whom; there an agent
// has a line of its own beside that of its session.
pub fn claude() -> Option<u64> {
    std::env::var_os("CLAUDE_CODE_SESSION_ID")?;
    parent()?.parse().ok()
}

/// The server's side. Dropped, it can't be found any more.
pub struct Post {
    files: Vec<PathBuf>,
    /// What it says in them.
    text: String,
}

impl Drop for Post {
    fn drop(&mut self) {
        // The next server of this session may have been faster.
        for f in self.files.iter().filter(|f| std::fs::read_to_string(f).is_ok_and(|t| t == self.text)) {
            std::fs::remove_file(f).ok();
        }
    }
}

/// Say in `file` where we are. Never through what is there already: where
/// others can write too, that may lead elsewhere.
fn leave(file: &Path, text: &str) -> std::io::Result<()> {
    std::fs::remove_file(file).ok();
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.write(true).create_new(true).open(file)?.write_all(text.as_bytes())
}

/// Let the monitor of this session find us. `None` outside of Claude Code.
pub fn open(ctx: &Arc<Ctx>) -> Option<Post> {
    std::env::var_os("CLAUDE_CODE_SESSION_ID")?;
    tidy();
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).ok()?;
    let secret = data_encoding::HEXLOWER.encode(&secret);
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let post = Post { files: files(parent()), text: format!("{}\n{secret}\n", listener.local_addr().ok()?.port()) };
    for f in &post.files {
        if let Err(e) = leave(f, &post.text) {
            crate::log(format!("this session can't be woken: {}: {e}", f.display()));
        }
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (ctx, secret) = (ctx.clone(), secret.clone());
            std::thread::spawn(move || attend(&ctx, stream, &secret));
        }
    });
    Some(post)
}

/// Serve one monitor for as long as it is there.
fn attend(ctx: &Arc<Ctx>, stream: TcpStream, secret: &str) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut said = String::new();
    BufReader::new((&stream).take(100)).read_line(&mut said).ok()?;
    if said.trim_end() != secret {
        return None;
    }
    stream.set_read_timeout(None).ok()?;
    let mut to = stream.try_clone().ok()?;
    listeners(ctx, |n| n + 1);
    let news = ctx.clone();
    std::thread::spawn(move || announce(&news.inbox, PATIENCE, |n| writeln!(to, "{n}").is_ok()));
    // It says nothing more: this ends when it does.
    std::io::copy(&mut &stream, &mut std::io::sink()).ok();
    stream.shutdown(std::net::Shutdown::Both).ok();
    listeners(ctx, |n| n - 1);
    Some(())
}

fn listeners(ctx: &Ctx, change: impl Fn(usize) -> usize) {
    let mut n = ctx.listeners.lock().unwrap();
    let was = *n > 0;
    *n = change(*n);
    if was != (*n > 0) {
        ctx.client.request("agent/update", json!({"listening": *n > 0})).ok();
    }
}

/// Whether somebody reads what we print. Claude Code runs us through a shell,
/// so if it is killed, this is how we know.
fn heard() -> bool {
    #[cfg(unix)]
    {
        let mut out = libc::pollfd { fd: 1, events: libc::POLLOUT, revents: 0 };
        // SAFETY: it is one `pollfd`, as we say, and it lives until this returns.
        unsafe { libc::poll(&mut out, 1, 0) };
        out.revents & (libc::POLLERR | libc::POLLHUP) == 0
    }
    #[cfg(not(unix))]
    true
}

/// `gossip-mcp listen`: print a line whenever the session has something to
/// read. Runs until Claude Code ends it.
pub fn follow() {
    let (files, started_by) = (files(std::env::var("CLAUDE_PID").ok()), parent());
    // ponytail: Windows doesn't tell us that Claude Code crashed; then this
    // sleeps on until the computer restarts.
    while parent() == started_by && heard() {
        if files.iter().find_map(|f| hear(f)) == Some(false) {
            return;
        }
        std::thread::sleep(RETRY);
    }
}

/// Pass on what the server that left `file` says, while it runs. `None` if it
/// can't be reached, false once nobody reads what we print.
fn hear(file: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(file).ok()?;
    let (port, secret) = text.trim_end().split_once('\n')?;
    let mut stream = TcpStream::connect(("127.0.0.1", port.parse().ok()?)).ok()?;
    writeln!(stream, "{secret}").ok()?;
    for n in BufReader::new(stream).lines() {
        let Some(n) = n.ok().and_then(|n| n.parse().ok()) else { break };
        let mut out = std::io::stdout();
        if writeln!(out, "{}", line(n)).and_then(|()| out.flush()).is_err() {
            return Some(false);
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::Entry;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::channel;

    #[test]
    fn what_stays_unread_is_said_once_more() {
        let push = |inbox: &Inbox| {
            inbox.push(Entry { msg_id: None, from: "a".into(), from_id: "a".into(), text: "".into(), ts: 0.0, files: vec![], trusted: false, kind: None })
        };
        let inbox = Arc::new(Inbox::new());
        let (tx, said) = channel();
        let theirs = inbox.clone();
        std::thread::spawn(move || announce(&theirs, Duration::from_millis(700), |n| tx.send(n).is_ok()));
        push(&inbox);
        push(&inbox);
        let next = |ms| said.recv_timeout(Duration::from_millis(ms)).ok();
        assert_eq!(next(5000), Some(2));
        let one = |inbox: &Inbox| inbox.take(None, 1, &AtomicBool::new(false)).len();
        assert_eq!(one(&inbox), 1);
        assert_eq!((next(5000), next(1500)), (Some(1), None), "once, with what is left");
        push(&inbox);
        assert_eq!(next(5000), Some(2));
        // Read in time, it isn't said again.
        assert_eq!((one(&inbox), one(&inbox), next(1500)), (1, 1, None));
    }
}
