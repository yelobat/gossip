use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_lite::StreamExt;
use iroh_blobs::api::remote::PushProgressItem;
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesSeq, PushRequest};
use iroh_blobs::{Hash, HashAndFormat};
use serde_json::json;

use crate::net;
use crate::peer::ensure_peer;
use crate::state::Shared;
use crate::store::TransferRow;
use crate::sync::PeerInfo;

pub struct Outgoing {
    pub label: String,
    pub files: Vec<(String, PathBuf)>,
    pub collection: bool,
    pub size: u64,
}

pub fn plan(paths: &[PathBuf]) -> Result<Outgoing, String> {
    let mut files = Vec::new();
    let mut tops: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut any_dir = false;
    for p in paths {
        let meta = std::fs::metadata(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} has no file name", p.display()))?;
        if seen.contains(&name) {
            return Err(format!("two of the chosen items are named {name}"));
        }
        seen.push(name.clone());
        if meta.is_dir() {
            any_dir = true;
            walk(p, &name, &mut files)?;
            tops.push(format!("{name}/"));
        } else if meta.is_file() {
            files.push((name.clone(), p.clone()));
            tops.push(name);
        } else {
            return Err(format!("{} is not a regular file or directory", p.display()));
        }
    }
    if files.is_empty() {
        return Err("nothing to send (only empty directories)".into());
    }
    let collection = any_dir || files.len() > 1;
    let mut label = tops.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if tops.len() > 3 {
        label.push_str(&format!(" +{} more", tops.len() - 3));
    }
    if collection {
        let n = files.len();
        label.push_str(&format!(" ({n} file{})", if n == 1 { "" } else { "s" }));
    }
    let size = files.iter().filter_map(|(_, p)| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    Ok(Outgoing { label, files, collection, size })
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        if ft.is_dir() {
            walk(&e.path(), &name, out)?;
        } else if ft.is_file() {
            out.push((name, e.path()));
        }
    }
    Ok(())
}

/// Make a transfer durable before anyone is told it started: pin a copy of
/// `out` in the blob store under `xfer:<id>` and persist the transfer row.
/// From then on it survives restarts and no longer needs the source files.
/// On error the transfer is recorded as failed and the reason returned.
pub async fn prepare(
    shared: &Arc<Shared>,
    contact_id: &str,
    out: &Outgoing,
    transfer_id: &str,
    seq: u64,
    started: f64,
) -> Result<TransferRow, String> {
    let name = out.label.clone();
    let fail = |msg: String| {
        give_up(shared, transfer_id, contact_id, &name, seq, &msg);
        Err(msg)
    };
    let mut entries = Vec::with_capacity(out.files.len());
    let mut _pins = Vec::with_capacity(out.files.len());
    for (rel, path) in &out.files {
        match shared.blobs.blobs().add_path(path).temp_tag().await {
            Ok(tag) => {
                entries.push((rel.clone(), tag.hash()));
                _pins.push(tag);
            }
            Err(e) => return fail(format!("cannot read {}: {e}", path.display())),
        }
    }
    let imported: Vec<Hash> = entries.iter().map(|(_, h)| *h).collect();
    let (hash, _root_tag) = if out.collection {
        let collection: Collection = entries.into_iter().collect();
        match collection.store(&shared.blobs).await {
            Ok(tag) => (tag.hash(), Some(tag)),
            Err(e) => return fail(format!("cannot build collection: {e}")),
        }
    } else {
        (entries[0].1, None)
    };
    // Anything we hold ourselves must not be answerable as someone's partial.
    for h in imported.into_iter().chain(std::iter::once(hash)) {
        forget_partial(shared, &h).await;
    }
    if let Err(e) = shared.blobs.tags().set(xfer_tag(transfer_id), content(hash, out.collection)).await {
        return fail(format!("cannot keep a copy to send: {e}"));
    }
    let row = TransferRow {
        id: transfer_id.to_string(),
        contact_id: contact_id.to_string(),
        name,
        files: out.files.len() as u64,
        size: out.size,
        hash: hash.to_string(),
        collection: out.collection,
        seq,
        started,
        state: "waiting".into(),
        error: None,
    };
    shared.store.lock().unwrap().transfer_insert(&row);
    Ok(row)
}

fn xfer_tag(transfer_id: &str) -> String {
    format!("xfer:{transfer_id}")
}

/// How long a transfer keeps trying (default 7 days).
pub fn transfer_ttl() -> f64 {
    std::env::var("GOSSIPD_TRANSFER_TTL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7.0 * 86400.0)
}

/// The only way a transfer fails: it can't be prepared, or it gave up.
fn give_up(shared: &Shared, transfer_id: &str, contact_id: &str, name: &str, seq: u64, msg: &str) {
    // Free our copy on every give-up path.
    let blobs = shared.blobs.clone();
    let tag = xfer_tag(transfer_id);
    tokio::spawn(async move { blobs.tags().delete(tag).await.ok() });
    {
        let store = shared.store.lock().unwrap();
        store.meta_del(&file_key("sent", contact_id, &seq.to_string()));
    }
    shared.transfer_update(transfer_id, |t| {
        t.state = "failed";
        t.error = Some(msg.to_string());
    });
    let (from, to) = crate::agents::parties_of(shared, contact_id, true, Some(seq));
    shared.notifier.notify(
        "transfer/failed",
        json!({"transfer-id": transfer_id, "from": from, "to": to, "name": name, "error": msg}),
    );
}

pub fn spawn_transfer(shared: Arc<Shared>, row: TransferRow) {
    let id = row.id.clone();
    let task = tokio::spawn(run_transfer(shared.clone(), row));
    let mut running = shared.running.lock().unwrap();
    running.retain(|_, t| !t.is_finished());
    running.insert(id, task);
}

/// End what delivers one of our transfers, as a crash would: the receiver
/// keeps what it has. An error if there is nothing left to end.
async fn halt(shared: &Shared, id: &str) -> Result<TransferRow, String> {
    let task = shared.running.lock().unwrap().remove(id);
    if let Some(task) = task {
        task.abort();
        task.await.ok();
    }
    // Only now: it may have arrived, or been declined, just before.
    let row = shared.store.lock().unwrap().transfers().into_iter().find(|t| t.id == id);
    let row = row.ok_or(format!("no transfer {id}"))?;
    match row.state.as_str() {
        "waiting" | "sending" | "paused" => Ok(row),
        "preparing" => Err(format!("{} is still being copied; try again in a moment", row.name)),
        "done" => Err(format!("{} has arrived", row.name)),
        _ => Err(format!("{} was not sent", row.name)),
    }
}

pub async fn pause(shared: &Shared, id: &str) -> Result<(), String> {
    halt(shared, id).await?;
    shared.transfer_update(id, |t| (t.state, t.error) = ("paused", None));
    Ok(())
}

pub fn go_on(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let now = crate::state::now_ts();
    let mut row = {
        let store = shared.store.lock().unwrap();
        let row = store.transfers().into_iter().find(|t| t.id == id).ok_or(format!("no transfer {id}"))?;
        if row.state != "paused" {
            return Err(format!("{} is not paused", row.name));
        }
        store.transfer_resume(id, now);
        row
    };
    row.started = now;
    shared.transfer_update(id, |t| (t.state, t.started) = ("waiting", now));
    spawn_transfer(shared.clone(), row);
    Ok(())
}

pub async fn stop(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let t = halt(shared, id).await?;
    give_up(shared, id, &t.contact_id, &t.name, t.seq, "stopped");
    tell_stopped(shared, &t.contact_id, t.seq);
    Ok(())
}

/// A contact is removed: what is paused for them has no task that would find
/// out.
pub fn give_up_paused(shared: &Shared, contact_id: &str) {
    let rows = shared.store.lock().unwrap().transfers();
    for t in rows.iter().filter(|t| t.contact_id == contact_id && t.state == "paused") {
        give_up(shared, &t.id, contact_id, &t.name, t.seq, REMOVED);
    }
}

const REMOVED: &str = "contact was removed";

/// Tells a file's receiver that the rest of it won't come.
pub const KIND_STOPPED: &str = "file-stopped";

fn tell_stopped(shared: &Arc<Shared>, contact_id: &str, seq: u64) {
    let (from, to) = crate::agents::parties_of(shared, contact_id, true, Some(seq));
    let Some(contact) = shared.store.lock().unwrap().contact(contact_id) else { return };
    // Not its name: they may never have been told.
    let body = json!({"seq": seq}).to_string();
    shared.queue_entry(&contact, KIND_STOPPED, &body, crate::agents::split(&from).1, crate::agents::split(&to).1).ok();
}

pub fn on_stopped(shared: &Arc<Shared>, peer: &PeerInfo, body: &str) {
    let Some(seq) = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|b| b["seq"].as_u64()) else { return };
    let part = shared.arriving.lock().unwrap().get(&(peer.id.clone(), seq)).map(|a| a.hash);
    over(shared, &peer.id, Some(seq), "stopped");
    // What is here of it may be somebody else's, or for another one that is
    // the same.
    let owned = |h: &Hash| shared.store.lock().unwrap().meta_get(&partial_key(h)).is_some_and(|v| owns(&v, &peer.id));
    let shares = |h: &Hash| shared.arriving.lock().unwrap().values().any(|a| a.hash == *h);
    if let Some(hash) = part.filter(|h| owned(h) && !shares(h)) {
        let shared = shared.clone();
        tokio::spawn(async move { forget_partial(&shared, &hash).await });
    }
}

pub fn over_key(peer_id: &str, seq: u64) -> String {
    file_key("over", peer_id, &seq.to_string())
}

/// A file of theirs will not be saved here, for `why`: "declined", "stopped"
/// or "missing", if nobody answered or it couldn't be.
pub fn over(shared: &Shared, peer_id: &str, seq: Option<u64>, why: &str) {
    let Some(seq) = seq else { return };
    shared.store.lock().unwrap().meta_set(&over_key(peer_id, seq), why);
    say_arriving(shared, peer_id, seq, why);
    shared.arriving.lock().unwrap().remove(&(peer_id.to_string(), seq));
}

/// Most files a contact can have on their way to us that we keep an eye on.
const MOST_ARRIVING: usize = 100;

/// `peer` is about to send us this.
pub fn expect(shared: &Shared, peer: &PeerInfo, hash: &str, seq: u64, size: u64) {
    if matches!(shared.file_decision(&peer.id), crate::state::FileDecision::Reject) {
        return;
    }
    let Ok(hash) = hash.parse::<Hash>() else { return };
    let mut all = shared.arriving.lock().unwrap();
    let key = (peer.id.clone(), seq);
    if all.contains_key(&key) || all.keys().filter(|k| k.0 == peer.id).count() < MOST_ARRIVING {
        all.entry(key).or_insert(crate::state::Arriving { hash, size, so_far: 0 });
    }
}

/// Tell the apps how far a file on its way to us is.
fn say_arriving(shared: &Shared, peer_id: &str, seq: u64, state: &str) {
    let part = shared.arriving.lock().unwrap().get(&(peer_id.to_string(), seq)).cloned();
    let mut note = {
        let store = shared.store.lock().unwrap();
        // Its message may still be on its way.
        let Some(contact) = store.contact(peer_id) else { return };
        let Some(entry) = store.entry(&contact.master_pub, &shared.my_master, seq) else { return };
        crate::agents::message(shared, &store, &entry)
    };
    note["state"] = json!(state);
    if let Some(part) = part {
        (note["size"], note["so-far"]) = (json!(part.size), json!(part.so_far));
    }
    shared.notifier.notify("transfer/arriving", note);
}

/// See how much of `content` is here, and say so for each file that is it.
async fn look_at_arriving(shared: &Shared, peer_id: &str, content: HashAndFormat, state: &str) {
    let here = shared.blobs.remote().local(content).await.map_or(0, |i| i.local_bytes());
    let numbers: Vec<u64> = {
        let mut all = shared.arriving.lock().unwrap();
        let its = all.iter_mut().filter(|((peer, _), a)| peer == peer_id && a.hash == content.hash);
        its.map(|((_, seq), a)| {
            a.so_far = if a.size > 0 { here.min(a.size) } else { here };
            *seq
        })
        .collect()
    };
    for seq in numbers {
        say_arriving(shared, peer_id, seq, state);
    }
}

/// A file its sender was told arrived, waiting for the user to accept or
/// decline it. Recorded in the store, with its bytes pinned by a tag of the
/// same name, so it outlives a restart.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Offer {
    pub id: String,
    /// The contact.
    pub from: String,
    pub from_name: String,
    /// The addresses it goes from and to; empty in records from older versions.
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub to: String,
    pub name: String,
    pub size: u64,
    pub hash: String,
    pub collection: bool,
    pub seq: Option<u64>,
    pub at: f64,
}

impl Offer {
    /// The `file/incoming` notification.
    pub fn note(&self, shared: &Shared) -> serde_json::Value {
        let from = if self.by.is_empty() { &self.from } else { &self.by };
        let name = crate::agents::address(&self.from_name, crate::agents::split(from).1);
        json!({"id": self.id, "from": from, "from-name": name, "to": self.to,
               "name": self.name, "size": self.size,
               "held": crate::groups::apart(&shared.store.lock().unwrap(), &shared.my_id, from, &self.to),
               "package": crate::pack::is_package(&self.name, self.collection)})
    }
}

/// Tells a file's sender that the user declined it: a log entry, so it waits
/// for them like any message. The body names the file's own entry (`seq`).
pub const KIND_DECLINED: &str = "file-declined";

/// How a `KIND_DECLINED` entry reads in the history.
pub fn declined_text(e: &gossipd_core::log::LogEntry) -> Option<String> {
    let body = (e.kind == KIND_DECLINED).then(|| serde_json::from_str::<serde_json::Value>(&e.body).ok())??;
    Some(format!("declined {}", body["name"].as_str()?))
}

/// `peer` declined a file of ours. Only a transfer to them can be meant.
/// ponytail: one already pruned (over a week old) shows only in the history.
pub fn on_declined(shared: &Shared, peer: &PeerInfo, body: &str) {
    let seq = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|b| b["seq"].as_u64());
    let rows = shared.store.lock().unwrap().transfers();
    if let Some(t) = rows.iter().find(|t| t.contact_id == peer.id && Some(t.seq) == seq && t.state != "failed") {
        give_up(shared, &t.id, &peer.id, &t.name, t.seq, &format!("{} declined it", peer.name));
    }
}

/// Tells a package's sender that it was unpacked. Not part of the
/// conversation: it only says so beside the transfer.
pub const KIND_UNPACKED: &str = "file-unpacked";

pub fn unpacked_key(transfer_id: &str) -> String {
    format!("unpacked:{transfer_id}")
}

pub fn on_unpacked(shared: &Shared, peer: &PeerInfo, body: &str) {
    let seq = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|b| b["seq"].as_u64());
    let rows = shared.store.lock().unwrap().transfers();
    if let Some(t) = rows.iter().find(|t| t.contact_id == peer.id && Some(t.seq) == seq) {
        shared.store.lock().unwrap().meta_set(&unpacked_key(&t.id), "yes");
        shared.transfer_update(&t.id, |t| t.there = Some("unpacked"));
    }
}

/// Run what reads and writes files for a while where that holds nobody up.
pub async fn blocking<T: serde::Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<serde_json::Value, String> {
    let done = tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())??;
    serde_json::to_value(done).map_err(|e| e.to_string())
}

pub fn packages_dir(shared: &Shared) -> PathBuf {
    shared.data_dir.join("packages")
}

/// Pack a folder. Each package has a folder of its own, so it can be called
/// what the folder is called; `prune_once` removes them.
pub async fn package(shared: &Arc<Shared>, dir: PathBuf, ignored: bool) -> Result<serde_json::Value, String> {
    let into = packages_dir(shared).join(crate::sync::hex_id());
    let notifier = shared.notifier.clone();
    let made = into.clone();
    let done = blocking(move || {
        std::fs::create_dir_all(&into).map_err(|e| format!("cannot create {}: {e}", into.display()))?;
        let (mut read, mut told) = (0, std::time::Instant::now());
        crate::pack::pack(&dir, &into, ignored, |n| {
            read += n;
            if told.elapsed() > Duration::from_millis(250) {
                told = std::time::Instant::now();
                notifier.notify("file/packing", json!({"path": dir, "read": read}));
            }
        })
    })
    .await;
    if done.is_err() {
        std::fs::remove_dir_all(made).ok();
    }
    done
}

/// What is inside a package that was offered to us, or that we are sending.
pub async fn inside(shared: &Arc<Shared>, id: &str) -> Result<serde_json::Value, String> {
    let (name, hash, collection) = {
        let store = shared.store.lock().unwrap();
        let offer = offers(&store).into_iter().find(|o| o.id == id).map(|o| (o.name, o.hash, o.collection));
        let sent = || store.transfers().into_iter().find(|t| t.id == id).map(|t| (t.name, t.hash, t.collection));
        offer.or_else(sent).ok_or(format!("no file {id}"))?
    };
    if !crate::pack::is_package(&name, collection) {
        return Err(format!("{name} is not a package"));
    }
    let hash: Hash = hash.parse().map_err(|_| format!("{name} is not here yet"))?;
    let blobs = shared.blobs.clone();
    blocking(move || crate::pack::look(tokio_util::io::SyncIoBridge::new(blobs.blobs().reader(hash)), &crate::pack::LIMITS)).await
}

/// The same for a package on the disk.
pub async fn inside_file(path: PathBuf) -> Result<serde_json::Value, String> {
    blocking(move || {
        let file = std::fs::File::open(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        crate::pack::look(std::io::BufReader::new(file), &crate::pack::LIMITS)
    })
    .await
}

/// Tag name and meta key of an offer.
pub fn offer_key(id: &str) -> String {
    format!("offer:{id}")
}

pub fn offers(store: &crate::store::Store) -> Vec<Offer> {
    store.meta_with_prefix("offer:").iter().filter_map(|(_, v)| serde_json::from_str(v).ok()).collect()
}

/// Pin first, and wait until the pin is on disk: a record means the bytes
/// are there. A pin a crash leaves without a record is dropped on startup.
pub async fn keep_offer(shared: &Shared, offer: &Offer) -> Result<(), String> {
    let hash: Hash = offer.hash.parse().map_err(|_| "bad hash".to_string())?;
    let key = offer_key(&offer.id);
    shared.blobs.tags().set(&key, content(hash, offer.collection)).await.map_err(|e| e.to_string())?;
    shared.blobs.sync_db().await.map_err(|e| e.to_string())?;
    let record = serde_json::to_string(offer).map_err(|e| e.to_string())?;
    shared.store.lock().unwrap().meta_set(&key, &record);
    Ok(())
}

pub async fn drop_offer(shared: &Shared, id: &str) {
    let key = offer_key(id);
    shared.store.lock().unwrap().meta_del(&key);
    // Clients show it until told otherwise. An answer has said so already.
    if !shared.answering.lock().unwrap().contains(id) {
        shared.notifier.notify("file/answered", json!({"id": id, "accepted": false}));
    }
    shared.blobs.tags().delete(&key).await.ok();
}

/// On startup: prune, resume every transfer still under way, and keep
/// pruning periodically (an always-on daemon must still bound its disk).
pub fn resume_transfers(shared: &Arc<Shared>) {
    clean_half_saves(shared);
    let rows = shared.store.lock().unwrap().transfers();
    for row in rows.iter().filter(|r| r.state == "preparing") {
        tokio::spawn(reprepare(shared.clone(), row.clone()));
    }
    let pending: Vec<_> = rows.into_iter().filter(|r| r.state == "waiting" || r.state == "sending").collect();
    tracing::debug!(n = pending.len(), "resuming transfers");
    for row in pending {
        spawn_transfer(shared.clone(), row);
    }
    let every = Duration::from_secs(
        std::env::var("GOSSIPD_PRUNE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(3600),
    );
    let shared = shared.clone();
    tokio::spawn(async move {
        loop {
            prune_once(&shared).await;
            tokio::time::sleep(every).await;
        }
    });
}

/// Remove what a save interrupted by a crash left in downloads (the paths
/// it had freshly claimed), so the resumed transfer saves one clean copy.
fn clean_half_saves(shared: &Shared) {
    let store = shared.store.lock().unwrap();
    for (key, paths) in store.meta_with_prefix("exporting:") {
        for p in &half_saved(&paths) {
            let gone = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
            if let Err(e) = gone {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("cannot remove half-saved {}: {e}", p.display());
                }
            }
        }
        store.meta_del(&key);
    }
}

/// The record of what is being saved, and what it says.  A list, so that
/// nothing in a name can make two places of one.  What older versions wrote
/// can't be trusted: a half-saved file stays, then.
fn half_saves(paths: &[PathBuf]) -> String {
    json!(paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()).to_string()
}

fn half_saved(record: &str) -> Vec<PathBuf> {
    serde_json::from_str(record).unwrap_or_default()
}

/// A transfer the sender crashed while preparing (chat entry written, copy
/// not yet pinned): prepare it again from its source paths, or fail it
/// visibly if they're gone.
async fn reprepare(shared: Arc<Shared>, row: TransferRow) {
    let paths = shared
        .store
        .lock()
        .unwrap()
        .meta_get(&file_key("sent", &row.contact_id, &row.seq.to_string()));
    let fail = |msg: &str| give_up(&shared, &row.id, &row.contact_id, &row.name, row.seq, msg);
    let Some(paths) = paths else {
        return fail("interrupted while preparing; its files are no longer known");
    };
    let paths: Vec<PathBuf> = paths.lines().map(PathBuf::from).collect();
    let out = match tokio::task::spawn_blocking(move || plan(&paths)).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return fail(&format!("interrupted while preparing, and now: {e}")),
        Err(e) => return fail(&format!("interrupted while preparing: {e}")),
    };
    if let Ok(row) = prepare(&shared, &row.contact_id, &out, &row.id, row.seq, row.started).await {
        spawn_transfer(shared, row);
    }
}

/// Forget finished transfers, partials and unanswered offers older than the
/// TTL, and drop resume tags nothing refers to any more (left by a crash between steps).
async fn prune_once(shared: &Shared) {
    use futures_lite::StreamExt as _;
    let cutoff = crate::state::now_ts() - transfer_ttl();
    let (expired, partial_meta) = {
        let store = shared.store.lock().unwrap();
        store.transfer_prune(cutoff);
        let entries = store.meta_with_prefix("partial:");
        let expired = expired_partials(&entries, cutoff);
        let keys: Vec<String> = entries.into_iter().map(|(k, _)| k).filter(|k| !expired.contains(k)).collect();
        (expired, keys)
    };
    for key in &expired {
        if let Some(h) = key.strip_prefix("partial:").and_then(|h| h.parse::<Hash>().ok()) {
            forget_partial(shared, &h).await;
        }
    }
    let stale: Vec<Offer> = {
        let store = shared.store.lock().unwrap();
        let answering = shared.answering.lock().unwrap();
        offers(&store).into_iter().filter(|o| o.at < cutoff && !answering.contains(&o.id)).collect()
    };
    for o in stale {
        tracing::info!(offer = %o.id, "dropping a file offer nobody answered");
        drop_offer(shared, &o.id).await;
        over(shared, &o.from, o.seq, "missing");
    }
    // Each was copied when it was sent; until then a day is plenty.
    let copying: Vec<String> = {
        let store = shared.store.lock().unwrap();
        let rows = store.transfers();
        for (key, _) in store.meta_with_prefix(&unpacked_key("")) {
            if !rows.iter().any(|t| unpacked_key(&t.id) == key) {
                store.meta_del(&key);
            }
        }
        let rows = rows.iter().filter(|t| t.state == "preparing");
        rows.filter_map(|t| store.meta_get(&file_key("sent", &t.contact_id, &t.seq.to_string()))).collect()
    };
    let needed = |at: &Path| copying.iter().flat_map(|p| p.lines()).any(|p| Path::new(p).starts_with(at));
    for e in std::fs::read_dir(packages_dir(shared)).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a > Duration::from_secs(86400)) && !needed(&e.path()) {
            std::fs::remove_dir_all(e.path()).ok();
        }
    }
    // In-memory list: includes transfers still being prepared (tag set,
    // row not yet written), so a new send is never swept.
    let live: Vec<String> = shared
        .transfers
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.state != "done" && t.state != "failed")
        .map(|t| t.id.clone())
        .collect();
    let Ok(mut list) = shared.blobs.tags().list().await else { return };
    let mut tags = Vec::new();
    while let Some(Ok(t)) = list.next().await {
        if let Ok(name) = std::str::from_utf8(t.name.as_ref()) {
            tags.push(name.to_string());
        }
    }
    for orphan in orphan_tags(&tags, &live, &partial_meta) {
        tracing::debug!(tag = %orphan, "dropping orphaned resume tag");
        shared.blobs.tags().delete(orphan.as_str()).await.ok();
    }
}

pub fn pending_transfer_to(shared: &Shared, contact_id: &str) -> bool {
    shared
        .store
        .lock()
        .unwrap()
        .transfers()
        .iter()
        .any(|t| t.contact_id == contact_id && unfinished(t))
}

pub fn unfinished(t: &TransferRow) -> bool {
    t.state == "waiting" || t.state == "sending"
}

/// Deliver one persisted transfer: wait for a link, send what the receiver
/// is missing, announce; repeat on any failure until confirmed or expired.
async fn run_transfer(shared: Arc<Shared>, row: TransferRow) {
    let TransferRow { id, contact_id, name, size, collection, seq, started, .. } = row.clone();
    let Ok(hash) = row.hash.parse::<Hash>() else {
        return give_up(&shared, &id, &contact_id, &name, seq, "corrupt transfer record");
    };
    let total = size.max(1);
    let (from, to) = crate::agents::parties_of(&shared, &contact_id, true, Some(seq));
    let progress_note = |percent: u64| {
        shared.notifier.notify(
            "transfer/progress",
            json!({"transfer-id": id, "from": from, "to": to, "name": name, "percent": percent}),
        );
    };
    let waiting = |error: Option<String>| {
        if let Some(e) = &error {
            tracing::debug!(transfer = %id, error = %e, "transfer waiting to retry");
        }
        shared.transfer_update(&id, |t| {
            t.state = "waiting";
            t.error = error;
        });
    };
    // Their gossip must be able to tell whom it is from (see `sync::outgoing`).
    let named = from.contains('/') || to.contains('/');
    let reachable = || {
        shared.is_connected(&contact_id)
            && (!named || shared.knows_agents(&contact_id))
            && !crate::groups::apart(&shared.store.lock().unwrap(), &shared.my_id, &from, &to)
    };
    let failed = || shared.transfers.lock().unwrap().iter().any(|t| t.id == id && t.state == "failed");
    loop {
        if failed() {
            return; // declined before we heard that it arrived
        }
        if crate::state::now_ts() > started + transfer_ttl() {
            let days = (transfer_ttl() / 86400.0).round().max(1.0);
            give_up(&shared, &id, &contact_id, &name, seq, &format!("gave up after {days} days"));
            tell_stopped(&shared, &contact_id, seq);
            shared.blobs.tags().delete(xfer_tag(&id)).await.ok();
            return;
        }
        let Some(contact) = shared.store.lock().unwrap().contact(&contact_id) else {
            give_up(&shared, &id, &contact_id, &name, seq, REMOVED);
            shared.blobs.tags().delete(xfer_tag(&id)).await.ok();
            return;
        };
        if !reachable() {
            waiting(None);
            shared.notifier.notify(
                "transfer/waiting",
                json!({"transfer-id": id, "from": from, "to": to, "to-name": contact.name, "name": name}),
            );
            ensure_peer(&shared, &contact_id).send(crate::state::PeerCmd::Nudge).ok();
            while !reachable()
                && crate::state::now_ts() <= started + transfer_ttl()
                && crate::peer::peer_info(&shared, &contact_id).is_some()
            {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            continue;
        }
        let peer = PeerInfo { id: contact.id.clone(), name: contact.name.clone(), master: contact.master_pub };
        let Some(ranges) = crate::sync::ask_missing(&shared, &peer, &row.hash, collection, seq, size).await
        else {
            waiting(Some(format!("couldn't ask {} what's missing yet", contact.name)));
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        tracing::debug!(transfer = %id, missing = ?ranges, "resuming transfer");
        let mut blob_conn = None;
        if !ranges.is_empty() {
            let addr = match net::endpoint_addr(&contact.endpoint_id, &contact.addrs) {
                Ok(a) => a,
                Err(e) => return give_up(&shared, &id, &contact_id, &name, seq, &e),
            };
            let dial = shared.endpoint.connect(addr, iroh_blobs::protocol::ALPN);
            let conn = match tokio::time::timeout(Duration::from_secs(60), dial).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    waiting(Some(e.to_string()));
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(_) => {
                    waiting(Some("dial timed out".into()));
                    continue;
                }
            };
            shared.transfer_update(&id, |t| {
                t.state = "sending";
                t.error = None;
            });
            // Only what is missing goes, which is not all of it after a pause;
            // but it is for a folder (see `collection_need`).
            let there = if collection { 0 } else { size - bytes_of(&ranges[0], size) };
            let mut progress =
                shared.blobs.remote().execute_push(conn.clone(), PushRequest::new(hash, ranges)).stream();
            let mut last_percent = there * 100 / total;
            let mut pushed = false;
            while let Some(item) = progress.next().await {
                match item {
                    PushProgressItem::Progress(bytes) => {
                        let bytes = there + bytes;
                        let percent = (bytes * 100 / total).min(99);
                        if percent > last_percent {
                            last_percent = percent;
                            shared.transfer_update(&id, |t| t.sent = bytes.min(size));
                            progress_note(percent);
                        }
                    }
                    PushProgressItem::Done(_) => {
                        pushed = true;
                        break;
                    }
                    PushProgressItem::Error(e) => {
                        waiting(Some(format!("push interrupted: {e}")));
                        break;
                    }
                }
            }
            if !pushed {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            // Not every version waits for the bytes to be stored before saying
            // so; keep the connection until the receiver confirms the file.
            blob_conn = Some(conn);
        }
        let confirmed =
            crate::sync::announce_blob(&shared, &peer, &row.hash, &name, total, collection, seq).await;
        if let Some(c) = blob_conn {
            c.close(0u32.into(), b"done");
        }
        if !confirmed {
            waiting(Some(format!("{} hasn't confirmed receiving it yet", contact.name)));
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let done = shared.transfer_update(&id, |t| {
            t.state = "done";
            t.sent = size;
            t.error = None;
        });
        if done {
            progress_note(100);
        }
        shared.blobs.tags().delete(xfer_tag(&id)).await.ok();
        return;
    }
}

/// `name` as it can be on this disk.  It is somebody else's: a line break would
/// make two of it in our records, and Windows takes some for devices.
fn on_disk(name: &str, windows: bool) -> String {
    let bad = |c: char| c.is_control() || windows && "<>:\"|?*\\".contains(c);
    let mut name: String = name.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    if windows {
        if name.ends_with(['.', ' ']) {
            name.push('_');
        }
        let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let port = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
        if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) || port("COM") || port("LPT") {
            name.insert(0, '_');
        }
    }
    name
}

/// How many bytes `ranges` are of a file that is `size` large. The last of
/// them may have no end.
fn bytes_of(ranges: &ChunkRanges, size: u64) -> u64 {
    let at: Vec<u64> = ranges.boundaries().iter().map(|c| (c.0 * 1024).min(size)).collect();
    at.chunks(2).map(|r| r.get(1).unwrap_or(&size) - r[0]).sum()
}

pub fn claim(dir: &Path, name: &str, as_dir: bool) -> std::io::Result<PathBuf> {
    let name = &on_disk(name, cfg!(windows));
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for i in 0u32.. {
        let target = match i {
            0 => dir.join(name),
            _ => dir.join(format!("{stem} ({i}){ext}")),
        };
        let made = if as_dir {
            std::fs::create_dir(&target)
        } else {
            std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map(drop)
        };
        match made {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("u32 names exhausted")
}

pub fn safe_rel(rel: &str) -> Option<Vec<&str>> {
    use std::path::Component;
    let parts: Vec<&str> = rel.split('/').collect();
    let ok = |c: &&str| {
        !c.contains('\0')
            && (!cfg!(windows) || on_disk(c, true) == **c)
            && matches!(Path::new(c).components().collect::<Vec<_>>()[..],
                        [Component::Normal(n)] if n == std::ffi::OsStr::new(c))
    };
    parts.iter().all(ok).then_some(parts)
}

/// Wait until a pushed blob is fully in our store. The sender closes its
/// blob connection as soon as we answer its announce, which discards
/// anything we haven't imported yet, so every announce waits here before
/// replying, whatever the file policy says. The sender's push "finishing"
/// only means its bytes are queued locally: on a slow link they keep landing
/// for minutes, so wait as long as the push is still arriving, and give up
/// after 30s only if no push for this blob is (or ever got) under way.
pub async fn wait_complete(shared: &Shared, hash: &str, collection: bool) -> bool {
    let Ok(hash) = hash.parse::<Hash>() else {
        return false;
    };
    let content = if collection {
        HashAndFormat::hash_seq(hash)
    } else {
        HashAndFormat::raw(hash)
    };
    let mut idle_since = std::time::Instant::now();
    loop {
        match shared.blobs.remote().local(content).await {
            Ok(info) if info.is_complete() => {
                tracing::debug!(%hash, "blob complete locally");
                return true;
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(%hash, "local check failed: {e}"),
        }
        if shared.landing.lock().unwrap().contains_key(&hash) {
            idle_since = std::time::Instant::now();
        } else if idle_since.elapsed() > Duration::from_secs(30) {
            tracing::debug!(%hash, "blob incomplete and nothing arriving; giving up");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

pub async fn received(
    shared: Arc<Shared>,
    peer: PeerInfo,
    hash: String,
    name: String,
    collection: bool,
    dir: Option<PathBuf>,
    seq: Option<u64>,
    unpack: bool,
    _pin: Option<TempTag>,
) {
    let warn = |msg: String| {
        shared.notifier.notify("log", json!({"level": "warn", "message": msg}));
    };
    let Ok(hash) = hash.parse::<Hash>() else {
        return;
    };
    // The partial record stays until the save is recorded, so a crash
    // mid-save still resumes from what arrived instead of resending it all.
    let dir = dir.unwrap_or_else(|| shared.downloads_dir.lock().unwrap().clone());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        forget_partial(&shared, &hash).await;
        over(&shared, &peer.id, seq, "missing");
        return warn(format!("cannot create {}: {e}", dir.display()));
    }
    // What we create below, recorded as we go: if we crash mid-save, startup
    // removes these (all freshly claimed by us) so the resumed transfer
    // leaves one clean copy, not a truncated one beside it.
    let export_key = format!("exporting:{}", recv_key(&peer.id, seq, &name));

    if unpack && crate::pack::is_package(&name, collection) {
        match unpack_into(&shared, &dir, &name, hash, &export_key).await {
            Ok((folder, left_out)) => {
                saved(&shared, &peer, &name, seq, &export_key, &hash, vec![folder], Some(left_out)).await;
                let contact = shared.store.lock().unwrap().contact(&peer.id);
                if let (Some(contact), Some(seq)) = (contact, seq) {
                    let body = json!({"seq": seq}).to_string();
                    // From whom the file was for, to whom sent it.
                    let (from, to) = crate::agents::parties_of(&shared, &peer.id, false, Some(seq));
                    let (by, agent) = (crate::agents::split(&to).1, crate::agents::split(&from).1);
                    shared.queue_entry(&contact, KIND_UNPACKED, &body, by, agent).ok();
                }
                return;
            }
            // Then as it came: nothing is lost.
            Err(e) => warn(format!("{name} from {}: {e}. It is saved as it came", peer.name)),
        }
    }

    let items: Vec<(String, Hash)> = if collection {
        match Collection::load(hash, &shared.blobs).await {
            Ok(c) => {
                let items: Vec<(String, Hash)> = c.iter().cloned().collect();
                for (_, h) in &items {
                    forget_partial(&shared, h).await;
                }
                items
            }
            Err(e) => {
                forget_partial(&shared, &hash).await;
                over(&shared, &peer.id, seq, "missing");
                return warn(format!("bad collection from {}: {e}", peer.name));
            }
        }
    } else {
        let base = Path::new(&name)
            .file_name()
            .map(|n| on_disk(&n.to_string_lossy(), cfg!(windows)))
            .unwrap_or_else(|| hash.to_string());
        vec![(base, hash)]
    };

    let mut tops: HashMap<String, PathBuf> = HashMap::new();
    let mut order: Vec<PathBuf> = Vec::new();
    let mut failed = 0;
    for (rel, h) in &items {
        let Some(parts) = safe_rel(rel) else {
            warn(format!("skipped unsafe path {rel:?} from {}", peer.name));
            failed += 1;
            continue;
        };
        let (leaf, inner) = parts.split_last().expect("safe_rel never returns empty");
        let target = if inner.is_empty() {
            match claim(&dir, leaf, false) {
                Ok(t) => {
                    order.push(t.clone());
                    t
                }
                Err(e) => {
                    warn(format!("cannot save {leaf} from {}: {e}", peer.name));
                    failed += 1;
                    continue;
                }
            }
        } else {
            let top = match tops.get(inner[0]) {
                Some(t) => t.clone(),
                None => match claim(&dir, inner[0], true) {
                    Ok(t) => {
                        order.push(t.clone());
                        tops.insert(inner[0].to_string(), t.clone());
                        t
                    }
                    Err(e) => {
                        warn(format!("cannot create {} from {}: {e}", inner[0], peer.name));
                        failed += 1;
                        continue;
                    }
                },
            };
            let parent = inner[1..].iter().fold(top, |p, c| p.join(c));
            match std::fs::create_dir_all(&parent).and_then(|()| claim(&parent, leaf, false)) {
                Ok(t) => t,
                Err(e) => {
                    warn(format!("cannot save {rel} from {}: {e}", peer.name));
                    failed += 1;
                    continue;
                }
            }
        };
        shared.store.lock().unwrap().meta_set(&export_key, &half_saves(&order));
        if let Err(e) = shared.blobs.blobs().export(*h, &target).await {
            warn(format!("failed to save {} from {}: {e}", target.display(), peer.name));
            std::fs::remove_file(&target).ok();
            failed += 1;
        }
    }
    order.retain(|p| p.symlink_metadata().is_ok());
    if order.is_empty() {
        shared.store.lock().unwrap().meta_del(&export_key);
        forget_partial(&shared, &hash).await;
        over(&shared, &peer.id, seq, "missing");
        return warn(format!("nothing from {} ({name}) could be saved", peer.name));
    }
    if failed > 0 {
        warn(format!("{failed} of {} files from {} ({name}) could not be saved", items.len(), peer.name));
    }
    saved(&shared, &peer, &name, seq, &export_key, &hash, order, None).await;
}

/// Unpack `hash` into a new folder in `dir`: that folder, and what was left out.
async fn unpack_into(shared: &Arc<Shared>, dir: &Path, name: &str, hash: Hash, export_key: &str) -> Result<(PathBuf, Vec<String>), String> {
    // `file_name`: the name is theirs, and may be a path.
    let folder = Path::new(name).file_name().and_then(|n| crate::pack::folder_of(n.to_str()?)).ok_or("it has no name")?;
    let into = claim(dir, folder, true).map_err(|e| format!("cannot create {folder}: {e}"))?;
    shared.store.lock().unwrap().meta_set(export_key, &half_saves(std::slice::from_ref(&into)));
    let (blobs, at) = (shared.blobs.clone(), into.clone());
    let open = move || Ok(tokio_util::io::SyncIoBridge::new(blobs.blobs().reader(hash)));
    let done = tokio::task::spawn_blocking(move || crate::pack::unpack(open, &at, &crate::pack::LIMITS)).await;
    Ok((into, done.map_err(|e| e.to_string())??))
}

/// Record where a file was saved, and tell. `left_out` if it was unpacked.
#[allow(clippy::too_many_arguments)]
async fn saved(
    shared: &Shared,
    peer: &PeerInfo,
    name: &str,
    seq: Option<u64>,
    export_key: &str,
    hash: &Hash,
    paths: Vec<PathBuf>,
    left_out: Option<Vec<String>>,
) {
    let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    {
        let store = shared.store.lock().unwrap();
        store.meta_set(&recv_key(&peer.id, seq, name), &paths.join("\n"));
        if let Some(left) = left_out.as_ref().filter(|l| !l.is_empty()) {
            store.meta_set(&left_key(&peer.id, seq, name), &json!(left).to_string());
        }
        store.meta_del(export_key);
    }
    shared.arriving.lock().unwrap().remove(&(peer.id.clone(), seq.unwrap_or(0)));
    forget_partial(shared, hash).await;
    let (from, to) = crate::agents::parties_of(shared, &peer.id, false, seq);
    let from_name = crate::agents::address(&peer.name, crate::agents::split(&from).1);
    shared.notifier.notify(
        "file/received",
        json!({"from": from, "from-name": from_name, "to": to, "name": name,
               "path": paths.first(), "paths": paths,
               "unpacked": left_out.is_some(), "left-out": left_out.unwrap_or_default(),
               "held": crate::groups::apart(&shared.store.lock().unwrap(), &shared.my_id, &from, &to)}),
    );
}

/// Every push a peer makes is intercepted before its first byte: we pin the
/// content and register it in `Shared.pushes` until the request ends, so GC
/// respects bytes that are still landing (see `gc_guard` in rpc.rs). The pin
/// outlives the push by a grace period so the bytes survive until the announce
/// (which may also come first) takes its own pin via `Shared::pin`.
pub fn spawn_push_pins(
    shared: Arc<Shared>,
    mut rx: tokio::sync::mpsc::Receiver<iroh_blobs::provider::events::ProviderMessage>,
) {
    use iroh_blobs::provider::events::ProviderMessage;
    // ponytail: an announce arriving later than this finds nothing to save
    // and warns; the sender retries announcing for ~10s, so 5 min is ample.
    // Tests shorten it with GOSSIPD_PUSH_GRACE_SECS.
    let push_grace = Duration::from_secs(
        std::env::var("GOSSIPD_PUSH_GRACE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(300),
    );
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let ProviderMessage::PushRequestReceived(msg) = msg else { continue };
            let req = &msg.inner.request;
            let content = if req.ranges.is_blob() {
                HashAndFormat::raw(req.hash)
            } else {
                HashAndFormat::hash_seq(req.hash)
            };
            let pin = shared.blobs.tags().temp_tag(content).await.ok();
            let hash = req.hash;
            let push_id = shared.pushes.lock().unwrap().start(hash, !req.ranges.is_blob());
            *shared.landing.lock().unwrap().entry(hash).or_insert(0) += 1;
            let pusher = shared.blob_conns.lock().unwrap().get(&msg.inner.connection_id).cloned();
            let held_nothing = shared
                .blobs
                .remote()
                .local(content)
                .await
                .is_ok_and(|i| i.local_bytes() == 0);
            // Keep it as a partial from the start, so a crash mid-push still
            // leaves something to resume; dropped again below if no bytes
            // landed (a bare request must not plant a record).
            let kept = match (&pusher, held_nothing) {
                (Some(p), true) => keep_partial(&shared, p, hash, content).await,
                _ => false,
            };
            let mut updates = msg.rx;
            let shared2 = shared.clone();
            tokio::spawn(async move {
                use iroh_blobs::provider::events::RequestUpdate;
                // iroh-blobs says nothing about how far a push is.
                let watching = pusher.clone().map(|pusher| {
                    let shared = shared2.clone();
                    tokio::spawn(async move {
                        loop {
                            let start = std::time::Instant::now();
                            look_at_arriving(&shared, &pusher, content, "arriving").await;
                            // Looking at a folder of many files takes a while.
                            tokio::time::sleep(Duration::from_millis(250).max(start.elapsed() * 10)).await;
                        }
                    })
                });
                // The update stream closes when the request ends, either way.
                let mut completed = false;
                while let Ok(Some(u)) = updates.recv().await {
                    completed |= matches!(u, RequestUpdate::Completed(_));
                }
                if let Some(w) = watching {
                    w.abort();
                    w.await.ok();
                }
                shared2.pushes.lock().unwrap().end(push_id);
                {
                    let mut landing = shared2.landing.lock().unwrap();
                    if let Some(n) = landing.get_mut(&hash) {
                        *n -= 1;
                        if *n == 0 {
                            landing.remove(&hash);
                        }
                    }
                }
                if let Some(pusher) = pusher {
                    look_at_arriving(&shared2, &pusher, content, if completed { "arriving" } else { "waiting" }).await;
                    if completed {
                        let mut d = shared2.delivered.lock().unwrap();
                        d.retain(|_, t| t.elapsed() < Duration::from_secs(3600));
                        d.insert((pusher.clone(), hash), std::time::Instant::now());
                    }
                    let landed = shared2.blobs.remote().local(content).await.is_ok_and(|i| i.local_bytes() > 0);
                    if kept && !landed {
                        forget_partial(&shared2, &hash).await;
                    }
                }
                tokio::time::sleep(push_grace).await;
                drop(pin);
            });
            msg.tx.send(Ok(())).await.ok();
        }
    });
}

/// What a resuming sender is told it still needs to send.
#[derive(Debug, PartialEq)]
pub enum NeedAnswer {
    Nothing,
    Everything,
    Ranges(ChunkRangesSeq),
}

/// `saved`: this transfer (peer + seq) was already saved. `owner`: the peer
/// that started our partial copy of the blob, if one exists. `missing`: what
/// that partial lacks (only computed when the asker owns it). Anyone else
/// gets "everything", so a contact can't learn what we hold.
pub fn answer_need(
    saved: bool,
    owner: Option<&str>,
    asker: &str,
    missing: Option<ChunkRangesSeq>,
) -> NeedAnswer {
    if saved {
        return NeedAnswer::Nothing;
    }
    match (owner, missing) {
        (Some(o), Some(r)) if o == asker => NeedAnswer::Ranges(r),
        _ => NeedAnswer::Everything,
    }
}

/// For a folder (collection), only the index (root) resumes exactly; every
/// file in it is reported missing. Otherwise a contact could push a made-up
/// index listing files it wants to probe and learn which ones we hold.
/// ponytail: interrupted folders resend their files; per-file ownership
/// would need tracking iroh-blobs doesn't expose.
pub fn collection_need(missing: ChunkRangesSeq) -> ChunkRangesSeq {
    let root = missing.iter_infinite().next().cloned().unwrap_or_else(ChunkRanges::all);
    ChunkRangesSeq::from_ranges_infinite([root, ChunkRanges::all()])
}

/// `xfer:`/`partial:` tags with nothing behind them: no live transfer
/// (`live` = transfer ids still under way, including ones being prepared)
/// or no ownership record (`partial_meta` = existing `partial:` meta keys).
pub fn orphan_tags(tags: &[String], live: &[String], partial_meta: &[String]) -> Vec<String> {
    tags.iter()
        .filter(|t| match (t.strip_prefix("xfer:"), t.starts_with("partial:")) {
            (Some(id), _) => !live.iter().any(|l| l == id),
            (None, true) => !partial_meta.contains(t),
            _ => false,
        })
        .cloned()
        .collect()
}

/// `partial:` records older than `cutoff`, or unreadable.
pub fn expired_partials(entries: &[(String, String)], cutoff: f64) -> Vec<String> {
    entries
        .iter()
        .filter(|(_, v)| {
            serde_json::from_str::<serde_json::Value>(v)
                .ok()
                .and_then(|v| v["started"].as_f64())
                .is_none_or(|t| t < cutoff)
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// Tag name and meta key for a receiver's partial copy of `hash`.
pub fn partial_key(hash: &Hash) -> String {
    format!("partial:{hash}")
}

fn content(hash: Hash, collection: bool) -> HashAndFormat {
    if collection {
        HashAndFormat::hash_seq(hash)
    } else {
        HashAndFormat::raw(hash)
    }
}

/// Everything, in the request shape for this format.
pub fn all_ranges(collection: bool) -> ChunkRangesSeq {
    if collection {
        ChunkRangesSeq::all()
    } else {
        ChunkRangesSeq::root()
    }
}

/// Answer a resuming sender's `Need`.
pub async fn need_reply(shared: &Shared, peer: &PeerInfo, hash: &str, collection: bool, seq: u64) -> ChunkRangesSeq {
    let Ok(h) = hash.parse::<Hash>() else {
        return all_ranges(collection);
    };
    let (saved, owner) = {
        let store = shared.store.lock().unwrap();
        let saved = store.meta_get(&recv_key(&peer.id, Some(seq), "")).is_some();
        let owner = store
            .meta_get(&partial_key(&h))
            .and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok())
            .and_then(|v| v["peer"].as_str().map(String::from));
        (saved, owner)
    };
    let missing = if owner.as_deref() == Some(peer.id.as_str()) {
        shared.blobs.remote().local(content(h, collection)).await.ok().map(|i| i.missing().ranges)
    } else {
        None
    };
    match answer_need(saved, owner.as_deref(), &peer.id, missing) {
        NeedAnswer::Nothing => ChunkRangesSeq::empty(),
        NeedAnswer::Everything => all_ranges(collection),
        NeedAnswer::Ranges(r) if collection => collection_need(r),
        NeedAnswer::Ranges(r) => r,
    }
}

/// Holds a (peer, seq) announce slot; released on drop.
pub struct AnnounceSlot<'a> {
    shared: &'a Shared,
    key: (String, u64),
}

impl<'a> AnnounceSlot<'a> {
    pub async fn take(shared: &'a Shared, peer: &str, seq: u64) -> AnnounceSlot<'a> {
        let key = (peer.to_string(), seq);
        loop {
            if shared.announcing.lock().unwrap().insert(key.clone()) {
                return AnnounceSlot { shared, key };
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

impl Drop for AnnounceSlot<'_> {
    fn drop(&mut self) {
        self.shared.announcing.lock().unwrap().remove(&self.key);
    }
}

/// Wait until `peer` has delivered `hash` (a completed push of theirs this
/// session) or owns our partial of it. Keeps waiting while a push of it is
/// landing (the announce can overtake the push); gives up after 30s with
/// nothing arriving, the same whether or not we hold the blob.
pub async fn wait_delivered(shared: &Shared, peer: &str, hash: &str) -> bool {
    let Ok(h) = hash.parse::<Hash>() else {
        return false;
    };
    let mut idle_since = std::time::Instant::now();
    loop {
        if shared.delivered.lock().unwrap().contains_key(&(peer.to_string(), h)) {
            return true;
        }
        let owner = shared
            .store
            .lock()
            .unwrap()
            .meta_get(&partial_key(&h))
            .and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok())
            .and_then(|v| v["peer"].as_str().map(String::from));
        if owner.as_deref() == Some(peer) {
            return true;
        }
        if shared.landing.lock().unwrap().contains_key(&h) {
            idle_since = std::time::Instant::now();
        } else if idle_since.elapsed() > Duration::from_secs(30) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Wait for the message that came with file `seq`: it says whom the file is
/// for and from which agent, and a small file can overtake it. Without one,
/// after 10s, the file is for the person, as from an older version.
pub async fn wait_told(shared: &Shared, peer: &PeerInfo, seq: Option<u64>) {
    let Some(seq) = seq else { return };
    for _ in 0..100 {
        if shared.store.lock().unwrap().labels(&peer.master, &shared.my_master, seq).is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!(peer = %peer.id, seq, "a file came without its message");
}

/// Most partials kept per contact: a contact can't park unlimited data.
const MAX_PARTIALS_PER_PEER: usize = 16;

/// When a push from `pusher` starts: keep what lands so the sender can
/// resume it later, owned by that pusher. Only if we held nothing of the
/// blob before the push (so the record says nothing about what we hold),
/// the contact isn't rejected, and they're under the per-contact cap. The
/// caller drops the record again if the push ends with no bytes landed.
async fn keep_partial(shared: &Shared, pusher: &str, hash: Hash, content: HashAndFormat) -> bool {
    if matches!(shared.file_decision(pusher), crate::state::FileDecision::Reject) {
        return false;
    }
    let key = partial_key(&hash);
    {
        let store = shared.store.lock().unwrap();
        let owned = store
            .meta_with_prefix("partial:")
            .iter()
            .filter(|(_, v)| owns(v, pusher))
            .count();
        if owned >= MAX_PARTIALS_PER_PEER || store.meta_get(&key).is_some() {
            return false;
        }
        // Record first, then pin: a pin without a record is an orphan the
        // pruner may drop.
        let record = json!({"peer": pusher, "started": crate::state::now_ts()});
        store.meta_set(&key, &record.to_string());
    }
    shared.blobs.tags().set(&key, content).await.ok();
    true
}

/// Whether the partial with this record came from `peer`.
fn owns(record: &str, peer: &str) -> bool {
    record.contains(&format!("\"peer\":\"{peer}\""))
}

/// Drop our record and pin of a partial (saved, declined, or expired).
pub async fn forget_partial(shared: &Shared, hash: &Hash) {
    let key = partial_key(hash);
    shared.store.lock().unwrap().meta_del(&key);
    shared.blobs.tags().delete(&key).await.ok();
}

pub fn file_key(dir: &str, peer_id: &str, tail: &str) -> String {
    format!("file:{dir}:{peer_id}:{tail}")
}

/// What a package had that was not unpacked, and why, as a JSON list.
pub fn left_key(peer_id: &str, seq: Option<u64>, name: &str) -> String {
    format!("left:{}", recv_key(peer_id, seq, name))
}

pub fn recv_key(peer_id: &str, seq: Option<u64>, name: &str) -> String {
    match seq {
        Some(seq) => file_key("recv", peer_id, &format!("#{seq}")),
        None => file_key("recv", peer_id, name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_of_what_is_being_saved_is_one_place_for_each() {
        let odd = [PathBuf::from("/d/x\n/home/ann/Documents"), PathBuf::from("/d/\"y\"")];
        assert_eq!(half_saved(&half_saves(&odd)), odd);
        assert_eq!(half_saved("/d/x\nDocuments"), Vec::<PathBuf>::new());
        assert_eq!(half_saved("/d/x"), Vec::<PathBuf>::new());
    }

    #[test]
    fn names_are_what_the_disk_can_have() {
        for (name, unix, windows) in [
            ("release.tar.gz", "release.tar.gz", "release.tar.gz"), ("日本語 ä.txt", "日本語 ä.txt", "日本語 ä.txt"),
            ("x\nDocuments", "x_Documents", "x_Documents"), ("what?.txt", "what?.txt", "what_.txt"), ("a:b", "a:b", "a_b"),
            ("NUL", "NUL", "_NUL"), ("aux.c", "aux.c", "_aux.c"), ("com1.tar.gz", "com1.tar.gz", "_com1.tar.gz"), ("com10", "com10", "com10"), ("LPT", "LPT", "LPT"),
            ("console", "console", "console"), ("dot.", "dot.", "dot._"),
        ] {
            assert_eq!((on_disk(name, false).as_str(), on_disk(name, true).as_str()), (unix, windows));
        }
    }

    #[test]
    fn need_for_saved_file_is_nothing() {
        assert_eq!(answer_need(true, None, "a", None), NeedAnswer::Nothing);
    }

    #[test]
    fn need_for_own_partial_returns_its_ranges() {
        let r = ChunkRangesSeq::root();
        assert_eq!(answer_need(false, Some("a"), "a", Some(r.clone())), NeedAnswer::Ranges(r));
    }

    #[test]
    fn need_for_someone_elses_partial_reveals_nothing() {
        assert_eq!(
            answer_need(false, Some("b"), "a", Some(ChunkRangesSeq::root())),
            NeedAnswer::Everything
        );
    }

    #[test]
    fn collection_need_hides_which_children_we_hold() {
        use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
        let missing = ChunkRangesSeq::from_ranges([
            ChunkRanges::chunks(5..),
            ChunkRanges::empty(),
            ChunkRanges::empty(),
        ]);
        let out = collection_need(missing);
        let mut it = out.iter_infinite();
        assert_eq!(it.next().unwrap(), &ChunkRanges::chunks(5..), "root resumes exactly");
        for _ in 0..3 {
            assert_eq!(it.next().unwrap(), &ChunkRanges::all(), "children never reveal what we hold");
        }
    }

    #[test]
    fn orphan_tags_are_swept() {
        let tags: Vec<String> =
            ["xfer:t1", "xfer:t2", "partial:aa", "partial:bb", "other"].map(String::from).to_vec();
        let live = vec!["t1".to_string()];
        let meta = vec!["partial:aa".to_string()];
        assert_eq!(orphan_tags(&tags, &live, &meta), ["xfer:t2", "partial:bb"]);
    }

    #[test]
    fn expired_partials_selects_old_and_unreadable() {
        let entries = vec![
            ("partial:a".to_string(), r#"{"peer":"x","started":10}"#.to_string()),
            ("partial:b".to_string(), r#"{"peer":"x","started":100}"#.to_string()),
            ("partial:c".to_string(), "garbage".to_string()),
        ];
        assert_eq!(expired_partials(&entries, 50.0), ["partial:a", "partial:c"]);
    }

    #[test]
    fn need_without_a_partial_is_everything() {
        assert_eq!(answer_need(false, None, "a", None), NeedAnswer::Everything);
    }

    #[test]
    fn plan_names_collisions_and_paths() {
        let tmp = std::env::temp_dir().join(format!("gossip-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("pics/sub")).unwrap();
        std::fs::create_dir_all(tmp.join("empty")).unwrap();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        std::fs::write(tmp.join("pics/x.png"), "x").unwrap();
        std::fs::write(tmp.join("pics/sub/y.png"), "y").unwrap();

        let one = plan(&[tmp.join("a.txt")]).unwrap();
        assert!(!one.collection);
        assert_eq!(one.label, "a.txt");

        let dir = plan(&[tmp.join("pics"), tmp.join("a.txt")]).unwrap();
        assert!(dir.collection);
        assert_eq!(dir.label, "pics/, a.txt (3 files)");
        assert_eq!(dir.size, 3);
        let names: Vec<_> = dir.files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["pics/sub/y.png", "pics/x.png", "a.txt"]);

        assert!(plan(&[tmp.join("missing")]).is_err());
        assert!(plan(&[tmp.join("empty")]).is_err());
        assert!(plan(&[tmp.join("a.txt"), tmp.join("a.txt")]).is_err());

        assert_eq!(claim(&tmp, "a.txt", false).unwrap(), tmp.join("a (1).txt"));
        assert_eq!(claim(&tmp, "a.txt", false).unwrap(), tmp.join("a (2).txt"));
        assert!(tmp.join("a (2).txt").is_file());
        assert_eq!(claim(&tmp, "pics", true).unwrap(), tmp.join("pics (1)"));
        assert!(tmp.join("pics (1)").is_dir());
        assert_eq!(claim(&tmp, "new.txt", false).unwrap(), tmp.join("new.txt"));
        assert_eq!(recv_key("p", Some(7), "x"), "file:recv:p:#7");
        assert_eq!(recv_key("p", None, "x"), "file:recv:p:x");

        assert_eq!(safe_rel("pics/sub/y.png"), Some(vec!["pics", "sub", "y.png"]));
        for evil in ["../x", "a/../../x", "/etc/passwd", "a//b", "a/./b", "", "a/"] {
            assert_eq!(safe_rel(evil), None, "{evil}");
        }
        #[cfg(unix)]
        assert!(safe_rel("meeting 10:30.txt").is_some());
        #[cfg(windows)]
        assert!(safe_rel("C:\\x").is_none());
        // two directories with the same name, or a dir and a file, can't share a slot
        std::fs::create_dir_all(tmp.join("other/pics")).unwrap();
        std::fs::write(tmp.join("other/pics/z.png"), "z").unwrap();
        assert!(plan(&[tmp.join("pics"), tmp.join("other/pics")]).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
