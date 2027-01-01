use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;

use gossipd_core::frame::{auth_frame_matches, FrameDecoder, FrameError};
use gossipd_core::log::agent_name_ok;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::state::random_nonce;
use crate::{ClientHandle, Notifier, Requests};

fn drain_frames<F: FnMut(Value) -> bool>(decoder: &mut FrameDecoder, mut on_request: F) -> bool {
    loop {
        match decoder.next_frame() {
            Ok(Some(body)) => {
                if let Ok(req) = serde_json::from_slice::<Value>(&body) {
                    if !on_request(req) {
                        return false;
                    }
                }
            }
            Ok(None) => return true,
            Err(e @ (FrameError::MissingContentLength | FrameError::BadContentLength)) => {
                tracing::warn!("framing error: {e}, closing connection");
                return false;
            }
        }
    }
}

/// Clients on the control port now.
static ATTACHED: AtomicUsize = AtomicUsize::new(0);
/// An app that quit wanted gossip to stop, but others were using it.
static STOP_WITH_THE_LAST: AtomicBool = AtomicBool::new(false);
/// The person opened an app: gossip runs until they stop it, even if it was
/// an agent that started it.
static STAY: AtomicBool = AtomicBool::new(false);

pub fn stay() {
    STAY.store(true, SeqCst);
    STOP_WITH_THE_LAST.store(false, SeqCst);
}

pub fn attached() -> usize {
    ATTACHED.load(SeqCst)
}

/// Whether to stop now, for a client that would like that but not cut others
/// off. If not, it happens when the last one leaves.
pub fn may_stop() -> bool {
    let alone = ATTACHED.load(SeqCst) <= 1;
    STOP_WITH_THE_LAST.store(!alone, SeqCst);
    alone
}

fn make_handle(notifier: &Notifier, agent: &str, conn: Option<crate::inside::Ports>) -> (ClientHandle, mpsc::UnboundedReceiver<Arc<Vec<u8>>>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = ClientHandle {
        agent: agent.into(),
        conn,
        id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        tx,
        waiting: Default::default(),
        cut: Default::default(),
    };
    notifier.register(handle.clone());
    (handle, rx)
}

pub fn serve_stdio(requests: Requests, notifier: &Notifier) {
    let (handle, mut rx) = make_handle(notifier, "", None);

    let waiting = handle.waiting.clone();
    tokio::task::spawn_blocking(move || {
        let mut out = std::io::stdout();
        while let Some(bytes) = rx.blocking_recv() {
            if out.write_all(&bytes).and_then(|_| out.flush()).is_err() {
                break;
            }
            waiting.fetch_sub(bytes.len(), SeqCst);
        }
    });

    ATTACHED.fetch_add(1, SeqCst);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut decoder = FrameDecoder::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = match stdin.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            decoder.feed(&chunk[..n]);
            let alive = drain_frames(&mut decoder, |req| {
                requests.blocking_send((req, handle.clone())).is_ok()
            });
            if !alive {
                break;
            }
        }
        let gone = serde_json::json!({"jsonrpc": "2.0", "method": "client/gone"});
        requests.blocking_send((gone, handle)).ok();
        ATTACHED.fetch_sub(1, SeqCst);
    });
}

pub async fn serve_control(control_file: PathBuf, requests: Requests, notifier: Notifier) {
    if let Some(parent) = control_file.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return tracing::error!("cannot create {}: {e}", parent.display());
        }
    }
    let lock = wait_for_lock(&control_file).await;
    let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
        Ok(l) => l,
        Err(e) => return tracing::error!("cannot bind control port: {e}"),
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let token = Arc::new(hex(&random_nonce()));
    if let Err(e) = std::fs::write(&control_file, format!("{port}\n{token}\n")) {
        return tracing::error!("cannot write {}: {e}", control_file.display());
    }
    restrict(&control_file);
    tracing::info!(port, "listening for clients");

    let idle = IdleExit::from_env(control_file.clone(), requests.clone(), notifier.clone());
    tokio::spawn(async move {
        let _lock = lock;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    stream.set_nodelay(true).ok();
                    tokio::spawn(serve_conn(
                        stream,
                        requests.clone(),
                        notifier.clone(),
                        token.clone(),
                        idle.clone(),
                    ));
                }
                Err(e) => {
                    tracing::warn!("accept failed: {e}");
                    tokio::time::sleep(SECOND).await; // it may go on failing
                }
            }
        }
    });
}

/// Take the profile lock. If it's held but no control file exists, the owner
/// is shutting down (it removes the file first): wait for it rather than
/// leaving the client that started us with no daemon at all.
async fn wait_for_lock(control_file: &Path) -> std::fs::File {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(l) = acquire_lock(&control_file.with_extension("lock")) {
            return l;
        }
        if control_file.exists() || tokio::time::Instant::now() > deadline {
            tracing::info!("another gossipd already owns this profile, exiting");
            std::process::exit(0);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// `GOSSIPD_IDLE_EXIT_MS=<ms>` (set by gossip-mcp): once the last control
/// client disconnects and none reconnects within that grace, remove the
/// control file and shut down. Ties an agent's presence to its sessions,
/// however they end (even SIGKILL). Off for Emacs/TUI, until one of them quits
/// while others are attached (`may_stop`).
#[derive(Clone)]
struct IdleExit {
    grace: Option<std::time::Duration>,
    control_file: PathBuf,
    requests: Requests,
    notifier: Notifier,
}

const SECOND: std::time::Duration = std::time::Duration::from_secs(1);

impl IdleExit {
    fn from_env(control_file: PathBuf, requests: Requests, notifier: Notifier) -> Self {
        let grace = std::env::var("GOSSIPD_IDLE_EXIT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(std::time::Duration::from_millis);
        Self { grace, control_file, requests, notifier }
    }

    fn joined(&self) {
        ATTACHED.fetch_add(1, SeqCst);
    }

    fn left(&self) {
        if ATTACHED.fetch_sub(1, SeqCst) != 1 {
            return;
        }
        let wanted = STOP_WITH_THE_LAST.load(SeqCst);
        let Some(grace) = self.grace.filter(|_| wanted || !STAY.load(SeqCst)).or(wanted.then_some(SECOND)) else { return };
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            if ATTACHED.load(SeqCst) != 0 {
                return; // someone came back
            }
            // ponytail: a client connecting in the instant between this check
            // and exit loses the daemon and reports it; new starts after this
            // point find no control file and wait for our lock instead.
            std::fs::remove_file(&me.control_file).ok();
            tracing::info!("last client gone, shutting down");
            let (handle, _rx) = make_handle(&me.notifier, "", None);
            let req = serde_json::json!({"jsonrpc": "2.0", "id": null, "method": "shutdown"});
            me.requests.send((req, handle)).await.ok();
        });
    }
}

async fn serve_conn(
    stream: TcpStream,
    requests: Requests,
    notifier: Notifier,
    token: Arc<String>,
    idle: IdleExit,
) {
    let port = |a: std::io::Result<std::net::SocketAddr>| a.map_or(0, |a| a.port());
    let conn = Some((port(stream.peer_addr()), port(stream.local_addr())));
    let (mut read, mut write) = stream.into_split();
    let mut decoder = FrameDecoder::new();
    let Some(agent) = authenticate(&mut read, &mut decoder, &token).await else { return };
    // Somebody's session only tells us things; it is no reason to go on.
    let counts = crate::sessions::id_of(&agent).is_none();
    if counts {
        idle.joined();
    }

    let (handle, mut rx) = make_handle(&notifier, &agent, conn);
    let (waiting, cut) = (handle.waiting.clone(), handle.cut.clone());
    tokio::spawn(async move {
        let pass = async {
            while let Some(bytes) = rx.recv().await {
                if write.write_all(&bytes).await.is_err() {
                    break;
                }
                waiting.fetch_sub(bytes.len(), SeqCst);
            }
        };
        tokio::select! {
            _ = pass => {}
            _ = cut.notified() => tracing::warn!("a client reads nothing any more, closing its connection"),
        }
    });

    let mut chunk = [0u8; 8192];
    loop {
        let mut pending = Vec::new();
        let alive = drain_frames(&mut decoder, |req| {
            pending.push(req);
            true
        });
        for req in pending {
            if requests.send((req, handle.clone())).await.is_err() {
                return;
            }
        }
        if !alive {
            break;
        }
        let n = match read.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        decoder.feed(&chunk[..n]);
    }
    let gone = serde_json::json!({"jsonrpc": "2.0", "method": "client/gone"});
    notifier.forget(handle.id());
    requests.send((gone, handle)).await.ok();
    if counts {
        idle.left();
    }
}

/// The agent a client logs in as ("" for the person), if it may come in.
async fn authenticate<R>(read: &mut R, decoder: &mut FrameDecoder, token: &str) -> Option<String>
where
    R: AsyncReadExt + Unpin,
{
    let mut chunk = [0u8; 8192];
    loop {
        match decoder.next_frame() {
            Ok(Some(body)) => return login(&body, token),
            Ok(None) => {}
            Err(_) => return None,
        }
        let n = match read.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        decoder.feed(&chunk[..n]);
    }
}

fn login(body: &[u8], token: &str) -> Option<String> {
    let frame: Value = serde_json::from_slice(body).ok().filter(|_| auth_frame_matches(body, token))?;
    match &frame["agent"] {
        Value::Null => Some(String::new()),
        // Never the person by mistake: a name we can't use is refused.
        name => name.as_str().filter(|n| agent_name_ok(n) || crate::sessions::id_of(n).is_some()).map(str::to_string),
    }
}

fn acquire_lock(path: &Path) -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()?;
    file.try_lock().ok().map(|()| file)
}

fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).ok();
}

#[cfg(not(unix))]
fn restrict(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_never_gets_in_as_the_person() {
        let login = |frame: &str| login(frame.as_bytes(), "secret");
        assert_eq!(login(r#"{"auth":"secret"}"#).as_deref(), Some(""));
        assert_eq!(login(r#"{"auth":"secret","agent":"claude"}"#).as_deref(), Some("claude"));
        for bad in [r#"{"auth":"wrong"}"#, r#"{"auth":"wrong","agent":"claude"}"#, r#"{"auth":"secret","agent":""}"#,
                    r#"{"auth":"secret","agent":"a/b"}"#, r#"{"auth":"secret","agent":7}"#] {
            assert_eq!(login(bad), None, "{bad}");
        }
    }
}
