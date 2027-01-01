use std::path::Path;

use gossipd_core::log::LogEntry;
use rusqlite::{named_params, params, Connection, OptionalExtension};

use crate::state::now_ts;

pub struct Contact {
    pub id: String,
    pub master_pub: [u8; 32],
    pub name: String,
    pub endpoint_id: [u8; 32],
    pub cert: Vec<u8>,
    pub addrs: Vec<String>,

    pub onion: Option<String>,
}

pub struct QueueRow {
    pub recipient: [u8; 32],
    pub seq: u64,
    pub attempts: u32,
    pub next_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransferRow {
    pub id: String,
    pub contact_id: String,
    pub name: String,
    pub files: u64,
    pub size: u64,
    pub hash: String,
    pub collection: bool,
    pub seq: u64,
    pub started: f64,
    pub state: String,
    pub error: Option<String>,
}

pub struct DocRow {
    pub id: String,
    pub name: String,
    pub state: String,
    pub inviter: Option<String>,
}

/// An agent of ours that has been here.
pub struct AgentRow {
    pub name: String,
    /// What it said about itself, as JSON.
    pub info: String,
    pub last: f64,
}

/// A conversation: between one of us (the person is "", or an agent) and one
/// of `peer`, which is a contact or our own account.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub ours: &'a str,
    pub peer: [u8; 32],
    pub theirs: &'a str,
}

impl View<'_> {
    /// SQL for what our side said, and for what it heard.
    fn halves(&self) -> [&'static str; 2] {
        let said = "author=:me AND recipient=:peer AND by_agent=:ours AND for_agent=:theirs";
        match self.ours {
            // What a contact has for an agent we don't have is the person's.
            // What one of our agents told another that is gone isn't.
            "" => [
                said,
                "author=:peer AND recipient=:me AND by_agent=:theirs
                   AND (for_agent='' OR :peer<>:me AND for_agent NOT IN (SELECT name FROM agents)) AND :ours=''",
            ],
            _ => [said, "author=:peer AND recipient=:me AND by_agent=:theirs AND for_agent=:ours"],
        }
    }
}

/// SQL for what an agent of ours got from one address after some number.
const TOLD: &str = "for_agent=?1 AND for_agent!='' AND recipient=?2 AND author=?3 AND by_agent=?4 AND seq>?5 AND kind='chat'";

/// Two who talk, seen like a `View`, and the last that was said.
pub struct Pair {
    pub ours: String,
    pub peer: [u8; 32],
    pub theirs: String,
    pub last: LogEntry,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(dir: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(dir.join("gossip.db"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS meta(
               key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS contacts(
               id TEXT PRIMARY KEY,
               master_pub BLOB NOT NULL,
               name TEXT NOT NULL,
               endpoint_id BLOB NOT NULL,
               cert BLOB NOT NULL,
               addrs TEXT NOT NULL DEFAULT '[]');
             CREATE TABLE IF NOT EXISTS log(
               author BLOB NOT NULL,
               recipient BLOB NOT NULL,
               seq INTEGER NOT NULL,
               kind TEXT NOT NULL,
               body TEXT NOT NULL,
               ts REAL NOT NULL,
               sig BLOB NOT NULL,
               PRIMARY KEY(author, recipient, seq));
             CREATE TABLE IF NOT EXISTS queue(
               recipient BLOB NOT NULL,
               seq INTEGER NOT NULL,
               attempts INTEGER NOT NULL DEFAULT 0,
               next_at REAL NOT NULL DEFAULT 0,
               PRIMARY KEY(recipient, seq));
             CREATE TABLE IF NOT EXISTS docs(
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               state TEXT NOT NULL,
               inviter TEXT,
               snapshot BLOB);
             CREATE TABLE IF NOT EXISTS doc_updates(
               seq INTEGER PRIMARY KEY AUTOINCREMENT,
               doc_id TEXT NOT NULL,
               bytes BLOB NOT NULL);
             CREATE INDEX IF NOT EXISTS doc_updates_doc ON doc_updates(doc_id);
             CREATE TABLE IF NOT EXISTS transfers(
               id TEXT PRIMARY KEY,
               contact_id TEXT NOT NULL,
               name TEXT NOT NULL,
               files INTEGER NOT NULL,
               size INTEGER NOT NULL,
               hash TEXT NOT NULL,
               collection INTEGER NOT NULL,
               seq INTEGER NOT NULL,
               started REAL NOT NULL,
               state TEXT NOT NULL,
               error TEXT);
             CREATE TABLE IF NOT EXISTS agents(
               name TEXT PRIMARY KEY,
               info TEXT NOT NULL,
               last REAL NOT NULL);",
        )?;

        let _ = conn.execute("ALTER TABLE contacts ADD COLUMN onion TEXT", []);
        let _ = conn.execute("ALTER TABLE log ADD COLUMN got REAL", []);
        let _ = conn.execute("ALTER TABLE log ADD COLUMN held INTEGER NOT NULL DEFAULT 0", []);
        for label in ["by_agent", "for_agent"] {
            let _ = conn.execute(&format!("ALTER TABLE log ADD COLUMN {label} TEXT NOT NULL DEFAULT ''"), []);
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS log_by_agent ON log(by_agent) WHERE by_agent!='';
             DROP INDEX IF EXISTS log_for_agent;
             CREATE INDEX IF NOT EXISTS log_told ON log(for_agent, recipient, author, by_agent, seq) WHERE for_agent!='';",
        )?;
        Ok(Self { conn })
    }

    pub fn snapshot(&self, path: &Path) -> rusqlite::Result<()> {
        let _ = std::fs::remove_file(path);
        self.conn
            .execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    pub fn meta_get(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn meta_del(&self, key: &str) {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", params![key])
            .ok();
    }

    pub fn meta_with_prefix(&self, prefix: &str) -> Vec<(String, String)> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM meta WHERE substr(key, 1, length(?1)) = ?1")
            .expect("meta prefix query");
        stmt.query_map([prefix], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// A file transfer we're sending; survives restarts until done or given up.
    pub fn transfer_insert(&self, t: &TransferRow) {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO transfers
                 (id, contact_id, name, files, size, hash, collection, seq, started, state, error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    t.id, t.contact_id, t.name, t.files as i64, t.size as i64, t.hash,
                    t.collection, t.seq as i64, t.started, t.state, t.error
                ],
            )
            .expect("transfer write");
    }

    pub fn transfer_set_state(&self, id: &str, state: &str, error: Option<&str>) {
        self.conn
            .execute(
                "UPDATE transfers SET state = ?2, error = ?3 WHERE id = ?1 AND state != 'failed'",
                params![id, state, error],
            )
            .expect("transfer update");
    }

    /// Paused, it goes on, and gets its whole time again.
    pub fn transfer_resume(&self, id: &str, now: f64) {
        self.conn
            .execute("UPDATE transfers SET state = 'waiting', started = ?2 WHERE id = ?1", params![id, now])
            .expect("transfer update");
    }

    pub fn transfers(&self) -> Vec<TransferRow> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, contact_id, name, files, size, hash, collection, seq, started, state, error
                 FROM transfers ORDER BY started, id",
            )
            .expect("transfers query");
        stmt.query_map([], |r| {
            Ok(TransferRow {
                id: r.get(0)?,
                contact_id: r.get(1)?,
                name: r.get(2)?,
                files: r.get::<_, i64>(3)? as u64,
                size: r.get::<_, i64>(4)? as u64,
                hash: r.get(5)?,
                collection: r.get(6)?,
                seq: r.get::<_, i64>(7)? as u64,
                started: r.get(8)?,
                state: r.get(9)?,
                error: r.get(10)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// A clock that was wrong when a transfer started (later corrected) must
    /// not keep it alive for years: nothing may have started in the future.
    pub fn transfer_clamp_started(&self, now: f64) {
        self.conn
            .execute("UPDATE transfers SET started = ?1 WHERE started > ?1", params![now])
            .ok();
    }

    /// Forget transfers started before `finished_before` that are done. Failed
    /// ones stay, as the history has to say so for as long as it is kept.
    pub fn transfer_prune(&self, finished_before: f64) -> usize {
        self.conn
            .execute(
                "DELETE FROM transfers WHERE state = 'done' AND started < ?1",
                params![finished_before],
            )
            .unwrap_or(0)
    }

    pub fn meta_set(&self, key: &str, value: &str) {
        self.try_meta_set(key, value).expect("meta write");
    }

    pub fn try_meta_set(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        let sql = "INSERT INTO meta(key,value) VALUES(?1,?2)
                   ON CONFLICT(key) DO UPDATE SET value=excluded.value";
        self.conn.execute(sql, params![key, value]).map(drop)
    }

    pub fn upsert_contact(&self, c: &Contact) {
        self.conn
            .execute(
                "INSERT INTO contacts(id,master_pub,name,endpoint_id,cert,addrs,onion)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(id) DO UPDATE SET
                   name=excluded.name, endpoint_id=excluded.endpoint_id,
                   cert=excluded.cert, addrs=excluded.addrs, onion=excluded.onion",
                params![
                    c.id,
                    c.master_pub,
                    c.name,
                    c.endpoint_id,
                    c.cert,
                    serde_json::to_string(&c.addrs).unwrap(),
                    c.onion,
                ],
            )
            .expect("contact write");
    }

    /// The log stays: contacts drop message numbers they have seen before, so
    /// ours must go on from there if this one is ever added again.
    pub fn remove_contact(&self, c: &Contact) {
        self.conn.execute("DELETE FROM contacts WHERE id=?1", params![c.id]).expect("contact delete");
        self.conn.execute("DELETE FROM queue WHERE recipient=?1", params![c.master_pub]).expect("queue delete");
        self.meta_del(&format!("filepol:{}", c.id));
        self.meta_del(&crate::state::unpack_key(&c.id));
        self.meta_del(&read_key(&c.id));
        self.meta_del(&format!("agents:{}", c.id));
    }

    pub fn contacts(&self) -> Vec<Contact> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,master_pub,name,endpoint_id,cert,addrs,onion FROM contacts ORDER BY name",
            )
            .expect("contacts query");
        let rows = stmt
            .query_map([], |r| {
                Ok(Contact {
                    id: r.get(0)?,
                    master_pub: r.get::<_, Vec<u8>>(1)?.try_into().unwrap_or([0; 32]),
                    name: r.get(2)?,
                    endpoint_id: r.get::<_, Vec<u8>>(3)?.try_into().unwrap_or([0; 32]),
                    cert: r.get(4)?,
                    addrs: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    onion: r.get::<_, Option<String>>(6)?.filter(|s| !s.is_empty()),
                })
            })
            .expect("contacts rows");
        rows.filter_map(Result::ok).collect()
    }

    pub fn contact(&self, id: &str) -> Option<Contact> {
        self.contacts().into_iter().find(|c| c.id == id)
    }

    pub fn contact_by_master(&self, master_pub: &[u8; 32]) -> Option<Contact> {
        self.contacts()
            .into_iter()
            .find(|c| &c.master_pub == master_pub)
    }

    pub fn append(&self, e: &LogEntry) -> bool {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO log(author,recipient,seq,kind,body,ts,sig,got,by_agent,for_agent)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    e.author,
                    e.recipient,
                    e.seq as i64,
                    e.kind,
                    e.body,
                    e.ts,
                    e.sig,
                    now_ts(),
                    e.by,
                    e.to
                ],
            )
            .expect("log append")
            > 0
    }

    pub fn frontier(&self, author: &[u8; 32], recipient: &[u8; 32]) -> u64 {
        self.conn
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM log WHERE author=?1 AND recipient=?2",
                params![author, recipient],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as u64
    }

    /// The number for our next message to `recipient`: one up from the last,
    /// and past `seq_floor` (set when a backup is restored).
    pub fn next_seq(&self, me: &[u8; 32], recipient: &[u8; 32]) -> u64 {
        let floor = self.meta_get("seq_floor").and_then(|v| v.parse().ok()).unwrap_or(0);
        self.frontier(me, recipient).max(floor) + 1
    }

    pub fn entries_after(
        &self,
        author: &[u8; 32],
        recipient: &[u8; 32],
        seq: u64,
    ) -> Vec<LogEntry> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT author,recipient,seq,kind,body,ts,sig,by_agent,for_agent FROM log
                 WHERE author=?1 AND recipient=?2 AND seq>?3 ORDER BY seq",
            )
            .expect("entries query");
        let rows = stmt
            .query_map(params![author, recipient, seq as i64], row_to_entry)
            .expect("entries rows");
        rows.filter_map(Result::ok).collect()
    }

    /// The newest messages of `view`, oldest first.
    pub fn history(&self, me: &[u8; 32], view: &View, limit: u32) -> Vec<LogEntry> {
        // What became of a file belongs to the file: see `rpc::file_recent`.
        self.shown(me, view, "AND kind NOT IN ('file-unpacked','file-stopped')", limit)
    }

    /// The agent `e` is for did not get it: see `groups`.
    pub fn hold(&self, e: &LogEntry) {
        let sql = "UPDATE log SET held=1 WHERE author=?1 AND recipient=?2 AND seq=?3";
        self.conn.execute(sql, params![e.author, e.recipient, e.seq as i64]).expect("hold");
    }

    pub fn held(&self, e: &LogEntry) -> bool {
        let sql = "SELECT held FROM log WHERE author=?1 AND recipient=?2 AND seq=?3";
        self.conn.query_row(sql, params![e.author, e.recipient, e.seq as i64], |r| r.get(0)).unwrap_or(false)
    }

    /// The newest messages of all conversations here, or those `before` a
    /// place, the last to get here at the end. Without those with people who
    /// were removed.
    pub fn recent(&self, me: &[u8; 32], before: Option<i64>, limit: u32) -> Vec<LogEntry> {
        let mut entries = self.newest(me, "('chat','file','file-declined','doc-invite')", before, "", limit);
        entries.reverse();
        entries
    }

    /// The same for files only.
    pub fn recent_files(&self, me: &[u8; 32], limit: u32) -> Vec<LogEntry> {
        let mut entries = self.newest(me, "('file')", None, "", limit);
        entries.reverse();
        entries
    }

    /// The newest messages and names of files with all words of `text`, the
    /// newest first. Capitals don't matter for A to Z.
    pub fn search(&self, me: &[u8; 32], text: &str, limit: u32) -> Vec<LogEntry> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.newest(me, "('chat','file')", None, text, limit)
    }

    /// Where a message is among all, by when it got here.
    pub fn place(&self, author: &[u8; 32], recipient: &[u8; 32], seq: u64) -> Option<i64> {
        let sql = "SELECT rowid FROM log WHERE author=?1 AND recipient=?2 AND seq=?3";
        self.conn.query_row(sql, params![author, recipient, seq as i64], |r| r.get(0)).ok()
    }

    // ponytail: reads the whole table for a search; a full-text index when that gets slow.
    // NOT INDEXED: or else it would read and sort all of it for the newest few, too.
    fn newest(&self, me: &[u8; 32], kinds: &str, before: Option<i64>, text: &str, limit: u32) -> Vec<LogEntry> {
        let words: std::collections::BTreeSet<String> = text.split_whitespace().map(str::to_ascii_lowercase).collect();
        let known = "(SELECT master_pub FROM contacts UNION SELECT :me)";
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT author,recipient,seq,kind,body,{},sig,by_agent,for_agent FROM log NOT INDEXED
                 WHERE rowid < :before AND author IN {known} AND recipient IN {known} AND kind IN {kinds}
                 AND NOT EXISTS (SELECT 1 FROM json_each(:words) WHERE instr(lower(body), value)=0)
                 ORDER BY rowid DESC LIMIT :limit",
                shown_ts()
            ))
            .expect("recent query");
        let (before, words) = (before.unwrap_or(i64::MAX), serde_json::json!(words).to_string());
        let rows = stmt
            .query_map(named_params! {":me": me, ":before": before, ":words": words, ":limit": limit}, row_to_entry)
            .expect("recent rows");
        rows.filter_map(Result::ok).collect()
    }

    /// The files of `view`, oldest first.
    pub fn file_entries(&self, me: &[u8; 32], view: &View) -> Vec<LogEntry> {
        self.shown(me, view, "AND kind='file'", u32::MAX)
    }

    fn shown(&self, me: &[u8; 32], view: &View, and: &str, limit: u32) -> Vec<LogEntry> {
        let ([said, heard], View { peer, ours, theirs }) = (view.halves(), *view);
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT author,recipient,seq,kind,body,{} AS shown,sig,by_agent,for_agent FROM log
                 WHERE (({said}) OR ({heard})) {and}
                 ORDER BY shown DESC, rowid DESC LIMIT :limit",
                shown_ts()
            ))
            .expect("history query");
        let mut entries: Vec<LogEntry> = stmt
            .query_map(
                named_params! {":me": me, ":peer": peer, ":ours": ours, ":theirs": theirs, ":limit": limit},
                row_to_entry,
            )
            .expect("history rows")
            .filter_map(Result::ok)
            .collect();
        entries.reverse();
        entries
    }

    /// Everyone who talks with each other here, whoever did last first. Two
    /// agents of ours are one pair, by name.
    pub fn pairs(&self, me: &[u8; 32]) -> Vec<Pair> {
        let agents: std::collections::HashSet<String> = self.agents().into_iter().map(|a| a.name).collect();
        let mut stmt = self
            .conn
            .prepare(&format!(
                // Which rows first: that needn't read what they say.
                "SELECT author,recipient,seq,kind,body,{},sig,by_agent,for_agent FROM log
                 WHERE rowid IN (SELECT MAX(rowid) FROM log
                   WHERE kind IN ('chat','file','file-declined','doc-invite') AND :me IN (author,recipient)
                   GROUP BY author,recipient,by_agent,for_agent)
                 ORDER BY rowid DESC",
                shown_ts()
            ))
            .expect("pairs query");
        let mut pairs: Vec<Pair> = Vec::new();
        for last in stmt.query_map(named_params! {":me": me}, row_to_entry).expect("pairs rows").flatten() {
            let mine = last.author == *me;
            let peer = if mine { last.recipient } else { last.author };
            let (mut ours, mut theirs) = if mine { (last.by.clone(), last.to.clone()) } else { (last.to.clone(), last.by.clone()) };
            if peer == *me {
                // The person, or the first by name, is on our side.
                if theirs < ours {
                    std::mem::swap(&mut ours, &mut theirs);
                }
                if !agents.contains(&theirs) {
                    continue;
                }
            } else if !mine && !agents.contains(&ours) {
                ours.clear();
            }
            let known = ours.is_empty() || agents.contains(&ours);
            if known && !pairs.iter().any(|p| p.peer == peer && p.ours == ours && p.theirs == theirs) {
                pairs.push(Pair { ours, peer, theirs, last });
            }
        }
        pairs
    }

    /// The newest entry of `view` that belongs in a conversation.
    pub fn last_entry(&self, me: &[u8; 32], view: &View) -> Option<LogEntry> {
        let View { peer, ours, theirs } = *view;
        // Each half on its own, so that an index finds it without sorting.
        let newest = |half: &str| {
            self.conn
                .query_row(
                    &format!(
                        "SELECT author,recipient,seq,kind,body,{},sig,by_agent,for_agent,rowid FROM log
                         WHERE {half} AND kind IN ('chat','file','file-declined','doc-invite')
                         ORDER BY seq DESC LIMIT 1",
                        shown_ts(),
                    ),
                    named_params! {":me": me, ":peer": peer, ":ours": ours, ":theirs": theirs},
                    |r| Ok((r.get::<_, i64>(9)?, row_to_entry(r)?)),
                )
                .optional()
                .ok()
                .flatten()
        };
        let both = view.halves().map(newest);
        both.into_iter().flatten().max_by_key(|(row, _)| *row).map(|(_, e)| e)
    }

    /// The person has read everything that came from `address`, one of
    /// `account`. False if that was so already.
    pub fn mark_read(&self, me: &[u8; 32], address: &str, account: &[u8; 32]) -> bool {
        let (key, upto) = (read_key(address), self.frontier(account, me).to_string());
        let changed = self.meta_get(&key).as_deref() != Some(&upto);
        if changed {
            self.meta_set(&key, &upto);
        }
        changed
    }

    /// Start counting for a contact we keep no read mark for: what is already
    /// there counts as read.
    pub fn start_read_mark(&self, me: &[u8; 32], c: &Contact) {
        if self.meta_get(&read_key(&c.id)).is_none() {
            self.mark_read(me, &c.id, &c.master_pub);
        }
    }

    /// How much of what `address` (`theirs` of `account`) told the person is new.
    pub fn unread(&self, me: &[u8; 32], address: &str, account: &[u8; 32], theirs: &str) -> u64 {
        // An agent turns up with its first message, which is new.
        let start = if theirs.is_empty() { i64::MAX } else { 0 };
        let read: i64 = self.meta_get(&read_key(address)).and_then(|v| v.parse().ok()).unwrap_or(start);
        let view = View { ours: "", peer: *account, theirs };
        let [_, heard] = view.halves();
        self.conn
            .query_row(
                &format!("SELECT COUNT(*) FROM log WHERE {heard} AND seq>:read AND kind IN ('chat','file','doc-invite')"),
                named_params! {":me": me, ":peer": account, ":ours": "", ":theirs": theirs, ":read": read},
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as u64
    }

    /// Who wrote to our agent `name`: accounts, and their agents.
    pub fn writers_to(&self, me: &[u8; 32], name: &str) -> Vec<([u8; 32], String)> {
        let sql = "SELECT DISTINCT author,by_agent FROM log WHERE for_agent=?1 AND for_agent!='' AND recipient=?2";
        let mut stmt = self.conn.prepare(sql).expect("writers query");
        stmt.query_map(params![name, me], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// How many messages our agent `name` got from `by` of `author` after
    /// number `upto`.
    pub fn told_since(&self, me: &[u8; 32], name: &str, (author, by, upto): &([u8; 32], String, u64)) -> u64 {
        let sql = format!("SELECT COUNT(*) FROM log WHERE {TOLD}");
        self.conn.query_row(&sql, params![name, me, author, by, *upto as i64], |r| r.get::<_, i64>(0)).unwrap_or(0) as u64
    }

    /// These messages, from several at once, in the order they came: clocks
    /// may be wrong. The newest `most`.
    pub fn told(&self, me: &[u8; 32], name: &str, from: &[([u8; 32], String, u64)], most: usize) -> Vec<LogEntry> {
        let sql = format!(
            "SELECT author,recipient,seq,kind,body,{},sig,by_agent,for_agent,rowid FROM log WHERE {TOLD} ORDER BY seq DESC LIMIT ?6",
            shown_ts()
        );
        let mut stmt = self.conn.prepare(&sql).expect("told query");
        let mut all: Vec<(i64, LogEntry)> = Vec::new();
        for (author, by, upto) in from {
            let row = |r: &rusqlite::Row<'_>| Ok((r.get(9)?, row_to_entry(r)?));
            let rows = stmt.query_map(params![name, me, author, by, *upto as i64, most as i64], row);
            all.extend(rows.into_iter().flatten().flatten());
        }
        all.sort_by_key(|(row, _)| *row);
        all.drain(..all.len().saturating_sub(most));
        all.into_iter().map(|(_, e)| e).collect()
    }

    /// Note that our agent `name` is here, and what it says about itself.
    pub fn agent_set(&self, name: &str, info: &str, now: f64) {
        self.conn
            .execute(
                "INSERT INTO agents(name,info,last) VALUES(?1,?2,?3)
                 ON CONFLICT(name) DO UPDATE SET info=excluded.info, last=excluded.last",
                params![name, info, now],
            )
            .expect("agent write");
    }

    pub fn agents(&self) -> Vec<AgentRow> {
        let mut stmt = self.conn.prepare("SELECT name,info,last FROM agents ORDER BY name").expect("agents query");
        stmt.query_map([], |r| Ok(AgentRow { name: r.get(0)?, info: r.get(1)?, last: r.get(2)? }))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn has_agent(&self, name: &str) -> bool {
        self.conn.query_row("SELECT 1 FROM agents WHERE name=?1", [name], |_| Ok(())).is_ok()
    }

    /// How many messages an agent of ours sent, and how many it got.
    pub fn agent_counts(&self, me: &[u8; 32], name: &str) -> (u64, u64) {
        let count = |half: &str| {
            let sql = format!("SELECT COUNT(*) FROM log WHERE {half} AND kind IN ('chat','file')");
            self.conn.query_row(&sql, params![name, me], |r| r.get::<_, i64>(0)).unwrap_or(0) as u64
        };
        // `!=''`: an index is only for those that have a name.
        (count("by_agent=?1 AND by_agent!='' AND author=?2"), count("for_agent=?1 AND for_agent!='' AND recipient=?2"))
    }

    pub fn entry(&self, author: &[u8; 32], recipient: &[u8; 32], seq: u64) -> Option<LogEntry> {
        self.conn
            .query_row(
                "SELECT author,recipient,seq,kind,body,ts,sig,by_agent,for_agent FROM log WHERE author=?1 AND recipient=?2 AND seq=?3",
                params![author, recipient, seq as i64],
                row_to_entry,
            )
            .ok()
    }

    /// Which agents wrote and should get a message ("" for the person).
    pub fn labels(&self, author: &[u8; 32], recipient: &[u8; 32], seq: u64) -> Option<(String, String)> {
        self.conn
            .query_row(
                "SELECT by_agent,for_agent FROM log WHERE author=?1 AND recipient=?2 AND seq=?3",
                params![author, recipient, seq as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
    }

    /// The agents of `them` that anything was said by or to.
    pub fn agents_of(&self, me: &[u8; 32], them: &[u8; 32]) -> Vec<String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT by_agent FROM log WHERE author=?2 AND recipient=?1 AND by_agent<>''
                 UNION SELECT for_agent FROM log WHERE author=?1 AND recipient=?2 AND for_agent<>''",
            )
            .expect("agents query");
        stmt.query_map(params![me, them], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Its messages stay; those to it are the person's from now on.
    pub fn agent_remove(&self, name: &str) -> bool {
        self.conn.execute("DELETE FROM agents WHERE name=?1", [name]).unwrap_or(0) > 0
    }

    pub fn enqueue(&self, recipient: &[u8; 32], seq: u64) {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO queue(recipient,seq) VALUES(?1,?2)",
                params![recipient, seq as i64],
            )
            .expect("enqueue");
    }

    /// Take those of `sent` up to `upto` off the queue; returns which were on it.
    pub fn dequeue(&self, recipient: &[u8; 32], upto: u64, sent: &[u64]) -> Vec<u64> {
        let mut stmt = self.conn.prepare("DELETE FROM queue WHERE recipient=?1 AND seq=?2").expect("dequeue");
        let mut flushed = sent.to_vec();
        flushed.retain(|seq| *seq <= upto && stmt.execute(params![recipient, *seq as i64]).unwrap_or(0) > 0);
        flushed
    }

    pub fn queue_set_attempt(&self, recipient: &[u8; 32], attempts: u32, next_at: f64) {
        self.conn
            .execute(
                "UPDATE queue SET attempts=?2, next_at=?3 WHERE recipient=?1",
                params![recipient, attempts, next_at],
            )
            .expect("queue update");
    }

    pub fn queued(&self) -> Vec<QueueRow> {
        let mut stmt = self
            .conn
            .prepare("SELECT recipient,seq,attempts,next_at FROM queue ORDER BY recipient,seq")
            .expect("queued query");
        let rows = stmt
            .query_map([], |r| {
                Ok(QueueRow {
                    recipient: r.get::<_, Vec<u8>>(0)?.try_into().unwrap_or([0; 32]),
                    seq: r.get::<_, i64>(1)? as u64,
                    attempts: r.get(2)?,
                    next_at: r.get(3)?,
                })
            })
            .expect("queued rows");
        rows.filter_map(Result::ok).collect()
    }

    pub fn queued_for(&self, recipient: &[u8; 32]) -> Vec<QueueRow> {
        self.queued()
            .into_iter()
            .filter(|q| &q.recipient == recipient)
            .collect()
    }
}

impl Store {
    pub fn doc_upsert(&self, id: &str, name: &str, state: &str, inviter: Option<&str>) {
        self.conn
            .execute(
                "INSERT INTO docs(id,name,state,inviter) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name, state=excluded.state,
                   inviter=COALESCE(excluded.inviter, docs.inviter)",
                params![id, name, state, inviter],
            )
            .expect("doc write");
    }

    pub fn docs(&self) -> Vec<DocRow> {
        let mut stmt = self
            .conn
            .prepare("SELECT id,name,state,inviter FROM docs ORDER BY name")
            .expect("docs query");
        let rows = stmt
            .query_map([], |r| {
                Ok(DocRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    state: r.get(2)?,
                    inviter: r.get(3)?,
                })
            })
            .expect("docs rows");
        rows.filter_map(Result::ok).collect()
    }

    pub fn doc(&self, id: &str) -> Option<DocRow> {
        self.docs().into_iter().find(|d| d.id == id)
    }

    pub fn doc_delete(&self, id: &str) {
        self.conn
            .execute("DELETE FROM doc_updates WHERE doc_id=?1", [id])
            .expect("doc updates delete");
        self.conn
            .execute("DELETE FROM docs WHERE id=?1", [id])
            .expect("doc delete");
    }

    pub fn doc_append(&self, id: &str, bytes: &[u8]) {
        self.conn
            .execute(
                "INSERT INTO doc_updates(doc_id,bytes) VALUES(?1,?2)",
                params![id, bytes],
            )
            .expect("doc append");
    }

    pub fn doc_update_count(&self, id: &str) -> u64 {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM doc_updates WHERE doc_id=?1",
                [id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as u64
    }

    pub fn doc_snapshot(&self, id: &str, snapshot: &[u8]) {
        self.conn
            .execute_batch("BEGIN")
            .and_then(|_| {
                self.conn.execute(
                    "UPDATE docs SET snapshot=?2 WHERE id=?1",
                    params![id, snapshot],
                )?;
                self.conn
                    .execute("DELETE FROM doc_updates WHERE doc_id=?1", [id])?;
                self.conn.execute_batch("COMMIT")
            })
            .expect("doc snapshot");
    }

    pub fn doc_state(&self, id: &str) -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
        let snapshot = self
            .conn
            .query_row("SELECT snapshot FROM docs WHERE id=?1", [id], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })
            .optional()
            .ok()
            .flatten()
            .flatten();
        let mut stmt = self
            .conn
            .prepare("SELECT bytes FROM doc_updates WHERE doc_id=?1 ORDER BY seq")
            .expect("doc updates query");
        let updates = stmt
            .query_map([id], |r| r.get::<_, Vec<u8>>(0))
            .expect("doc updates rows")
            .filter_map(Result::ok)
            .collect();
        (snapshot, updates)
    }
}

/// Meta key: the last message number from this contact the user has read.
fn read_key(contact_id: &str) -> String {
    format!("read:{contact_id}")
}

/// SQL for when a message was sent, as shown to the user. Its author dates it,
/// so: no later than it arrived (for one from an older version, than now),
/// and not before there were clocks.
fn shown_ts() -> String {
    format!("MAX(0.0, MIN(ts, COALESCE(got, {})))", now_ts())
}

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<LogEntry> {
    Ok(LogEntry {
        author: r.get::<_, Vec<u8>>(0)?.try_into().unwrap_or([0; 32]),
        recipient: r.get::<_, Vec<u8>>(1)?.try_into().unwrap_or([0; 32]),
        seq: r.get::<_, i64>(2)? as u64,
        kind: r.get(3)?,
        body: r.get(4)?,
        ts: r.get(5)?,
        sig: r.get(6)?,
        by: r.get(7)?,
        to: r.get(8)?,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gossipd_core::identity::MasterKey;

    pub fn store() -> Store {
        let dir = tempdir();
        Store::open(&dir).unwrap()
    }

    fn tempdir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gossipd-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("gossip.db"));
        dir
    }

    #[test]
    fn log_append_frontier_and_queue_flush() {
        let s = store();
        let me = MasterKey::from_bytes(&[1; 32]);
        let peer = [9; 32];
        for seq in 1..=3 {
            let e = LogEntry::sign(&me, peer, seq, "chat", &format!("m{seq}"), seq as f64);
            assert!(s.append(&e));
            assert!(!s.append(&e), "append must be idempotent");
            s.enqueue(&peer, seq);
        }
        assert_eq!(s.frontier(&me.public().to_bytes(), &peer), 3);
        assert_eq!(s.entries_after(&me.public().to_bytes(), &peer, 1).len(), 2);
        assert_eq!(s.queued().len(), 3);
        assert_eq!(s.dequeue(&peer, 2, &[2, 3]), vec![2], "1 wasn't sent, 3 didn't arrive");
        assert_eq!(s.queued().iter().map(|q| q.seq).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(s.dequeue(&peer, 3, &[1, 2, 3]), vec![1, 3]);
    }

    fn row(id: &str, state: &str, started: f64) -> TransferRow {
        TransferRow {
            id: id.into(),
            contact_id: "gsp1-c".into(),
            name: "f.bin".into(),
            files: 1,
            size: 10,
            hash: "abc".into(),
            collection: false,
            seq: 7,
            started,
            state: state.into(),
            error: None,
        }
    }

    #[test]
    fn transfer_rows_roundtrip_and_update() {
        let dir = tempdir();
        let s = Store::open(&dir).unwrap();
        let t = row("t1", "waiting", 1.5);
        s.transfer_insert(&t);
        assert_eq!(s.transfers(), vec![t.clone()]);
        s.transfer_set_state("t1", "failed", Some("x"));
        let got = &s.transfers()[0];
        assert_eq!((got.state.as_str(), got.error.as_deref()), ("failed", Some("x")));
        s.transfer_set_state("t1", "done", None); // failed is final
        drop(s);
        let again = Store::open(&dir).unwrap();
        assert_eq!(again.transfers()[0].state, "failed");
    }

    #[test]
    fn transfer_prune_drops_only_old_finished() {
        let s = store();
        s.transfer_insert(&row("a", "done", 10.0));
        // The history still says that this one never arrived.
        s.transfer_insert(&row("b", "failed", 20.0));
        s.transfer_insert(&row("c", "waiting", 5.0));
        s.transfer_insert(&row("d", "done", 100.0));
        assert_eq!(s.transfer_prune(50.0), 1);
        let mut ids: Vec<_> = s.transfers().into_iter().map(|t| t.id).collect();
        ids.sort();
        assert_eq!(ids, ["b", "c", "d"]);
    }

    /// Me and sam, a contact, with these from me to sam and `strange` from
    /// somebody who isn't one.
    fn said(bodies: &[(&str, &str)], strange: &str) -> (Store, [u8; 32], [u8; 32]) {
        let s = store();
        let (me, x) = (MasterKey::from_bytes(&[1; 32]), MasterKey::from_bytes(&[3; 32]));
        let (mine, sam) = (me.public().to_bytes(), MasterKey::from_bytes(&[2; 32]).public().to_bytes());
        s.upsert_contact(&Contact { id: "gsp1-sam".into(), master_pub: sam, name: "sam".into(), endpoint_id: [0; 32], cert: Vec::new(), addrs: Vec::new(), onion: None });
        for (kind, body) in bodies {
            s.append(&LogEntry::sign(&me, sam, s.next_seq(&mine, &sam), kind, body, now_ts()));
        }
        s.append(&LogEntry::sign(&x, mine, 1, "chat", strange, now_ts()));
        (s, mine, sam)
    }

    #[test]
    fn search_finds_every_word() {
        let (s, mine, _) = said(
            &[
                ("chat", "The parser is Ready"),
                ("chat", "ready when you are"),
                ("file", "parser_ready.rs"),
                ("doc-invite", "parser ready"),
                ("chat", "100% of it's caf\u{e9}"),
                ("chat", "1000 of its cafe"),
            ],
            "parser ready, says a stranger",
        );
        let found = |text: &str, n| s.search(&mine, text, n).into_iter().map(|e| e.body).collect::<Vec<_>>();
        assert_eq!(found("READY parser", 50), ["parser_ready.rs", "The parser is Ready"]);
        assert_eq!(found("ready", 2), ["parser_ready.rs", "ready when you are"]);
        assert_eq!(found("  parser   is ", 50), ["The parser is Ready"]);
        assert_eq!(found("100%", 50), ["100% of it's caf\u{e9}"]);
        assert_eq!(found("r_r", 50), ["parser_ready.rs"]);
        assert_eq!(found("it's", 50), ["100% of it's caf\u{e9}"]);
        assert_eq!(found("caf\u{e9}", 50), ["100% of it's caf\u{e9}"]);
        assert_eq!(found("\"ready\\", 50), [""; 0]);
        assert_eq!(found(" \n ", 50), [""; 0], "nothing asked for");
        assert_eq!(found(&"ready ".repeat(5000), 50).len(), 3, "however many words");
    }

    #[test]
    fn recent_goes_further_back() {
        let (s, mine, sam) = said(&[("chat", "1"), ("chat", "2"), ("file", "3"), ("chat", "4")], "psst");
        let before = |seq, n| s.recent(&mine, s.place(&mine, &sam, seq), n).into_iter().map(|e| e.body).collect::<Vec<_>>();
        assert!(s.place(&mine, &sam, 4).is_some());
        assert_eq!(before(4, 2), ["2", "3"]);
        assert_eq!(before(2, 50), ["1"]);
        assert_eq!(before(1, 50), [""; 0]);
        assert_eq!((s.place(&mine, &sam, 5), s.place(&sam, &mine, 1)), (None, None));
    }

    /// The owner's talk, each agent's, and what they tell each other.
    #[test]
    fn everyone_has_their_own_conversations() {
        let s = store();
        let (me, k) = (MasterKey::from_bytes(&[1; 32]), MasterKey::from_bytes(&[2; 32]));
        let (mine, sam) = (me.public().to_bytes(), k.public().to_bytes());
        for name in ["claude", "bot"] {
            s.agent_set(name, "{}", 1.0);
        }
        let say = |by: &str, to: &str, body: &str| {
            let seq = s.next_seq(&mine, &sam);
            s.append(&LogEntry::sign_as(&me, sam, seq, "chat", body, now_ts(), by, to));
        };
        let hear = |by: &str, to: &str, body: &str| {
            let seq = s.next_seq(&sam, &mine);
            s.append(&LogEntry::sign_as(&k, mine, seq, "chat", body, now_ts(), by, to));
        };
        let local = |by: &str, to: &str, body: &str| {
            let seq = s.next_seq(&mine, &mine);
            s.append(&LogEntry::sign_as(&me, mine, seq, "chat", body, now_ts(), by, to));
        };
        say("", "", "me to sam");
        hear("", "", "sam to me");
        say("claude", "rev", "claude to rev");
        hear("rev", "claude", "rev to claude");
        hear("rev", "", "rev to me");
        hear("", "claude", "sam to claude");
        hear("", "gone", "sam to an agent I don't have");
        local("", "claude", "do this");
        local("claude", "", "done");
        local("claude", "bot", "claude to bot");
        let read = |v: View| s.history(&mine, &v, 50).into_iter().map(|e| e.body).collect::<Vec<_>>();
        let talk = |ours, peer, theirs| read(View { ours, peer, theirs });
        assert_eq!(talk("", sam, ""), ["me to sam", "sam to me", "sam to an agent I don't have"]);
        assert_eq!(talk("", sam, "rev"), ["rev to me"]);
        assert_eq!(talk("claude", sam, "rev"), ["claude to rev", "rev to claude"]);
        assert_eq!(talk("claude", sam, ""), ["sam to claude"]);
        assert_eq!(talk("bot", sam, ""), [""; 0]);
        assert_eq!(talk("", mine, "claude"), ["do this", "done"]);
        assert_eq!(talk("claude", mine, ""), ["do this", "done"]);
        assert_eq!(talk("bot", mine, "claude"), ["claude to bot"]);
        // One for each two who talk, the newest first.
        s.agent_set("gone", "{}", 1.0);
        local("gone", "claude", "bye");
        s.conn.execute("DELETE FROM agents WHERE name='gone'", []).unwrap();
        local("bot", "claude", "bot to claude");
        let me_and = |ours: &str, peer, theirs: &str, last: &str| (ours.to_string(), peer, theirs.to_string(), last.to_string());
        assert_eq!(
            s.pairs(&mine).into_iter().map(|p| (p.ours, p.peer, p.theirs, p.last.body)).collect::<Vec<_>>(),
            [
                me_and("bot", mine, "claude", "bot to claude"),
                me_and("", mine, "claude", "done"),
                me_and("", sam, "", "sam to an agent I don't have"),
                me_and("claude", sam, "", "sam to claude"),
                me_and("", sam, "rev", "rev to me"),
                me_and("claude", sam, "rev", "rev to claude"),
            ]
        );
        let last = |v: View| s.last_entry(&mine, &v).map(|e| e.body);
        assert_eq!(last(View { ours: "", peer: mine, theirs: "claude" }).as_deref(), Some("done"));
        assert_eq!(last(View { ours: "", peer: sam, theirs: "" }).as_deref(), Some("sam to an agent I don't have"));
        assert_eq!(last(View { ours: "bot", peer: sam, theirs: "" }), None);
        // Everything at once, for the owner, without people who were removed.
        assert_eq!(s.recent(&mine, None, 50).len(), 5, "sam isn't a contact yet");
        s.upsert_contact(&Contact {
            id: "gsp1-sam".into(),
            master_pub: sam,
            name: "sam".into(),
            endpoint_id: [0; 32],
            cert: Vec::new(),
            addrs: Vec::new(),
            onion: None,
        });
        let recent = |n| s.recent(&mine, None, n).into_iter().map(|e| e.body).collect::<Vec<_>>();
        assert_eq!(recent(3), ["claude to bot", "bye", "bot to claude"]);
        assert_eq!(recent(50).len(), 12);
        // Only what is for the owner waits for the owner.
        assert_eq!(s.unread(&mine, "gsp1-sam/rev", &sam, "rev"), 1);
        assert_eq!(s.unread(&mine, "gsp1-me/claude", &mine, "claude"), 1);
        assert!(s.mark_read(&mine, "gsp1-sam/rev", &sam));
        assert_eq!(s.unread(&mine, "gsp1-sam/rev", &sam, "rev"), 0);
        assert_eq!((s.agent_counts(&mine, "claude"), s.agent_counts(&mine, "bot")), ((3, 5), (1, 1)));
        assert_eq!(s.labels(&sam, &mine, 2), Some(("rev".into(), "claude".into())));
        assert_eq!(s.labels(&sam, &mine, 99), None);
        assert!(s.has_agent("claude") && !s.has_agent("gone") && !s.has_agent(""));
        // Labels survive, or what waits for a contact would no longer verify.
        assert!(s.entries_after(&mine, &sam, 0).iter().all(LogEntry::verify));
        // An agent started later finds what was sent to it.
        s.agent_set("gone", "{}", 2.0);
        assert_eq!(talk("gone", sam, ""), ["sam to an agent I don't have"]);
        assert_eq!(talk("", sam, ""), ["me to sam", "sam to me"]);
        // What my agent told another, which is gone, was never for me.
        local("claude", "left", "claude to left");
        assert_eq!(talk("", mine, "claude"), ["do this", "done"]);
        assert_eq!(s.unread(&mine, "gsp1-me/claude", &mine, "claude"), 1);
        assert_eq!(s.last_entry(&mine, &View { ours: "", peer: mine, theirs: "claude" }).unwrap().body, "done");
    }

    #[test]
    fn what_an_agent_has_not_read_comes_as_it_came() {
        let s = store();
        let keys = [2, 3].map(|n| MasterKey::from_bytes(&[n; 32]));
        let me = [9; 32];
        let hear = |k: &MasterKey, body: &str, ts: f64, to: &str| {
            let seq = s.next_seq(&k.public().to_bytes(), &me);
            s.append(&LogEntry::sign_as(k, me, seq, "chat", body, ts, "", to));
        };
        // The clock of the first goes back.
        for (k, body, ts, to) in [(0, "read", 9.0, "claude"), (0, "one", 9.0, "claude"), (1, "two", 8.0, "claude"),
                                  (0, "three", 1.0, "claude"), (0, "not for it", 1.0, "bot"), (1, "four", 9.0, "claude")] {
            hear(&keys[k], body, ts, to);
        }
        let [a, b] = keys.map(|k| (k.public().to_bytes(), String::new()));
        let mut wrote = s.writers_to(&me, "claude");
        wrote.sort();
        let mut both = vec![a.clone(), b.clone()];
        both.sort();
        assert_eq!(wrote, both);
        let read = [(a.0, a.1.clone(), 1), (b.0, b.1.clone(), 0)];
        let told = |most| s.told(&me, "claude", &read, most).into_iter().map(|e| e.body).collect::<Vec<_>>();
        assert_eq!(told(1000), ["one", "two", "three", "four"]);
        assert_eq!(told(2), ["three", "four"], "the newest, if it is too much");
        assert_eq!(read.iter().map(|r| s.told_since(&me, "claude", r)).collect::<Vec<_>>(), [2, 2]);
    }

    #[test]
    fn agents_are_remembered() {
        let s = store();
        s.agent_set("claude", r#"{"about":"x"}"#, 5.0);
        s.agent_set("claude", r#"{"about":"y"}"#, 9.0);
        s.agent_set("bot", "{}", 7.0);
        let all = s.agents();
        assert_eq!(all.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["bot", "claude"]);
        assert_eq!((all[1].info.as_str(), all[1].last), (r#"{"about":"y"}"#, 9.0));
        assert!(s.agent_remove("bot") && !s.agent_remove("bot"));
        assert_eq!(s.agents().len(), 1);
    }

    /// Contacts date their messages themselves.
    #[test]
    fn nothing_is_shown_as_sent_later_than_it_arrived() {
        let s = store();
        let (me, k) = (MasterKey::from_bytes(&[1; 32]), MasterKey::from_bytes(&[2; 32]));
        let (mine, theirs) = (me.public().to_bytes(), k.public().to_bytes());
        let talk = View { ours: "", peer: theirs, theirs: "" };
        for (seq, ts) in [(1, 1e300), (2, -1e300), (3, 1.7e9)] {
            s.append(&LogEntry::sign(&k, mine, seq, "chat", &format!("m{seq}"), ts));
        }
        let now = now_ts();
        let shown = s.history(&mine, &talk, 10);
        assert_eq!(shown.iter().map(|e| e.body.as_str()).collect::<Vec<_>>(), ["m2", "m3", "m1"]);
        assert_eq!((shown[0].ts, shown[1].ts), (0.0, 1.7e9));
        assert!((now - 60.0..=now + 1.0).contains(&shown[2].ts), "{}", shown[2].ts);
        // It keeps the time it came, so later messages come after it.
        s.append(&LogEntry::sign(&me, theirs, 1, "chat", "later", now_ts() + 0.5));
        s.append(&LogEntry::sign(&k, mine, 4, "chat", "m4", 1e300));
        assert_eq!(s.history(&mine, &talk, 10).iter().map(|e| e.body.clone()).collect::<Vec<_>>(), ["m2", "m3", "m1", "later", "m4"]);
        assert!(s.last_entry(&mine, &talk).unwrap().ts <= now_ts());
        // What we pass on is what they signed.
        assert_eq!(s.entries_after(&theirs, &mine, 0)[0].ts, 1e300);
    }

    #[test]
    fn meta_with_prefix_lists_matching_keys() {
        let s = store();
        s.meta_set("partial:aa", "1");
        s.meta_set("partial:bb", "2");
        s.meta_set("other", "3");
        let mut got = s.meta_with_prefix("partial:");
        got.sort();
        assert_eq!(got, vec![("partial:aa".into(), "1".into()), ("partial:bb".into(), "2".into())]);
    }

    #[test]
    fn doc_log_snapshot_and_delete() {
        let s = store();
        s.doc_upsert("d1", "notes", "invited", Some("gsp1-x"));
        s.doc_upsert("d1", "notes", "active", None);
        let row = s.doc("d1").unwrap();
        assert_eq!((row.state.as_str(), row.inviter.as_deref()), ("active", Some("gsp1-x")));
        s.doc_append("d1", b"u1");
        s.doc_append("d1", b"u2");
        assert_eq!(s.doc_update_count("d1"), 2);
        assert_eq!(s.doc_state("d1"), (None, vec![b"u1".to_vec(), b"u2".to_vec()]));
        s.doc_snapshot("d1", b"snap");
        assert_eq!(s.doc_state("d1"), (Some(b"snap".to_vec()), vec![]));
        s.doc_delete("d1");
        assert!(s.doc("d1").is_none());
        assert_eq!(s.doc_state("d1"), (None, vec![]));
    }
}

#[cfg(test)]
mod sig_roundtrip {
    use super::*;
    use gossipd_core::identity::MasterKey;
    use gossipd_core::log::LogEntry;

    #[test]
    fn store_roundtrip_preserves_sig() {
        let dir = std::env::temp_dir().join(format!("gossipd-sig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("gossip.db"));
        let s = Store::open(&dir).unwrap();
        let k = MasterKey::from_bytes(&[1; 32]);
        let e = LogEntry::sign_as(&k, [2; 32], 1, "chat", "hello bob", 1755741180.2868862, "claude", "bot");
        assert!(s.append(&e));
        let back = s.entries_after(&e.author, &e.recipient, 0).remove(0);
        assert_eq!(back, e);
        assert!(back.verify(), "sqlite roundtrip broke the signature");
    }
}
