use std::sync::Arc;

use gossipd_core::log::{agent_name_ok, LogEntry};
use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::state::{msg_id, now_ts, FileDecision, Shared};

pub(crate) fn hex_id() -> String {
    let n = crate::state::random_nonce();
    format!("{:02x}{:02x}{:02x}{:02x}", n[0], n[1], n[2], n[3])
}

pub(crate) const MAX_LINE: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum WireMsg {
    Pull {
        frontier: u64,
        /// The puller's agents, answered with ours. Older versions leave it
        /// out: they can't check messages that name an agent.
        #[serde(default)]
        agents: Option<Vec<crate::agents::Theirs>>,
    },
    Push,
    E {
        entry: LogEntry,
    },
    End,
    /// Sender → receiver, to resume a transfer: which pieces of this blob
    /// do you still need? `seq` is the transfer's chat log seq.
    Need {
        hash: String,
        collection: bool,
        seq: u64,
        /// Older versions don't say.
        #[serde(default)]
        size: u64,
    },
    /// Receiver → sender: the missing pieces (`encode_ranges`).
    Missing {
        ranges: String,
    },
    Ack {
        upto: u64,
    },

    Blob {
        hash: String,
        name: String,
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },

    Files {
        hash: String,
        name: String,
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },

    /// The agents the sender has.
    Agents {
        list: Vec<crate::agents::Theirs>,
    },

    Doc {
        id: String,
    },

    Sv {
        b: String,
    },

    Up {
        b: String,
    },

    Cur {
        b: String,
    },
}

#[derive(Clone)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub master: [u8; 32],
}

pub fn encode_ranges(r: &iroh_blobs::protocol::ChunkRangesSeq) -> String {
    serde_json::to_string(r).unwrap_or_default()
}

pub fn decode_ranges(s: &str) -> Option<iroh_blobs::protocol::ChunkRangesSeq> {
    serde_json::from_str(s).ok()
}

pub async fn write_msg<W: AsyncWriteExt + Unpin>(w: &mut W, msg: &WireMsg) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(msg).expect("wire msg encodes");
    line.push(b'\n');
    w.write_all(&line).await
}

pub async fn read_msg<R: AsyncBufReadExt + Unpin>(r: &mut R) -> Option<WireMsg> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await.ok()?;
        if buf.is_empty() {
            return None;
        }
        let (chunk, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        if line.len() + chunk.len() > MAX_LINE {
            tracing::warn!("wire line over {MAX_LINE} bytes, dropping stream");
            return None;
        }
        line.extend_from_slice(chunk);
        let used = chunk.len() + usize::from(done);
        r.consume(used);
        if done {
            break;
        }
    }
    let parsed = serde_json::from_slice(&line).ok();
    if parsed.is_none() {
        tracing::warn!("unparseable wire line ({} bytes)", line.len());
    }
    parsed
}

pub async fn serve_stream(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
) {
    let mut send = send;
    let mut recv = BufReader::new(recv);
    let first = read_msg(&mut recv).await;
    if let Some(WireMsg::Doc { id }) = first {
        return crate::docs::serve_inbound(shared, peer, &id, send, recv).await;
    }
    serve_first(shared, peer, first, &mut send, &mut recv).await;
    send.finish().ok();

    let _ = send.stopped().await;
}

pub async fn serve_inner<W, R>(shared: &Arc<Shared>, peer: &PeerInfo, send: &mut W, recv: &mut R)
where
    W: AsyncWriteExt + Unpin,
    R: AsyncBufReadExt + Unpin,
{
    let first = read_msg(recv).await;
    serve_first(shared, peer, first, send, recv).await;
}

async fn serve_first<W, R>(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    first: Option<WireMsg>,
    send: &mut W,
    recv: &mut R,
) where
    W: AsyncWriteExt + Unpin,
    R: AsyncBufReadExt + Unpin,
{
    let collection = matches!(first, Some(WireMsg::Files { .. }));
    match first {
        Some(WireMsg::Pull { frontier, agents }) => {
            shared.set_knows_agents(&peer.id, agents.is_some());
            if let Some(list) = agents {
                crate::agents::told(shared, peer, list);
                let list = crate::agents::ours(shared);
                if write_msg(send, &WireMsg::Agents { list }).await.is_err() {
                    return;
                }
            }
            let entries = outgoing(shared, peer, frontier);
            let sent = numbers(&entries);
            for entry in entries {
                if write_msg(send, &WireMsg::E { entry }).await.is_err() {
                    return;
                }
            }
            if write_msg(send, &WireMsg::End).await.is_err() {
                return;
            }
            if let Some(WireMsg::Ack { upto }) = read_msg(recv).await {
                handle_ack(shared, peer, upto, &sent);
            }
        }
        Some(WireMsg::Push) => {
            let upto = receive_entries(shared, peer, recv, &mut false).await;
            write_msg(send, &WireMsg::Ack { upto }).await.ok();
        }
        Some(WireMsg::Agents { list }) => crate::agents::told(shared, peer, list),
        Some(WireMsg::Need { hash, collection, seq, size }) => {
            let ranges = crate::blob::need_reply(shared, peer, &hash, collection, seq).await;
            if !ranges.is_empty() {
                crate::blob::expect(shared, peer, &hash, seq, size);
            }
            let msg = WireMsg::Missing { ranges: encode_ranges(&ranges) };
            if write_msg(send, &msg).await.is_ok() {
                write_msg(send, &WireMsg::End).await.ok();
            }
        }
        Some(
            WireMsg::Blob { hash, name, size, seq } | WireMsg::Files { hash, name, size, seq },
        ) => {
            // One announce per (peer, seq) at a time: a concurrent duplicate
            // (a resumed sender re-announcing while we still wait on the
            // first) waits for it, then hits the "already saved" path.
            let _slot = match seq {
                Some(n) => Some(crate::blob::AnnounceSlot::take(shared, &peer.id, n).await),
                None => None,
            };
            // Already saved, or offered to the user (a resumed announce whose
            // first `End` was lost): confirm again, don't save or ask twice.
            let handled = seq.is_some() && {
                let store = shared.store.lock().unwrap();
                store.meta_get(&crate::blob::recv_key(&peer.id, seq, &name)).is_some()
                    || crate::blob::offers(&store).iter().any(|o| o.from == peer.id && o.seq == seq)
            };
            if handled {
                write_msg(send, &WireMsg::End).await.ok();
                return;
            }
            // Only for a blob this peer actually delivered (a completed push
            // of theirs, or a partial they own): otherwise an announce would
            // tell anyone whether we hold any hash, and save our own copy as
            // "received" from them. Unaccepted looks exactly like incomplete.
            if !crate::blob::wait_delivered(shared, &peer.id, &hash).await {
                return;
            }
            // Rejecting drops the pin, so GC reclaims the pushed bytes.
            let pin = shared.pin(&hash, collection).await;
            // `End` means "complete here": otherwise close without it, and
            // the sender resumes the transfer later.
            if !crate::blob::wait_complete(shared, &hash, collection).await {
                return;
            }
            crate::blob::wait_told(shared, peer, seq).await;
            let decision = shared.file_decision(&peer.id);
            let unpack = crate::pack::is_package(&name, collection) && shared.unpacks(&peer.id);
            match decision {
                FileDecision::Ask if !unpack => {
                    let (by, to) = crate::agents::parties_of(shared, &peer.id, false, seq);
                    let offer = crate::blob::Offer {
                        id: format!("f{}", hex_id()),
                        from: peer.id.clone(),
                        from_name: peer.name.clone(),
                        by,
                        to,
                        name,
                        size,
                        hash,
                        collection,
                        seq,
                        at: now_ts(),
                    };
                    // No `End` unless it's safely kept: the sender retries.
                    if let Err(e) = crate::blob::keep_offer(shared, &offer).await {
                        tracing::warn!("cannot keep an offered file: {e}");
                        return;
                    }
                    shared.arriving.lock().unwrap().remove(&(peer.id.clone(), seq.unwrap_or(0)));
                    shared.notifier.notify("file/incoming", offer.note(shared));
                }
                FileDecision::Accept | FileDecision::Ask => {
                    crate::blob::received(
                        shared.clone(),
                        peer.clone(),
                        hash,
                        name,
                        collection,
                        None,
                        seq,
                        unpack,
                        pin,
                    )
                    .await
                }
                FileDecision::Reject => {
                    if let Ok(h) = hash.parse() {
                        crate::blob::forget_partial(shared, &h).await;
                    }
                    crate::blob::over(shared, &peer.id, seq, "declined");
                    let (from, to) = crate::agents::parties_of(shared, &peer.id, false, seq);
                    shared.notifier.notify(
                        "file/declined",
                        json!({"from": from, "to": to, "from-name": peer.name, "name": name,
                               "held": crate::groups::apart(&shared.store.lock().unwrap(), &shared.my_id, &from, &to)}),
                    )
                }
            }
            write_msg(send, &WireMsg::End).await.ok();
        }
        _ => {}
    }
}

/// What the receiver still needs of a blob we're resuming. `None` means we
/// couldn't ask (no live link, the link died, no answer in time): retry
/// later rather than resend everything. A peer that closes the stream
/// without answering on a link that's still alive is an older version that
/// doesn't know `Need`: everything.
pub async fn ask_missing(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    hash: &str,
    collection: bool,
    seq: u64,
    size: u64,
) -> Option<iroh_blobs::protocol::ChunkRangesSeq> {
    let conn = shared.live_connection(&peer.id)?;
    let (mut send, recv) = conn.open_bi().await.ok()?;
    let msg = WireMsg::Need { hash: hash.to_string(), collection, seq, size };
    write_msg(&mut send, &msg).await.ok()?;
    send.finish().ok();
    let mut recv = BufReader::new(recv);
    match tokio::time::timeout(std::time::Duration::from_secs(10), read_msg(&mut recv)).await {
        Ok(Some(WireMsg::Missing { ranges })) => decode_ranges(&ranges),
        Ok(_) if conn.close_reason().is_none() => Some(crate::blob::all_ranges(collection)),
        _ => None,
    }
}

pub async fn announce_blob(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    hash: &str,
    name: &str,
    size: u64,
    collection: bool,
    seq: u64,
) -> bool {
    tracing::debug!(peer = %peer.id, hash, "announcing blob");

    for _ in 0..20 {
        let Some(conn) = shared.live_connection(&peer.id) else {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        };
        let Ok((mut send, recv)) = conn.open_bi().await else {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        };
        let (hash, name) = (hash.to_string(), name.to_string());
        let seq = Some(seq);
        let msg = if collection {
            WireMsg::Files { hash, name, size, seq }
        } else {
            WireMsg::Blob { hash, name, size, seq }
        };
        write_msg(&mut send, &msg).await.ok();
        send.finish().ok();
        let mut recv = BufReader::new(recv);
        // The peer answers once the file has fully landed, which on a slow
        // link takes as long as the transfer; a dead link ends the read.
        // ponytail: capped at an hour so a wedged peer can't pin us forever.
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(3600), read_msg(&mut recv)).await;
        let confirmed = matches!(reply, Ok(Some(WireMsg::End)));
        tracing::debug!(peer = %peer.id, confirmed, "announce answered");
        return confirmed;
    }
    tracing::warn!(peer = %peer.id, "no live link to announce blob");
    false
}

pub async fn pull(shared: &Arc<Shared>, peer: &PeerInfo, conn: &Connection) -> Result<(), ()> {
    tracing::debug!(peer = %peer.id, "pull: opening stream");
    let (mut send, recv) = conn.open_bi().await.map_err(|e| {
        tracing::debug!(peer = %peer.id, "pull: open_bi failed: {e}");
    })?;
    let mut recv = BufReader::new(recv);
    pull_inner(shared, peer, &mut send, &mut recv).await?;
    send.finish().ok();
    let _ = send.stopped().await;
    Ok(())
}

pub async fn pull_inner<W, R>(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    send: &mut W,
    recv: &mut R,
) -> Result<(), ()>
where
    W: AsyncWriteExt + Unpin,
    R: AsyncBufReadExt + Unpin,
{
    let frontier = {
        let store = shared.store.lock().unwrap();
        store.frontier(&peer.master, &shared.my_master)
    };
    let agents = Some(crate::agents::ours(shared));
    write_msg(send, &WireMsg::Pull { frontier, agents })
        .await
        .map_err(|_| ())?;
    let mut answered = false;
    let upto = receive_entries(shared, peer, recv, &mut answered).await;
    shared.set_knows_agents(&peer.id, answered);
    write_msg(send, &WireMsg::Ack { upto })
        .await
        .map_err(|_| ())?;
    Ok(())
}

/// Push everything queued for `peer`. One push per link at a time: a call
/// that arrives while one is running only asks it to go round once more, so
/// a burst of sends costs a few pushes instead of one full-queue push each
/// (which was quadratic in memory and traffic). Per link, not per peer: a
/// push stuck on a dying link must not hold back the one that replaces it.
pub async fn push_queued(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    conn: &Connection,
) -> Result<(), ()> {
    let link = conn.stable_id();
    {
        let mut running = shared.pushing.lock().unwrap();
        if let Some(again) = running.get_mut(&link) {
            *again = true;
            return Ok(());
        }
        running.insert(link, false);
    }
    let cancelled = PushSlot { shared, link };
    loop {
        let result = push_once(shared, peer, conn).await;
        let mut running = shared.pushing.lock().unwrap();
        if result.is_ok() && running.get(&link) == Some(&true) {
            running.insert(link, false);
            continue;
        }
        // On failure the queue stays in the store; the next link-up pushes it.
        running.remove(&link);
        std::mem::forget(cancelled); // released above, under the lock
        return result;
    }
}

/// Releases a link's push slot if the push is cancelled midway (the link's
/// driver is aborted when the link closes or is replaced).
struct PushSlot<'a> {
    shared: &'a Shared,
    link: usize,
}

impl Drop for PushSlot<'_> {
    fn drop(&mut self) {
        self.shared.pushing.lock().unwrap().remove(&self.link);
    }
}

async fn push_once(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    conn: &Connection,
) -> Result<(), ()> {
    if shared
        .store
        .lock()
        .unwrap()
        .queued_for(&peer.master)
        .is_empty()
    {
        return Ok(());
    }
    let (mut send, recv) = conn.open_bi().await.map_err(|e| {
        tracing::debug!(peer = %peer.id, "push: open_bi failed: {e}");
    })?;
    let mut recv = BufReader::new(recv);
    push_inner(shared, peer, &mut send, &mut recv).await?;
    send.finish().ok();
    Ok(())
}

pub async fn push_inner<W, R>(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    send: &mut W,
    recv: &mut R,
) -> Result<bool, ()>
where
    W: AsyncWriteExt + Unpin,
    R: AsyncBufReadExt + Unpin,
{
    let queued = shared.store.lock().unwrap().queued_for(&peer.master);
    let Some(first) = queued.iter().map(|q| q.seq).min() else { return Ok(false) };
    let mut entries = outgoing(shared, peer, first - 1);
    let queued: std::collections::HashSet<u64> = queued.iter().map(|q| q.seq).collect();
    entries.retain(|e| queued.contains(&e.seq));
    if entries.is_empty() {
        return Ok(false);
    }
    let sent = numbers(&entries);
    tracing::debug!(peer = %peer.id, n = entries.len(), "push: sending queued entries");
    write_msg(send, &WireMsg::Push).await.map_err(|_| ())?;
    for entry in entries {
        write_msg(send, &WireMsg::E { entry })
            .await
            .map_err(|_| ())?;
    }
    write_msg(send, &WireMsg::End).await.map_err(|_| ())?;
    match read_msg(recv).await {
        Some(WireMsg::Ack { upto }) => handle_ack(shared, peer, upto, &sent),
        _ => tracing::debug!(peer = %peer.id, "push: no ack"),
    }
    Ok(true)
}

/// Our messages to `peer` after number `after`. Those that name an agent wait
/// until they update gossip: an older version takes them for forgeries, and
/// yet confirms them. What an agent said that has been limited since waits too.
fn outgoing(shared: &Shared, peer: &PeerInfo, after: u64) -> Vec<LogEntry> {
    let mut entries = {
        let store = shared.store.lock().unwrap();
        let mut entries = store.entries_after(&shared.my_master, &peer.master, after);
        entries.retain(|e| {
            let (from, to) = (crate::agents::address(&shared.my_id, &e.by), crate::agents::address(&peer.id, &e.to));
            // The person's own answer to a file goes, whoever that was for.
            !matches!(e.kind.as_str(), "chat" | "file") || !crate::groups::apart(&store, &shared.my_id, &from, &to)
        });
        entries
    };
    if !shared.knows_agents(&peer.id) {
        entries.retain(|e| e.by.is_empty() && e.to.is_empty());
    }
    entries
}

fn numbers(entries: &[LogEntry]) -> Vec<u64> {
    entries.iter().map(|e| e.seq).collect()
}

/// `answered` is set if they sent the list of their agents along.
async fn receive_entries<R: AsyncBufReadExt + Unpin>(
    shared: &Arc<Shared>,
    peer: &PeerInfo,
    recv: &mut R,
    answered: &mut bool,
) -> u64 {
    while let Some(msg) = read_msg(recv).await {
        match msg {
            WireMsg::Agents { list } => {
                *answered = true;
                crate::agents::told(shared, peer, list);
            }
            WireMsg::E { entry } => {
                let named = [&entry.by, &entry.to].into_iter().all(|n| n.is_empty() || agent_name_ok(n));
                if entry.author != peer.master
                    || entry.recipient != shared.my_master
                    || !named
                    || !entry.verify()
                {
                    tracing::warn!(
                        peer = %peer.id,
                        seq = entry.seq,
                        author_ok = entry.author == peer.master,
                        recipient_ok = entry.recipient == shared.my_master,
                        names_ok = named,
                        sig_ok = entry.verify(),
                        "dropping invalid entry"
                    );
                    tracing::warn!(
                        "bad entry: {}",
                        serde_json::to_string(&entry).unwrap_or_default()
                    );
                    continue;
                }
                let fresh = shared.store.lock().unwrap().append(&entry);
                if fresh {
                    crate::agents::met(shared, peer, &entry.by);
                    if entry.kind == crate::docs::KIND_INVITE {
                        crate::docs::on_invite(shared, peer, &entry.body);
                    }
                    if entry.kind == crate::blob::KIND_DECLINED {
                        crate::blob::on_declined(shared, peer, &entry.body);
                        continue;
                    }
                    if entry.kind == crate::blob::KIND_UNPACKED {
                        crate::blob::on_unpacked(shared, peer, &entry.body);
                        continue;
                    }
                    if entry.kind == crate::blob::KIND_STOPPED {
                        crate::blob::on_stopped(shared, peer, &entry.body);
                        continue;
                    }
                    let msg = {
                        let store = shared.store.lock().unwrap();
                        let (from, to) = crate::agents::parties(shared, &store, &peer.id, false, &entry.by, &entry.to);
                        if crate::groups::apart(&store, &shared.my_id, &from, &to) {
                            store.hold(&entry);
                        }
                        crate::agents::message(shared, &store, &entry)
                    };
                    shared.notifier.notify("msg/received", msg);
                }
            }
            WireMsg::End => break,
            _ => break,
        }
    }
    let store = shared.store.lock().unwrap();
    store.frontier(&peer.master, &shared.my_master)
}

/// They have what we `sent` now, up to number `upto`. Not all before that: see
/// `outgoing`.
fn handle_ack(shared: &Arc<Shared>, peer: &PeerInfo, upto: u64, sent: &[u64]) {
    let flushed = {
        let store = shared.store.lock().unwrap();
        store.dequeue(&peer.master, upto, sent)
    };
    for seq in flushed {
        let (from, to) = crate::agents::parties_of(shared, &peer.id, true, Some(seq));
        let key = format!("{}>{}:{seq}", shared.my_id, peer.id);
        shared.notifier.notify(
            "msg/delivered",
            json!({"msg-id": msg_id(seq), "key": key, "from": from, "to": to, "ts": now_ts()}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_blobs::protocol::ChunkRangesSeq;

    #[test]
    fn ranges_encoding_roundtrips() {
        for r in [ChunkRangesSeq::root(), ChunkRangesSeq::all(), ChunkRangesSeq::empty()] {
            assert_eq!(decode_ranges(&encode_ranges(&r)), Some(r));
        }
    }
}
