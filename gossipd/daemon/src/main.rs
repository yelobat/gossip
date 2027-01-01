mod agents;
mod blob;
mod docs;
mod groups;
mod inside;
mod keys;
mod labels;
mod listen;
mod net;
mod pack;
mod peer;
mod preview;
mod rpc;
mod sessions;
mod state;
mod store;
mod sync;
mod tor;
mod trust;

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use gossipd_core::frame::encode_frame;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};

#[derive(Clone)]
pub struct ClientHandle {
    id: u64,
    /// The agent this client works for; empty for the person's own apps.
    agent: Arc<str>,
    /// How it is connected, unless it started us and talks to us directly.
    conn: Option<inside::Ports>,
    tx: mpsc::UnboundedSender<Arc<Vec<u8>>>,
    /// The bytes it has yet to read. Once there are too many, `cut` ends its
    /// connection: an app that was stopped would have us keep them for days.
    waiting: Arc<AtomicUsize>,
    cut: Arc<Notify>,
}

const MOST_WAITING: usize = 64 * 1024 * 1024;

impl ClientHandle {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn agent(&self) -> &str {
        &self.agent
    }

    pub fn conn(&self) -> Option<inside::Ports> {
        self.conn
    }

    fn send(&self, payload: &Value) {
        self.pass(Arc::new(encode_frame(payload.to_string().as_bytes())));
    }

    fn pass(&self, bytes: Arc<Vec<u8>>) -> bool {
        if self.waiting.fetch_add(bytes.len(), Relaxed) > MOST_WAITING {
            self.cut.notify_one();
            return false;
        }
        self.tx.send(bytes).is_ok()
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: String) {
        self.send(&json!({"jsonrpc": "2.0", "id": id,
                          "error": {"code": code, "message": message}}));
    }
}

#[derive(Clone, Default)]
pub struct Notifier {
    clients: Arc<Mutex<Vec<ClientHandle>>>,
    /// Our account's id, once known.
    me: Arc<std::sync::OnceLock<String>>,
}

impl Notifier {
    fn new() -> Self {
        Self::default()
    }

    fn register(&self, handle: ClientHandle) {
        self.clients.lock().unwrap().push(handle);
    }

    fn forget(&self, client: u64) {
        self.clients.lock().unwrap().retain(|c| c.id != client);
    }

    /// Tell the person's apps, and those agents `params` names as `from` or
    /// `to`: they don't hear of anything else, nor of what is `held` back.
    pub fn notify(&self, method: &str, params: Value) {
        let concerns = |agent: &str| {
            params["held"] != true && ["from", "to"].iter().any(|k| {
                let (account, name) = agents::split(params[k].as_str().unwrap_or_default());
                name == agent && self.me.get().is_some_and(|me| me == account)
            })
        };
        let bytes = {
            let payload = json!({"jsonrpc": "2.0", "method": method, "params": &params});
            Arc::new(encode_frame(payload.to_string().as_bytes()))
        };
        self.clients
            .lock()
            .unwrap()
            .retain(|c| !(c.agent.is_empty() || concerns(&c.agent)) || c.pass(bytes.clone()));
    }

    pub fn notify_client(&self, id: u64, method: &str, params: Value) {
        let payload = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let bytes = Arc::new(encode_frame(payload.to_string().as_bytes()));
        for c in self.clients.lock().unwrap().iter() {
            if c.id == id {
                c.pass(bytes.clone());
            }
        }
    }
}

pub type Requests = mpsc::Sender<(Value, ClientHandle)>;

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version") {
        return println!("gossipd {}", env!("CARGO_PKG_VERSION"));
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        // Our stderr may be a pipe to a session that has ended. By default a
        // failed write panics, which killed the task that shuts us down.
        .log_internal_errors(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "gossipd=info,warn".into()),
        )
        .init();

    let notifier = Notifier::new();
    let (req_tx, mut req_rx) = mpsc::channel::<(Value, ClientHandle)>(64);

    listen::serve_stdio(req_tx.clone(), &notifier);
    if let Ok(path) = std::env::var("GOSSIPD_CONTROL") {
        listen::serve_control(path.into(), req_tx.clone(), notifier.clone()).await;
    }
    drop(req_tx);

    let mut daemon = rpc::Daemon::new(notifier);
    tracing::info!("gossipd up");
    while let Some((request, origin)) = req_rx.recv().await {
        daemon.handle(request, &origin).await;
    }
    tracing::info!("all clients gone, exiting");
    daemon.close().await;
    // A folder that is still being packed would hold us up.
    std::process::exit(0);
}
