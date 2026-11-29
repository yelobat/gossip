use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gossipd_core::frame::{auth_frame_matches, FrameDecoder, FrameError};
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

fn make_handle(notifier: &Notifier) -> (ClientHandle, mpsc::UnboundedReceiver<Arc<Vec<u8>>>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = ClientHandle {
        id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        tx,
    };
    notifier.register(handle.clone());
    (handle, rx)
}

pub fn serve_stdio(requests: Requests, notifier: &Notifier) {
    let (handle, mut rx) = make_handle(notifier);

    tokio::task::spawn_blocking(move || {
        let mut out = std::io::stdout();
        while let Some(bytes) = rx.blocking_recv() {
            if out.write_all(&bytes).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    });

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
                Err(e) => tracing::warn!("accept failed: {e}"),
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
/// however they end (even SIGKILL). Off for Emacs/TUI.
#[derive(Clone)]
struct IdleExit {
    grace: Option<std::time::Duration>,
    clients: Arc<std::sync::atomic::AtomicUsize>,
    control_file: PathBuf,
    requests: Requests,
    notifier: Notifier,
}

impl IdleExit {
    fn from_env(control_file: PathBuf, requests: Requests, notifier: Notifier) -> Self {
        let grace = std::env::var("GOSSIPD_IDLE_EXIT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(std::time::Duration::from_millis);
        Self { grace, clients: Arc::default(), control_file, requests, notifier }
    }

    fn joined(&self) {
        self.clients.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn left(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        let Some(grace) = self.grace else { return };
        if self.clients.fetch_sub(1, SeqCst) != 1 {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            if me.clients.load(SeqCst) != 0 {
                return; // someone came back
            }
            // ponytail: a client connecting in the instant between this check
            // and exit loses the daemon and reports it; new starts after this
            // point find no control file and wait for our lock instead.
            std::fs::remove_file(&me.control_file).ok();
            tracing::info!("last client gone, shutting down");
            let (handle, _rx) = make_handle(&me.notifier);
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
    let (mut read, mut write) = stream.into_split();
    let mut decoder = FrameDecoder::new();
    if !authenticate(&mut read, &mut decoder, &token).await {
        return;
    }
    idle.joined();

    let (handle, mut rx) = make_handle(&notifier);
    tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if write.write_all(&bytes).await.is_err() {
                break;
            }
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
    requests.send((gone, handle)).await.ok();
    idle.left();
}

async fn authenticate<R>(read: &mut R, decoder: &mut FrameDecoder, token: &str) -> bool
where
    R: AsyncReadExt + Unpin,
{
    let mut chunk = [0u8; 8192];
    loop {
        match decoder.next_frame() {
            Ok(Some(body)) => return auth_frame_matches(&body, token),
            Ok(None) => {}
            Err(_) => return false,
        }
        let n = match read.read(&mut chunk).await {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        decoder.feed(&chunk[..n]);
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
