//! Adversarial tests for resumable transfers: a mutual contact that speaks
//! the wire protocol directly (raw WireMsg JSON + iroh-blobs push requests).
//! Each test asserts the SAFE behaviour, so a failing test is a finding.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gossipd_core::frame::{encode_frame, FrameDecoder};
use iroh::endpoint::{presets, Connection, RelayMode};
use iroh::{Endpoint, EndpointAddr, SecretKey, TransportAddr};
use iroh_blobs::protocol::{ChunkRangesSeq, PushRequest};
use iroh_blobs::store::mem::MemStore;
use iroh_blobs::Hash;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

// ------------------------------------------------------------ daemon client

struct Daemon {
    child: Child,
    out: Box<dyn Write + Send>,
    rx: mpsc::Receiver<Value>,
    stash: Vec<Value>,
    next_id: u64,
}

fn reader(mut input: impl Read + Send + 'static) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut decoder = FrameDecoder::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = match input.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            decoder.feed(&buf[..n]);
            while let Ok(Some(body)) = decoder.next_frame() {
                if let Ok(v) = serde_json::from_slice(&body) {
                    if tx.send(v).is_err() {
                        return;
                    }
                }
            }
        }
    });
    rx
}

impl Daemon {
    fn spawn(dir: &Path, port: u16) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_gossipd"))
            .env("GOSSIPD_NO_DISCOVERY", "1")
            .env("GOSSIPD_GC_SECS", "1")
            .env("GOSSIPD_PUSH_GRACE_SECS", "2")
            .env("GOSSIPD_BIND", format!("127.0.0.1:{port}"))
            .env("GOSSIPD_CONTROL", dir.join("gossip.port"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if std::env::var_os("GOSSIPD_TEST_STDERR").is_some() { Stdio::inherit() } else { Stdio::null() })
            .spawn()
            .expect("spawn gossipd");
        let out = Box::new(child.stdin.take().unwrap());
        let rx = reader(child.stdout.take().unwrap());
        let mut d = Self { child, out, rx, stash: Vec::new(), next_id: 0 };
        d.request(
            "init",
            json!({"data-dir": dir, "backoff": {"initial-seconds": 1.0, "multiplier": 2.0, "max-seconds": 4.0, "jitter": 0.2}}),
        );
        d
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.out.write_all(&encode_frame(frame.to_string().as_bytes())).unwrap();
        self.out.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let msg = self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("no response to {method}"));
            if msg["id"] == json!(id) {
                assert!(msg["error"].is_null(), "{method} failed: {}", msg["error"]);
                return msg["result"].clone();
            }
            self.stash.push(msg);
        }
    }

    #[allow(dead_code)]
    fn wait_note(&mut self, secs: u64, pred: impl Fn(&str, &Value) -> bool) -> Value {
        let m = |v: &Value| v["method"].as_str().is_some_and(|me| pred(me, &v["params"]));
        if let Some(i) = self.stash.iter().position(m) {
            return self.stash.remove(i)["params"].clone();
        }
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let msg = self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("timed out waiting for notification");
            if m(&msg) {
                return msg["params"].clone();
            }
            if msg.get("method").is_some() {
                self.stash.push(msg);
            }
        }
    }

    fn shutdown(mut self) {
        self.request("shutdown", json!({}));
        self.child.wait().ok();
    }

    fn ticket(&mut self) -> Value {
        self.request("contact/makeTicket", json!({}))["ticket"].clone()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Pair two daemons; returns (id of b as seen by a, id of a as seen by b).
fn pair(a: &mut Daemon, an: &str, b: &mut Daemon, bn: &str) -> (String, String) {
    let (ta, tb) = (a.ticket(), b.ticket());
    let b_id = a.request("contact/addTicket", json!({"ticket": tb, "name": bn}))["id"].as_str().unwrap().to_string();
    let a_id = b.request("contact/addTicket", json!({"ticket": ta, "name": an}))["id"].as_str().unwrap().to_string();
    (b_id, a_id)
}

fn downloads(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.join("downloads"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn meta_count(dir: &Path, like: &str) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("gossip.db")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM meta WHERE key LIKE ?1", [like], |r| r.get(0)).unwrap()
}

fn blob_files_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir.join("blobs/data"))
        .map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

fn rand_bytes(n: usize, seed: u64) -> Vec<u8> {
    // xorshift: incompressible enough, deterministic per seed.
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn base(test: &str) -> PathBuf {
    let b = std::env::temp_dir().join(format!("gossipd-advres-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&b);
    std::fs::create_dir_all(&b).unwrap();
    b
}

fn ports(idx: u16) -> u16 {
    46000 + (std::process::id() % 25) as u16 * 36 + idx * 3
}

// ---------------------------------------------------------------- attacker

/// Speaks as the contact whose keys live in `atk_dir`.
struct Atk {
    rt: tokio::runtime::Runtime,
    ep: Endpoint,
    victim: EndpointAddr,
    store: MemStore,
    gossip: Option<Connection>,
}

fn key(dir: &Path, name: &str) -> [u8; 32] {
    std::fs::read(dir.join(name)).unwrap().try_into().unwrap()
}

impl Atk {
    fn new(atk_dir: &Path, victim_dir: &Path, victim_port: u16) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let sk = SecretKey::from_bytes(&key(atk_dir, "iroh.key"));
        let ep = rt.block_on(async {
            Endpoint::builder(presets::Minimal)
                .secret_key(sk)
                .relay_mode(RelayMode::Disabled)
                .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
                .unwrap()
                .bind()
                .await
                .unwrap()
        });
        let vid = SecretKey::from_bytes(&key(victim_dir, "iroh.key")).public();
        let victim = EndpointAddr::from_parts(
            vid,
            [TransportAddr::Ip(format!("127.0.0.1:{victim_port}").parse().unwrap())],
        );
        let store = { let _g = rt.enter(); MemStore::new() };
        Self { rt, ep, victim, store, gossip: None }
    }

    fn gossip(&mut self) -> Connection {
        if let Some(c) = &self.gossip {
            if c.close_reason().is_none() {
                return c.clone();
            }
        }
        let conn = self.rt.block_on(self.ep.connect(self.victim.clone(), b"gossip/0")).expect("gossip connect");
        // Swallow the victim's own exchanges (its Pull) without answering.
        let c2 = conn.clone();
        self.rt.spawn(async move {
            while let Ok((_s, _r)) = c2.accept_bi().await {}
        });
        self.gossip = Some(conn.clone());
        conn
    }

    /// Send raw `line` (newline appended) on a fresh bi stream; collect reply
    /// lines until EOF or `secs`. Returns (lines, eof_seen, elapsed).
    fn ask(&mut self, line: &str, secs: u64) -> (Vec<String>, bool, Duration) {
        let conn = self.gossip();
        let line = line.to_string();
        self.rt.block_on(async move { exchange(conn, line, secs).await })
    }

    fn add(&self, data: &[u8]) -> Hash {
        self.rt.block_on(async {
            let tag = self.store.add_slice(data).temp_tag().await.unwrap();
            let h = tag.hash();
            std::mem::forget(tag); // keep it for the test's life
            h
        })
    }

    fn blob_conn(&self) -> Connection {
        self.rt.block_on(self.ep.connect(self.victim.clone(), iroh_blobs::protocol::ALPN)).expect("blobs connect")
    }

    /// Push via iroh-blobs; Ok if the push stream finished on our side.
    fn push(&self, conn: &Connection, hash: Hash, ranges: ChunkRangesSeq) -> Result<(), String> {
        let conn = conn.clone();
        self.rt.block_on(async {
            self.store
                .remote()
                .execute_push(conn, PushRequest::new(hash, ranges))
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }
}

async fn exchange(conn: Connection, line: String, secs: u64) -> (Vec<String>, bool, Duration) {
    let t0 = Instant::now();
    let (mut send, recv) = conn.open_bi().await.expect("open_bi");
    send.write_all(line.as_bytes()).await.ok();
    send.write_all(b"\n").await.ok();
    send.finish().ok();
    let mut recv = BufReader::new(recv);
    let mut lines = Vec::new();
    let mut eof = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let mut l = String::new();
        match tokio::time::timeout_at(deadline, recv.read_line(&mut l)).await {
            Ok(Ok(0)) | Ok(Err(_)) => {
                eof = true;
                break;
            }
            Ok(Ok(_)) => lines.push(l.trim_end().to_string()),
            Err(_) => break,
        }
    }
    (lines, eof, t0.elapsed())
}

fn need(hash: &str, collection: bool, seq: u64) -> String {
    json!({"t": "need", "hash": hash, "collection": collection, "seq": seq}).to_string()
}

fn blob_ann(hash: &str, name: &str, size: u64, seq: u64) -> String {
    json!({"t": "blob", "hash": hash, "name": name, "size": size, "seq": seq}).to_string()
}

fn missing_of(lines: &[String]) -> Option<String> {
    lines.iter().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        (v["t"] == "missing").then(|| v["ranges"].as_str().unwrap().to_string())
    })
}

fn root_json() -> String {
    serde_json::to_string(&ChunkRangesSeq::root()).unwrap()
}

/// Victim + attacker (+ optional third honest contact "carol"), paired; the
/// attacker daemon is shut down so its keys are free for raw use.
struct World {
    base: PathBuf,
    v: Daemon,
    carol: Option<Daemon>,
    atk_id_at_v: String,
    carol_id_at_v: Option<String>,
    pv: u16,
    pc: u16,
}

fn world(test: &str, idx: u16, with_carol: bool) -> (World, Atk) {
    let base = base(test);
    let p = ports(idx);
    let mut v = Daemon::spawn(&base.join("v"), p);
    let mut a = Daemon::spawn(&base.join("a"), p + 1);
    let (_, atk_id_at_v) = pair(&mut a, "atk", &mut v, "victim");
    let (carol, carol_id_at_v) = if with_carol {
        let mut c = Daemon::spawn(&base.join("c"), p + 2);
        let (_, cid) = pair(&mut c, "carol", &mut v, "victim");
        (Some(c), Some(cid))
    } else {
        (None, None)
    };
    a.shutdown();
    let atk = Atk::new(&base.join("a"), &base.join("v"), p);
    (World { base, v, carol, atk_id_at_v, carol_id_at_v, pv: p, pc: p + 2 }, atk)
}

impl World {
    fn done(self) {
        self.v.shutdown();
        if let Some(c) = self.carol {
            c.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

// ------------------------------------------------------------------- tests

/// Anti-probe: an announce for an arbitrary hash is answered `End` iff the
/// victim holds that blob complete — no content knowledge needed. Here the
/// victim holds a file it is itself sending to someone else (carol, offline).
#[test]
fn announce_is_a_holding_oracle() {
    let (mut w, mut atk) = world("oracle", 0, true);
    w.carol.take().unwrap().shutdown();
    let secret = rand_bytes(300_000, 1);
    let f = w.base.join("secret.bin");
    std::fs::write(&f, &secret).unwrap();
    let cid = w.carol_id_at_v.clone().unwrap();
    w.v.request("blob/send", json!({"to": cid, "path": f}));
    std::thread::sleep(Duration::from_secs(2));
    // The attacker only knows the hash (computed here from the bytes).
    let h_secret = atk.add(&secret).to_string();
    let h_absent = Hash::new(b"nobody has this").to_string();

    let (held, _, t_held) = atk.ask(&blob_ann(&h_secret, "probe.bin", 1, 900), 40);
    let (absent, _, t_absent) = atk.ask(&blob_ann(&h_absent, "probe2.bin", 1, 901), 40);
    eprintln!("held: {held:?} in {t_held:?}; absent: {absent:?} in {t_absent:?}");
    eprintln!("victim downloads: {:?}", downloads(&w.base.join("v")));
    let saved_foreign = downloads(&w.base.join("v")).contains(&"probe.bin".to_string());
    w.done();
    assert_eq!(
        held.iter().any(|l| l.contains("\"end\"")),
        absent.iter().any(|l| l.contains("\"end\"")),
        "announce reply reveals whether the victim holds an arbitrary hash"
    );
    assert!(!saved_foreign, "victim saved its own outgoing file as if the attacker had sent it");
}

/// Anti-probe: plant a `partial:` record for a hash by push-requesting it
/// with no data; once the victim later gets that blob any other way (here as
/// one file in a folder carol sends), `Need` reports it as present.
#[test]
fn planted_partial_record_leaks_folder_children() {
    let (mut w, mut atk) = world("plant", 1, true);
    let leak = rand_bytes(100_000, 2);
    let other = rand_bytes(50_000, 3);
    let h_leak = Hash::new(&leak);
    let h_ctrl = Hash::new(b"control: never sent to the victim");
    // The attacker holds none of these bytes: request-only pushes.
    let bc = atk.blob_conn();
    for h in [h_leak, h_ctrl] {
        let r = atk.push(&bc, h, ChunkRangesSeq::root());
        eprintln!("push-request {h}: {r:?}");
    }
    std::thread::sleep(Duration::from_secs(1));
    let planted = meta_count(&w.base.join("v"), "partial:%");
    eprintln!("planted partial records: {planted}");

    let dir = w.base.join("folder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("leak.txt"), &leak).unwrap();
    std::fs::write(dir.join("other.txt"), &other).unwrap();
    let v_at_c = {
        let c = w.carol.as_mut().unwrap();
        c.request("contact/list", json!({}))[0]["id"].as_str().unwrap().to_string()
    };
    let c = w.carol.as_mut().unwrap();
    c.request("blob/send", json!({"to": v_at_c, "path": dir}));
    let deadline = Instant::now() + Duration::from_secs(60);
    while downloads(&w.base.join("v")).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
    }
    let xfers = w.carol.as_mut().unwrap().request("transfer/list", json!({}));
    eprintln!("carol transfers: {xfers}");
    eprintln!("victim downloads: {:?}", downloads(&w.base.join("v")));
    std::thread::sleep(Duration::from_secs(4)); // grace + GC

    let (got, _, _) = atk.ask(&need(&h_leak.to_string(), false, 1), 15);
    let (ctrl, _, _) = atk.ask(&need(&h_ctrl.to_string(), false, 2), 15);
    let leak_ranges = missing_of(&got);
    let ctrl_ranges = missing_of(&ctrl);
    let still_pinned = blob_files_bytes(&w.base.join("v"));
    eprintln!("need(leak)={leak_ranges:?} need(ctrl)={ctrl_ranges:?} victim blob bytes on disk={still_pinned}");
    w.done();
    assert_eq!(leak_ranges, ctrl_ranges, "Need reveals the victim received a blob the attacker only named");
}

/// Two announces for the same seq racing each other (a resumed announce
/// while the first one is still waiting on the receiver) save the file twice.
#[test]
fn concurrent_announces_save_twice() {
    let (w, mut atk) = world("race", 2, false);
    let data = rand_bytes(200_000, 4);
    let h = atk.add(&data);
    let bc = atk.blob_conn();
    atk.push(&bc, h, ChunkRangesSeq::root()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let conn = atk.gossip();
    let line = blob_ann(&h.to_string(), "dup.bin", data.len() as u64, 4242);
    let replies = atk.rt.block_on(async {
        let a = tokio::spawn(exchange(conn.clone(), line.clone(), 40));
        let b = tokio::spawn(exchange(conn.clone(), line.clone(), 40));
        (a.await.unwrap().0, b.await.unwrap().0)
    });
    // And one more afterwards (sequential dedupe).
    let (third, _, _) = atk.ask(&line, 40);
    std::thread::sleep(Duration::from_secs(1));
    let got = downloads(&w.base.join("v"));
    eprintln!("replies {replies:?} third {third:?}; victim downloads {got:?}");
    w.done();
    assert_eq!(got, ["dup.bin"], "one transfer (one seq) was saved more than once");
}

/// A contact whose files we reject can still park bytes and records on our
/// disk for 7 days by pushing without ever announcing.
#[test]
fn rejected_contact_parks_partials() {
    let (mut w, atk) = world("park", 3, false);
    let id = w.atk_id_at_v.clone();
    w.v.request("config/setContactFilePolicy", json!({"id": id, "policy": "reject"}));
    let bc = atk.blob_conn();
    let big = rand_bytes(2_000_000, 5);
    let h = atk.add(&big);
    atk.push(&bc, h, ChunkRangesSeq::root()).unwrap();
    for i in 0..200u32 {
        let fake = Hash::new(format!("fake-{i}"));
        let _ = atk.push(&bc, fake, ChunkRangesSeq::root());
    }
    std::thread::sleep(Duration::from_secs(8)); // grace 2s + GC 1s, generous
    let bytes = blob_files_bytes(&w.base.join("v"));
    let records = meta_count(&w.base.join("v"), "partial:%");
    eprintln!("victim keeps {bytes} blob bytes and {records} partial records from a rejected contact");
    w.done();
    assert!(bytes < 100_000 && records == 0, "rejected contact's pushes stay pinned: {bytes} bytes, {records} records");
}

/// Malformed Need/announce lines must not break the victim; it must keep
/// serving the attacker and others.
#[test]
fn malformed_lines_do_not_break_victim() {
    let (mut w, mut atk) = world("malformed", 4, false);
    let cases = [
        need("zzzz", false, 1),
        need("", true, 0),
        r#"{"t":"need","hash":"00","collection":false,"seq":-1}"#.to_string(),
        r#"{"t":"need","hash":"00","collection":"yes","seq":1}"#.to_string(),
        need(&Hash::new(b"x").to_string(), true, u64::MAX),
        blob_ann("not-a-hash", "../../etc/passwd", u64::MAX, u64::MAX),
        json!({"t":"files","hash":"zz","name":"/abs","size":0}).to_string(),
        "x".repeat(2_000_000),
    ];
    for c in &cases {
        let (lines, eof, t) = atk.ask(c, 35);
        eprintln!("{:.60} -> {lines:?} eof={eof} {t:?}", c);
    }
    let (ok, _, _) = atk.ask(&need(&Hash::new(b"y").to_string(), false, 3), 10);
    let alive = w.v.request("identity/get", json!({}));
    eprintln!("after: {ok:?} {alive}");
    let pv = w.pv;
    let _ = (pv, w.pc);
    let got = downloads(&w.base.join("v"));
    w.done();
    assert_eq!(missing_of(&ok), Some(root_json()));
    assert!(got.is_empty(), "malformed announces saved something: {got:?}");
}

/// `Need` for a hash the victim holds from elsewhere, raw and as a
/// collection, must look exactly like `Need` for a hash nobody has, both
/// with and without a prior request-only push.
#[test]
fn need_after_push_request_reveals_nothing() {
    let (mut w, mut atk) = world("needprobe", 5, true);
    w.carol.take().unwrap().shutdown();
    let secret = rand_bytes(300_000, 6);
    let f = w.base.join("held.bin");
    std::fs::write(&f, &secret).unwrap();
    let cid = w.carol_id_at_v.clone().unwrap();
    w.v.request("blob/send", json!({"to": cid, "path": f}));
    std::thread::sleep(Duration::from_secs(2));
    let h_held = Hash::new(&secret);
    let h_none = Hash::new(b"nobody");
    let mut out = Vec::new();
    for pushed in [false, true] {
        if pushed {
            let bc = atk.blob_conn();
            for h in [h_held, h_none] {
                let _ = atk.push(&bc, h, ChunkRangesSeq::root());
                let _ = atk.push(&bc, h, ChunkRangesSeq::all());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        for coll in [false, true] {
            let a = missing_of(&atk.ask(&need(&h_held.to_string(), coll, 10), 15).0);
            let b = missing_of(&atk.ask(&need(&h_none.to_string(), coll, 11), 15).0);
            eprintln!("pushed={pushed} coll={coll}: held={a:?} none={b:?}");
            out.push((a, b));
        }
    }
    w.done();
    for (a, b) in out {
        assert_eq!(a, b, "Need distinguishes a held hash");
    }
}

/// Known-content confirmation: the attacker knows a file's bytes, pushes its
/// first chunks, then asks. If the victim already held it there's no record
/// ("everything"); if not, the reply is "the rest" — so it learns which.
#[test]
#[ignore = "known limit: needs the file's exact bytes; closing it needs per-push byte progress iroh-blobs doesn't report (see the resume design doc)"]
fn partial_push_then_need_confirms_known_file() {
    use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
    let (mut w, mut atk) = world("confirm", 6, true);
    w.carol.take().unwrap().shutdown();
    let held = rand_bytes(300_000, 7);
    let fresh = rand_bytes(300_000, 8);
    let f = w.base.join("held.bin");
    std::fs::write(&f, &held).unwrap();
    let cid = w.carol_id_at_v.clone().unwrap();
    w.v.request("blob/send", json!({"to": cid, "path": f}));
    std::thread::sleep(Duration::from_secs(2));
    let (hh, hf) = (atk.add(&held), atk.add(&fresh));
    let bc = atk.blob_conn();
    let first = ChunkRangesSeq::from_ranges([ChunkRanges::chunks(..64)]);
    for h in [hh, hf] {
        atk.push(&bc, h, first.clone()).unwrap();
    }
    std::thread::sleep(Duration::from_millis(800));
    let a = missing_of(&atk.ask(&need(&hh.to_string(), false, 20), 15).0);
    let b = missing_of(&atk.ask(&need(&hf.to_string(), false, 21), 15).0);
    eprintln!("held-before: {a:?}  not-held-before: {b:?}");
    w.done();
    assert_eq!(a, b, "Need after a partial push tells whether the victim already had the file");
}

/// One push request that never sends its data keeps `pushes_in_flight` > 0,
/// and the GC guard skips every run while it's open: nothing anyone sent or
/// received is ever reclaimed (unbounded disk) for as long as the attacker
/// holds the stream.
#[test]
fn stalled_push_disables_gc() {
    let (mut w, atk) = world("stall", 7, true);
    let bc = atk.blob_conn();
    // Hand-written push request header, then silence.
    let req = PushRequest::new(Hash::new(b"stall"), ChunkRangesSeq::root());
    let body = postcard::to_allocvec(&req).unwrap();
    let mut bytes = vec![8u8]; // RequestType::Push
    let mut n = body.len();
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            bytes.push(b);
            break;
        }
        bytes.push(b | 0x80);
    }
    bytes.extend_from_slice(&body);
    // ADV_NO_STALL=1: control run without the stalled push.
    let stall = std::env::var_os("ADV_NO_STALL").is_none();
    let _held = stall.then(|| atk.rt.block_on(async {
        let (mut s, r) = bc.open_bi().await.unwrap();
        s.write_all(&bytes).await.unwrap();
        (s, r)
    }));
    std::thread::sleep(Duration::from_secs(1));
    // Victim sends carol a file; once done its copy should be collected.
    let f = w.base.join("gc.bin");
    std::fs::write(&f, rand_bytes(500_000, 9)).unwrap();
    let cid = w.carol_id_at_v.clone().unwrap();
    w.v.request("blob/send", json!({"to": cid, "path": f}));
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let l = w.v.request("transfer/list", json!({}));
        if l.as_array().unwrap().iter().any(|t| t["state"] == "done") {
            break;
        }
        assert!(Instant::now() < deadline, "transfer never finished: {l}");
        std::thread::sleep(Duration::from_millis(300));
    }
    std::thread::sleep(Duration::from_secs(20)); // GC every 1s
    let left = blob_files_bytes(&w.base.join("v"));
    eprintln!("victim blob bytes 20s after transfer done, push stalled: {left}");
    w.done();
    assert!(left < 100_000, "GC never ran while a contact held a push open: {left} bytes kept");
}

/// When both sides dial at once, one connection replaces the other, often
/// while the push sent on link-up is still unanswered. The replacement must
/// get the queue too: that push was cut off, not finished.
#[test]
fn a_replaced_link_does_not_stop_later_pushes() {
    // The victim takes a newer connection only if its own key sorts first.
    let (mut w, atk) = (0..20)
        .find_map(|_| {
            let (w, atk) = world("midpush", 8, false);
            if atk.victim.id < atk.ep.id() {
                return Some((w, atk));
            }
            w.done();
            None
        })
        .expect("a victim whose key sorts first");
    w.v.request("msg/send", json!({"to": w.atk_id_at_v, "body": "hello"}));
    let mut held = Vec::new(); // connections and pushes, never closed or acknowledged
    for round in 0..10 {
        let pushed = atk.rt.block_on(async {
            let conn = atk.ep.connect(atk.victim.clone(), b"gossip/0").await.expect("gossip connect");
            let push = async {
                loop {
                    let (mut send, recv) = conn.accept_bi().await.ok()?;
                    let mut recv = BufReader::new(recv);
                    let mut line = String::new();
                    recv.read_line(&mut line).await.ok()?;
                    if line.contains("\"push\"") {
                        return Some((send, recv));
                    }
                    send.write_all(b"{\"t\":\"end\"}\n").await.ok()?;
                    send.finish().ok();
                    recv.read_line(&mut line).await.ok()?;
                }
            };
            let push = tokio::time::timeout(Duration::from_secs(8), push).await.ok().flatten();
            push.map(|p| (conn, p))
        });
        let pushed = pushed.unwrap_or_else(|| panic!("link {round}: the queued message was never pushed"));
        held.push(pushed);
    }
    w.done();
}

/// A sender that missed our `End` announces again; while the first offer is
/// still waiting for an answer, that must not ask the user a second time.
#[test]
fn a_reannounced_offer_is_not_asked_twice() {
    let (mut w, mut atk) = world("reoffer", 9, false);
    w.v.request("config/setFilePolicy", json!({"default": "ask"}));
    let data = rand_bytes(100_000, 21);
    let hash = atk.add(&data);
    let conn = atk.blob_conn();
    atk.push(&conn, hash, ChunkRangesSeq::root()).unwrap();
    let ann = blob_ann(&hash.to_string(), "again.bin", data.len() as u64, 5);
    for _ in 0..2 {
        let (lines, _, _) = atk.ask(&ann, 20);
        assert!(lines.iter().any(|l| l.contains("\"end\"")), "announce not confirmed: {lines:?}");
    }
    w.v.request("status", json!({}));
    let offers = w.v.stash.iter().filter(|m| m["method"] == "file/incoming").count();
    assert_eq!(offers, 1, "asked {offers} times about one file");
    w.done();
}

/// gossip only pushes: a contact who knows the hash of a file we hold (here
/// one on its way to someone else) can't fetch it, or learn that we have it.
#[test]
fn a_contact_cannot_fetch_our_files_by_hash() {
    use iroh_blobs::protocol::{GetManyRequest, GetRequest, ObserveRequest};
    let (mut w, atk) = world("fetch", 10, true);
    w.carol.take().unwrap().shutdown();
    let secret = rand_bytes(300_000, 33);
    let f = w.base.join("secret.bin");
    std::fs::write(&f, &secret).unwrap();
    let cid = w.carol_id_at_v.clone().unwrap();
    w.v.request("blob/send", json!({"to": cid, "path": f}));
    std::thread::sleep(Duration::from_secs(2));
    let h = Hash::new(&secret);
    let limit = Duration::from_secs(5);
    let (got, seen) = atk.rt.block_on(async {
        let remote = atk.store.remote();
        let conn = atk.ep.connect(atk.victim.clone(), iroh_blobs::protocol::ALPN).await.unwrap();
        let many = GetManyRequest::new(vec![h], ChunkRangesSeq::root());
        let _ = tokio::time::timeout(limit, remote.execute_get_many(conn.clone(), many)).await;
        let got_many = atk.store.has(h).await.unwrap();
        let conn = atk.ep.connect(atk.victim.clone(), iroh_blobs::protocol::ALPN).await.unwrap();
        let _ = tokio::time::timeout(limit, remote.execute_get(conn.clone(), GetRequest::blob(h))).await;
        let got_one = atk.store.has(h).await.unwrap();
        let mut watch = std::pin::pin!(remote.observe(conn, ObserveRequest::new(h)));
        let first = tokio::time::timeout(limit, futures_lite::StreamExt::next(&mut watch)).await;
        ((got_many, got_one), matches!(first, Ok(Some(Ok(b))) if !b.is_empty()))
    });
    w.done();
    assert_eq!(got, (false, false), "fetched the file by hash (get_many, get)");
    assert!(!seen, "observing the hash tells them we hold the file");
}
