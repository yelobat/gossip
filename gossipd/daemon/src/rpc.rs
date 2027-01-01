use std::ops::Deref;
use std::sync::{Arc, Mutex};

use gossipd_core::backoff::BackoffCfg;
use gossipd_core::identity::{node_id, ROLE_IROH};
use gossipd_core::log::LogEntry;
use gossipd_core::ticket::{OnionEndpoint, Ticket};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents::{self, address, split};
use crate::groups;
use crate::labels;
use crate::keys::Keys;
use crate::net;
use crate::peer::ensure_peer;
use crate::sessions;
use crate::state::{msg_id, now_ts, PeerCmd, Shared};
use crate::store::{Contact, Store, View};
use crate::Notifier;

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "kebab-case", default)]
pub struct TorCfg {
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "kebab-case", default)]
pub struct TransportCfg {
    pub allow_relays: bool,
    pub relay_urls: Vec<String>,
    pub tor: TorCfg,
    pub advertised_addrs: Vec<String>,
}

/// How long a ticket waits for a relay to answer.
const RELAY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl TransportCfg {
    pub fn uses_relays(&self) -> bool {
        self.allow_relays && !self.relay_urls.is_empty()
    }

    /// Whether contacts can reach us the same way with both.
    fn same(&self, other: &Self) -> bool {
        let what = |t: &Self| {
            let relays = t.uses_relays().then(|| t.relay_urls.clone());
            (relays, t.tor.enabled, t.advertised_addrs.clone())
        };
        what(self) == what(other)
    }
}

pub struct Session {
    pub keys: Arc<Keys>,
    pub shared: Arc<Shared>,
}

impl Session {
    fn queue_entry(&self, contact: &Contact, kind: &str, body: &str, by: &str, to: &str) -> Result<(LogEntry, bool), (i64, String)> {
        self.shared.queue_entry(contact, kind, body, by, to)
    }

    /// Between the person and their agents nothing leaves this computer.
    fn local_entry(&self, kind: &str, body: &str, by: &str, to: &str) -> LogEntry {
        let (store, me) = (self.shared.store.lock().unwrap(), self.shared.my_master);
        let entry = LogEntry::sign_as(&self.keys.master, me, store.next_seq(&me, &me), kind, body, now_ts(), by, to);
        store.append(&entry);
        entry
    }

    /// Whether the person lets their agent `by` write to `to`.
    fn lets(&self, by: &str, to: &str) -> Result<(), (i64, String)> {
        let (store, me) = (self.shared.store.lock().unwrap(), &self.shared.my_id);
        if groups::apart(&store, me, &address(me, by), to) {
            return Err((-32003, "your user keeps you two apart, so this was not sent; they can change that in gossip".into()));
        }
        Ok(())
    }

    /// The contact at `address` and which agent of theirs is meant.
    fn recipient<'a>(&self, address: &'a str) -> Result<(Contact, &'a str), (i64, String)> {
        let (account, agent) = agents::split(address);
        let store = self.shared.store.lock().unwrap();
        let contact = store.contact(account).ok_or((-32602, format!("unknown recipient {address}")))?;
        let known: Vec<String> = agents::theirs(&store, account).into_iter().map(|a| a.name).collect();
        if agent.is_empty() || known.iter().any(|k| k == agent) {
            return Ok((contact, agent));
        }
        let known = if known.is_empty() { "none so far".into() } else { known.join(", ") };
        Err((-32602, format!("{} has told us of no agent {agent:?} (known: {known})", contact.name)))
    }
}

pub struct Daemon {
    notifier: Notifier,
    display_name: String,
    backoff: BackoffCfg,
    transport: TransportCfg,
    session: Option<Session>,
}

/// Where the files of a message are, one on each line: what was sent, or what
/// came and was saved.
fn places(store: &Store, contact: &str, mine: bool, e: &LogEntry) -> Option<String> {
    store.meta_get(&match mine {
        true => crate::blob::file_key("sent", contact, &e.seq.to_string()),
        false => crate::blob::recv_key(contact, Some(e.seq), &e.body),
    })
}

impl Daemon {
    pub fn new(notifier: Notifier) -> Self {
        Self {
            notifier,
            display_name: whoami(),
            backoff: BackoffCfg::default(),
            transport: TransportCfg::default(),
            session: None,
        }
    }

    /// Flush and stop the blob store. It batches its db writes, so exiting
    /// without this loses recent entries and strands their files on disk,
    /// where GC can never find them.
    pub async fn close(&self) {
        if let Some(s) = &self.session {
            // Close peer links gracefully so contacts see us go offline now,
            // not after the QUIC idle timeout (and queue instead of "sent").
            let quiet = s.shared.endpoint.close();
            if tokio::time::timeout(std::time::Duration::from_secs(3), quiet).await.is_err() {
                tracing::warn!("endpoint did not close within 3s");
            }
            let done = s.shared.blobs.shutdown();
            if tokio::time::timeout(std::time::Duration::from_secs(5), done).await.is_err() {
                tracing::warn!("blob store did not shut down within 5s");
            }
        }
    }

    fn node_id(&self) -> String {
        match &self.session {
            Some(s) => node_id(&s.keys.master.public()),
            None => "gsp1-uninitialized".into(),
        }
    }

    fn session(&self) -> Result<&Session, (i64, String)> {
        self.session
            .as_ref()
            .ok_or((-32002, "daemon not initialized, call init first".into()))
    }

    pub async fn handle(&mut self, request: Value, origin: &crate::ClientHandle) {
        let method = request["method"].as_str().unwrap_or("").to_string();
        let id = request["id"].clone();
        let params = request["params"].clone();
        let may = match sessions::id_of(origin.agent()) {
            Some(_) => sessions::may,
            None => agents::may,
        };
        if !origin.agent().is_empty() && !may(&method) {
            if !id.is_null() {
                origin.respond_error(&id, -32001, format!("{method} is up to the person whose account this is"));
            }
            return;
        }
        // These answer later, from their own task.
        let started = match method.as_str() {
            "blob/send" => Some(self.blob_send(params.clone(), id.clone(), origin.clone())),
            "contact/makeTicket" => Some(self.make_ticket(id.clone(), origin.clone())),
            "file/look" | "file/pack" | "file/inside" => Some(self.package(&method, params.clone(), id.clone(), origin.clone())),
            "file/preview" => Some(self.preview(&params, id.clone(), origin.clone())),
            _ => None,
        };
        if let Some(started) = started {
            if let Err((code, message)) = started {
                if !id.is_null() {
                    origin.respond_error(&id, code, message);
                }
            }
            return;
        }
        let result = self.dispatch(&method, params, &id, origin).await;
        if id.is_null() {
            return;
        }
        match result {
            Ok(result) => origin.respond(&id, result),
            Err((code, message)) => origin.respond_error(&id, code, message),
        }
    }

    async fn dispatch(
        &mut self,
        method: &str,
        params: Value,
        id: &Value,
        origin: &crate::ClientHandle,
    ) -> Result<Value, (i64, String)> {
        match method {
            "init" => self.init(params, origin).await,
            "identity/get" => Ok(self.identity(origin)),
            "agent/update" => {
                let was = agents::update(&self.session()?.shared, origin.id(), &params);
                Ok(json!({"ok": true, "was": was}))
            }
            "session/update" => {
                let id = sessions::id_of(origin.agent()).ok_or((-32602, "only a session has this to say".to_string()))?;
                sessions::update(&self.session()?.shared, origin.id(), id, &params).map_err(|e| (-32602, e))
            }
            "session/list" => Ok(sessions::list(&self.session()?.shared)),
            "session/send" | "session/stop" | "session/answer" => sessions::order(&self.session()?.shared, origin, method, &params).map_err(|e| (-32602, e)),
            "session/approving" => sessions::approving(&self.session()?.shared, origin, &params).map_err(|e| (-32602, e)),
            "session/watch" => sessions::watch(&self.session()?.shared, origin.id(), &params).map_err(|e| (-32602, e)),
            "identity/setName" => {
                if let Some(name) = params["name"].as_str() {
                    self.display_name = name.to_string();
                    if let Some(s) = &self.session {
                        s.shared
                            .store
                            .lock()
                            .unwrap()
                            .meta_set("display_name", name);
                    }
                }
                Ok(json!({"ok": true}))
            }
            "contact/list" => Ok(json!(self.contact_list(origin.agent()))),
            "contact/addTicket" => self.add_ticket(params, origin.agent()),
            "contact/remove" => self.remove_contact(params),
            "msg/send" => self.msg_send(params, origin.agent()),
            "msg/history" => self.msg_history(params, origin.agent()),
            "msg/unread" if !origin.agent().is_empty() => {
                let shared = &self.session()?.shared;
                let store = shared.store.lock().unwrap();
                Ok(messages(shared, &store, &agents::unread(shared, &store, origin.agent(), &params["since"])))
            }
            "msg/recent" => self.msg_recent(params),
            "msg/search" => self.msg_search(params),
            "conversation/list" => self.conversations(),
            "trust/list" => Ok(json!(crate::trust::all(&self.session()?.shared))),
            "trust/set" => crate::trust::set(&self.session()?.shared, &params).map_err(|e| (-32602, e)),
            "trust/end" => crate::trust::end(&self.session()?.shared, &params).map_err(|e| (-32602, e)),
            "msg/markRead" => self.mark_read(params),
            "group/list" => Ok(json!(groups::all(&self.session()?.shared.store.lock().unwrap()))),
            "group/set" => {
                let shared = &self.session()?.shared;
                let all = {
                    let store = shared.store.lock().unwrap();
                    let all = groups::set(&store, &shared.my_id, &params).map_err(|e| (-32602, e))?;
                    // An agent may have more to read now, or less. It hears so
                    // before anything that comes next, and not why.
                    for client in shared.agents.lock().unwrap().keys() {
                        self.notifier.notify_client(*client, "msg/unread", json!({}));
                    }
                    all
                };
                self.notifier.notify("group/changed", json!({}));
                // What a limit held back may go now.
                let contacts = shared.store.lock().unwrap().contacts();
                for c in contacts.iter().filter(|c| shared.is_connected(&c.id)) {
                    ensure_peer(shared, &c.id).send(PeerCmd::Push).ok();
                }
                Ok(json!(all))
            }
            "label/list" => Ok(json!(labels::all(&self.session()?.shared.store.lock().unwrap()))),
            "label/set" => {
                let shared = &self.session()?.shared;
                let all = {
                    let store = shared.store.lock().unwrap();
                    let known = |id: &str| groups::known(&store, &shared.my_id, id) || agents::file(shared, &store, id).is_some();
                    labels::set(&store, known, &params).map_err(|e| (-32602, e))?
                };
                self.notifier.notify("label/changed", json!(all));
                Ok(json!(all))
            }
            "look/set" => {
                let shared = &self.session()?.shared;
                groups::set_look(&shared.store.lock().unwrap(), &shared.my_id, &params).map_err(|e| (-32602, e))?;
                self.notifier.notify("contact/changed", json!({"id": params["ids"][0]}));
                Ok(json!({"ok": true}))
            }
            "config/setDownloadsDir" => self.set_downloads_dir(params),
            "config/setFilePolicy" => self.set_file_policy(params),
            "config/setContactFilePolicy" => self.set_contact_file_policy(params),
            "contact/setUnpack" => self.set_unpack(params),
            "file/respond" => self.file_respond(params),
            "file/list" => self.file_list(params),
            "file/recent" => self.file_recent(params),
            "transfer/pause" | "transfer/resume" | "transfer/stop" => {
                let shared = &self.session()?.shared;
                let id = params["id"].as_str().unwrap_or("");
                let done = match method {
                    "transfer/pause" => crate::blob::pause(shared, id).await,
                    "transfer/resume" => crate::blob::go_on(shared, id),
                    _ => crate::blob::stop(shared, id).await,
                };
                done.map(|()| json!({"ok": true})).map_err(|e| (-32602, e))
            }
            "transfer/list" => Ok(json!(*self.session()?.shared.transfers.lock().unwrap())),
            "profile/export" => self.profile_export(params),
            "profile/import" => self.profile_import(params),
            "net/check" => self.net_check(),
            "peer/disconnect" => {
                let s = self.session()?;
                let id = params["id"].as_str().unwrap_or("");
                let had = s.shared.live_connection(id).map(|c| c.close(0u32.into(), b"disconnect"));
                Ok(json!({"id": id, "disconnected": had.is_some()}))
            }
            "doc/create" => {
                let s = self.session()?;
                crate::docs::rpc_create(&s.shared, &params, &self.display_name)
            }
            "doc/invite" => self.doc_invite(params),
            "doc/list" => Ok(crate::docs::rpc_list(&self.session()?.shared)),
            "doc/join" => crate::docs::rpc_join(&self.session()?.shared, &params),
            "doc/leave" => crate::docs::rpc_leave(&self.session()?.shared, &params),
            "doc/attach" => crate::docs::rpc_attach(&self.session()?.shared, &params, origin.id()),
            "doc/detach" => crate::docs::rpc_detach(&self.session()?.shared, &params, origin.id()),
            "doc/sync" => crate::docs::rpc_sync(&self.session()?.shared, &params, origin.id()),
            "client/gone" => {
                if let Some(s) = &self.session {
                    crate::docs::client_gone(&s.shared, origin.id());
                    agents::left(&s.shared, origin.id());
                    sessions::left(&s.shared, origin.id());
                }
                Ok(json!({"ok": true}))
            }
            "status" => Ok(self.status(origin.agent())),
            "shutdown" if params["if-last"] == true && !crate::listen::may_stop() => {
                Ok(json!({"ok": true, "stays": true}))
            }
            "shutdown" => {
                // Gone first, so a daemon starting meanwhile waits for our lock
                // instead of trusting a control file nobody will answer.
                if let Ok(control) = std::env::var("GOSSIPD_CONTROL") {
                    std::fs::remove_file(control).ok();
                }
                tracing::info!("shutdown");
                // Close before replying: Emacs' jsonrpc-shutdown SIGKILLs us
                // 0.3s after the reply, which would cut a slow close short
                // (a peer that vanished can't acknowledge ours).
                self.close().await;
                origin.respond(id, json!({"ok": true}));
                tokio::time::sleep(std::time::Duration::from_millis(50)).await; // flush the reply
                std::process::exit(0);
            }
            _ => Err((-32601, format!("unknown method {method}"))),
        }
    }

    async fn init(&mut self, params: Value, origin: &crate::ClientHandle) -> Result<Value, (i64, String)> {
        let agent = origin.agent();
        if agent.is_empty() {
            crate::listen::stay();
        }
        // Somebody only looks something up, in the name of an agent that may
        // never run.
        let listed = !agent.is_empty() && params["unlisted"] != true;
        let transport = serde_json::from_value::<TransportCfg>(params["transport"].clone()).ok();
        if let Some(s) = &self.session {
            if listed {
                agents::joined(&s.shared, origin.id(), agent, &params);
            }
            if !agent.is_empty() {
                return Ok(self.identity(origin));
            }
            let offers = crate::blob::offers(&s.shared.store.lock().unwrap());
            self.announce_offers(&offers, origin);
            if let Some(name) = params["display-name"].as_str().filter(|n| !n.is_empty()) {
                self.display_name = name.to_string();
                s.shared
                    .store
                    .lock()
                    .unwrap()
                    .meta_set("display_name", name);
            }
            let mut me = self.identity(origin);
            if let Some(t) = transport {
                let kept = serde_json::to_string(&t).unwrap_or_default();
                s.shared.store.lock().unwrap().meta_set("transport", &kept);
                if !t.same(&self.transport) {
                    me["warning"] = json!(
                        "gossip is already running for an agent or another app, with other network settings \
                         (relays, Tor). Yours apply once all of them have been closed."
                    );
                }
            }
            return Ok(me);
        }
        if let Ok(backoff) = serde_json::from_value(params["backoff"].clone()) {
            self.backoff = backoff;
        }

        let data_dir = std::path::PathBuf::from(
            params["data-dir"]
                .as_str()
                .ok_or((-32602, "init needs data-dir".to_string()))?,
        );
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| (-32603, format!("cannot create data-dir: {e}")))?;
        // Messages and files are nobody else's business.
        #[cfg(unix)]
        std::fs::set_permissions(&data_dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).ok();
        let keys = Keys::load_or_create(&data_dir)
            .map(Arc::new)
            .map_err(|e| (-32603, format!("cannot load identity: {e}")))?;
        let store =
            Store::open(&data_dir).map_err(|e| (-32603, format!("cannot open database: {e}")))?;

        // How the person last reached the network is how their agents do, so
        // that it doesn't matter who starts us.
        self.transport = match (transport, agent.is_empty()) {
            (Some(t), false) => t,
            (None, false) => {
                store.meta_get("transport").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
            }
            (t, true) => {
                let t = t.unwrap_or_default();
                store.meta_set("transport", &serde_json::to_string(&t).unwrap_or_default());
                t
            }
        };

        match params["display-name"].as_str().filter(|n| !n.is_empty() && agent.is_empty()) {
            Some(name) => {
                self.display_name = name.to_string();
                store.meta_set("display_name", name);
            }
            None => {
                match store.meta_get("display_name") {
                    Some(stored) => self.display_name = stored,
                    None => store.meta_set("display_name", &self.display_name),
                }
            }
        }

        let downloads_dir = match params["downloads-dir"].as_str().filter(|s| !s.is_empty() && agent.is_empty()) {
            Some(path) => {
                let path = shellexpand_home(path);
                store.meta_set("downloads_dir", &path);
                std::path::PathBuf::from(path)
            }
            None => store
                .meta_get("downloads_dir")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| data_dir.join("downloads")),
        };

        let binds = net::saved_binds(&store);
        let (endpoint, mdns) = net::build_endpoint(&keys.iroh_secret, &self.transport, &binds)
            .await
            .map_err(|e| (-32603, e))?;
        net::save_ports(&store, &endpoint);
        // GC deletes every blob no tag or temp tag reaches. Files only live
        // in the store while a send, an unanswered offer, or an export holds
        // a temp tag; the user's copy on disk is the real one.
        let blob_root = data_dir.join("blobs");
        // Imports interrupted by a crash leave their whole size here; nothing
        // is importing yet, so it's all garbage.
        if let Ok(entries) = std::fs::read_dir(blob_root.join("temp")) {
            for e in entries.flatten() {
                std::fs::remove_file(e.path()).ok();
            }
        }
        let pushes = Arc::new(Mutex::new(crate::state::PushesLanding::default()));
        let mut blob_opts = iroh_blobs::store::fs::options::Options::new(&blob_root);
        blob_opts.gc = Some(iroh_blobs::store::GcConfig {
            interval: std::time::Duration::from_secs(
                std::env::var("GOSSIPD_GC_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(600),
            ),
            add_protected: Some(gc_guard(blob_root.join("data"), pushes.clone())),
        });
        let blob_store =
            iroh_blobs::store::fs::FsStore::load_with_opts(blob_root.join("blobs.db"), blob_opts)
                .await
                .map_err(|e| (-32603, format!("cannot open blob store: {e}")))?;
        let blobs: iroh_blobs::api::Store = blob_store.deref().clone();
        // Older builds tagged every sent file forever; clear those so GC can
        // reclaim them, but keep resume state (our pending sends, partials)
        // and files waiting for the user's answer.
        let offers = crate::blob::offers(&store);
        clear_legacy_tags(&blobs, &offers).await;

        let (push_tx, push_rx) = tokio::sync::mpsc::channel(32);
        let events = {
            use iroh_blobs::provider::events::{
                ConnectMode, EventMask, EventSender, ObserveMode, RequestMode, ThrottleMode,
            };
            EventSender::new(
                push_tx,
                // gossip only pushes; nobody may fetch our blobs by hash, or
                // ask whether we have one. Every kind is spelled out because
                // iroh-blobs allows both kinds of fetch by default.
                EventMask {
                    connected: ConnectMode::None,
                    get: RequestMode::Disabled,
                    get_many: RequestMode::Disabled,
                    observe: ObserveMode::Disabled,
                    push: RequestMode::InterceptLog,
                    throttle: ThrottleMode::None,
                },
            )
        };
        let blobs_proto = iroh_blobs::BlobsProtocol::new(&blobs, Some(events));
        store.transfer_clamp_started(now_ts());
        // Transfers from before a restart: the view keeps listing them.
        let shared = Arc::new(Shared {
            notifier: self.notifier.clone(),
            store: Mutex::new(store),
            endpoint,
            blobs,
            blobs_proto,
            data_dir: data_dir.clone(),
            downloads_dir: Mutex::new(downloads_dir),
            backoff: self.backoff.clone(),
            my_master: keys.master.public().to_bytes(),
            my_id: node_id(&keys.master.public()),
            keys: keys.clone(),
            agents: Mutex::new(Default::default()),
            sessions: Mutex::new(Default::default()),
            told: Mutex::new(Default::default()),
            knows_agents: Mutex::new(Default::default()),
            peers: Mutex::new(Default::default()),
            conns: Mutex::new(Default::default()),
            inbound_seen: Mutex::new(false),
            turned_away: Mutex::new(Default::default()),
            answering: Mutex::new(Default::default()),
            pushes,
            delivered: Mutex::new(Default::default()),
            announcing: Mutex::new(Default::default()),
            landing: Mutex::new(Default::default()),
            blob_conns: Mutex::new(Default::default()),
            transfers: Mutex::new(Vec::new()),
            running: Mutex::new(Default::default()),
            arriving: Mutex::new(Default::default()),
            pushing: Mutex::new(Default::default()),
            telling: Mutex::new(Default::default()),
            tor: Mutex::new(None),
            docs: Mutex::new(Default::default()),
        });
        self.notifier.me.set(shared.my_id.clone()).ok();
        // Transfers from before a restart: the view keeps listing them.
        let rows = shared.store.lock().unwrap().transfers();
        for r in rows.iter().filter(|r| r.state != "failed" || r.started > now_ts() - crate::blob::transfer_ttl()) {
            let (from, to) = agents::parties_of(&shared, &r.contact_id, true, Some(r.seq));
            let to_name = agents::name_of(&shared, &shared.store.lock().unwrap(), &to);
            let mut t = crate::state::Transfer::from_row(r, from, to, to_name);
            t.there = shared.store.lock().unwrap().meta_get(&crate::blob::unpacked_key(&r.id)).map(|_| "unpacked");
            shared.transfers.lock().unwrap().push(t);
        }
        crate::blob::spawn_push_pins(shared.clone(), push_rx);
        net::spawn_accept_loop(shared.clone());
        crate::blob::resume_transfers(&shared);
        if let Err(e) = crate::trust::forget_strangers(&shared) {
            tracing::warn!("cannot end trust in who is gone: {e}");
        }
        tokio::spawn(crate::trust::watch(shared.clone()));
        if let Some(mdns) = mdns {
            net::spawn_discovery_nudges(shared.clone(), mdns);
        }

        if self.transport.tor.enabled {
            self.notifier.notify(
                "tor/status",
                json!({"state": "bootstrapping", "percent": 0}),
            );
            crate::tor::launch(
                shared.clone(),
                keys.master.to_bytes(),
                keys.tor_secret,
                keys.tor_cert.clone(),
            );
        }

        crate::docs::load_all(&shared);
        let contacts = shared.store.lock().unwrap().contacts();
        for contact in contacts {
            shared.store.lock().unwrap().start_read_mark(&shared.my_master, &contact);
            ensure_peer(&shared, &contact.id);
        }

        if listed {
            agents::joined(&shared, origin.id(), agent, &params);
        }
        self.session = Some(Session { keys, shared });
        tracing::info!(node = %self.node_id(), backoff = ?self.backoff,
                       transport = ?self.transport, "init");
        if agent.is_empty() {
            self.announce_offers(&offers, origin);
        }
        Ok(self.identity(origin))
    }

    /// Ask a client that just connected about files still waiting for an answer.
    fn announce_offers(&self, offers: &[crate::blob::Offer], origin: &crate::ClientHandle) {
        let Some(s) = &self.session else { return };
        for offer in offers {
            self.notifier.notify_client(origin.id(), "file/incoming", offer.note(&s.shared));
        }
    }

    fn identity(&self, origin: &crate::ClientHandle) -> Value {
        let mut me = json!({"node-id": self.node_id(), "display-name": self.display_name});
        if !origin.agent().is_empty() {
            me["agent"] = json!(origin.agent());
        }
        me
    }

    /// Requests are handled one at a time, and right after start-up a ticket
    /// has to wait for the relay it should name, so this answers when it can.
    fn make_ticket(&self, id: Value, origin: crate::ClientHandle) -> Result<(), (i64, String)> {
        let s = self.session()?;
        let endpoint = s.shared.endpoint.clone();
        let transport = self.transport.clone();

        let onion = s
            .shared
            .tor
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| OnionEndpoint {
                addr: t.onion.clone(),
                cert: t.onion_cert.clone(),
            });
        let mut ticket = Ticket {
            master_pub: s.keys.master.public().to_bytes(),
            name: self.display_name.clone(),
            cert: s.keys.cert.clone(),
            addrs: Vec::new(),
            onion,
        };
        tokio::spawn(async move {
            let mut reply = json!({});
            if transport.uses_relays()
                && tokio::time::timeout(RELAY_WAIT, endpoint.online()).await.is_err()
            {
                reply["warning"] = json!(format!(
                    "no relay answered ({}), so this ticket may only work on your own network. \
                     Check the connection and make a new one.",
                    transport.relay_urls.join(", ")
                ));
            }
            ticket.addrs = net::own_addrs(&endpoint, &transport.advertised_addrs);
            reply["ticket"] = json!(ticket.encode());
            if !id.is_null() {
                origin.respond(&id, reply);
            }
        });
        Ok(())
    }

    /// `by` is the agent that adds it, or "": the person's apps say who did.
    fn add_ticket(&mut self, params: Value, by: &str) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let raw = params["ticket"].as_str().unwrap_or("");
        let ticket = Ticket::decode(raw).map_err(|e| (-32602, e))?;
        let master = ed25519_dalek::VerifyingKey::from_bytes(&ticket.master_pub)
            .map_err(|_| (-32602, "bad master key".to_string()))?;
        if ticket.master_pub == s.keys.master.public().to_bytes() {
            return Err((-32602, "that is your own ticket".into()));
        }
        debug_assert!(ticket.cert.verify(&master, ROLE_IROH));
        let name = params["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| ticket.name.replace('/', "-"));
        if name.contains('/') {
            return Err((-32602, "a contact's name can't have a / in it: that is how their agents are named".into()));
        }
        let id = node_id(&master);
        // What the person calls them is not for an agent to change.
        let known = s.shared.store.lock().unwrap().contact(&id);
        let name = known.filter(|_| !by.is_empty()).map_or(name, |c| c.name);
        let contact = Contact {
            id,
            master_pub: ticket.master_pub,
            name: name.clone(),
            endpoint_id: ticket.cert.subkey,
            cert: postcard::to_stdvec(&ticket.cert).expect("cert encodes"),
            addrs: ticket.addrs.clone(),
            onion: ticket.onion.as_ref().map(|o| o.addr.clone()),
        };
        {
            let store = s.shared.store.lock().unwrap();
            store.upsert_contact(&contact);
            store.start_read_mark(&s.shared.my_master, &contact);
        }

        ensure_peer(&s.shared, &contact.id)
            .send(PeerCmd::Nudge)
            .ok();
        self.notifier.notify("contact/changed", json!({"id": contact.id, "name": name, "added-by": by}));
        tracing::info!(id = %contact.id, name = %name, "contact added");
        let mut reply = json!({"id": contact.id, "name": name,
                               "online": s.shared.is_connected(&contact.id)});
        // Relays only help if both sides use them.
        match (self.transport.uses_relays(), net::has_relay(&contact.addrs)) {
            (false, true) => {
                reply["warning"] = json!(format!(
                    "{name} uses a relay but relays are off here. If you are on different \
                     networks, turn relays on here too and send {name} your new ticket."
                ))
            }
            (true, false) => {
                reply["warning"] = json!(format!(
                    "{name} uses no relay. If you are on different networks, ask them to turn \
                     relays on and send you a new ticket."
                ))
            }
            _ => {}
        }
        Ok(reply)
    }

    /// Forget a contact and cut them off. To them it looks like we never added
    /// them. The history comes back if they are added again.
    fn remove_contact(&self, params: Value) -> Result<Value, (i64, String)> {
        let shared = &self.session()?.shared;
        let id = params["id"].as_str().unwrap_or("");
        let (account, agent) = split(id);
        if account == shared.my_id && !agent.is_empty() {
            return self.remove_agent(id, agent);
        }
        if shared.store.lock().unwrap().contact(id).is_none() {
            return Err((-32602, format!("unknown contact {id}")));
        }
        // First, so that whatever happens next no agent trusts them any more.
        crate::trust::forget(shared, account).map_err(|e| (-32603, e))?;
        crate::blob::give_up_paused(shared, id);
        let (contact, offers) = {
            let store = shared.store.lock().unwrap();
            let contact = store.contact(id).ok_or((-32602, format!("unknown contact {id}")))?;
            store.remove_contact(&contact);
            (contact, crate::blob::offers(&store))
        };
        // Their peer task finds them gone and goes idle, and our transfers to
        // them fail by themselves.
        if let Some(conn) = shared.live_connection(id) {
            conn.close(0u32.into(), net::UNKNOWN_PEER);
        }
        shared.turned_away.lock().unwrap().remove(id);
        let shared = shared.clone();
        let from = contact.id.clone();
        tokio::spawn(async move {
            for o in offers.iter().filter(|o| o.from == from) {
                if let Ok(h) = o.hash.parse() {
                    crate::blob::forget_partial(&shared, &h).await;
                }
                crate::blob::drop_offer(&shared, &o.id).await;
            }
        });
        self.notifier.notify("contact/changed", json!({"id": contact.id}));
        tracing::info!(id = %contact.id, name = %contact.name, "contact removed");
        Ok(json!({"id": contact.id, "name": contact.name}))
    }

    /// Forget an agent of ours that no longer runs. Its messages stay.
    fn remove_agent(&self, id: &str, name: &str) -> Result<Value, (i64, String)> {
        let shared = &self.session()?.shared;
        if shared.agents.lock().unwrap().values().any(|l| l.agent == name) {
            return Err((-32602, format!("{name} is running; end its session first")));
        }
        crate::trust::forget(shared, id).map_err(|e| (-32603, e))?;
        if !shared.store.lock().unwrap().agent_remove(name) {
            return Err((-32602, format!("unknown agent {name}")));
        }
        self.notifier.notify("contact/changed", json!({"id": id}));
        agents::tell_contacts(shared);
        Ok(json!({"id": id, "name": name}))
    }

    fn msg_send(&mut self, params: Value, by: &str) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let to = params["to"].as_str().unwrap_or("");
        let kind = params["kind"].as_str().filter(|_| by.is_empty()).unwrap_or("chat");
        let body = params["body"].as_str().unwrap_or("");
        let (account, agent) = split(to);
        s.lets(by, to)?;
        let (entry, status) = if account == s.shared.my_id {
            if agent == by {
                return Err((-32602, "that is you".into()));
            }
            if !agent.is_empty() && !s.shared.store.lock().unwrap().has_agent(agent) {
                return Err((-32602, format!("you have no agent {agent:?}")));
            }
            (s.local_entry(kind, body, by, agent), "delivered")
        } else {
            let (contact, agent) = s.recipient(to)?;
            let (entry, online) = s.queue_entry(&contact, kind, body, by, agent)?;
            (entry, if online { "sent" } else { "queued" })
        };
        let msg = agents::message(&s.shared, &s.shared.store.lock().unwrap(), &entry);
        self.notifier.notify("msg/sent", msg.clone());
        if status == "delivered" {
            self.notifier.notify("msg/received", msg);
        }
        Ok(json!({"msg-id": msg_id(entry.seq), "status": status}))
    }

    fn doc_invite(&mut self, params: Value) -> Result<Value, (i64, String)> {
        let id = params["id"].as_str().unwrap_or("").to_string();
        let invited = crate::docs::rpc_invite(&self.session()?.shared, &params)?;
        for (to, name) in &invited {
            let body = json!({"id": id, "name": name}).to_string();
            self.msg_send(json!({"to": to, "kind": crate::docs::KIND_INVITE, "body": body}), "")?;
        }
        Ok(json!({"id": id, "invited": invited.iter().map(|(to, _)| to).collect::<Vec<_>>()}))
    }

    fn set_downloads_dir(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let path = params["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or((-32602, "setDownloadsDir needs path".to_string()))?;
        let path = std::path::PathBuf::from(shellexpand_home(path));
        std::fs::create_dir_all(&path)
            .map_err(|e| (-32603, format!("cannot create {}: {e}", path.display())))?;
        s.shared
            .store
            .lock()
            .unwrap()
            .meta_set("downloads_dir", &path.to_string_lossy());
        *s.shared.downloads_dir.lock().unwrap() = path.clone();
        Ok(json!({"downloads-dir": path.to_string_lossy()}))
    }

    fn set_file_policy(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let default = params["default"].as_str().unwrap_or("");
        if !matches!(default, "accept" | "reject" | "ask") {
            return Err((-32602, "default must be accept, reject, or ask".into()));
        }
        let store = s.shared.store.lock().unwrap();
        store.meta_set("files_default", default);
        Ok(file_policy_json(&store))
    }

    fn set_contact_file_policy(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let id = params["id"]
            .as_str()
            .filter(|i| !i.is_empty())
            .ok_or((-32602, "setContactFilePolicy needs id".to_string()))?;
        // Whichever of their agents sends them.
        let id = split(id).0;
        let policy = params["policy"].as_str().unwrap_or("");
        if !matches!(policy, "accept" | "reject" | "ask" | "default") {
            return Err((-32602, "policy must be accept, reject, ask, or default".into()));
        }
        {
            let store = s.shared.store.lock().unwrap();
            store.meta_set(&format!("filepol:{id}"), policy);
            // Whoever wants to be asked about each means packages, too.
            if policy == "ask" {
                store.meta_del(&crate::state::unpack_key(id));
            }
        }
        Ok(json!({"id": id, "policy": policy}))
    }

    /// Whether packages from a contact are unpacked without asking. Off until
    /// the person turns it on.
    fn set_unpack(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        // Whichever of their agents sends them.
        let id = split(params["id"].as_str().unwrap_or("")).0;
        let on = params["on"].as_bool().ok_or((-32602, "contact/setUnpack needs on".to_string()))?;
        {
            let store = s.shared.store.lock().unwrap();
            store.contact(id).ok_or((-32602, format!("unknown contact {id}")))?;
            match on {
                true => store.meta_set(&crate::state::unpack_key(id), "yes"),
                false => store.meta_del(&crate::state::unpack_key(id)),
            }
        }
        self.notifier.notify("contact/changed", json!({"id": id}));
        Ok(json!({"id": id, "on": on}))
    }

    /// What a folder holds, a package made of one, and what is inside one.
    fn package(&self, method: &str, params: Value, id: Value, origin: crate::ClientHandle) -> Result<(), (i64, String)> {
        let s = self.session()?;
        let shared = s.shared.clone();
        let path = std::path::PathBuf::from(shellexpand_home(params["path"].as_str().unwrap_or("")));
        let ignored = params["ignored"].as_bool().unwrap_or(false);
        let method = method.to_string();
        if method != "file/inside" && path.as_os_str().is_empty() {
            return Err((-32602, format!("{method} needs path")));
        }
        tokio::spawn(async move {
            let done = match method.as_str() {
                "file/inside" if !path.as_os_str().is_empty() => crate::blob::inside_file(path).await,
                "file/inside" => crate::blob::inside(&shared, params["id"].as_str().unwrap_or("")).await,
                "file/pack" => crate::blob::package(&shared, path, ignored).await,
                _ => crate::blob::blocking(move || crate::pack::about(&path)).await,
            };
            match done {
                _ if id.is_null() => {}
                Ok(v) => origin.respond(&id, v),
                Err(e) => origin.respond_error(&id, -32602, e),
            }
        });
        Ok(())
    }

    /// A small picture of a file, by the key of its message: a path would let
    /// a program that may talk to us look at any picture there is.
    fn preview(&self, params: &Value, id: Value, origin: crate::ClientHandle) -> Result<(), (i64, String)> {
        let shared = &self.session()?.shared;
        let path = {
            let store = shared.store.lock().unwrap();
            agents::file(shared, &store, params["key"].as_str().unwrap_or("")).and_then(|e| {
                let mine = e.author == shared.my_master;
                let contact = store.contact_by_master(if mine { &e.recipient } else { &e.author })?;
                places(&store, &contact.id, mine, &e)?.lines().next().map(std::path::PathBuf::from)
            })
        };
        let path = path.ok_or((-32602, "there is no such file here".to_string()))?;
        let side = |k: &str| params[k].as_u64().unwrap_or(320).clamp(1, 1600) as u32;
        let on = serde_json::from_value(params["on"].clone()).unwrap_or([0, 0, 0]);
        let size = (side("width"), side("height"));
        let pixels = params["as"] == "rgb";
        tokio::spawn(async move {
            let done = crate::preview::small(path, size, pixels.then_some(on)).await;
            match done {
                _ if id.is_null() => {}
                Ok(v) => origin.respond(&id, v),
                Err(e) => origin.respond_error(&id, -32602, format!("no preview: {e}")),
            }
        });
        Ok(())
    }

    fn file_respond(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let id = params["id"]
            .as_str()
            .ok_or((-32602, "file/respond needs id".to_string()))?;
        let accept = params["accept"].as_bool().unwrap_or(false);
        let unpack = params["unpack"].as_bool().unwrap_or(false);
        // Optional `dir`: save this one transfer somewhere other than downloads.
        let dir = params["dir"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(|d| std::path::PathBuf::from(shellexpand_home(d)));
        let offer = {
            // Claimed under the store lock, so a second answer can't slip in
            // as the first one finishes.
            let store = s.shared.store.lock().unwrap();
            let offer = crate::blob::offers(&store).into_iter().find(|o| o.id == id);
            offer.filter(|_| s.shared.answering.lock().unwrap().insert(id.to_string()))
        };
        let Some(o) = offer else {
            return Err((-32602, format!("no pending file {id}")));
        };
        s.shared.notifier.notify("file/answered", json!({"id": id, "accepted": accept}));
        if !accept {
            crate::blob::over(&s.shared, &o.from, o.seq, "declined");
            s.shared.notifier.notify("file/declined", o.note(&s.shared));
            // Someone we block isn't told: to them the file simply arrived.
            let blocked = matches!(s.shared.file_decision(&o.from), crate::state::FileDecision::Reject);
            let contact = s.shared.store.lock().unwrap().contact(&o.from);
            if let (false, Some(contact), Some(seq)) = (blocked, contact, o.seq) {
                let body = json!({"seq": seq, "name": o.name}).to_string();
                // From whom the file was for, to whom sent it.
                s.queue_entry(&contact, crate::blob::KIND_DECLINED, &body, split(&o.to).1, split(&o.by).1).ok();
            }
        }
        let shared = s.shared.clone();
        tokio::spawn(async move {
            let peer = crate::peer::peer_info(&shared, &o.from).filter(|_| accept);
            if let Some(peer) = peer {
                crate::blob::received(shared.clone(), peer, o.hash, o.name, o.collection, dir, o.seq, unpack, None).await;
            } else if let Ok(h) = o.hash.parse() {
                crate::blob::forget_partial(&shared, &h).await;
            }
            // Only now: a crash while saving asks again instead of losing it.
            crate::blob::drop_offer(&shared, &o.id).await;
            shared.answering.lock().unwrap().remove(&o.id);
        });
        Ok(json!({"id": id, "accepted": accept}))
    }

    /// The newest files between everybody here, as messages with what became
    /// of each: `state`, how much of it is there (`so-far` of `size`), where.
    fn file_recent(&self, params: Value) -> Result<Value, (i64, String)> {
        let shared = &self.session()?.shared;
        let limit = params["limit"].as_u64().unwrap_or(50).min(1000) as u32;
        let transfers = shared.transfers.lock().unwrap().clone();
        let arriving = shared.arriving.lock().unwrap().clone();
        let mut files: Vec<Value> = {
            let store = shared.store.lock().unwrap();
            let (contacts, rows, offers) = (store.contacts(), store.transfers(), crate::blob::offers(&store));
            let entries = store.recent_files(&shared.my_master, limit);
            entries.iter().map(|e| {
                let mut f = agents::message(shared, &store, e);
                let mine = e.author == shared.my_master;
                let other = if mine { e.recipient } else { e.author };
                f["mine"] = json!(mine);
                f["package"] = json!(crate::pack::is_package(&e.body, false));
                f["state"] = json!(if mine { "done" } else { "coming" });
                let Some(contact) = contacts.iter().find(|c| c.master_pub == other) else { return f };
                let row = rows.iter().find(|t| mine && t.contact_id == contact.id && t.seq == e.seq);
                if let Some(r) = row {
                    (f["transfer-id"], f["state"]) = (json!(r.id), json!(r.state));
                    (f["size"], f["files"], f["error"]) = (json!(r.size), json!(r.files), json!(r.error));
                    // An old one that failed is nowhere else any more.
                    if let Some(t) = transfers.iter().find(|t| t.id == r.id) {
                        (f["state"], f["so-far"], f["error"], f["there"]) = (json!(t.state), json!(t.sent), json!(t.error), json!(t.there));
                    }
                }
                let paths = places(&store, &contact.id, mine, e);
                // Packages we made are ours to remove, not a place to look at.
                let made = |p: &&str| mine && std::path::Path::new(p).starts_with(crate::blob::packages_dir(shared));
                if let Some(paths) = paths.as_ref().filter(|p| !p.lines().any(|p| made(&p))) {
                    f["paths"] = paths.lines().collect();
                }
                if mine {
                    return f;
                }
                if paths.is_some() {
                    f["state"] = json!("here");
                    let left = store.meta_get(&crate::blob::left_key(&contact.id, Some(e.seq), &e.body));
                    f["left-out"] = left.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or(json!([]));
                } else if let Some(o) = offers.iter().find(|o| o.from == contact.id && o.seq == Some(e.seq)) {
                    (f["state"], f["offer-id"], f["size"]) = (json!("asked"), json!(o.id), json!(o.size));
                } else if let Some(over) = store.meta_get(&crate::blob::over_key(&contact.id, e.seq)) {
                    f["state"] = json!(over);
                } else if let Some(a) = arriving.get(&(contact.id.clone(), e.seq)) {
                    let state = if shared.landing.lock().unwrap().contains_key(&a.hash) { "arriving" } else { "waiting" };
                    (f["state"], f["size"], f["so-far"]) = (json!(state), json!(a.size), json!(a.so_far));
                } else if e.ts < now_ts() - crate::blob::transfer_ttl() {
                    // Nobody tries any longer.
                    f["state"] = json!("missing");
                }
                f
            }).collect()
        };
        // The disk only now, without holding anybody up.
        for f in files.iter_mut().filter(|f| f["state"] == "here") {
            let meta = f["paths"][0].as_str().and_then(|p| std::fs::metadata(p).ok());
            f["gone"] = json!(meta.is_none());
            f["unpacked"] = json!(f["package"] == true && meta.as_ref().is_some_and(|m| m.is_dir()));
            f["size"] = json!(meta.filter(|m| m.is_file()).map(|m| m.len()));
        }
        Ok(json!(files))
    }

    fn file_list(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let peer_id = params["peer-id"].as_str().unwrap_or("");
        // Read the rows under the store lock; touch the disk only after it drops.
        let rows: Vec<(Value, bool, Vec<String>)> = {
            let store = s.shared.store.lock().unwrap();
            let view = match params["as"].as_str().filter(|a| !a.is_empty()) {
                Some(agent) => agents::overheard(&s.shared, agent, peer_id),
                None => agents::view(&s.shared, &store, "", peer_id).map(|v| v.0),
            };
            let Some(view) = view else { return Ok(json!([])) };
            store
                .file_entries(&s.shared.my_master, &view)
                .into_iter()
                .filter_map(|e| {
                    let mine = e.author == s.shared.my_master;
                    // An agent's files may be from and to several contacts.
                    let contact = store.contact_by_master(if mine { &e.recipient } else { &e.author })?;
                    let found = if mine {
                        store.meta_get(&crate::blob::file_key("sent", &contact.id, &e.seq.to_string()))
                    } else {
                        store
                            .meta_get(&crate::blob::recv_key(&contact.id, Some(e.seq), &e.body))
                            .or_else(|| store.meta_get(&crate::blob::recv_key(&contact.id, None, &e.body)))
                    };
                    let paths = found
                        .map(|v| v.split('\n').map(str::to_string).collect())
                        .unwrap_or_default();
                    Some((agents::message(&s.shared, &store, &e), mine, paths))
                })
                .collect()
        };
        let files: Vec<Value> = rows
            .into_iter()
            .map(|(e, mine, paths)| {
                // A size only makes sense for a single plain file.
                let size = match &paths[..] {
                    [one] => std::fs::metadata(one).ok().filter(|m| m.is_file()).map(|m| m.len()),
                    _ => None,
                };
                json!({
                    "id": e["id"],
                    "key": e["key"],
                    "direction": if mine { "sent" } else { "received" },
                    "name": e["body"],
                    "ts": e["ts"],
                    "path": paths.first(),
                    "paths": paths,
                    "size": size,
                })
            })
            .collect();
        Ok(json!(files))
    }

    /// What `me` (an agent, or "" for the person) may read of `peer-id`.
    fn msg_history(&self, params: Value, me: &str) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let peer_id = params["peer-id"].as_str().unwrap_or("");
        let limit = params["limit"].as_u64().unwrap_or(100) as u32;
        let store = s.shared.store.lock().unwrap();
        let view = match params["as"].as_str().filter(|a| me.is_empty() && !a.is_empty()) {
            Some(agent) => agents::overheard(&s.shared, agent, peer_id),
            None => agents::view(&s.shared, &store, me, peer_id).map(|v| v.0),
        };
        let Some(view) = view else { return Ok(json!([])) };
        Ok(messages(&s.shared, &store, &store.history(&s.shared.my_master, &view, limit)))
    }

    /// The newest messages of all conversations, for the person, or those
    /// before the one with the key `before`.
    fn msg_recent(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let limit = params["limit"].as_u64().unwrap_or(50).min(1000) as u32;
        let store = s.shared.store.lock().unwrap();
        let before = match &params["before"] {
            Value::Null => None,
            key => Some(key.as_str().and_then(|key| place(&s.shared, &store, key)).ok_or((-32602, "no such message".to_string()))?),
        };
        Ok(messages(&s.shared, &store, &store.recent(&s.shared.my_master, before, limit)))
    }

    /// The newest messages of all conversations with some words, for the person.
    fn msg_search(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let text = params["text"].as_str().ok_or((-32602, "text required".to_string()))?;
        let limit = params["limit"].as_u64().unwrap_or(50).min(1000) as u32;
        let store = s.shared.store.lock().unwrap();
        Ok(messages(&s.shared, &store, &store.search(&s.shared.my_master, text, limit)))
    }

    /// Everyone who talks with each other here, for the person: they and
    /// others, and their agents and others. Whoever did last comes first.
    fn conversations(&self) -> Result<Value, (i64, String)> {
        let shared = &self.session()?.shared;
        let store = shared.store.lock().unwrap();
        let known: std::collections::HashSet<[u8; 32]> = store.contacts().iter().map(|c| c.master_pub).chain([shared.my_master]).collect();
        let mut pairs = store.pairs(&shared.my_master);
        // The person's own talk goes with a contact; what an agent of theirs
        // was told stays, so that they can look it up.
        pairs.retain(|p| !p.ours.is_empty() || known.contains(&p.peer));
        let last: Vec<LogEntry> = pairs.iter().map(|p| p.last.clone()).collect();
        let Value::Array(last) = messages(shared, &store, &last) else { return Ok(json!([])) };
        let row = |(p, last): (crate::store::Pair, Value)| {
            // The other one, as it is in the message.
            let end = if last["from"] == json!(address(&shared.my_id, &p.ours)) { "to" } else { "from" };
            let with = last[end].as_str().unwrap_or_default().to_string();
            let mut row = json!({"id": with, "as": p.ours, "with": with, "with-name": last[format!("{end}-name")], "unread": 0, "last": last});
            if p.ours.is_empty() {
                row["unread"] = json!(store.unread(&shared.my_master, &with, &p.peer, &p.theirs));
            } else {
                row["id"] = json!(format!("{}|{with}", p.ours));
            }
            if !known.contains(&p.peer) {
                row["gone"] = json!(true);
            }
            row
        };
        Ok(pairs.into_iter().zip(last).map(row).collect())
    }

    /// The user has seen everything this contact sent. Told to every client,
    /// as the terminal and Emacs may share the profile.
    fn mark_read(&self, params: Value) -> Result<Value, (i64, String)> {
        let shared = &self.session()?.shared;
        let id = params["peer-id"].as_str().unwrap_or("");
        let changed = {
            let store = shared.store.lock().unwrap();
            let (_, contact) = agents::view(shared, &store, "", id).ok_or((-32602, format!("unknown contact {id}")))?;
            store.mark_read(&shared.my_master, id, &contact.map_or(shared.my_master, |c| c.master_pub))
        };
        if changed {
            self.notifier.notify("msg/read", json!({"peer-id": id}));
        }
        Ok(json!({"unread": 0}))
    }

    fn blob_send(
        &self,
        params: Value,
        id: Value,
        origin: crate::ClientHandle,
    ) -> Result<(), (i64, String)> {
        let s = self.session()?;
        let to = params["to"].as_str().unwrap_or("");
        if split(to).0 == s.shared.my_id {
            return Err((-32602, "that is on this computer: just say where the file is".into()));
        }
        s.lets(origin.agent(), to)?;
        let (contact, agent) = s.recipient(to)?;
        let (by, agent) = (origin.agent().to_string(), agent.to_string());
        let picks: Vec<&str> = match params["paths"].as_array() {
            Some(list) => list.iter().filter_map(Value::as_str).collect(),
            None => params["path"].as_str().into_iter().collect(),
        };
        if picks.is_empty() {
            return Err((-32602, "blob/send needs path or paths".to_string()));
        }
        let paths: Vec<std::path::PathBuf> =
            picks.iter().map(|p| shellexpand_home(p).into()).collect();
        let (shared, keys) = (s.shared.clone(), s.keys.clone());
        let reply = move |r: Result<Value, (i64, String)>| match (id.is_null(), r) {
            (true, _) => {}
            (false, Ok(v)) => origin.respond(&id, v),
            (false, Err((code, msg))) => origin.respond_error(&id, code, msg),
        };
        tokio::spawn(async move {
            let walk = {
                let paths = paths.clone();
                tokio::task::spawn_blocking(move || crate::blob::plan(&paths)).await
            };
            let out = match walk {
                Ok(Ok(out)) => out,
                Ok(Err(e)) => return reply(Err((-32602, e))),
                Err(e) => return reply(Err((-32603, format!("folder walk failed: {e}")))),
            };
            let transfer_id = format!("t{}", crate::sync::hex_id());
            let name = out.label.clone();
            let (msg, seq, ts) = {
                let store = shared.store.lock().unwrap();
                let seq = store.next_seq(&shared.my_master, &contact.master_pub);
                let ts = now_ts();
                let entry = LogEntry::sign_as(&keys.master, contact.master_pub, seq, "file", &name, ts, &by, &agent);
                store.append(&entry);
                store.enqueue(&contact.master_pub, seq);
                let local: Vec<String> =
                    paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                store.meta_set(
                    &crate::blob::file_key("sent", &contact.id, &seq.to_string()),
                    &local.join("\n"),
                );
                // With the chat entry, so a crash before the copy is pinned
                // resumes (re-prepares) instead of silently losing the send.
                store.transfer_insert(&crate::store::TransferRow {
                    id: transfer_id.clone(),
                    contact_id: contact.id.clone(),
                    name: name.clone(),
                    files: out.files.len() as u64,
                    size: out.size,
                    hash: String::new(),
                    collection: out.collection,
                    seq,
                    started: ts,
                    state: "preparing".into(),
                    error: None,
                });
                (agents::message(&shared, &store, &entry), seq, ts)
            };
            let named = !by.is_empty() || !agent.is_empty();
            ensure_peer(&shared, &contact.id).send(PeerCmd::Push).ok();
            shared.notifier.notify("msg/sent", msg);
            let online = shared.is_connected(&contact.id);
            shared.transfer_start(crate::state::Transfer {
                id: transfer_id.clone(),
                from: address(&shared.my_id, &by),
                to: address(&contact.id, &agent),
                to_name: address(&contact.name, &agent),
                name: name.clone(),
                files: out.files.len(),
                size: out.size,
                sent: 0,
                state: "preparing",
                error: None,
                there: None,
                started: ts,
            });
            // Durable before we answer: a client may quit right after this.
            match crate::blob::prepare(&shared, &contact.id, &out, &transfer_id, seq, ts).await {
                Ok(row) => {
                    reply(Ok(json!({
                        "transfer-id": transfer_id,
                        "name": name,
                        "status": if online && (!named || shared.knows_agents(&contact.id)) { "sending" } else { "waiting" },
                    })));
                    crate::blob::spawn_transfer(shared, row);
                }
                Err(e) => reply(Err((-32603, e))),
            }
        });
        Ok(())
    }

    fn profile_export(&self, params: Value) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let path = params["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or((-32602, "profile/export needs path".to_string()))?;
        let path = std::path::PathBuf::from(shellexpand_home(path));
        let tmp = s.shared.data_dir.join(".export-snapshot.db");
        s.shared
            .store
            .lock()
            .unwrap()
            .snapshot(&tmp)
            .map_err(|e| (-32603, format!("database snapshot failed: {e}")))?;
        let read = |name: &str| std::fs::read(s.shared.data_dir.join(name));
        let db = std::fs::read(&tmp).map_err(|e| (-32603, e.to_string()));
        std::fs::remove_file(&tmp).ok();
        let archive = gossipd_core::profile::ProfileArchive {
            version: gossipd_core::profile::VERSION,
            identity: read("identity.key").map_err(|e| (-32603, e.to_string()))?,
            iroh: read("iroh.key").map_err(|e| (-32603, e.to_string()))?,
            tor: read("tor.key").map_err(|e| (-32603, e.to_string()))?,
            db: db.map_err(|e| (-32603, e.1))?,
        };
        gossipd_core::profile::write_private(&path, &archive.encode())
            .map_err(|e| (-32603, format!("cannot write {}: {e}", path.display())))?;
        Ok(json!({"path": path.to_string_lossy(), "node-id": self.node_id()}))
    }

    fn profile_import(&self, params: Value) -> Result<Value, (i64, String)> {
        let path = params["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or((-32602, "profile/import needs path".to_string()))?;
        let data_dir = params["data-dir"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or((-32602, "profile/import needs data-dir".to_string()))?;
        let dir = std::path::PathBuf::from(shellexpand_home(data_dir));
        if let Some(s) = &self.session {
            if s.shared.data_dir == dir {
                return Err((-32002, "cannot import over the running profile; import into \
                                     a fresh data-dir and start a daemon there"
                    .into()));
            }
        }
        if dir.join("identity.key").exists() && !params["overwrite"].as_bool().unwrap_or(false) {
            return Err((
                -32602,
                format!("{} already has a profile (pass overwrite to replace)", dir.display()),
            ));
        }
        let bytes = std::fs::read(shellexpand_home(path))
            .map_err(|e| (-32603, format!("cannot read {path}: {e}")))?;
        let archive = gossipd_core::profile::ProfileArchive::decode(&bytes).map_err(|e| (-32602, e))?;
        archive
            .unpack_into_dir(&dir)
            .map_err(|e| (-32603, format!("cannot write profile: {e}")))?;
        // The backup doesn't know what was sent after it was taken, and
        // contacts drop a reused message number as a duplicate. Number on
        // from the time in ms: no count of sent messages has got that far.
        let store = Store::open(&dir).map_err(|e| (-32603, format!("cannot open the restored database: {e}")))?;
        store.meta_set("seq_floor", &((now_ts() * 1000.0) as u64).to_string());
        // That was said about another computer.
        store.meta_set(sessions::APPROVING, "no");
        let node = node_id_of(&archive.identity)
            .ok_or((-32602, "archive has an invalid identity key".to_string()))?;
        Ok(json!({"data-dir": dir.to_string_lossy(), "node-id": node}))
    }

    fn net_check(&self) -> Result<Value, (i64, String)> {
        let s = self.session()?;
        let inbound = *s.shared.inbound_seen.lock().unwrap();
        if !inbound {
            self.notifier.notify(
                "log",
                json!({"level": "info",
                       "message": "no inbound direct connection observed this run, \
                                   if peers can't reach you, you are in dial-out-only mode"}),
            );
        }
        Ok(json!({"inbound-direct": inbound, "checked-via": "observed-traffic"}))
    }

    /// Everyone `me` can write to: people, their agents, and those here. An
    /// agent is told nothing about the person's own conversations.
    fn contact_list(&self, me: &str) -> Vec<Value> {
        let Some(s) = &self.session else {
            return vec![];
        };
        let shared = &s.shared;
        let turned_away = shared.turned_away.lock().unwrap().clone();
        let live: Vec<agents::Live> = shared.agents.lock().unwrap().values().cloned().collect();
        let store = shared.store.lock().unwrap();
        let (queued, transfers) = (store.queued(), store.transfers());
        let last = |view: &View| {
            store.last_entry(&shared.my_master, view).map(|e| {
                let mine = e.author == shared.my_master;
                let msg = agents::message(shared, &store, &e);
                let waits = mine && store.contact_by_master(&e.recipient).is_some_and(|c| {
                    undelivered(&c, &queued, &transfers).contains(&e.seq) || failure(&c, &transfers, e.seq).is_some()
                });
                json!({"body": msg["body"], "kind": e.kind, "ts": e.ts, "mine": mine && e.by.is_empty(),
                       "from": msg["from"], "from-name": msg["from-name"], "to": msg["to"], "to-name": msg["to-name"],
                       "delivered": !waits})
            })
        };
        let mut rows = Vec::new();
        for c in &store.contacts() {
            let (theirs, waiting) = (agents::theirs(&store, &c.id), undelivered(c, &queued, &transfers));
            let connected = shared.is_connected(&c.id);
            let person = agents::Theirs { online: true, ..Default::default() };
            for a in std::iter::once(&person).chain(&theirs) {
                let id = address(&c.id, &a.name);
                let waits = waiting.iter().filter(|seq| {
                    store.labels(&shared.my_master, &c.master_pub, **seq).is_some_and(|l| l == (me.into(), a.name.clone()))
                });
                let mut row = json!({"id": id, "name": address(&c.name, &a.name), "online": connected && a.online,
                                     "kind": if a.name.is_empty() { "person" } else { "agent" },
                                     "undelivered": waits.count(), "turned-away": turned_away.contains(&c.id),
                                     "outdated": connected && !shared.knows_agents(&c.id)});
                if !a.name.is_empty() {
                    row["about"] = json!(a.about);
                    row["program"] = json!(a.program);
                }
                if me.is_empty() && a.name.is_empty() {
                    row["unpacks"] = json!(store.meta_get(&crate::state::unpack_key(&c.id)).is_some());
                }
                if me.is_empty() {
                    let view = View { ours: "", peer: c.master_pub, theirs: &a.name };
                    row["path"] = json!(shared.live_connection(&c.id).map(|conn| net::path_kind(&conn)));
                    row["unread"] = json!(store.unread(&shared.my_master, &id, &c.master_pub, &a.name));
                    row["last"] = json!(last(&view));
                    row["files"] = json!(store.meta_get(&format!("filepol:{}", c.id)).unwrap_or_else(|| "default".into()));
                }
                rows.push(row);
            }
        }
        for a in store.agents().iter().filter(|a| a.name != me) {
            let id = address(&shared.my_id, &a.name);
            let info: agents::About = serde_json::from_str(&a.info).unwrap_or_default();
            let sessions: Vec<&agents::Live> = live.iter().filter(|l| l.agent == a.name).collect();
            let mut row = json!({"id": id, "name": a.name, "kind": "agent", "mine": true, "online": !sessions.is_empty(),
                                 "listening": sessions.iter().any(|l| l.listens(&address(&shared.my_id, me))),
                                 "undelivered": 0, "turned-away": false, "about": info.about, "program": info.program});
            if me.is_empty() {
                row["read"] = json!(agents::reads(&store, &a.name).and_then(|r| r.get(&shared.my_id).copied()));
                row["behind"] = json!(agents::behind(shared, &store, &a.name));
                let (sent, received) = store.agent_counts(&shared.my_master, &a.name);
                row["folder"] = json!(info.folder);
                row["sessions"] = json!(sessions.len());
                row["since"] = json!(sessions.iter().map(|l| l.since).reduce(f64::min));
                row["seen"] = json!(a.last);
                row["doing"] = sessions.iter().map(|l| &l.doing).find(|d| !d.is_null()).cloned().unwrap_or_default();
                row["sent"] = json!(sent);
                row["received"] = json!(received);
                row["unread"] = json!(store.unread(&shared.my_master, &id, &shared.my_master, &a.name));
                row["last"] = json!(last(&View { ours: "", peer: shared.my_master, theirs: &a.name }));
            }
            rows.push(row);
        }
        if !me.is_empty() {
            for row in &mut rows {
                // Nor may it read what they say about themselves.
                if groups::apart(&store, &shared.my_id, &address(&shared.my_id, me), row["id"].as_str().unwrap_or_default()) {
                    row["apart"] = json!(true);
                    row.as_object_mut().expect("an object").retain(|k, _| k != "about" && k != "program");
                }
            }
            rows.push(json!({"id": shared.my_id, "name": self.display_name, "kind": "person", "mine": true,
                             "online": crate::listen::attached() > live.len(), "undelivered": 0, "turned-away": false}));
        } else {
            let looks = groups::looks(&store);
            for row in &mut rows {
                if let Some(look) = row["id"].as_str().and_then(|id| looks.get(id)) {
                    (row["label"], row["colour"]) = (json!(look.label), json!(look.colour));
                }
            }
        }
        rows
    }

    fn status(&self, me: &str) -> Value {
        let relay = if self.transport.uses_relays() {
            self.transport.relay_urls.join(", ")
        } else {
            "disabled, direct connections only".to_string()
        };
        let tor = if !self.transport.tor.enabled {
            "off".to_string()
        } else {
            match &self.session {
                Some(s) => match s.shared.tor.lock().unwrap().as_ref() {
                    Some(t) => t.onion.clone(),
                    None => "bootstrapping".to_string(),
                },
                None => "bootstrapping".to_string(),
            }
        };
        if !me.is_empty() {
            return json!({"node-id": self.node_id(), "online": true, "relay": relay, "tor": tor,
                          "advertised-addrs": self.transport.advertised_addrs});
        }
        let (queue, inbound) = match &self.session {
            Some(s) => {
                let store = s.shared.store.lock().unwrap();
                let now = now_ts();
                let queue: Vec<Value> = store
                    .queued()
                    .iter()
                    .map(|q| {
                        let name = store
                            .contact_by_master(&q.recipient)
                            .map(|c| c.name)
                            .unwrap_or_default();
                        json!({
                            "msg-id": msg_id(q.seq),
                            "to-name": name,
                            "attempts": q.attempts,
                            "next-in-seconds": ((q.next_at - now).max(0.0) * 10.0).round() / 10.0,
                        })
                    })
                    .collect();
                let inbound = if *s.shared.inbound_seen.lock().unwrap() {
                    json!(true)
                } else {
                    json!("unchecked")
                };
                (queue, inbound)
            }
            None => (vec![], json!("unchecked")),
        };
        let downloads = self
            .session
            .as_ref()
            .map(|s| s.shared.downloads_dir.lock().unwrap().to_string_lossy().into_owned())
            .unwrap_or_default();
        let files = self
            .session
            .as_ref()
            .map(|s| file_policy_json(&s.shared.store.lock().unwrap()))
            .unwrap_or_else(|| json!({"default": "accept"}));
        json!({
            "node-id": self.node_id(),
            "online": true,
            "relay": relay,
            "tor": tor,
            "inbound-direct": inbound,
            "advertised-addrs": self.transport.advertised_addrs,
            "downloads-dir": downloads,
            "files": files,
            "contacts": self.contact_list(""),
            "queue": queue,
        })
    }
}

/// Runs before each GC pass and can veto it.
///
/// Skips the run while a peer is pushing to us: iroh-blobs GC marks live
/// blobs from pins first and lists blobs to delete afterwards, so children of
/// a collection that land in between (root not yet readable at mark time)
/// would be deleted mid-import. ponytail: a push that starts during an
/// already-running pass (milliseconds, every 10 minutes) can still lose that
/// race; the transfer then fails visibly and can be resent. Steady incoming
/// traffic postpones GC until a quiet moment.
///
/// Also removes what iroh-blobs before 0.105 left behind in stores that
/// predate the upgrade: `.obao4`, `.sizes4` and `.bitfield` sidecars of
/// received files, which outlive their `.data`. The store creates `.data`
/// first, and we only import with `ImportMode::Copy`, so a sidecar with no
/// `.data` beside it belongs to no live entry.
fn gc_guard(
    data_dir: std::path::PathBuf,
    pushes: Arc<Mutex<crate::state::PushesLanding>>,
) -> iroh_blobs::store::ProtectCb {
    use iroh_blobs::store::ProtectOutcome;
    Arc::new(move |live| {
        {
            let pushes = pushes.lock().unwrap();
            if pushes.folder_push_recent() {
                return Box::pin(async { ProtectOutcome::Abort });
            }
            live.extend(pushes.raw_hashes());
        }
        for entry in std::fs::read_dir(&data_dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "obao4" || e == "sizes4" || e == "bitfield")
                && !path.with_extension("data").exists()
            {
                std::fs::remove_file(&path).ok();
            }
        }
        Box::pin(async { ProtectOutcome::Continue })
    })
}

async fn clear_legacy_tags(blobs: &iroh_blobs::api::Store, offers: &[crate::blob::Offer]) {
    use futures_lite::StreamExt;
    let Ok(mut tags) = blobs.tags().list().await else { return };
    let mut legacy = Vec::new();
    while let Some(Ok(t)) = tags.next().await {
        // Raw bytes: Tag's Display wraps the name in quotes.
        let name: &[u8] = t.name.as_ref();
        let offered = offers.iter().any(|o| crate::blob::offer_key(&o.id).as_bytes() == name);
        if !offered && !name.starts_with(b"xfer:") && !name.starts_with(b"partial:") {
            legacy.push(t.name);
        }
    }
    for name in legacy {
        blobs.tags().delete(name).await.ok();
    }
}

fn whoami() -> String {
    std::env::var("USER").unwrap_or_else(|_| "anon".into())
}

/// Numbers of our messages to `c` that have not arrived. A file is announced
/// by a queued message, but may still be under way once that has arrived.
fn undelivered(
    c: &Contact,
    queued: &[crate::store::QueueRow],
    transfers: &[crate::store::TransferRow],
) -> std::collections::HashSet<u64> {
    let messages = queued.iter().filter(|q| q.recipient == c.master_pub).map(|q| q.seq);
    let files = transfers
        .iter()
        .filter(|t| t.contact_id == c.id && t.state != "done" && t.state != "failed")
        .map(|t| t.seq);
    messages.chain(files).collect()
}

/// Where the message with this `key` is among all.
fn place(shared: &Shared, store: &Store, key: &str) -> Option<i64> {
    let (author, recipient, seq) = agents::by_key(shared, key)?;
    store.place(&author, &recipient, seq)
}

/// `entries` as clients get them, with what became of ours.
fn messages(shared: &Shared, store: &Store, entries: &[LogEntry]) -> Value {
    let (contacts, transfers, queued) = (store.contacts(), store.transfers(), store.queued());
    let message = |e: &LogEntry| {
        let mut msg = agents::message(shared, store, e);
        let mine = e.author == shared.my_master;
        let other = if mine { e.recipient } else { e.author };
        // None: said here, or with someone who has been removed since.
        let contact = contacts.iter().find(|c| c.master_pub == other);
        let failed = contact.filter(|_| mine).and_then(|c| failure(c, &transfers, e.seq));
        let waits = mine && contact.is_some_and(|c| undelivered(c, &queued, &transfers).contains(&e.seq));
        msg["delivered"] = json!(failed.is_none() && !waits);
        msg["failed"] = json!(failed);
        msg
    };
    entries.iter().map(message).collect()
}

/// Why the file of our message `seq` to `c` will never arrive, if it won't.
fn failure<'a>(c: &Contact, transfers: &'a [crate::store::TransferRow], seq: u64) -> Option<&'a str> {
    let t = transfers.iter().find(|t| t.contact_id == c.id && t.seq == seq && t.state == "failed")?;
    Some(t.error.as_deref().unwrap_or("not sent"))
}

fn file_policy_json(store: &Store) -> Value {
    let default = store
        .meta_get("files_default")
        .unwrap_or_else(|| "accept".into());
    json!({ "default": default })
}

fn node_id_of(identity: &[u8]) -> Option<String> {
    let bytes: [u8; 32] = identity.try_into().ok()?;
    let master = gossipd_core::identity::MasterKey::from_bytes(&bytes);
    Some(node_id(&master.public()))
}

fn shellexpand_home(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => match std::env::var("HOME") {
            Ok(home) => format!("{home}/{rest}"),
            Err(_) => path.to_string(),
        },
        None => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_still_being_read_has_not_arrived() {
        let c = Contact { id: "c".into(), master_pub: [1; 32], name: "c".into(), endpoint_id: [0; 32], cert: vec![], addrs: vec![], onion: None };
        let row = |seq: u64, state: &str| crate::store::TransferRow {
            id: seq.to_string(), contact_id: "c".into(), name: "f".into(), files: 1, size: 1, hash: String::new(),
            collection: false, seq, started: 0.0, state: state.into(), error: None,
        };
        let rows = [row(1, "preparing"), row(2, "waiting"), row(3, "sending"), row(4, "done"), row(5, "failed")];
        let mut waiting: Vec<_> = undelivered(&c, &[], &rows).into_iter().collect();
        waiting.sort();
        assert_eq!(waiting, [1, 2, 3]);
    }
}
