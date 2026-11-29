use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_lite::StreamExt;
use iroh_blobs::api::remote::PushProgressItem;
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::protocol::{ChunkRangesSeq, PushRequest};
use iroh_blobs::{Hash, HashAndFormat};
use serde_json::json;

use crate::net;
use crate::state::Shared;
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

pub async fn send(
    shared: Arc<Shared>,
    contact_id: String,
    out: Outgoing,
    transfer_id: String,
    seq: u64,
) {
    let name = out.label.clone();
    let fail = |msg: String| {
        shared.store.lock().unwrap().meta_del(&file_key("sent", &contact_id, &seq.to_string()));
        shared.transfer_update(&transfer_id, |t| {
            t.state = "failed";
            t.error = Some(msg.clone());
        });
        shared.notifier.notify(
            "transfer/failed",
            json!({"transfer-id": transfer_id, "to": contact_id, "name": name, "error": msg}),
        );
    };
    // Temp tags, not persistent ones: the copy in the store is only needed
    // until this function returns (done or failed), then GC reclaims it.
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
    let total = out.size.max(1);
    let (hash, ranges, _root_tag) = if out.collection {
        let collection: Collection = entries.into_iter().collect();
        match collection.store(&shared.blobs).await {
            Ok(tag) => (tag.hash(), ChunkRangesSeq::all(), Some(tag)),
            Err(e) => return fail(format!("cannot build collection: {e}")),
        }
    } else {
        (entries[0].1, ChunkRangesSeq::root(), None)
    };

    let mut failures = 0;
    let mut announced_wait = false;
    let (conn, contact) = loop {
        let Some(contact) = shared.store.lock().unwrap().contact(&contact_id) else {
            return fail("contact was removed".into());
        };
        let addr = match net::endpoint_addr(&contact.endpoint_id, &contact.addrs) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let linked = shared.is_connected(&contact_id);
        let dial = shared.endpoint.connect(addr, iroh_blobs::protocol::ALPN);
        let err = match tokio::time::timeout(Duration::from_secs(if linked { 60 } else { 5 }), dial).await {
            Ok(Ok(c)) => break (c, contact),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "timed out".to_string(),
        };
        if shared.is_connected(&contact_id) {
            failures += 1;
            if failures >= 5 {
                return fail(format!("cannot reach {}: {err}", contact.name));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        if !announced_wait {
            announced_wait = true;
            shared.transfer_update(&transfer_id, |t| t.state = "waiting");
            shared.notifier.notify(
                "transfer/waiting",
                json!({"transfer-id": transfer_id, "to": contact_id,
                       "to-name": contact.name, "name": name}),
            );
        }
        while !shared.is_connected(&contact_id) {
            if shared.store.lock().unwrap().contact(&contact_id).is_none() {
                return fail("contact was removed".into());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };

    shared.transfer_update(&transfer_id, |t| t.state = "sending");
    let conn_keepalive = conn.clone();
    let mut progress = shared
        .blobs
        .remote()
        .execute_push(conn, PushRequest::new(hash, ranges))
        .stream();
    let mut last_percent = 0u64;
    let progress_note = |percent: u64| {
        shared.notifier.notify(
            "transfer/progress",
            json!({"transfer-id": transfer_id, "to": contact_id, "name": name, "percent": percent}),
        );
    };
    while let Some(item) = progress.next().await {
        match item {
            PushProgressItem::Progress(bytes) => {
                let percent = (bytes * 100 / total).min(99);
                if percent > last_percent {
                    last_percent = percent;
                    shared.transfer_update(&transfer_id, |t| t.sent = bytes.min(out.size));
                    progress_note(percent);
                }
            }
            PushProgressItem::Done(_) => {
                // "Done" = queued on our side; on a slow link the bytes are
                // still in flight, and closing now would discard them. The
                // receiver answers the announce once the file has landed.
                let peer = PeerInfo {
                    id: contact.id.clone(),
                    name: contact.name.clone(),
                    master: contact.master_pub,
                };
                let confirmed = crate::sync::announce_blob(
                    &shared,
                    &peer,
                    &hash.to_string(),
                    &name,
                    total,
                    out.collection,
                    seq,
                )
                .await;
                conn_keepalive.close(0u32.into(), b"done");
                if !confirmed {
                    return fail(format!("{} never confirmed receiving it", contact.name));
                }
                progress_note(100);
                shared.transfer_update(&transfer_id, |t| {
                    t.state = "done";
                    t.sent = out.size;
                });
                return;
            }
            PushProgressItem::Error(e) => return fail(format!("push failed: {e}")),
        }
    }
    fail("push ended without completing".into());
}

pub fn claim(dir: &Path, name: &str, as_dir: bool) -> std::io::Result<PathBuf> {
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
    _pin: Option<TempTag>,
) {
    let warn = |msg: String| {
        shared.notifier.notify("log", json!({"level": "warn", "message": msg}));
    };
    let Ok(hash) = hash.parse::<Hash>() else {
        return;
    };
    let dir = dir.unwrap_or_else(|| shared.downloads_dir.lock().unwrap().clone());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return warn(format!("cannot create {}: {e}", dir.display()));
    }


    let items: Vec<(String, Hash)> = if collection {
        match Collection::load(hash, &shared.blobs).await {
            Ok(c) => c.iter().cloned().collect(),
            Err(e) => return warn(format!("bad collection from {}: {e}", peer.name)),
        }
    } else {
        let base = Path::new(&name)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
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
        if let Err(e) = shared.blobs.blobs().export(*h, &target).await {
            warn(format!("failed to save {} from {}: {e}", target.display(), peer.name));
            std::fs::remove_file(&target).ok();
            failed += 1;
        }
    }
    // The blob is complete and we've done what we can with it.
    forget_partial(&shared, &hash).await;
    order.retain(|p| p.symlink_metadata().is_ok());
    if order.is_empty() {
        return warn(format!("nothing from {} ({name}) could be saved", peer.name));
    }
    if failed > 0 {
        warn(format!("{failed} of {} files from {} ({name}) could not be saved", items.len(), peer.name));
    }
    let paths: Vec<String> = order.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    shared
        .store
        .lock()
        .unwrap()
        .meta_set(&recv_key(&peer.id, seq, &name), &paths.join("\n"));
    shared.notifier.notify(
        "file/received",
        json!({"from": peer.id, "from-name": peer.name, "name": name,
               "path": paths.first(), "paths": paths}),
    );
}

/// Every push a peer makes is intercepted before its first byte: we pin the
/// content and count it in `pushes_in_flight` until the request ends, so GC
/// skips runs while bytes are landing (see `gc_guard` in rpc.rs). The pin
/// outlives the push by a grace period so the bytes survive until the announce
/// (which may also come first) takes its own pin via `Shared::pin`.
pub fn spawn_push_pins(
    shared: Arc<Shared>,
    mut rx: tokio::sync::mpsc::Receiver<iroh_blobs::provider::events::ProviderMessage>,
) {
    use iroh_blobs::provider::events::{AbortReason, ProviderMessage};
    use std::sync::atomic::Ordering;
    // ponytail: an announce arriving later than this finds nothing to save
    // and warns; the sender retries announcing for ~10s, so 5 min is ample.
    // Tests shorten it with GOSSIPD_PUSH_GRACE_SECS.
    let push_grace = Duration::from_secs(
        std::env::var("GOSSIPD_PUSH_GRACE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(300),
    );
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let msg = match msg {
                ProviderMessage::PushRequestReceived(msg) => msg,
                ProviderMessage::GetRequestReceived(msg) => {
                    msg.tx.send(Err(AbortReason::Permission)).await.ok();
                    continue;
                }
                ProviderMessage::GetManyRequestReceived(msg) => {
                    msg.tx.send(Err(AbortReason::Permission)).await.ok();
                    continue;
                }
                _ => continue,
            };
            let req = &msg.inner.request;
            let content = if req.ranges.is_blob() {
                HashAndFormat::raw(req.hash)
            } else {
                HashAndFormat::hash_seq(req.hash)
            };
            let pin = shared.blobs.tags().temp_tag(content).await.ok();
            shared.pushes_in_flight.fetch_add(1, Ordering::SeqCst);
            let hash = req.hash;
            // Keep the partial across restarts so the sender can resume it,
            // owned by this pusher only if we held nothing of it before (so
            // a contact can't push-request a hash and ask what we have).
            let pusher = shared.blob_conns.lock().unwrap().get(&msg.inner.connection_id).cloned();
            let held_nothing = shared
                .blobs
                .remote()
                .local(content)
                .await
                .is_ok_and(|i| i.local_bytes() == 0);
            if let (Some(pusher), true) = (pusher, held_nothing) {
                let key = partial_key(&hash);
                if shared.blobs.tags().set(&key, content).await.is_ok() {
                    let record = json!({"peer": pusher, "started": crate::state::now_ts()});
                    shared.store.lock().unwrap().meta_set(&key, &record.to_string());
                }
            }
            *shared.landing.lock().unwrap().entry(hash).or_insert(0) += 1;
            let mut updates = msg.rx;
            let shared2 = shared.clone();
            tokio::spawn(async move {
                // The update stream closes when the request ends, either way.
                while let Ok(Some(_)) = updates.recv().await {}
                shared2.pushes_in_flight.fetch_sub(1, Ordering::SeqCst);
                {
                    let mut landing = shared2.landing.lock().unwrap();
                    if let Some(n) = landing.get_mut(&hash) {
                        *n -= 1;
                        if *n == 0 {
                            landing.remove(&hash);
                        }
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
        NeedAnswer::Ranges(r) => r,
    }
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
