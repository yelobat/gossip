use std::collections::HashMap;
use std::sync::Mutex;

use gossipd_core::backoff::BackoffCfg;
use iroh_blobs::api::TempTag;
use tokio::sync::mpsc;

use crate::store::Store;
use crate::Notifier;

pub enum PeerCmd {
    Inbound(iroh::endpoint::Connection),

    Push,

    Nudge,
}

pub struct Shared {
    pub notifier: Notifier,
    pub store: Mutex<Store>,
    pub endpoint: iroh::Endpoint,
    pub blobs: iroh_blobs::api::Store,
    pub blobs_proto: iroh_blobs::BlobsProtocol,
    pub data_dir: std::path::PathBuf,
    pub downloads_dir: Mutex<std::path::PathBuf>,
    pub backoff: BackoffCfg,
    pub my_master: [u8; 32],
    /// Our account's address.
    pub my_id: String,
    pub keys: std::sync::Arc<crate::keys::Keys>,
    /// Sessions of our agents, by client id.
    pub agents: Mutex<HashMap<u64, crate::agents::Live>>,
    /// The Claude Code sessions on this computer.
    pub sessions: Mutex<crate::sessions::Sessions>,
    /// What our contacts were last told about our agents.
    pub told: Mutex<Vec<crate::agents::Theirs>>,
    /// Contacts whose gossip understands messages that name an agent.
    pub knows_agents: Mutex<std::collections::HashSet<String>>,
    pub peers: Mutex<HashMap<String, mpsc::UnboundedSender<PeerCmd>>>,
    pub conns: Mutex<HashMap<String, iroh::endpoint::Connection>>,
    pub inbound_seen: Mutex<bool>,
    /// Contacts who closed our last link as one from a stranger: they
    /// haven't added us (yet).
    pub turned_away: Mutex<std::collections::HashSet<String>>,
    /// Offers (`blob::Offer`) the user just answered, while that's carried out.
    pub answering: Mutex<std::collections::HashSet<String>>,
    /// Incoming pushes still transferring, per blob: an announce waits for
    /// these instead of a fixed timeout (slow links take minutes).
    pub landing: Mutex<HashMap<iroh_blobs::Hash, usize>>,
    /// Blobs-protocol connections being served → the contact on the other
    /// end (iroh-blobs events only carry the connection's stable id).
    pub blob_conns: Mutex<HashMap<u64, String>>,
    /// Incoming pushes still transferring, for GC (see `PushesLanding`).
    pub pushes: std::sync::Arc<Mutex<PushesLanding>>,
    /// (peer, blob) pairs whose push from that peer completed this session:
    /// an announce is only accepted for a blob its sender actually delivered.
    pub delivered: Mutex<HashMap<(String, iroh_blobs::Hash), std::time::Instant>>,
    /// (peer, seq) announces being handled, so a concurrent duplicate waits
    /// instead of saving the file twice.
    pub announcing: Mutex<std::collections::HashSet<(String, u64)>>,
    pub transfers: Mutex<Vec<Transfer>>,
    /// What delivers them, by their ids.
    pub running: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    /// Files on their way to us, by contact and the number of their message.
    pub arriving: Mutex<HashMap<(String, u64), Arriving>>,
    /// Links (by stable id) with a push running; the flag asks it to run
    /// once more.
    pub pushing: Mutex<HashMap<usize, bool>>,
    /// The same for telling them about our agents.
    pub telling: Mutex<HashMap<usize, bool>>,
    pub tor: Mutex<Option<std::sync::Arc<crate::tor::TorState>>>,
    pub docs: Mutex<crate::docs::Docs>,
}

impl Shared {
    /// Pin an announced blob until the returned tag is dropped (after it is
    /// exported, declined, or the offer goes away); then GC may collect it.
    /// The push holds its own pin meanwhile (`blob::spawn_push_pins`); the
    /// announce can arrive before or after the push, so the two never share.
    pub async fn pin(&self, hash: &str, collection: bool) -> Option<TempTag> {
        let hash: iroh_blobs::Hash = hash.parse().ok()?;
        let content = if collection {
            iroh_blobs::HashAndFormat::hash_seq(hash)
        } else {
            iroh_blobs::HashAndFormat::raw(hash)
        };
        self.blobs.tags().temp_tag(content).await.ok()
    }

    /// Sign and queue a log entry for `contact`; it waits for them if they
    /// are away. Also returns whether they are connected.
    /// `by` is the agent of ours that wrote it and `to` the one of theirs that
    /// it is for, if any.
    pub fn queue_entry(self: &std::sync::Arc<Self>, contact: &crate::store::Contact, kind: &str, body: &str, by: &str, to: &str) -> Result<(gossipd_core::log::LogEntry, bool), (i64, String)> {
        let entry = {
            let store = self.store.lock().unwrap();
            let seq = store.next_seq(&self.my_master, &contact.master_pub);
            let entry = gossipd_core::log::LogEntry::sign_as(&self.keys.master, contact.master_pub, seq, kind, body, now_ts(), by, to);
            // The peer drops any wire line over MAX_LINE, and a queued entry it
            // can never read would block everything after it to that contact.
            let wire = crate::sync::WireMsg::E { entry: entry.clone() };
            let size = serde_json::to_vec(&wire).map_or(usize::MAX, |v| v.len() + 1);
            if size > crate::sync::MAX_LINE {
                return Err((
                    -32602,
                    format!("message too large ({size} bytes encoded, limit {}); send it as a file", crate::sync::MAX_LINE),
                ));
            }
            store.append(&entry);
            store.enqueue(&contact.master_pub, seq);
            entry
        };
        let online = self.is_connected(&contact.id);
        crate::peer::ensure_peer(self, &contact.id).send(PeerCmd::Push).ok();
        Ok((entry, online))
    }

    pub fn transfer_start(&self, t: Transfer) {
        self.notifier
            .notify("transfer/update", serde_json::to_value(&t).unwrap());
        self.transfers.lock().unwrap().push(t);
    }

    /// False if there is nothing to update: `failed` is final, as the receiver
    /// may decline a file while we are still busy with it.
    pub fn transfer_update(&self, id: &str, f: impl FnOnce(&mut Transfer)) -> bool {
        let (snapshot, changed) = {
            let mut all = self.transfers.lock().unwrap();
            let Some(t) = all.iter_mut().find(|t| t.id == id && t.state != "failed") else {
                return false;
            };
            let before = (t.state, t.error.clone());
            f(t);
            (t.clone(), before != (t.state, t.error.clone()))
        };
        if changed {
            // Persist state changes (not progress) for resuming after a restart.
            self.store.lock().unwrap().transfer_set_state(id, snapshot.state, snapshot.error.as_deref());
        }
        self.notifier
            .notify("transfer/update", serde_json::to_value(&snapshot).unwrap());
        true
    }

    pub fn knows_agents(&self, contact_id: &str) -> bool {
        self.knows_agents.lock().unwrap().contains(contact_id)
    }

    pub fn set_knows_agents(&self, contact_id: &str, knows: bool) {
        let mut all = self.knows_agents.lock().unwrap();
        if knows {
            all.insert(contact_id.to_string());
        } else {
            all.remove(contact_id);
        }
    }

    pub fn is_connected(&self, contact_id: &str) -> bool {
        self.conns.lock().unwrap().contains_key(contact_id)
    }

    pub fn live_connection(&self, contact_id: &str) -> Option<iroh::endpoint::Connection> {
        self.conns.lock().unwrap().get(contact_id).cloned()
    }

    /// Whether packages from them are unpacked without asking.
    pub fn unpacks(&self, peer_id: &str) -> bool {
        self.store.lock().unwrap().meta_get(&unpack_key(peer_id)).is_some()
    }

    pub fn file_decision(&self, peer_id: &str) -> FileDecision {
        let store = self.store.lock().unwrap();
        let per = store.meta_get(&format!("filepol:{peer_id}"));
        let policy = match per.as_deref() {
            Some(p @ ("accept" | "reject" | "ask")) => p.to_string(),
            _ => store
                .meta_get("files_default")
                .unwrap_or_else(|| "accept".into()),
        };
        match policy.as_str() {
            "reject" => FileDecision::Reject,
            "ask" => FileDecision::Ask,
            _ => FileDecision::Accept,
        }
    }
}

pub fn unpack_key(peer_id: &str) -> String {
    format!("unpack:{peer_id}")
}

/// A file on its way to us.
#[derive(Clone)]
pub struct Arriving {
    pub hash: iroh_blobs::Hash,
    /// 0 if their gossip didn't say.
    pub size: u64,
    pub so_far: u64,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Transfer {
    pub id: String,
    /// Addresses (see `agents`).
    pub from: String,
    pub to: String,
    pub to_name: String,
    pub name: String,
    pub files: usize,
    pub size: u64,
    pub sent: u64,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// "unpacked", if they said so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub there: Option<&'static str>,
    pub started: f64,
}

impl Transfer {
    /// The in-memory view of a persisted transfer (startup).
    pub fn from_row(r: &crate::store::TransferRow, from: String, to: String, to_name: String) -> Self {
        let state = match r.state.as_str() {
            "done" => "done",
            "failed" => "failed",
            "preparing" => "preparing",
            "paused" => "paused",
            _ => "waiting",
        };
        Transfer {
            id: r.id.clone(),
            from,
            to,
            to_name,
            name: r.name.clone(),
            files: r.files as usize,
            size: r.size,
            sent: if state == "done" { r.size } else { 0 },
            state,
            error: r.error.clone(),
            there: None,
            started: r.started,
        }
    }
}

/// Incoming pushes GC must respect. A raw blob's hash is simply kept alive;
/// a folder (hash sequence) push can't be protected that way (its files
/// aren't known until the index lands), so GC holds off while one is under
/// way, but only for `FOLDER_PUSH_HOLD` after it started: a stalled or
/// hostile push can't stop collection for good.
#[derive(Default)]
pub struct PushesLanding {
    next: u64,
    raw: HashMap<u64, iroh_blobs::Hash>,
    folders: HashMap<u64, std::time::Instant>,
}

pub const FOLDER_PUSH_HOLD: std::time::Duration = std::time::Duration::from_secs(600);

impl PushesLanding {
    pub fn start(&mut self, hash: iroh_blobs::Hash, folder: bool) -> u64 {
        self.next += 1;
        if folder {
            self.folders.insert(self.next, std::time::Instant::now());
        } else {
            self.raw.insert(self.next, hash);
        }
        self.next
    }

    pub fn end(&mut self, id: u64) {
        self.raw.remove(&id);
        self.folders.remove(&id);
    }

    pub fn raw_hashes(&self) -> Vec<iroh_blobs::Hash> {
        self.raw.values().copied().collect()
    }

    pub fn folder_push_recent(&self) -> bool {
        self.folders.values().any(|t| t.elapsed() < FOLDER_PUSH_HOLD)
    }
}

pub enum FileDecision {
    Accept,
    Reject,
    Ask,
}

pub fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn msg_id(seq: u64) -> String {
    format!("m{seq:04}")
}

pub fn jitter_roll() -> f64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).ok();
    (u64::from_le_bytes(b) as f64 / u64::MAX as f64) * 2.0 - 1.0
}

pub fn random_nonce() -> [u8; 32] {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).ok();
    b
}
