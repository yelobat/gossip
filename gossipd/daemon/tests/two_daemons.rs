use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gossipd_core::frame::{encode_frame, FrameDecoder};
use serde_json::{json, Value};

const BACKOFF_INITIAL: f64 = 1.0;
const BACKOFF_MULTIPLIER: f64 = 2.0;
const BACKOFF_MAX: f64 = 8.0;
const BACKOFF_JITTER: f64 = 0.2;

struct Daemon {
    child: Option<Child>,
    /// The connection, of a client that only attached.
    stream: Option<TcpStream>,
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

impl Drop for Daemon {
    /// A test that panics mustn't leave its daemon holding ports and dirs.
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
        if let Some(child) = &mut self.child {
            if child.try_wait().ok().flatten().is_none() {
                child.kill().ok();
                child.wait().ok();
            }
        }
    }
}

impl Daemon {
    fn spawn(data_dir: &std::path::Path, port: u16) -> Self {
        Self::spawn_with(data_dir, port, json!({}))
    }

    fn spawn_with(data_dir: &std::path::Path, port: u16, extra_backoff: Value) -> Self {
        Self::spawn_env(data_dir, port, extra_backoff, &[])
    }

    fn spawn_env(
        data_dir: &std::path::Path,
        port: u16,
        extra_backoff: Value,
        envs: &[(&str, &str)],
    ) -> Self {
        Self::spawn_transport(data_dir, port, extra_backoff, envs, json!({}))
    }

    fn spawn_transport(
        data_dir: &std::path::Path,
        port: u16,
        extra_backoff: Value,
        envs: &[(&str, &str)],
        transport: Value,
    ) -> Self {
        std::fs::create_dir_all(data_dir).unwrap();
        let bin = envs.iter().find(|(k, _)| *k == "GOSSIPD_TEST_BIN").map_or(env!("CARGO_BIN_EXE_gossipd"), |(_, v)| v);
        let mut cmd = Command::new(bin);
        // Port 0: let the daemon choose, as it does for a user.
        if port != 0 {
            cmd.env("GOSSIPD_BIND", format!("127.0.0.1:{port}"));
        }
        let mut child = cmd
            .envs(envs.iter().copied())
            .env("GOSSIPD_NO_DISCOVERY", "1")
            // GC every second, so every file leg also proves its blobs stay pinned.
            .env("GOSSIPD_GC_SECS", "1")
            .env("GOSSIPD_PUSH_GRACE_SECS", "2")
            .env("GOSSIPD_CONTROL", data_dir.join("gossip.port"))
            // These tests play the person, also where Claude runs them.
            .env("GOSSIPD_TEST_CLAUDE", std::env::var("CLAUDE_PID").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // GOSSIPD_TEST_STDERR=1 (with RUST_LOG) shows daemon logs when debugging a test.
            .stderr(if std::env::var_os("GOSSIPD_TEST_STDERR").is_some() { Stdio::inherit() } else { Stdio::null() })
            .spawn()
            .expect("spawn gossipd");
        let stdin = child.stdin.take().unwrap();
        let rx = reader(child.stdout.take().unwrap());
        let mut daemon = Self {
            child: Some(child),
            stream: None,
            out: Box::new(stdin),
            rx,
            stash: Vec::new(),
            next_id: 0,
        };
        daemon.init(data_dir, extra_backoff, transport);
        daemon
    }

    fn attach(data_dir: &std::path::Path) -> Self {
        Self::log_in(data_dir, |token| json!({"auth": token}))
    }

    /// A session of an agent that shares the account in `data_dir`.
    fn agent(data_dir: &std::path::Path, name: &str, about: Value) -> Self {
        let mut client = Self::log_in(data_dir, |token| json!({"auth": token, "agent": name}));
        let mut params = json!({"data-dir": data_dir, "display-name": "not the person's name"});
        for (k, v) in about.as_object().unwrap() {
            params[k] = v.clone();
        }
        assert_eq!(client.request("init", params)["agent"], name);
        client
    }

    fn log_in(data_dir: &std::path::Path, login: impl Fn(&str) -> Value) -> Self {
        let control = std::fs::read_to_string(data_dir.join("gossip.port")).unwrap();
        let mut lines = control.lines();
        let port: u16 = lines.next().unwrap().parse().unwrap();
        let token = lines.next().unwrap().to_string();
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let rx = reader(stream.try_clone().unwrap());
        let mut client = Self {
            child: None,
            stream: stream.try_clone().ok(),
            out: Box::new(stream),
            rx,
            stash: Vec::new(),
            next_id: 0,
        };
        client.send_frame(&login(&token));
        client
    }

    fn init(&mut self, data_dir: &std::path::Path, extra_backoff: Value, transport: Value) {
        let mut backoff = json!({
            "initial-seconds": BACKOFF_INITIAL,
            "multiplier": BACKOFF_MULTIPLIER,
            "max-seconds": BACKOFF_MAX,
            "jitter": BACKOFF_JITTER,
        });
        for (k, v) in extra_backoff.as_object().into_iter().flatten() {
            backoff[k] = v.clone();
        }
        let result = self.request("init", json!({"data-dir": data_dir, "backoff": backoff, "transport": transport}));
        assert!(result["node-id"].as_str().unwrap().starts_with("gsp1-"));

        let again = self.request("init", json!({"data-dir": data_dir}));
        assert_eq!(again["node-id"], result["node-id"]);
    }

    fn send_frame(&mut self, payload: &Value) {
        let bytes = encode_frame(payload.to_string().as_bytes());
        self.out.write_all(&bytes).unwrap();
        self.out.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.ask(method, params).unwrap_or_else(|e| panic!("{method} failed: {e}"))
    }

    fn request_err(&mut self, method: &str, params: Value) -> Value {
        self.ask(method, params).expect_err(method)
    }

    fn ask(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send_frame(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self
                .rx
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("no response to {method}"));
            if msg["id"] == json!(id) {
                return if msg["error"].is_null() { Ok(msg["result"].clone()) } else { Err(msg["error"].clone()) };
            }
            self.stash.push(msg);
        }
    }

    fn wait_notification(
        &mut self,
        timeout: Duration,
        pred: impl Fn(&str, &Value) -> bool,
    ) -> Value {
        let matches = |m: &Value| {
            m.get("method")
                .and_then(Value::as_str)
                .is_some_and(|method| pred(method, &m["params"]))
        };
        if let Some(i) = self.stash.iter().position(matches) {
            return self.stash.remove(i)["params"].clone();
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self
                .rx
                .recv_timeout(remaining)
                .expect("timed out waiting for notification");
            if matches(&msg) {
                return msg["params"].clone();
            }
            if msg.get("method").is_some() {
                self.stash.push(msg);
            }
        }
    }

    fn kill(mut self) {
        if let Some(child) = &mut self.child {
            child.kill().ok();
            child.wait().ok();
        }
    }

    fn shutdown(&mut self) {
        self.request("shutdown", json!({}));
        if let Some(child) = &mut self.child {
            child.wait().ok();
        }
    }

    /// The row of `id` in the contact list, once it is as wanted.
    fn wait_row(&mut self, id: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let list = self.request("contact/list", json!({}));
            if let Some(row) = list.as_array().unwrap().iter().find(|r| r["id"] == id && wanted(r)) {
                return row.clone();
            }
            assert!(Instant::now() < deadline, "{id} is never as wanted: {list}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn hears(&mut self, body: &str) -> Value {
        self.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["body"] == body)
    }

    /// Everything it was told so far.
    fn told(&mut self) -> String {
        self.request("status", json!({}));
        json!(self.stash).to_string()
    }

    fn node_id(&mut self) -> String {
        self.request("identity/get", json!({}))["node-id"].as_str().unwrap().to_string()
    }

    fn befriend(&mut self, other: &mut Daemon, my_name: &str, their_name: &str) {
        let mine = self.request("contact/makeTicket", json!({}))["ticket"].clone();
        let theirs = other.request("contact/makeTicket", json!({}))["ticket"].clone();
        self.request("contact/addTicket", json!({"ticket": theirs, "name": their_name}));
        other.request("contact/addTicket", json!({"ticket": mine, "name": my_name}));
    }
}

/// Files the blob store holds outside its db (blobs over the 16 KiB inline
/// limit, plus any sidecar left behind).
fn store_files(data_dir: &std::path::Path) -> usize {
    std::fs::read_dir(data_dir.join("blobs/data")).map(|d| d.count()).unwrap_or(0)
}

fn wait_store_empty(data_dir: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while store_files(data_dir) > 0 {
        assert!(Instant::now() < deadline, "blob store at {} never emptied", data_dir.display());
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn history_bodies(d: &mut Daemon, peer: &str) -> Vec<String> {
    d.request("msg/history", json!({"peer-id": peer, "limit": 100}))
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["body"].as_str().unwrap().to_string())
        .collect()
}

/// What `ours`, an agent, and `peer` said to each other.
fn overheard(d: &mut Daemon, ours: &str, peer: &str) -> Vec<String> {
    let said = d.request("msg/history", json!({"peer-id": peer, "as": ours, "limit": 100}));
    said.as_array().unwrap().iter().map(|m| m["body"].as_str().unwrap().to_string()).collect()
}

#[test]
fn two_daemons_deliver_queue_and_converge() {
    let base = std::env::temp_dir().join(format!("gossipd-it-{}", std::process::id()));
    let (dir_a, dir_b) = (base.join("a"), base.join("b"));
    let _ = std::fs::remove_dir_all(&base);

    let port_a = 20000 + (std::process::id() % 20000) as u16;
    let port_b = port_a + 1;

    let mut a = Daemon::spawn(&dir_a, port_a);
    let mut b = Daemon::spawn(&dir_b, port_b);
    let a_id = a.request("identity/get", json!({}))["node-id"]
        .as_str()
        .unwrap()
        .to_string();
    let b_id = b.request("identity/get", json!({}))["node-id"]
        .as_str()
        .unwrap()
        .to_string();

    let ticket_a = a.request("contact/makeTicket", json!({}))["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let ticket_b = b.request("contact/makeTicket", json!({}))["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let added = a.request(
        "contact/addTicket",
        json!({"ticket": ticket_b, "name": "bob"}),
    );
    assert_eq!(added["id"].as_str().unwrap(), b_id);
    b.request(
        "contact/addTicket",
        json!({"ticket": ticket_a, "name": "alice"}),
    );

    let sent = a.request(
        "msg/send",
        json!({"to": b_id, "kind": "chat", "body": "hello bob"}),
    );
    let m1 = sent["msg-id"].as_str().unwrap().to_string();
    let delivered = a.wait_notification(Duration::from_secs(15), |m, p| {
        m == "msg/delivered" && p["msg-id"] == json!(m1)
    });
    assert_eq!(delivered["to"].as_str().unwrap(), b_id);
    let received = b.wait_notification(Duration::from_secs(15), |m, p| {
        m == "msg/received" && p["body"] == json!("hello bob")
    });
    assert_eq!(received["from"].as_str().unwrap(), a_id);
    assert_eq!(received["from-name"].as_str().unwrap(), "alice");

    b.request("msg/send", json!({"to": a_id, "body": "hi alice"}));
    a.wait_notification(Duration::from_secs(15), |m, p| {
        m == "msg/received" && p["body"] == json!("hi alice")
    });

    b.kill();
    let sent = a.request("msg/send", json!({"to": b_id, "body": "are you there?"}));
    let queued_msg = sent["msg-id"].as_str().unwrap().to_string();
    let mut last_attempts = 0;
    for _ in 0..3 {
        let update = a.wait_notification(Duration::from_secs(45), |m, p| {
            m == "queue/update" && p["msg-id"] == json!(queued_msg)
        });
        let attempts = update["attempts"].as_u64().unwrap();
        assert_eq!(attempts, last_attempts + 1, "attempts must count up");
        last_attempts = attempts;

        let expected =
            (BACKOFF_INITIAL * BACKOFF_MULTIPLIER.powi(attempts as i32 - 1)).min(BACKOFF_MAX);
        let delay = update["delay-seconds"].as_f64().unwrap();
        let (lo, hi) = (
            expected * (1.0 - BACKOFF_JITTER) - 0.01,
            expected * (1.0 + BACKOFF_JITTER) + 0.01,
        );
        assert!(
            (lo..=hi).contains(&delay),
            "attempt {attempts}: delay {delay} outside jittered schedule {lo}..{hi}"
        );
        assert_eq!(update["to-name"].as_str().unwrap(), "bob");
    }

    let mut b = Daemon::spawn(&dir_b, port_b);
    let delivered = a.wait_notification(Duration::from_secs(45), |m, p| {
        m == "msg/delivered" && p["msg-id"] == json!(queued_msg)
    });
    assert_eq!(delivered["to"].as_str().unwrap(), b_id);
    b.wait_notification(Duration::from_secs(20), |m, p| {
        m == "msg/received" && p["body"] == json!("are you there?")
    });

    let expect = ["hello bob", "hi alice", "are you there?"];
    assert_eq!(history_bodies(&mut a, &b_id), expect);
    assert_eq!(history_bodies(&mut b, &a_id), expect);

    let status = a.request("status", json!({}));
    assert_eq!(status["queue"].as_array().unwrap().len(), 0);

    let payload = vec![7u8; 512 * 1024];
    let blob_path = base.join("photo.bin");
    std::fs::write(&blob_path, &payload).unwrap();
    let sent = a.request("blob/send", json!({"to": b_id, "path": blob_path}));
    let transfer_id = sent["transfer-id"].as_str().unwrap().to_string();
    a.wait_notification(Duration::from_secs(30), |m, p| {
        m == "transfer/progress"
            && p["transfer-id"] == json!(transfer_id)
            && p["percent"] == json!(100)
    });
    b.wait_notification(Duration::from_secs(30), |m, p| {
        m == "file/received" && p["name"] == json!("photo.bin")
    });
    let received_file = dir_b.join("downloads").join("photo.bin");
    assert_eq!(std::fs::read(&received_file).unwrap(), payload);
    // Once sent and saved, neither store keeps a copy.
    wait_store_empty(&dir_a);
    wait_store_empty(&dir_b);

    let file_entry = b.wait_notification(Duration::from_secs(20), |m, p| {
        m == "msg/received" && p["kind"] == json!("file")
    });
    assert_eq!(file_entry["body"].as_str().unwrap(), "photo.bin");
    assert!(file_entry["ts"].as_f64().unwrap() > 0.0);
    assert!(history_bodies(&mut a, &b_id).contains(&"photo.bin".to_string()));
    assert!(history_bodies(&mut b, &a_id).contains(&"photo.bin".to_string()));

    let sent_files = a.request("file/list", json!({"peer-id": b_id}));
    let sent_files = sent_files.as_array().unwrap();
    assert_eq!(sent_files.len(), 1);
    assert_eq!(sent_files[0]["direction"], json!("sent"));
    assert_eq!(sent_files[0]["name"], json!("photo.bin"));
    assert_eq!(sent_files[0]["path"], json!(blob_path.to_string_lossy()));
    assert_eq!(sent_files[0]["size"], json!(payload.len()));
    let recv_files = b.request("file/list", json!({"peer-id": a_id}));
    let recv_files = recv_files.as_array().unwrap();
    assert_eq!(recv_files.len(), 1);
    assert_eq!(recv_files[0]["direction"], json!("received"));
    assert_eq!(recv_files[0]["path"], json!(received_file.to_string_lossy()));
    assert_eq!(recv_files[0]["size"], json!(payload.len()));
    assert!(a.request("file/list", json!({"peer-id": "nobody"})).as_array().unwrap().is_empty());

    // A bad path is refused up front, without logging a phantom file message.
    a.request_err("blob/send", json!({"to": b_id, "path": base.join("nope.bin")}));
    assert_eq!(a.request("file/list", json!({"peer-id": b_id})).as_array().unwrap().len(), 1);

    // A folder plus a same-named file go as one batch; nothing is overwritten.
    let album = base.join("album");
    std::fs::create_dir_all(album.join("deep")).unwrap();
    std::fs::write(album.join("deep/note.txt"), b"nested").unwrap();
    std::fs::write(album.join("top.txt"), b"top").unwrap();
    let sent = a.request("blob/send", json!({"to": b_id, "paths": [album, blob_path]}));
    assert_eq!(sent["name"], json!("album/, photo.bin (3 files)"));
    let got = b.wait_notification(Duration::from_secs(30), |m, p| {
        m == "file/received" && p["name"] == sent["name"]
    });
    let downloads = dir_b.join("downloads");
    assert_eq!(std::fs::read(downloads.join("album/deep/note.txt")).unwrap(), b"nested");
    assert_eq!(std::fs::read(downloads.join("album/top.txt")).unwrap(), b"top");
    assert_eq!(std::fs::read(downloads.join("photo (1).bin")).unwrap(), payload);
    assert_eq!(std::fs::read(&received_file).unwrap(), payload);
    assert_eq!(got["paths"].as_array().unwrap().len(), 2);

    // An offer waiting on the user survives GC runs, then is reclaimed.
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let asked = base.join("asked.bin");
    std::fs::write(&asked, vec![9u8; 256 * 1024]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": asked}));
    let offer = b.wait_notification(Duration::from_secs(30), |m, p| {
        m == "file/incoming" && p["name"] == json!("asked.bin")
    });
    std::thread::sleep(Duration::from_secs(3));
    assert!(store_files(&dir_b) > 0, "GC ate a file still waiting for an answer");
    b.request("file/respond", json!({"id": offer["id"], "accept": true}));
    b.wait_notification(Duration::from_secs(30), |m, p| {
        m == "file/received" && p["name"] == json!("asked.bin")
    });
    assert_eq!(std::fs::read(downloads.join("asked.bin")).unwrap(), vec![9u8; 256 * 1024]);
    wait_store_empty(&dir_a);
    wait_store_empty(&dir_b);
    b.request("config/setFilePolicy", json!({"default": "accept"}));

    // Each received message points at its own copy, not the newest same-named one.
    let recv = b.request("file/list", json!({"peer-id": a_id}));
    let recv: Vec<_> = recv.as_array().unwrap().iter().map(|f| f["paths"].clone()).collect();
    assert_eq!(recv[0], json!([received_file.to_string_lossy()]));
    assert_eq!(
        recv[1],
        json!([downloads.join("album").to_string_lossy(), downloads.join("photo (1).bin").to_string_lossy()])
    );

    // A file sent while the peer is down waits and arrives after it returns.
    b.shutdown();
    let later = base.join("later.txt");
    std::fs::write(&later, b"patience").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while a.request("status", json!({}))["contacts"][0]["online"] != json!(false) {
        assert!(Instant::now() < deadline, "a never noticed b went offline");
        std::thread::sleep(Duration::from_millis(250));
    }
    let sent = a.request("blob/send", json!({"to": b_id, "path": later}));
    assert_eq!(sent["status"], json!("waiting"));
    a.wait_notification(Duration::from_secs(20), |m, p| {
        m == "transfer/update" && p["id"] == sent["transfer-id"] && p["state"] == json!("waiting")
    });
    let mut b = Daemon::spawn(&dir_b, port_b);
    b.wait_notification(Duration::from_secs(90), |m, p| {
        m == "file/received" && p["name"] == json!("later.txt")
    });
    assert_eq!(std::fs::read(downloads.join("later.txt")).unwrap(), b"patience");

    // Every outgoing send is listed with recipient, size, and final state.
    a.wait_notification(Duration::from_secs(30), |m, p| {
        m == "transfer/update" && p["id"] == sent["transfer-id"] && p["state"] == json!("done")
    });
    let transfers = a.request("transfer/list", json!({}));
    let transfers = transfers.as_array().unwrap();
    let names: Vec<_> = transfers.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["photo.bin", "album/, photo.bin (3 files)", "asked.bin", "later.txt"]);
    for t in transfers {
        assert_eq!(t["to"], json!(b_id));
        assert_eq!(t["state"], json!("done"), "{t}");
        assert_eq!(t["sent"], t["size"]);
    }
    assert_eq!(transfers[1]["files"], json!(3));
    assert_eq!(transfers[1]["size"], json!(payload.len() + 6 + 3));
    wait_store_empty(&dir_a);
    wait_store_empty(&dir_b);

    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

fn doc_text(d: &mut Daemon, id: &str) -> String {
    let r = d.request("doc/attach", json!({"id": id}));
    r["text"].as_str().unwrap().to_string()
}

fn apply(buf: &mut String, ops: &[Value]) {
    let ops: Vec<gossipd_core::doc::Op> = serde_json::from_value(json!(ops)).unwrap();
    gossipd_core::doc::apply_ops(buf, &ops).unwrap();
}

fn sync(d: &mut Daemon, id: &str, ops: Value, buf: &mut String) -> Value {
    apply(buf, ops.as_array().unwrap());
    let r = d.request("doc/sync", json!({"id": id, "ops": ops, "cursor": 0}));
    apply(buf, r["ops"].as_array().unwrap());
    assert_eq!(buf.chars().count(), r["size"].as_u64().unwrap() as usize);
    r
}

fn settle(d: &mut Daemon, id: &str, buf: &mut String, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while buf != want {
        assert!(Instant::now() < deadline, "buffer never settled: {buf:?} != {want:?}");
        std::thread::sleep(Duration::from_millis(200));
        sync(d, id, json!([]), buf);
    }
}

#[test]
fn shared_doc_survives_disconnects_and_restarts() {
    let base = std::env::temp_dir().join(format!("gossipd-doc-{}", std::process::id()));
    let (dir_a, dir_b) = (base.join("a"), base.join("b"));
    let _ = std::fs::remove_dir_all(&base);
    let port_a = 20000 + ((std::process::id() + 7) % 20000) as u16;
    let port_b = port_a + 1;

    let mut a = Daemon::spawn(&dir_a, port_a);
    let mut b = Daemon::spawn(&dir_b, port_b);
    let a_id = a.request("identity/get", json!({}))["node-id"].as_str().unwrap().to_string();
    let b_id = b.request("identity/get", json!({}))["node-id"].as_str().unwrap().to_string();
    let ticket_a = a.request("contact/makeTicket", json!({}))["ticket"].as_str().unwrap().to_string();
    let ticket_b = b.request("contact/makeTicket", json!({}))["ticket"].as_str().unwrap().to_string();
    a.request("contact/addTicket", json!({"ticket": ticket_b, "name": "bob"}));
    b.request("contact/addTicket", json!({"ticket": ticket_a, "name": "alice"}));

    let doc = a.request("doc/create", json!({"name": "notes.org"}))["id"].as_str().unwrap().to_string();
    let mut buf_a = doc_text(&mut a, &doc);
    assert_eq!(buf_a, "");
    sync(&mut a, &doc, json!([[0, 0, "* Plan\n"]]), &mut buf_a);
    a.request("doc/invite", json!({"id": doc, "to": [b_id]}));
    let invited = b.wait_notification(Duration::from_secs(15), |m, p| {
        m == "doc/invited" && p["id"] == json!(doc)
    });
    assert_eq!(invited["from"].as_str().unwrap(), a_id);
    assert_eq!(invited["name"].as_str().unwrap(), "notes.org");
    let listed = b.request("doc/list", json!({}));
    assert_eq!(listed[0]["state"], json!("invited"));

    b.request("doc/join", json!({"id": doc}));
    let mut buf_b = doc_text(&mut b, &doc);
    settle(&mut b, &doc, &mut buf_b, "* Plan\n");
    b.wait_notification(Duration::from_secs(5), |m, p| m == "doc/dirty" && p["id"] == json!(doc));

    sync(&mut a, &doc, json!([[7, 0, "- alice ★\n"]]), &mut buf_a);
    sync(&mut b, &doc, json!([[0, 0, "# bob\n"]]), &mut buf_b);
    let want = "# bob\n* Plan\n- alice ★\n";
    settle(&mut a, &doc, &mut buf_a, want);
    settle(&mut b, &doc, &mut buf_b, want);

    let deadline = Instant::now() + Duration::from_secs(10);
    let peers = loop {
        sync(&mut a, &doc, json!([]), &mut buf_a);
        std::thread::sleep(Duration::from_millis(200));
        let r = sync(&mut b, &doc, json!([]), &mut buf_b);
        let peers = r["peers"].as_array().unwrap().clone();
        if peers.first().is_some_and(|p| p["pos"] == json!(0)) || Instant::now() > deadline {
            break peers;
        }
    };
    assert_eq!(peers.len(), 1, "B should see A's cursor");
    assert_eq!(peers[0]["name"], json!("alice"));
    assert_eq!(peers[0]["pos"], json!(0));

    b.kill();
    sync(&mut a, &doc, json!([[want.chars().count(), 0, "- while b was gone\n"]]), &mut buf_a);
    let mut b = Daemon::spawn(&dir_b, port_b);
    let mut buf_b = doc_text(&mut b, &doc);
    assert_eq!(buf_b, want, "B must restore its persisted copy before any link");
    sync(&mut b, &doc, json!([[0, 0, "# offline edit\n"]]), &mut buf_b);
    let want2 = "# offline edit\n# bob\n* Plan\n- alice ★\n- while b was gone\n";
    settle(&mut a, &doc, &mut buf_a, want2);
    settle(&mut b, &doc, &mut buf_b, want2);

    a.shutdown();
    let mut a = Daemon::spawn(&dir_a, port_a);
    let mut buf_a = doc_text(&mut a, &doc);
    settle(&mut a, &doc, &mut buf_a, want2);

    let err = b.request_err("doc/sync", json!({"id": doc, "ops": [[9999, 0, "x"]]}));
    assert!(err["message"].as_str().unwrap().contains("past end"), "{err}");
    let err = b.request_err("doc/sync", json!({"id": doc, "ops": []}));
    assert_eq!(err["message"], json!("not attached"));
    let mut buf_b = doc_text(&mut b, &doc);
    assert_eq!(buf_b, want2);
    sync(&mut b, &doc, json!([]), &mut buf_b);

    let listed = a.request("doc/list", json!({}));
    assert_eq!(listed[0]["members"][0]["name"], json!("bob"));
    b.request("doc/leave", json!({"id": doc}));
    assert!(b.request("doc/list", json!({})).as_array().unwrap().is_empty());

    let body = json!({"id": doc, "name": "pwned"}).to_string();
    b.request("msg/send", json!({"to": a_id, "kind": "doc-invite", "body": body}));
    a.wait_notification(Duration::from_secs(15), |m, p| {
        m == "msg/received" && p["kind"] == json!("doc-invite")
    });
    let listed = a.request("doc/list", json!({}));
    assert_eq!(listed[0]["name"], json!("notes.org"));
    assert!(listed[0]["inviter"].is_null(), "{listed}");

    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}


fn doc_update_rows(data_dir: &std::path::Path, doc: &str) -> i64 {
    let conn = rusqlite::Connection::open(data_dir.join("gossip.db")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM doc_updates WHERE doc_id=?1",
        [doc],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn shared_doc_multi_client_three_members_and_link_drops() {
    let base = std::env::temp_dir().join(format!("gossipd-doc3-{}", std::process::id()));
    let dirs: Vec<_> = ["a", "b", "c"].iter().map(|d| base.join(d)).collect();
    let _ = std::fs::remove_dir_all(&base);
    let port = 20000 + ((std::process::id() + 13) % 20000) as u16;
    let backoff = json!({"max-attempts": 2, "initial-seconds": 0.3, "max-seconds": 1.0});

    let mut a = Daemon::spawn_with(&dirs[0], port, backoff.clone());
    let mut b = Daemon::spawn_with(&dirs[1], port + 1, backoff.clone());
    let mut c = Daemon::spawn_with(&dirs[2], port + 2, backoff.clone());
    let (b_id, c_id) = (b.node_id(), c.node_id());
    a.befriend(&mut b, "alice", "bob");
    a.befriend(&mut c, "alice", "carol");
    b.befriend(&mut c, "bob", "carol");

    let doc = a.request("doc/create", json!({"name": "team.org"}))["id"].as_str().unwrap().to_string();
    let mut buf_a = doc_text(&mut a, &doc);
    sync(&mut a, &doc, json!([[0, 0, "# team\n"]]), &mut buf_a);
    a.request("doc/invite", json!({"id": doc, "to": [b_id, c_id]}));
    for d in [&mut b, &mut c] {
        d.wait_notification(Duration::from_secs(15), |m, p| m == "doc/invited" && p["id"] == json!(doc));
        d.request("doc/join", json!({"id": doc}));
    }
    let mut buf_b = doc_text(&mut b, &doc);
    let mut buf_c = doc_text(&mut c, &doc);
    settle(&mut b, &doc, &mut buf_b, "# team\n");
    settle(&mut c, &doc, &mut buf_c, "# team\n");

    let mut a2 = Daemon::attach(&dirs[0]);
    let mut buf_a2 = doc_text(&mut a2, &doc);
    assert_eq!(buf_a2, "# team\n");
    sync(&mut a2, &doc, json!([[7, 0, "- from client two\n"]]), &mut buf_a2);
    a.wait_notification(Duration::from_secs(5), |m, p| m == "doc/dirty" && p["id"] == json!(doc));
    let want = "# team\n- from client two\n";
    settle(&mut a, &doc, &mut buf_a, want);
    settle(&mut b, &doc, &mut buf_b, want);
    settle(&mut c, &doc, &mut buf_c, want);
    sync(&mut a, &doc, json!([[0, 0, "! "]]), &mut buf_a);
    a2.wait_notification(Duration::from_secs(5), |m, p| m == "doc/dirty" && p["id"] == json!(doc));
    let want = "! # team\n- from client two\n";
    settle(&mut a2, &doc, &mut buf_a2, want);
    settle(&mut b, &doc, &mut buf_b, want);
    settle(&mut c, &doc, &mut buf_c, want);

    a.kill();
    drop(a2);
    let n = want.chars().count();
    sync(&mut b, &doc, json!([[n, 0, "- bob without alice\n"]]), &mut buf_b);
    let want = format!("{want}- bob without alice\n");
    settle(&mut c, &doc, &mut buf_c, &want);
    sync(&mut c, &doc, json!([[0, 0, "carol: "]]), &mut buf_c);
    let want = format!("carol: {want}");
    settle(&mut b, &doc, &mut buf_b, &want);

    let r = b.request("peer/disconnect", json!({"id": c_id}));
    assert_eq!(r["disconnected"], json!(true));
    b.wait_notification(Duration::from_secs(5), |m, p| {
        m == "peer/presence" && p["peer-id"] == json!(c_id) && p["online"] == json!(false)
    });
    std::thread::sleep(Duration::from_secs(4));
    let n = want.chars().count();
    sync(&mut c, &doc, json!([[n, 0, "- after the drop\n"]]), &mut buf_c);
    let want = format!("{want}- after the drop\n");
    settle(&mut b, &doc, &mut buf_b, &want);
    let no_pause = b.stash.iter().all(|m| {
        !(m["method"] == json!("log")
            && m["params"]["message"].as_str().unwrap_or("").contains("paused delivery"))
    });
    assert!(no_pause, "doc peers must not give up: {:?}", b.stash);

    for i in 0..520 {
        let n = buf_c.chars().count();
        sync(&mut c, &doc, json!([[n, 0, format!("{}", i % 10)]]), &mut buf_c);
    }
    assert!(doc_update_rows(&dirs[2], &doc) < 500, "compaction did not run");
    let want_c = buf_c.clone();
    c.shutdown();
    let mut c = Daemon::spawn_with(&dirs[2], port + 2, backoff.clone());
    assert_eq!(doc_text(&mut c, &doc), want_c);
    settle(&mut b, &doc, &mut buf_b, &want_c);

    let mut a = Daemon::spawn_with(&dirs[0], port, backoff);
    let mut buf_a = doc_text(&mut a, &doc);
    settle(&mut a, &doc, &mut buf_a, &want_c);

    a.shutdown();
    b.shutdown();
    c.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Emacs' jsonrpc-shutdown SIGKILLs the daemon 0.3s after the shutdown
/// reply, so all closing work (peer links, blob store) must be done before
/// the reply, even when a peer vanished and can't acknowledge our close.
#[test]
fn shutdown_exits_right_after_its_reply_even_when_a_peer_vanished() {
    let base = std::env::temp_dir().join(format!("gossipd-it-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let port = 23000 + (std::process::id() % 15000) as u16;
    let mut a = Daemon::spawn(&base.join("a"), port);
    let mut b = Daemon::spawn(&base.join("b"), port + 1);
    let tb = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    let ta = a.request("contact/makeTicket", json!({}))["ticket"].clone();
    let b_id = a.request("contact/addTicket", json!({"ticket": tb, "name": "b"}))["id"].clone();
    b.request("contact/addTicket", json!({"ticket": ta, "name": "a"}));
    a.request("msg/send", json!({"to": b_id, "kind": "chat", "body": "hi"}));
    b.wait_notification(Duration::from_secs(30), |m, p| m == "msg/received" && p["body"] == "hi");
    // A recent transfer leaves work for the blob store's shutdown.
    let f = base.join("blob.bin");
    std::fs::write(&f, vec![5u8; 3 * 1024 * 1024]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    b.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    // The peer vanishes without closing its links (crash, SIGKILL, network
    // gone), so a graceful close of ours can't be acknowledged.
    let bc = b.child.as_mut().unwrap();
    bc.kill().unwrap();
    bc.wait().unwrap();

    a.request("shutdown", json!({}));
    let replied = Instant::now();
    let child = a.child.as_mut().unwrap();
    while child.try_wait().unwrap().is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let gap = replied.elapsed();
    eprintln!("reply-to-exit gap: {gap:?}");
    // Under a third of Emacs' 0.3s, leaving it room to notice the exit.
    assert!(gap < Duration::from_millis(100), "daemon exited {gap:?} after replying to shutdown");
    let _ = std::fs::remove_dir_all(&base);
}

// ---------------------------------------------------------------- resume

/// Two paired daemons in `<tmp>/gossipd-resume-<test>-<pid>`; returns
/// (base, a, b, b_id, port_a, port_b).
fn resume_pair(test: &str, envs: &[(&str, &str)]) -> (std::path::PathBuf, Daemon, Daemon, String, u16, u16) {
    let base = std::env::temp_dir().join(format!("gossipd-resume-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let name_hash = test.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let port = 24000 + (std::process::id().wrapping_add(name_hash.wrapping_mul(2)) % 16000) as u16;
    let mut a = Daemon::spawn_env(&base.join("a"), port, json!({}), envs);
    let mut b = Daemon::spawn_env(&base.join("b"), port + 1, json!({}), envs);
    let tb = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    let ta = a.request("contact/makeTicket", json!({}))["ticket"].clone();
    let b_id = a.request("contact/addTicket", json!({"ticket": tb, "name": "b"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    b.request("contact/addTicket", json!({"ticket": ta, "name": "a"}));
    (base, a, b, b_id, port, port + 1)
}

fn wait_offline(a: &mut Daemon, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let contacts = a.request("contact/list", json!({}));
        if contacts.as_array().unwrap().iter().any(|c| c["id"] == id && c["online"] == false) {
            return;
        }
        assert!(Instant::now() < deadline, "peer never went offline");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn wait_transfer_state(d: &mut Daemon, name: &str, state: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let list = d.request("transfer/list", json!({}));
        if let Some(t) = list.as_array().unwrap().iter().find(|t| t["name"] == name && t["state"] == state) {
            return t.clone();
        }
        assert!(Instant::now() < deadline, "transfer {name} never reached {state}: {list}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn downloads(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.join("downloads"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn pending_transfer_survives_a_sender_restart() {
    let (base, mut a, mut b, b_id, pa, pb) = resume_pair("srestart", &[]);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let payload = vec![3u8; 400_000];
    let f = base.join("f.bin");
    std::fs::write(&f, &payload).unwrap();
    assert_eq!(a.request("blob/send", json!({"to": b_id, "path": f}))["status"], "waiting");
    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    let mut b = Daemon::spawn(&base.join("b"), pb);
    b.wait_notification(Duration::from_secs(90), |m, p| m == "file/received" && p["name"] == "f.bin");
    assert_eq!(std::fs::read(base.join("b/downloads/f.bin")).unwrap(), payload);
    wait_transfer_state(&mut a, "f.bin", "done", 30);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn resumed_transfer_survives_source_deletion() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("srcgone", &[]);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let f = base.join("gone.bin");
    std::fs::write(&f, &payload).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    wait_transfer_state(&mut a, "gone.bin", "waiting", 20);
    std::fs::remove_file(&f).unwrap();
    let mut b = Daemon::spawn(&base.join("b"), pb);
    b.wait_notification(Duration::from_secs(90), |m, p| m == "file/received" && p["name"] == "gone.bin");
    assert_eq!(std::fs::read(base.join("b/downloads/gone.bin")).unwrap(), payload);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn same_file_twice_both_arrive() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("twice", &[]);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let f = base.join("twice.bin");
    std::fs::write(&f, vec![9u8; 200_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    a.request("blob/send", json!({"to": b_id, "path": f}));
    let mut b = Daemon::spawn(&base.join("b"), pb);
    for _ in 0..2 {
        b.wait_notification(Duration::from_secs(90), |m, p| m == "file/received" && p["name"] == "twice.bin");
    }
    assert_eq!(downloads(&base.join("b")), ["twice (1).bin", "twice.bin"]);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn pending_transfer_gives_up_after_ttl_and_frees_its_copy() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("ttl", &[("GOSSIPD_TRANSFER_TTL_SECS", "3")]);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let f = base.join("late.bin");
    std::fs::write(&f, vec![1u8; 300_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    let failed = a.wait_notification(Duration::from_secs(20), |m, p| m == "transfer/failed" && p["name"] == "late.bin");
    assert!(failed["error"].as_str().unwrap().contains("gave up"), "{failed}");
    wait_store_empty(&base.join("a"));
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn resumed_transfer_already_saved_is_not_saved_twice() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("dedupe", &[]);
    let f = base.join("once.bin");
    std::fs::write(&f, vec![4u8; 250_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    b.wait_notification(Duration::from_secs(60), |m, p| m == "file/received" && p["name"] == "once.bin");
    wait_transfer_state(&mut a, "once.bin", "done", 30);
    a.shutdown();
    // As if a crashed after b saved it but before it heard b's confirmation.
    let conn = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    let changed = conn.execute("UPDATE transfers SET state='waiting' WHERE name='once.bin'", []).unwrap();
    assert_eq!(changed, 1, "the transfer should be a persisted row");
    drop(conn);
    let mut a = Daemon::spawn(&base.join("a"), pa);
    wait_transfer_state(&mut a, "once.bin", "done", 30);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(downloads(&base.join("b")), ["once.bin"]);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn sending_a_file_drops_any_ownership_record_for_it() {
    // A contact could push-request a hash (planting a partial record it owns)
    // and later ask what we have once we import that same file ourselves.
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("planted", &[]);
    let f = base.join("mine.bin");
    std::fs::write(&f, vec![6u8; 120_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    wait_transfer_state(&mut a, "mine.bin", "done", 30);
    a.shutdown();
    let conn = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    let hash: String = conn.query_row("SELECT hash FROM transfers LIMIT 1", [], |r| r.get(0)).unwrap();
    let key = format!("partial:{hash}");
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)",
        [key.as_str(), r#"{"peer":"gsp1-someone","started":9999999999}"#],
    )
    .unwrap();
    drop(conn);
    let mut a = Daemon::spawn(&base.join("a"), pa);
    a.request("blob/send", json!({"to": b_id, "path": f}));
    std::thread::sleep(Duration::from_secs(1));
    a.shutdown();
    let conn = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    let left: i64 = conn.query_row("SELECT COUNT(*) FROM meta WHERE key=?1", [key.as_str()], |r| r.get(0)).unwrap();
    assert_eq!(left, 0, "the planted ownership record survived our own import");
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Insert a row as a sender left it if it crashed mid-import: chat entry and
/// source paths recorded, transfer row still `preparing` (no hash yet).
fn plant_preparing_row(dir: &std::path::Path, contact: &str, seq: u64, name: &str, path: &std::path::Path, started: f64) {
    let conn = rusqlite::Connection::open(dir.join("gossip.db")).unwrap();
    conn.execute(
        "INSERT INTO transfers (id, contact_id, name, files, size, hash, collection, seq, started, state, error)
         VALUES (?1, ?2, ?3, 1, 0, '', 0, ?4, ?5, 'preparing', NULL)",
        rusqlite::params![format!("tplanted{seq}"), contact, name, seq as i64, started],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)",
        [format!("file:sent:{contact}:{seq}"), path.to_string_lossy().into_owned()],
    )
    .unwrap();
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

#[test]
fn transfer_interrupted_while_preparing_is_finished_after_restart() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("preparing", &[]);
    a.shutdown();
    let f = base.join("prep.bin");
    std::fs::write(&f, vec![8u8; 150_000]).unwrap();
    plant_preparing_row(&base.join("a"), &b_id, 77, "prep.bin", &f, now_secs());
    let mut a = Daemon::spawn(&base.join("a"), pa);
    b.wait_notification(Duration::from_secs(60), |m, p| m == "file/received" && p["name"] == "prep.bin");
    assert_eq!(std::fs::read(base.join("b/downloads/prep.bin")).unwrap(), vec![8u8; 150_000]);
    wait_transfer_state(&mut a, "prep.bin", "done", 30);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn transfer_interrupted_while_preparing_fails_visibly_if_its_source_is_gone() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("prepgone", &[]);
    a.shutdown();
    plant_preparing_row(&base.join("a"), &b_id, 78, "gone.bin", &base.join("does-not-exist.bin"), now_secs());
    let mut a = Daemon::spawn(&base.join("a"), pa);
    let t = wait_transfer_state(&mut a, "gone.bin", "failed", 30);
    assert!(t["error"].as_str().is_some(), "{t}");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn interrupted_import_leftovers_are_removed_on_start() {
    let (base, mut a, mut b, _, pa, _) = resume_pair("tempjunk", &[]);
    a.shutdown();
    let junk = base.join("a/blobs/temp/leftover.temp");
    std::fs::create_dir_all(junk.parent().unwrap()).unwrap();
    std::fs::write(&junk, vec![0u8; 50_000]).unwrap();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    assert!(!junk.exists(), "an interrupted import's temp file survived a restart");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn transfer_started_in_the_future_still_gives_up() {
    let envs = [("GOSSIPD_TRANSFER_TTL_SECS", "3")];
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("future", &envs);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let f = base.join("future.bin");
    std::fs::write(&f, vec![2u8; 100_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    wait_transfer_state(&mut a, "future.bin", "waiting", 20);
    a.shutdown();
    let conn = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    conn.execute("UPDATE transfers SET started = started + 315360000", []).unwrap(); // +10 years
    drop(conn);
    let mut a = Daemon::spawn_env(&base.join("a"), pa, json!({}), &envs);
    let t = wait_transfer_state(&mut a, "future.bin", "failed", 30);
    assert!(t["error"].as_str().unwrap().contains("gave up"), "{t}");
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn half_finished_save_is_cleaned_up_on_start() {
    // As if the receiver crashed while exporting: it recorded what it was
    // creating, and a truncated file sits in downloads.
    let (base, mut a, mut b, _, _, pb) = resume_pair("halfsave", &[]);
    b.shutdown();
    let stray = base.join("b/downloads/half.bin");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(&stray, b"trunc").unwrap();
    // What older versions wrote could name two places where there was one,
    // as whoever sent the file chose its name.
    let mine = base.join("Documents");
    std::fs::create_dir_all(&mine).unwrap();
    let conn = rusqlite::Connection::open(base.join("b/gossip.db")).unwrap();
    for (key, record) in [("exporting:x", json!([stray]).to_string()), ("exporting:y", format!("{}\n{}", stray.display(), mine.display()))] {
        conn.execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", [key, &record]).unwrap();
    }
    drop(conn);
    let mut b = Daemon::spawn(&base.join("b"), pb);
    assert!(!stray.exists(), "a half-written save survived the restart");
    assert!(mine.exists(), "a folder that was never ours is gone");
    let conn = rusqlite::Connection::open(base.join("b/gossip.db")).unwrap();
    let left: i64 = conn.query_row("SELECT COUNT(*) FROM meta WHERE key LIKE 'exporting:%'", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    drop(conn);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

// ---------------------------------------------------------- delivery bugs

/// A restored backup doesn't know what was sent after it was taken. Reusing
/// those message numbers would make the peer drop the new messages as
/// duplicates and acknowledge them all the same.
#[test]
fn messages_sent_after_restoring_an_old_backup_arrive() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("restore", &[]);
    let backup = base.join("backup.gossip");
    let restored = base.join("a-restored");
    let arrives = |a: &mut Daemon, b: &mut Daemon, body: &str| {
        a.request("msg/send", json!({"to": b_id, "body": body}));
        b.wait_notification(Duration::from_secs(30), |m, p| m == "msg/received" && p["body"] == body);
    };
    arrives(&mut a, &mut b, "before the backup");
    a.request("session/approving", json!({"on": true}));
    a.request("profile/export", json!({"path": backup}));
    arrives(&mut a, &mut b, "lost 1");
    arrives(&mut a, &mut b, "lost 2");
    a.request("profile/import", json!({"path": backup, "data-dir": restored}));
    a.shutdown();

    let mut a = Daemon::spawn(&restored, pa);
    // That was switched on for the computer it came from.
    assert_eq!(a.request("session/approving", json!({})), json!({"on": false}));
    for body in ["after 1", "after 2", "after 3"] {
        arrives(&mut a, &mut b, body);
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A contact behind NAT can reach us but we can't dial them, so after we
/// restart only they can bring the link back, even with nothing to send.
#[test]
fn a_contact_we_cannot_dial_reconnects_after_we_restart() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("redial", &[]);
    // b moves to a port a's record of it doesn't have.
    b.shutdown();
    wait_offline(&mut a, &b_id);
    let mut b = Daemon::spawn(&base.join("b"), 0);
    a.request("msg/send", json!({"to": b_id, "body": "linked"}));
    b.wait_notification(Duration::from_secs(30), |m, p| m == "msg/received" && p["body"] == "linked");

    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    a.request("msg/send", json!({"to": b_id, "body": "after the restart"}));
    b.wait_notification(Duration::from_secs(40), |m, p| {
        m == "msg/received" && p["body"] == "after the restart"
    });
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// The sender is told the file arrived once we hold it, so an offer nobody
/// has answered yet must outlive a crash (of us, right after saying so).
#[test]
fn unanswered_file_offers_survive_a_receiver_crash() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("offers", &[]);
    let dir_b = base.join("b");
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let (file, folder) = (base.join("f.bin"), base.join("folder"));
    std::fs::write(&file, vec![9u8; 400_000]).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("inner.bin"), vec![8u8; 300_000]).unwrap();
    let names = ["f.bin", "folder/ (1 file)"];
    for path in [&file, &folder] {
        a.request("blob/send", json!({"to": b_id, "path": path}));
    }
    for name in names {
        wait_transfer_state(&mut a, name, "done", 60);
    }
    b.kill();

    let offer = |d: &mut Daemon, name: &str| {
        d.wait_notification(Duration::from_secs(5), |m, p| m == "file/incoming" && p["name"] == name)
    };
    let mut b = Daemon::spawn(&dir_b, pb);
    let offers = names.map(|name| offer(&mut b, name));
    // A client that attaches later is asked too.
    let mut late = Daemon::attach(&dir_b);
    late.request("init", json!({"data-dir": dir_b}));
    for (name, o) in names.iter().zip(&offers) {
        assert_eq!(&offer(&mut late, name), o);
    }
    std::thread::sleep(Duration::from_secs(3)); // GC runs every second
    for o in &offers {
        b.request("file/respond", json!({"id": o["id"], "accept": true}));
        b.wait_notification(Duration::from_secs(20), |m, p| m == "file/received" && p["name"] == o["name"]);
    }
    assert_eq!(std::fs::read(dir_b.join("downloads/f.bin")).unwrap(), vec![9u8; 400_000]);
    assert_eq!(std::fs::read(dir_b.join("downloads/folder/inner.bin")).unwrap(), vec![8u8; 300_000]);
    b.request_err("file/respond", json!({"id": offers[0]["id"], "accept": true}));
    wait_store_empty(&dir_b);
    b.shutdown();

    let mut b = Daemon::spawn(&dir_b, pb);
    assert!(b.stash.iter().all(|m| m["method"] != "file/incoming"), "answered offers came back: {:?}", b.stash);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Offers are kept on disk, so ones nobody ever answers must not pile up.
#[test]
fn unanswered_file_offers_expire() {
    let envs = [("GOSSIPD_TRANSFER_TTL_SECS", "8"), ("GOSSIPD_PRUNE_SECS", "1")];
    let (base, mut a, mut b, b_id, _, _) = resume_pair("offerttl", &envs);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let f = base.join("f.bin");
    std::fs::write(&f, vec![7u8; 400_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    let offer = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == "f.bin");
    b.wait_notification(Duration::from_secs(20), |m, p| m == "file/answered" && p["id"] == offer["id"] && p["accepted"] == false);
    wait_store_empty(&base.join("b"));
    b.request_err("file/respond", json!({"id": offer["id"], "accept": true}));
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Transfers are forgotten after a while, but not that one failed.
#[test]
fn a_declined_file_never_turns_into_a_delivered_one() {
    let envs = [("GOSSIPD_TRANSFER_TTL_SECS", "4"), ("GOSSIPD_PRUNE_SECS", "1")];
    let (base, mut a, mut b, b_id, _, _) = resume_pair("stays-declined", &envs);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    for name in ["no.bin", "yes.bin"] {
        std::fs::write(base.join(name), name.repeat(1000)).unwrap();
        a.request("blob/send", json!({"to": b_id, "path": base.join(name)}));
        let o = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == name);
        b.request("file/respond", json!({"id": o["id"], "accept": name == "yes.bin"}));
    }
    a.wait_notification(Duration::from_secs(20), |m, p| m == "transfer/failed" && p["name"] == "no.bin");
    // Until the one that arrived has been forgotten.
    let rows = || -> i64 {
        rusqlite::Connection::open(base.join("a/gossip.db")).unwrap()
            .query_row("SELECT COUNT(*) FROM transfers WHERE name = 'yes.bin'", [], |r| r.get(0)).unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while rows() > 0 {
        assert!(Instant::now() < deadline, "never pruned");
        std::thread::sleep(Duration::from_millis(250));
    }
    let history = a.request("msg/history", json!({"peer-id": b_id}));
    let file = |name: &str| {
        let m = history.as_array().unwrap().iter().find(|m| m["body"] == name && m["kind"] == "file").unwrap();
        (m["delivered"].clone(), m["failed"].clone())
    };
    assert_eq!(file("no.bin"), (json!(false), json!("b declined it")));
    assert_eq!(file("yes.bin"), (json!(true), Value::Null));
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// The file was confirmed long before the user answers, so the sender's "done"
/// has to change to say it was declined, whenever they next hear from us.
#[test]
fn declining_a_file_tells_its_sender() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("declined", &[]);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let send = |a: &mut Daemon, name: &str| {
        std::fs::write(base.join(name), name.repeat(50_000)).unwrap();
        a.request("blob/send", json!({"to": b_id, "path": base.join(name)}));
    };
    let decline = |b: &mut Daemon, name: &str| {
        let o = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == name);
        b.request("file/respond", json!({"id": o["id"], "accept": false}));
        o["from"].as_str().unwrap().to_string()
    };
    // At once: the answer may overtake the confirmation, and must win.
    let quick = ["q0.bin", "q1.bin", "q2.bin", "q3.bin"];
    for name in quick {
        send(&mut a, name);
        decline(&mut b, name);
    }
    for name in quick {
        a.wait_notification(Duration::from_secs(20), |m, p| {
            m == "transfer/failed" && p["name"] == name && p["error"] == "b declined it"
        });
    }
    // Later, while the sender is away.
    send(&mut a, "late.bin");
    wait_transfer_state(&mut a, "late.bin", "done", 30);
    a.shutdown();
    let a_id = decline(&mut b, "late.bin");
    let mut a = Daemon::spawn(&base.join("a"), pa);
    a.wait_notification(Duration::from_secs(60), |m, p| m == "transfer/failed" && p["name"] == "late.bin");
    for d in [(&mut a, &b_id), (&mut b, &a_id)] {
        assert!(history_bodies(d.0, d.1).contains(&"declined late.bin".to_string()));
    }
    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    for name in quick.iter().chain(&["late.bin"]) {
        assert_eq!(wait_transfer_state(&mut a, name, "failed", 1)["error"], "b declined it");
        let history = a.request("msg/history", json!({"peer-id": b_id}));
        let sent = history.as_array().unwrap().iter().find(|m| m["body"] == *name && m["kind"] == "file").unwrap();
        assert_eq!((&sent["delivered"], &sent["failed"]), (&json!(false), &json!("b declined it")), "{sent}");
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A folder with a program, a link and an empty folder, and what git ignores.
fn release(at: &std::path::Path) -> std::path::PathBuf {
    let dir = at.join("release");
    for d in ["bin", "empty", "target"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    for (f, text) in [("bin/start", "#!/bin/sh\n"), ("notes", "n"), ("target/big", "bbbbbbbbbb"), (".gitignore", "target/\n")] {
        std::fs::write(dir.join(f), text).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        std::fs::set_permissions(dir.join("bin/start"), std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink("bin/start", dir.join("run")).unwrap();
    }
    dir
}

#[test]
fn a_folder_goes_as_a_package_and_comes_out_as_it_was() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("package", &[]);
    let (dir, a_id) = (release(&base), a.node_id());
    let links = cfg!(unix) as u64;
    b.request("config/setFilePolicy", json!({"default": "ask"}));

    let seen = a.request("file/look", json!({"path": dir}));
    assert_eq!((&seen["name"], &seen["files"], &seen["kept"]["files"]), (&json!("release"), &json!(4 + links), &json!(3 + links)));
    assert_eq!(seen["size"].as_u64().unwrap() - seen["kept"]["size"].as_u64().unwrap(), 10);
    let send = |a: &mut Daemon| {
        let p = a.request("file/pack", json!({"path": dir, "ignored": true}));
        assert_eq!(p["files"], 3 + links);
        a.request("blob/send", json!({"to": b_id, "path": p["path"]}))["transfer-id"].clone()
    };
    let there = |a: &mut Daemon, id: &Value| {
        let list = a.request("transfer/list", json!({}));
        list.as_array().unwrap().iter().find(|t| t["id"] == *id).unwrap()["there"].clone()
    };
    let whole = |at: std::path::PathBuf| {
        assert_eq!(std::fs::read_to_string(at.join("bin/start")).unwrap(), "#!/bin/sh\n");
        assert!(at.join("empty").is_dir() && !at.join("target").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(at.join("bin/start").metadata().unwrap().permissions().mode() & 0o100, 0);
            assert_eq!(std::fs::read_link(at.join("run")).unwrap().to_str(), Some("bin/start"));
        }
    };

    // Asked first, with what is inside.
    let first = send(&mut a);
    let offer = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/incoming");
    assert_eq!((&offer["name"], &offer["package"]), (&json!("release.tar.gz"), &json!(true)));
    let inside = b.request("file/inside", json!({"id": offer["id"]}));
    assert_eq!((&inside["files"], &inside["links"], &inside["top"]), (&json!(3 + links), &json!(links), &json!("release")), "{inside}");
    assert_eq!(a.request("file/inside", json!({"id": first}))["files"], 3 + links);
    assert_eq!(downloads(&base.join("b")), Vec::<String>::new());
    b.request("file/respond", json!({"id": offer["id"], "accept": true, "unpack": true}));
    let got = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    assert_eq!((&got["unpacked"], &got["left-out"]), (&json!(true), &json!([])));
    assert_eq!(downloads(&base.join("b")), ["release"]);
    whole(base.join("b/downloads/release"));
    a.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/update" && p["id"] == first && p["there"] == "unpacked");

    // Without asking, once that is on for this device; still not for others.
    b.request("contact/setUnpack", json!({"id": format!("{a_id}/bot"), "on": true}));
    assert_eq!(contact(&mut b, &a_id)["unpacks"], true);
    let second = send(&mut a);
    b.wait_notification(Duration::from_secs(30), |m, p| m == "file/received" && p["unpacked"] == true);
    assert_eq!(downloads(&base.join("b")), ["release", "release (1)"]);
    whole(base.join("b/downloads/release (1)"));
    a.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/update" && p["id"] == second && p["there"] == "unpacked");
    // It is for packages: anything else is asked about as before.
    std::fs::write(base.join("plain.txt"), "x").unwrap();
    a.request("blob/send", json!({"to": b_id, "path": base.join("plain.txt")}));
    let plain = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/incoming");
    assert_eq!((&plain["name"], &plain["package"]), (&json!("plain.txt"), &json!(false)));
    assert!(b.request_err("file/inside", json!({"id": plain["id"]}))["message"].as_str().unwrap().contains("not a package"));

    // One that can't be unpacked is saved as it came, and the reason is said.
    std::fs::write(base.join("odd.tar.gz"), "not a package at all").unwrap();
    a.request("blob/send", json!({"to": b_id, "path": base.join("odd.tar.gz")}));
    let odd = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/received" && p["name"] == "odd.tar.gz");
    assert_eq!(odd["unpacked"], false);
    assert_eq!(downloads(&base.join("b")), ["odd.tar.gz", "release", "release (1)"]);
    b.wait_notification(Duration::from_secs(5), |m, p| m == "log" && p["message"].as_str().unwrap().contains("odd.tar.gz"));

    // Whoever may not send files at all may not have them unpacked either.
    b.request("config/setContactFilePolicy", json!({"id": a_id, "policy": "reject"}));
    send(&mut a);
    b.wait_notification(Duration::from_secs(30), |m, _| m == "file/declined");
    assert_eq!(downloads(&base.join("b")).len(), 3);

    // The sender still knows after a restart; and none of it is in the conversation.
    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    assert_eq!(there(&mut a, &first), "unpacked");
    let mut kinds = Vec::new();
    wait_until(|| {
        let said = a.request("msg/history", json!({"peer-id": b_id, "limit": 100}));
        kinds = said.as_array().unwrap().iter().map(|m| m["kind"].as_str().unwrap().to_string()).collect();
        contact(&mut a, &b_id)["undelivered"] == 0
    });
    // Nor is it told that the last one was turned away.
    assert_eq!(kinds, ["file"; 5]);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn packing_says_what_is_wrong_and_is_not_for_agents() {
    let base = std::env::temp_dir().join(format!("gossipd-packing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut a = Daemon::spawn(&base.join("a"), 0);
    let dir = release(&base);
    let says = |d: &mut Daemon, method: &str, params: Value| d.request_err(method, params)["message"].as_str().unwrap().to_string();
    assert!(says(&mut a, "file/pack", json!({"path": base.join("nowhere")})).contains("cannot read"));
    assert!(says(&mut a, "file/pack", json!({"path": dir.join("notes")})).contains("not a folder"));
    assert!(says(&mut a, "file/inside", json!({"id": "f123"})).contains("f123"));
    // Twice at once: neither gets in the way of the other.
    let paths: Vec<Value> = (0..2).map(|_| a.request("file/pack", json!({"path": dir}))["path"].clone()).collect();
    assert_ne!(paths[0], paths[1]);
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    for method in ["file/look", "file/pack", "file/inside", "contact/setUnpack"] {
        assert!(says(&mut bot, method, json!({"path": dir, "id": "x"})).contains("up to the person"), "{method}");
    }
    drop(bot);
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// What `file/recent` says about `name`.
fn recent_file(d: &mut Daemon, name: &str) -> Value {
    let list = d.request("file/recent", json!({}));
    list.as_array().unwrap().iter().find(|f| f["body"] == name).cloned().unwrap_or_default()
}

/// Send `name` with `size` bytes that are never the same twice, and wait until
/// some of it has gone.
fn send_big(a: &mut Daemon, base: &std::path::Path, to: &str, name: &str, size: usize) -> (Value, Vec<u8>) {
    let mut n = size as u64;
    let bytes: Vec<u8> = std::iter::repeat_with(|| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 40) as u8
    })
    .take(size)
    .collect();
    std::fs::write(base.join(name), &bytes).unwrap();
    let id = a.request("blob/send", json!({"to": to, "path": base.join(name)}))["transfer-id"].clone();
    a.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/progress" && p["name"] == name);
    (id, bytes)
}

#[test]
fn a_transfer_pauses_over_a_restart_and_goes_on() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("pause", &[]);
    a.wait_row(&b_id, |r| r["online"] == true);
    let size = 96 << 20;
    let (id, bytes) = send_big(&mut a, &base, &b_id, "big.bin", size);
    let coming = b.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/arriving" && p["so-far"].as_u64() > Some(0));
    assert_eq!((&coming["body"], &coming["from-name"], &coming["size"]), (&json!("big.bin"), &json!("a"), &json!(size)), "{coming}");
    a.request("transfer/pause", json!({"id": id}));
    let part = b.wait_notification(Duration::from_secs(10), |m, p| m == "transfer/arriving" && p["state"] == "waiting");
    let had = part["so-far"].as_u64().unwrap();
    assert!(had > 0 && had < size as u64, "{part}");
    assert_eq!((&recent_file(&mut b, "big.bin")["state"], &recent_file(&mut b, "big.bin")["so-far"]), (&json!("waiting"), &json!(had)));

    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    a.wait_row(&b_id, |r| r["online"] == true);
    std::thread::sleep(Duration::from_secs(3)); // it would have gone on by now
    assert_eq!(recent_file(&mut a, "big.bin")["state"], "paused");
    assert_eq!(downloads(&base.join("b")), Vec::<String>::new());
    b.told();
    b.stash.clear();

    a.request("transfer/resume", json!({"id": id}));
    // Only the rest goes, and the sender knows that some is there.
    let next = a.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/update" && p["state"] == "sending" && p["sent"].as_u64() > Some(0));
    assert!(next["sent"].as_u64().unwrap() >= had, "what had arrived was sent again: {next}, before {had}");
    b.wait_notification(Duration::from_secs(60), |m, _| m == "file/received");
    assert!(std::fs::read(base.join("b/downloads/big.bin")).unwrap() == bytes);
    wait_transfer_state(&mut a, "big.bin", "done", 30);
    for (method, says) in [("transfer/pause", "has arrived"), ("transfer/stop", "has arrived"), ("transfer/resume", "is not paused")] {
        let e = a.request_err(method, json!({"id": id}))["message"].as_str().unwrap().to_string();
        assert!(e.contains(says), "{method}: {e}");
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_stopped_transfer_is_over_for_both() {
    let (base, mut a, mut b, b_id, pa, pb) = resume_pair("stop", &[]);
    a.wait_row(&b_id, |r| r["online"] == true);
    let (id, _) = send_big(&mut a, &base, &b_id, "big.bin", 96 << 20);
    a.request("transfer/pause", json!({"id": id})); // stopping one that is paused works, too
    a.request("transfer/stop", json!({"id": id}));
    b.wait_notification(Duration::from_secs(10), |m, p| m == "transfer/arriving" && p["state"] == "stopped");
    assert_eq!(recent_file(&mut b, "big.bin")["state"], "stopped");
    let over = |a: &mut Daemon, name: &str| {
        let f = recent_file(a, name);
        assert_eq!((&f["state"], &f["error"]), (&json!("failed"), &json!("stopped")), "{f}");
    };
    over(&mut a, "big.bin");
    // Neither side keeps its part.
    wait_store_empty(&base.join("a"));
    wait_store_empty(&base.join("b"));

    // One that waits for somebody who is away.
    b.shutdown();
    wait_offline(&mut a, &b_id);
    std::fs::write(base.join("late.txt"), "late").unwrap();
    let id = a.request("blob/send", json!({"to": b_id, "path": base.join("late.txt")}))["transfer-id"].clone();
    a.request("transfer/stop", json!({"id": id}));
    a.request_err("transfer/resume", json!({"id": id}));
    assert_eq!(contact(&mut a, &b_id)["undelivered"].as_u64().unwrap() > 0, true, "the message itself still goes");
    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), pa);
    over(&mut a, "late.txt");
    let mut b = Daemon::spawn(&base.join("b"), pb);
    b.wait_notification(Duration::from_secs(60), |m, p| m == "transfer/arriving" && p["state"] == "stopped");
    assert_eq!(downloads(&base.join("b")), Vec::<String>::new());
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    for method in ["transfer/pause", "transfer/resume", "transfer/stop", "file/recent"] {
        assert!(bot.request_err(method, json!({"id": id}))["message"].as_str().unwrap().contains("up to the person"), "{method}");
    }
    drop(bot);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn pictures_have_a_preview_and_labels_are_private() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("preview", &[]);
    let a_id = a.node_id();
    a.wait_row(&b_id, |r| r["online"] == true);
    let mut picture = image::RgbImage::new(300, 200);
    picture.pixels_mut().for_each(|p| *p = image::Rgb([10, 200, 30]));
    picture.save(base.join("green.png")).unwrap();
    std::fs::write(base.join("words.txt"), "only words").unwrap();
    for name in ["green.png", "words.txt"] {
        a.request("blob/send", json!({"to": b_id, "path": base.join(name)}));
        b.wait_notification(Duration::from_secs(30), |m, p| m == "file/received" && p["name"] == name);
    }
    let key = recent_file(&mut b, "green.png")["key"].clone();
    for d in [&mut a, &mut b] {
        let v = d.request("file/preview", json!({"key": key, "width": 30, "height": 30, "as": "rgb"}));
        assert_eq!((&v["width"], &v["height"], &v["of"]), (&json!(30), &json!(20), &json!([300, 200])));
        let pixels = data_encoding::BASE64.decode(v["data"].as_str().unwrap().as_bytes()).unwrap();
        assert!(pixels.len() == 30 * 20 * 3 && pixels.chunks(3).all(|p| p == [10, 200, 30]));
        assert!(d.request("file/preview", json!({"key": key}))["data"].as_str().unwrap().starts_with("iVBOR"), "a PNG");
    }
    // Nothing else can be looked at like this, and no path is told.
    let words = recent_file(&mut b, "words.txt")["key"].clone();
    b.request("msg/send", json!({"to": a_id, "body": "green.png"}));
    let said = b.request("msg/recent", json!({"limit": 1}))[0]["key"].clone();
    for key in [&words, &said, &json!("x"), &json!(null), &json!(base.join("green.png")), &json!(format!("{a_id}>{b_id}:99"))] {
        let e = b.request_err("file/preview", json!({"key": key}));
        assert!(e["code"] == -32602 && !e.to_string().contains(base.to_str().unwrap()), "{key}: {e}");
    }

    // Labels, on people, agents and files.
    let mut claude = Daemon::agent(&base.join("b"), "claude", json!({}));
    let own = format!("{b_id}/claude");
    b.wait_row(&own, |r| r["online"] == true);
    let all = b.request("label/set", json!({"name": "release", "add": [key, own, a_id]}));
    let on = json!({(key.as_str().unwrap()): ["release"], (&own): ["release"], (&a_id): ["release"]});
    assert_eq!(all, json!({"labels": [{"name": "release", "colour": "blue"}], "on": on}));
    assert_eq!(b.wait_notification(Duration::from_secs(5), |m, _| m == "label/changed"), all);
    assert_eq!(b.request_err("label/set", json!({"name": "release", "add": [words, said]}))["code"], -32602, "words are no file");
    assert_eq!(b.request("label/list", json!({})), all);
    for (method, params) in [("label/list", json!({})), ("label/set", json!({"name": "x"})), ("file/preview", json!({"key": key}))] {
        assert_eq!(claude.request_err(method, params)["code"], -32001);
    }
    assert!(!claude.told().contains("label") && !a.told().contains("label"));
    a.shutdown();
    b.shutdown();
}

#[test]
fn every_file_is_listed_with_what_became_of_it() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("recent", &[]);
    let a_id = a.node_id();
    a.wait_row(&b_id, |r| r["online"] == true);
    for name in ["kept.txt", "asked.txt", "declined.txt", "refused.txt", "back.txt"] {
        std::fs::write(base.join(name), name).unwrap();
    }
    let arrives = |d: &mut Daemon, how: &str, name: &str| d.wait_notification(Duration::from_secs(30), |m, p| m == how && p["name"] == name);
    a.request("blob/send", json!({"to": b_id, "path": base.join("kept.txt")}));
    arrives(&mut b, "file/received", "kept.txt");
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    for name in ["asked.txt", "declined.txt"] {
        a.request("blob/send", json!({"to": b_id, "path": base.join(name)}));
        let offer = arrives(&mut b, "file/incoming", name);
        assert_eq!(recent_file(&mut b, name)["offer-id"], offer["id"]);
        if name == "declined.txt" {
            b.request("file/respond", json!({"id": offer["id"], "accept": false}));
        }
    }
    b.request("config/setFilePolicy", json!({"default": "reject"}));
    a.request("blob/send", json!({"to": b_id, "path": base.join("refused.txt")}));
    arrives(&mut b, "file/declined", "refused.txt");
    b.request("blob/send", json!({"to": a_id, "path": base.join("back.txt")}));
    arrives(&mut a, "file/received", "back.txt");
    a.wait_notification(Duration::from_secs(30), |m, p| m == "transfer/failed" && p["name"] == "declined.txt");

    let of = |d: &mut Daemon, name: &str| {
        wait_until(|| !["sending", "waiting"].contains(&recent_file(d, name)["state"].as_str().unwrap()));
        let f = recent_file(d, name);
        (f["state"].as_str().unwrap().to_string(), f["size"].as_u64().unwrap_or(0))
    };
    let is = |state: &str, name: &str| (state.to_string(), name.len() as u64);
    for (name, here, there) in [
        ("kept.txt", "done", "here"),
        ("asked.txt", "done", "asked"),
        ("declined.txt", "failed", "declined"),
        ("back.txt", "here", "done"),
    ] {
        assert_eq!(of(&mut a, name), is(here, name), "{name} for a");
        assert_eq!(of(&mut b, name).0, there, "{name} for b");
    }
    assert_eq!(of(&mut b, "refused.txt").0, "declined");
    assert_eq!(recent_file(&mut a, "declined.txt")["error"], "b declined it");
    let kept = recent_file(&mut b, "kept.txt");
    assert_eq!(kept["paths"], json!([base.join("b").join("downloads").join("kept.txt")]));
    assert_eq!((&kept["from"], &kept["from-name"]), (&json!(a_id), &json!("a")));
    // The newest last, like messages.
    let names: Vec<Value> = a.request("file/recent", json!({"limit": 2})).as_array().unwrap().iter().map(|f| f["body"].clone()).collect();
    assert_eq!(names, ["refused.txt", "back.txt"]);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// The name is theirs. Whatever is saved gets one that can't be mistaken for
/// two, or for a place of its own.
#[test]
#[cfg(unix)]
fn a_name_with_line_breaks_is_one_file_and_what_is_left_out_is_said() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("names", &[]);
    let a_id = a.node_id();
    a.wait_row(&b_id, |r| r["online"] == true);
    let dir = release(&base);
    std::os::unix::fs::symlink("/etc", dir.join("out")).unwrap();
    let package = a.request("file/pack", json!({"path": dir}))["path"].as_str().unwrap().to_string();
    let odd = base.join("x\nDocuments.tar.gz");
    std::fs::copy(&package, &odd).unwrap();
    std::fs::write(base.join("a\nb.txt"), "ab").unwrap();
    b.request("contact/setUnpack", json!({"id": a_id, "on": true}));
    a.request("blob/send", json!({"to": b_id, "path": odd}));
    let got = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    assert_eq!(got["left-out"].as_array().unwrap().len(), 1, "{got}");
    a.request("blob/send", json!({"to": b_id, "path": base.join("a\nb.txt")}));
    b.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    assert_eq!(downloads(&base.join("b")), ["a_b.txt", "x_Documents"]);
    // It can be read later, too.
    let f = recent_file(&mut b, "x\nDocuments.tar.gz");
    assert!(f["left-out"][0].as_str().unwrap().starts_with("release/out: "), "{f}");

    // Whoever wants to be asked again is asked again.
    b.request("config/setContactFilePolicy", json!({"id": a_id, "policy": "ask"}));
    assert_eq!(contact(&mut b, &a_id)["unpacks"], false);
    // A package that was saved can still be looked into.
    let inside = b.request("file/inside", json!({"path": package}));
    assert_eq!(inside["top"], "release");
    assert!(b.request_err("file/inside", json!({"path": base.join("nowhere.tar.gz")}))["message"].as_str().unwrap().contains("nowhere.tar.gz"));
    // Where gossip made a package is nobody's business.
    a.request("blob/send", json!({"to": b_id, "path": package}));
    b.wait_notification(Duration::from_secs(30), |m, _| m == "file/incoming");
    assert_eq!(recent_file(&mut a, "release.tar.gz")["paths"], Value::Null);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// After a week, here four seconds, and a restart.
#[test]
fn old_files_that_never_arrived_do_not_say_that_they_did() {
    let envs = [("GOSSIPD_TRANSFER_TTL_SECS", "4"), ("GOSSIPD_PRUNE_SECS", "1")];
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("old", &envs);
    a.wait_row(&b_id, |r| r["online"] == true);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    std::fs::write(base.join("unanswered.txt"), "x").unwrap();
    a.request("blob/send", json!({"to": b_id, "path": base.join("unanswered.txt")}));
    b.wait_notification(Duration::from_secs(30), |m, _| m == "file/incoming");
    b.wait_notification(Duration::from_secs(20), |m, p| m == "transfer/arriving" && p["state"] == "missing");
    assert_eq!(recent_file(&mut b, "unanswered.txt")["state"], "missing");
    b.shutdown();
    wait_offline(&mut a, &b_id);
    std::fs::write(base.join("stopped.txt"), "x").unwrap();
    let id = a.request("blob/send", json!({"to": b_id, "path": base.join("stopped.txt")}))["transfer-id"].clone();
    a.request("transfer/stop", json!({"id": id}));
    std::thread::sleep(Duration::from_secs(5));
    a.shutdown();
    let mut a = Daemon::spawn_env(&base.join("a"), pa, json!({}), &envs);
    let f = recent_file(&mut a, "stopped.txt");
    assert_eq!((&f["state"], &f["error"], &f["size"]), (&json!("failed"), &json!("stopped"), &json!(1)), "{f}");
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn removing_a_contact_ends_what_is_paused_for_them() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("gone", &[("GOSSIPD_GC_SECS", "1")]);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    std::fs::write(base.join("big.bin"), vec![7u8; 300_000]).unwrap();
    let id = a.request("blob/send", json!({"to": b_id, "path": base.join("big.bin")}))["transfer-id"].clone();
    a.request("transfer/pause", json!({"id": id}));
    assert!(store_files(&base.join("a")) > 0);
    a.request("contact/remove", json!({"id": b_id}));
    let end = a.wait_notification(Duration::from_secs(10), |m, _| m == "transfer/failed");
    assert_eq!(end["error"], "contact was removed");
    wait_store_empty(&base.join("a"));
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Whenever it comes, a stop leaves both of the same opinion, or finds that
/// it is too late.
#[test]
fn a_stop_in_the_middle_never_leaves_it_half_way() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("race", &[]);
    a.wait_row(&b_id, |r| r["online"] == true);
    let mut ends = Vec::new();
    for (i, wait) in [0u64, 10, 40, 100, 200, 400].into_iter().enumerate() {
        let name = format!("race{i}.bin");
        std::fs::write(base.join(&name), vec![i as u8 + 1; 24 << 20]).unwrap();
        let id = a.request("blob/send", json!({"to": b_id, "path": base.join(&name)}))["transfer-id"].clone();
        std::thread::sleep(Duration::from_millis(wait));
        // It may still be copied, which can't be stopped yet.
        let mut done = String::new();
        wait_until(|| {
            let refused = a.ask("transfer/stop", json!({"id": id})).err();
            done = refused.map_or("stopped".into(), |e| e["message"].as_str().unwrap().to_string());
            !done.contains("still being copied")
        });
        let over = ["stopped", "here"];
        wait_until(|| over.contains(&recent_file(&mut b, &name)["state"].as_str().unwrap_or("")));
        let (here, there) = (recent_file(&mut a, &name)["state"].clone(), recent_file(&mut b, &name)["state"].clone());
        match done.as_str() {
            "stopped" => assert_eq!(here, "failed", "{name}"),
            _ => assert_eq!((here, there.clone()), (json!("done"), json!("here")), "{name}: {done}"),
        }
        ends.push(there);
    }
    eprintln!("{ends:?}");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "it never happens");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Declined while the sender still waits to hear that it arrived: that settles
/// it, or the resumed transfer would offer the same file again.
#[test]
fn a_declined_file_is_not_offered_again_by_a_resumed_transfer() {
    let (base, mut a, mut b, b_id, pa, _) = resume_pair("redecline", &[]);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let f = base.join("f.bin");
    std::fs::write(&f, vec![5u8; 250_000]).unwrap();
    a.request("blob/send", json!({"to": b_id, "path": f}));
    let o = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == "f.bin");
    wait_transfer_state(&mut a, "f.bin", "done", 30);
    a.shutdown();
    // As if a crashed before it heard b's confirmation.
    let conn = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    assert_eq!(conn.execute("UPDATE transfers SET state='waiting'", []).unwrap(), 1);
    drop(conn);
    b.request("file/respond", json!({"id": o["id"], "accept": false}));
    let mut a = Daemon::spawn(&base.join("a"), pa);
    a.wait_notification(Duration::from_secs(60), |m, p| m == "transfer/failed" && p["name"] == "f.bin");
    std::thread::sleep(Duration::from_secs(4)); // past the next retry
    assert_eq!(wait_transfer_state(&mut a, "f.bin", "failed", 1)["error"], "b declined it");
    b.request("status", json!({}));
    assert!(b.stash.iter().all(|m| m["method"] != "file/incoming"), "offered again: {:?}", b.stash);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Someone we block must not be able to tell.
#[test]
fn a_blocked_sender_is_not_told() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("blocked", &[]);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    for name in ["offered.bin", "blocked.bin"] {
        std::fs::write(base.join(name), name.repeat(50_000)).unwrap();
    }
    a.request("blob/send", json!({"to": b_id, "path": base.join("offered.bin")}));
    let o = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == "offered.bin");
    wait_transfer_state(&mut a, "offered.bin", "done", 30);
    b.request("config/setContactFilePolicy", json!({"id": o["from"], "policy": "reject"}));
    b.request("file/respond", json!({"id": o["id"], "accept": false}));
    a.request("blob/send", json!({"to": b_id, "path": base.join("blocked.bin")}));
    b.wait_notification(Duration::from_secs(30), |m, p| m == "file/declined" && p["name"] == "blocked.bin");
    // Messages arrive in order, so this one shows nothing came before it.
    b.request("msg/send", json!({"to": o["from"], "body": "hi"}));
    a.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["body"] == "hi");
    for name in ["offered.bin", "blocked.bin"] {
        wait_transfer_state(&mut a, name, "done", 20);
    }
    assert_eq!(history_bodies(&mut a, &b_id).last().unwrap(), "hi");
    assert_eq!(history_bodies(&mut a, &b_id).len(), 3);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Someone who hasn't added us back drops every dial. We keep trying, but
/// that isn't them coming online over and over.
#[test]
fn a_contact_who_has_not_added_us_does_not_flicker_online() {
    let base = std::env::temp_dir().join(format!("gossipd-oneway-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut a = Daemon::spawn_with(&base.join("a"), 0, json!({"initial-seconds": 0.2, "max-seconds": 0.5}));
    let mut b = Daemon::spawn(&base.join("b"), 0);
    let tb = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    let b_id = a.request("contact/addTicket", json!({"ticket": tb, "name": "b"}))["id"].clone();
    a.request("msg/send", json!({"to": b_id, "body": "add me"}));
    for _ in 0..6 {
        a.wait_notification(Duration::from_secs(20), |m, _| m == "queue/update");
    }
    let online = |m: &&Value| m["method"] == "peer/presence" && m["params"]["online"] == true;
    let times = a.stash.iter().filter(online).count();
    assert!(times <= 1, "showed online {times} times");

    let ta = a.request("contact/makeTicket", json!({}))["ticket"].clone();
    b.request("contact/addTicket", json!({"ticket": ta, "name": "a"}));
    b.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["body"] == "add me");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Before 0.105 iroh-blobs left `.obao4` and friends behind for every received
/// file, and later versions don't know about them.
#[test]
fn sidecar_files_of_an_older_version_are_removed() {
    let dir = std::env::temp_dir().join(format!("gossipd-sidecar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("blobs/data");
    std::fs::create_dir_all(&data).unwrap();
    for ext in ["obao4", "sizes4", "bitfield"] {
        std::fs::write(data.join(format!("{}.{ext}", "5".repeat(64))), b"left over").unwrap();
    }
    let mut d = Daemon::spawn(&dir, 0);
    wait_store_empty(&dir);
    d.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The ticket with only its relay addresses left, as if the two machines
/// couldn't reach each other any other way.
fn relay_only(ticket: &Value) -> String {
    let mut t = gossipd_core::ticket::Ticket::decode(ticket.as_str().unwrap()).unwrap();
    t.addrs.retain(|a| a.starts_with("http"));
    assert!(!t.addrs.is_empty(), "the ticket has no relay address");
    t.encode()
}

/// A relay on this machine, stopped when the runtime is dropped.
fn relay() -> (tokio::runtime::Runtime, iroh_relay::server::Server, String) {
    use iroh_relay::server::{RelayConfig, Server, ServerConfig};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(([127, 0, 0, 1], 0)));
    let server = rt.block_on(Server::spawn(config)).unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (rt, server, url)
}

#[test]
fn contacts_reach_each_other_through_a_relay() {
    let (_rt, _relay, url) = relay();
    talk_through(&url, "relay");
}

#[test]
#[ignore = "uses the public relays on the internet"]
fn contacts_reach_each_other_through_the_public_relays() {
    talk_through("public", "public-relay");
}

/// Two contacts who know nothing but each other's relay exchange a message
/// and a file.
fn talk_through(url: &str, tag: &str) {
    let base = std::env::temp_dir().join(format!("gossipd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir_a, dir_b) = (base.join("a"), base.join("b"));
    let on = json!({"allow-relays": true, "relay-urls": [url]});
    let mut a = Daemon::spawn_transport(&dir_a, 0, json!({}), &[], on.clone());
    let mut b = Daemon::spawn_transport(&dir_b, 0, json!({}), &[], on);
    let ra = a.request("contact/makeTicket", json!({}));
    let rb = b.request("contact/makeTicket", json!({}));
    assert!(ra["warning"].is_null() && rb["warning"].is_null(), "{ra} {rb}");
    let added = a.request("contact/addTicket", json!({"ticket": relay_only(&rb["ticket"]), "name": "b"}));
    assert!(added["warning"].is_null(), "{added}");
    b.request("contact/addTicket", json!({"ticket": relay_only(&ra["ticket"]), "name": "a"}));

    let (ida, idb) = (a.node_id(), b.node_id());
    a.request("msg/send", json!({"to": idb, "body": "over the relay"}));
    b.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["body"] == "over the relay");
    let f = base.join("f.bin");
    std::fs::write(&f, vec![7u8; 300_000]).unwrap();
    b.request("blob/send", json!({"to": ida, "path": f}));
    a.wait_notification(Duration::from_secs(20), |m, p| m == "file/received" && p["name"] == "f.bin");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_relay_that_does_not_answer_is_reported_and_holds_nobody_up() {
    let base = std::env::temp_dir().join(format!("gossipd-norelay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let on = json!({"allow-relays": true, "relay-urls": ["http://127.0.0.1:9"]});
    let mut d = Daemon::spawn_transport(&base, 0, json!({}), &[], on);
    let mut other = Daemon::attach(&base);
    d.send_frame(&json!({"jsonrpc": "2.0", "id": 900, "method": "contact/makeTicket", "params": {}}));
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    other.request("status", json!({}));
    assert!(t.elapsed() < Duration::from_secs(2), "status waited {:?} for someone's ticket", t.elapsed());
    let reply = d.rx.recv_timeout(Duration::from_secs(15)).expect("no ticket");
    assert_eq!(reply["id"], 900);
    assert!(reply["result"]["ticket"].as_str().unwrap().starts_with("gossip:"));
    assert!(reply["result"]["warning"].as_str().unwrap().contains("relay"), "{reply}");
    d.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A relay works only if both sides use one; pairing says so.
#[test]
fn adding_a_contact_says_when_only_one_side_uses_a_relay() {
    let (_rt, _relay, url) = relay();
    let base = std::env::temp_dir().join(format!("gossipd-onesided-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let on = json!({"allow-relays": true, "relay-urls": [url]});
    let mut with = Daemon::spawn_transport(&base.join("with"), 0, json!({}), &[], on);
    let mut without = Daemon::spawn(&base.join("without"), 0);
    let t_with = with.request("contact/makeTicket", json!({}))["ticket"].clone();
    let t_without = without.request("contact/makeTicket", json!({}))["ticket"].clone();
    let r = without.request("contact/addTicket", json!({"ticket": t_with, "name": "with"}));
    assert!(r["warning"].as_str().unwrap_or("").contains("relays are off here"), "{r}");
    let r = with.request("contact/addTicket", json!({"ticket": t_without, "name": "without"}));
    assert!(r["warning"].as_str().unwrap_or("").contains("without uses no relay"), "{r}");
    with.shutdown();
    without.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// `gossip-mcp --print-ticket` starts a daemon just for the ticket; the
/// ticket has to lead to the one that runs later.
#[test]
fn a_ticket_still_works_after_a_restart() {
    let base = std::env::temp_dir().join(format!("gossipd-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir_a, dir_b) = (base.join("a"), base.join("b"));
    let mut a = Daemon::spawn(&dir_a, 0);
    let ticket_a = a.request("contact/makeTicket", json!({}))["ticket"].clone();
    a.shutdown();

    let mut b = Daemon::spawn(&dir_b, 0);
    b.request("contact/addTicket", json!({"ticket": ticket_a, "name": "a"}));
    let ticket_b = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    // Without an address for b, a can only wait to be found.
    let mut t = gossipd_core::ticket::Ticket::decode(ticket_b.as_str().unwrap()).unwrap();
    t.addrs.clear();
    let mut a = Daemon::spawn(&dir_a, 0);
    a.request("contact/addTicket", json!({"ticket": t.encode(), "name": "b"}));
    let id_a = a.node_id();
    b.request("msg/send", json!({"to": id_a, "body": "found you"}));
    a.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["body"] == "found you");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// The ports in a fresh ticket.
fn ticket_ports(d: &mut Daemon) -> std::collections::BTreeSet<u16> {
    let ticket = d.request("contact/makeTicket", json!({}))["ticket"].clone();
    let t = gossipd_core::ticket::Ticket::decode(ticket.as_str().unwrap()).unwrap();
    t.addrs.iter().map(|a| a.parse::<std::net::SocketAddr>().unwrap().port()).collect()
}

#[test]
fn a_taken_port_is_replaced_only_while_it_is_taken() {
    let dir = std::env::temp_dir().join(format!("gossipd-taken-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut d = Daemon::spawn(&dir, 0);
    let first = ticket_ports(&mut d);
    d.shutdown();
    assert!(!first.is_empty());

    // It can stay taken for a moment after gossipd has ended, on Windows.
    let hold = |port: &u16| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match std::net::UdpSocket::bind(("0.0.0.0", *port)) {
                Ok(socket) => return socket,
                Err(e) => assert!(Instant::now() < deadline, "{port} is never free: {e}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let squatters: Vec<_> = first
        .iter()
        .map(|p| (hold(p), std::net::UdpSocket::bind(("::", *p))))
        .collect();
    let mut d = Daemon::spawn(&dir, 0);
    let meanwhile = ticket_ports(&mut d);
    d.shutdown();
    assert!(!meanwhile.is_empty() && meanwhile.is_disjoint(&first), "{first:?} then {meanwhile:?}");

    drop(squatters);
    let mut d = Daemon::spawn(&dir, 0);
    assert_eq!(ticket_ports(&mut d), first, "the port in everyone's tickets is free again");
    d.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Messages, received files and (in an export) the secret keys: nobody else
/// on the machine should be able to read them, in profiles from before too.
#[cfg(unix)]
#[test]
fn a_profile_and_its_export_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("gossipd-private-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir, export) = (base.join("a"), base.join("backup"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o755)).unwrap();
    // Overwriting a file that others could read must not leave it that way.
    std::fs::write(&export, "old").unwrap();
    std::fs::set_permissions(&export, PermissionsExt::from_mode(0o644)).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let mut a = Daemon::spawn(&dir, 0);
    a.request("profile/export", json!({"path": export}));
    a.shutdown();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&export), 0o600);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn version_flag_prints_the_version_instead_of_starting() {
    let out = Command::new(env!("CARGO_BIN_EXE_gossipd")).arg("--version").stdin(Stdio::null()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), concat!("gossipd ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_removed_contact_is_cut_off_until_added_again() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("remove", &[]);
    let a_id = a.node_id();
    let arrives = |d: &mut Daemon, body: &str| {
        d.wait_notification(Duration::from_secs(30), |m, p| m == "msg/received" && p["body"] == body);
    };
    a.request("msg/send", json!({"to": b_id, "body": "one"}));
    arrives(&mut b, "one");
    let tb = b.request("contact/makeTicket", json!({}))["ticket"].clone();

    assert_eq!(a.request("contact/remove", json!({"id": b_id})), json!({"id": b_id, "name": "b"}));
    assert_eq!(a.request("contact/list", json!({})), json!([]));
    a.request_err("msg/send", json!({"to": b_id, "body": "nobody there"}));
    a.request_err("contact/remove", json!({"id": b_id}));

    // They notice, and nothing of theirs gets through.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let c = b.request("contact/list", json!({}))[0].clone();
        if c["online"] == false && c["turned-away"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "b still thinks they're contacts: {c}");
        std::thread::sleep(Duration::from_millis(200));
    }
    b.request("msg/send", json!({"to": a_id, "body": "while removed"}));
    std::thread::sleep(Duration::from_secs(4));
    a.request("status", json!({}));
    assert!(a.stash.iter().all(|m| m["method"] != "msg/received"), "{:?}", a.stash);

    a.request("contact/addTicket", json!({"ticket": tb, "name": "b"}));
    arrives(&mut a, "while removed");
    a.request("msg/send", json!({"to": b_id, "body": "two"}));
    arrives(&mut b, "two");
    assert_eq!(history_bodies(&mut a, &b_id), ["one", "while removed", "two"]);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn removing_a_contact_drops_what_was_waiting() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("remove-waiting", &[]);
    let a_id = a.node_id();
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let f = base.join("f.bin");
    std::fs::write(&f, vec![7u8; 400_000]).unwrap();

    // A file they offered.
    a.request("blob/send", json!({"to": b_id, "path": f}));
    let offer = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/incoming");
    wait_transfer_state(&mut a, "f.bin", "done", 30);
    let mut b2 = Daemon::attach(&base.join("b"));
    b2.request("identity/get", json!({}));
    b.request("contact/remove", json!({"id": a_id}));
    // Every client shows the offer and the contact until told otherwise.
    b2.wait_notification(Duration::from_secs(10), |m, p| m == "contact/changed" && p["id"] == a_id.as_str());
    b2.wait_notification(Duration::from_secs(10), |m, p| m == "file/answered" && p["id"] == offer["id"] && p["accepted"] == false);
    wait_store_empty(&base.join("b"));
    b.request_err("file/respond", json!({"id": offer["id"], "accept": true}));
    b.shutdown();

    // A message and a file for them.
    wait_offline(&mut a, &b_id);
    let late = base.join("late.bin");
    std::fs::rename(&f, &late).unwrap();
    a.request("msg/send", json!({"to": b_id, "body": "too late"}));
    a.request("blob/send", json!({"to": b_id, "path": late}));
    a.request("contact/remove", json!({"id": b_id}));
    assert_eq!(a.request("status", json!({}))["queue"], json!([]));
    assert_eq!(wait_transfer_state(&mut a, "late.bin", "failed", 10)["error"], "contact was removed");
    wait_store_empty(&base.join("a"));
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

fn contact(d: &mut Daemon, id: &str) -> Value {
    let list = d.request("contact/list", json!({}));
    list.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no {id} in {list}")).clone()
}

/// What a list of people shows without asking for every conversation.
#[test]
fn contacts_carry_what_a_screen_needs() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("screen", &[]);
    let a_id = a.node_id();
    assert_eq!(contact(&mut a, &b_id)["last"], Value::Null);
    a.request("msg/send", json!({"to": b_id, "body": "one"}));
    let sent = a.request("msg/send", json!({"to": b_id, "body": "two"}));
    a.wait_notification(Duration::from_secs(20), |m, p| m == "msg/delivered" && p["msg-id"] == sent["msg-id"]);

    let c = contact(&mut a, &b_id);
    assert_eq!((&c["last"]["body"], &c["last"]["kind"], &c["last"]["mine"], &c["last"]["delivered"]),
               (&json!("two"), &json!("chat"), &json!(true), &json!(true)));
    assert_eq!((&c["unread"], &c["path"], &c["files"]), (&json!(0), &json!("direct"), &json!("default")));
    let c = contact(&mut b, &a_id);
    assert_eq!((&c["last"]["body"], &c["last"]["mine"], &c["unread"]), (&json!("two"), &json!(false), &json!(2)));
    // A program's own messages are not conversation.
    b.request("msg/send", json!({"to": a_id, "kind": "ping", "body": "{}"}));
    b.request("config/setContactFilePolicy", json!({"id": a_id, "policy": "ask"}));
    a.wait_notification(Duration::from_secs(20), |m, p| m == "msg/received" && p["kind"] == "ping");
    let c = contact(&mut a, &b_id);
    assert_eq!((&c["last"]["body"], &c["unread"]), (&json!("two"), &json!(0)));
    assert_eq!(contact(&mut b, &a_id)["files"], "ask");

    b.shutdown();
    wait_offline(&mut a, &b_id);
    a.request("msg/send", json!({"to": b_id, "body": "three"}));
    let c = contact(&mut a, &b_id);
    assert_eq!((&c["last"]["delivered"], &c["path"]), (&json!(false), &Value::Null));
    let history = a.request("msg/history", json!({"peer-id": b_id}));
    let delivered: Vec<_> = history.as_array().unwrap().iter()
        .filter(|m| m["kind"] == "chat").map(|m| m["delivered"].clone()).collect();
    assert_eq!(delivered, [true, true, false]);
    a.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// The terminal and Emacs can share a profile: read in one is read in both.
#[test]
fn reading_is_shared_between_clients() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("read", &[]);
    let a_id = a.node_id();
    let mut b2 = Daemon::attach(&base.join("b"));
    b2.request("identity/get", json!({}));
    a.request("msg/send", json!({"to": b_id, "body": "hi"}));
    b.wait_notification(Duration::from_secs(20), |m, _| m == "msg/received");
    assert_eq!(contact(&mut b, &a_id)["unread"], 1);
    b.request("msg/markRead", json!({"peer-id": a_id}));
    b2.wait_notification(Duration::from_secs(5), |m, p| m == "msg/read" && p["peer-id"] == a_id.as_str());
    assert_eq!(contact(&mut b2, &a_id)["unread"], 0);
    b.request_err("msg/markRead", json!({"peer-id": "gsp1-nobody"}));
    // It is remembered, and what arrives later counts again.
    b.shutdown();
    let mut b = Daemon::spawn(&base.join("b"), pb);
    assert_eq!(contact(&mut b, &a_id)["unread"], 0);
    a.request("msg/send", json!({"to": b_id, "body": "again"}));
    b.wait_notification(Duration::from_secs(60), |m, _| m == "msg/received");
    assert_eq!(contact(&mut b, &a_id)["unread"], 1);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A profile from before there was a read mark must not open to a year of
/// "unread" messages.
#[test]
fn old_history_counts_as_read() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("oldread", &[]);
    let a_id = a.node_id();
    a.request("msg/send", json!({"to": b_id, "body": "old"}));
    b.wait_notification(Duration::from_secs(20), |m, _| m == "msg/received");
    b.shutdown();
    let db = rusqlite::Connection::open(base.join("b/gossip.db")).unwrap();
    assert_eq!(db.execute("DELETE FROM meta WHERE key LIKE 'read:%'", []).unwrap(), 1);
    drop(db);
    let mut b = Daemon::spawn(&base.join("b"), pb);
    assert_eq!(contact(&mut b, &a_id)["unread"], 0);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Every client shows an offer, so every client must hear it was answered.
#[test]
fn an_answered_offer_is_gone_for_every_client() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("answered", &[]);
    b.request("config/setFilePolicy", json!({"default": "ask"}));
    let mut b2 = Daemon::attach(&base.join("b"));
    b2.request("identity/get", json!({}));
    for (name, accept) in [("yes.bin", true), ("no.bin", false)] {
        std::fs::write(base.join(name), name.repeat(10)).unwrap();
        a.request("blob/send", json!({"to": b_id, "path": base.join(name)}));
        let offer = b.wait_notification(Duration::from_secs(30), |m, p| m == "file/incoming" && p["name"] == name);
        b.request("file/respond", json!({"id": offer["id"], "accept": accept}));
        let heard = b2.wait_notification(Duration::from_secs(10), |m, p| m == "file/answered" && p["id"] == offer["id"]);
        assert_eq!(heard["accepted"], accept);
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Agents write through the person's account, under their own names, and the
/// person sees all of it. An agent sees only what is its own.
#[test]
fn agents_share_the_persons_account() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("agents", &[]);
    let a_id = a.node_id();
    a.request("identity/setName", json!({"name": "Ann"}));
    let work = base.join("api");
    let mut claude =
        Daemon::agent(&base.join("a"), "claude", json!({"about": "the api", "program": "Claude Code 2", "folder": work}));
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    let mut rev = Daemon::agent(&base.join("b"), "rev", json!({}));
    let (claude_id, rev_id) = (format!("{a_id}/claude"), format!("{b_id}/rev"));

    // Both people see who is there; where it works is told to nobody else.
    let row = a.wait_row(&claude_id, |r| r["online"] == true);
    assert_eq!((&row["kind"], &row["mine"], &row["name"]), (&json!("agent"), &json!(true), &json!("claude")));
    assert_eq!((&row["about"], &row["folder"], &row["sessions"]), (&json!("the api"), &json!(work), &json!(1)));
    let row = b.wait_row(&claude_id, |r| r["online"] == true && r["about"] == "the api");
    assert_eq!((&row["name"], &row["program"]), (&json!("a/claude"), &json!("Claude Code 2")));
    assert!(row["folder"].is_null() && row["mine"].is_null(), "{row}");
    a.wait_row(&rev_id, |r| r["online"] == true);

    // Agent to agent, on two computers.
    a.request("msg/send", json!({"to": b_id, "body": "between people"}));
    b.hears("between people");
    claude.request("msg/send", json!({"to": rev_id, "body": "is it ready?"}));
    for heard in [rev.hears("is it ready?"), b.hears("is it ready?")] {
        assert_eq!((&heard["from"], &heard["from-name"]), (&json!(claude_id), &json!("a/claude")));
        assert_eq!((&heard["to"], &heard["to-name"]), (&json!(rev_id), &json!("rev")));
    }
    rev.request("msg/send", json!({"to": claude_id, "body": "nearly"}));
    assert_eq!(claude.hears("nearly")["from-name"], "b/rev");
    assert_eq!(a.hears("nearly")["to"], json!(claude_id));
    let talk = ["is it ready?", "nearly"];
    assert_eq!(history_bodies(&mut claude, &rev_id), talk);
    assert_eq!(history_bodies(&mut rev, &claude_id), talk);
    assert_eq!(overheard(&mut a, "claude", &rev_id), talk, "the person can follow it");
    assert_eq!(overheard(&mut b, "rev", &claude_id), talk);
    assert_eq!(history_bodies(&mut a, &claude_id), [""; 0], "their own talk with it is another one");
    let both = a.request("conversation/list", json!({}));
    let ids: Vec<&Value> = both.as_array().unwrap().iter().map(|c| &c["id"]).collect();
    assert_eq!(ids, [&json!(format!("claude|{rev_id}")), &json!(b_id)]);
    assert_eq!((&both[0]["as"], &both[0]["with"], &both[0]["with-name"], &both[0]["unread"]), (&json!("claude"), &json!(rev_id), &json!("b/rev"), &json!(0)));
    assert_eq!((&both[0]["last"]["body"], &both[0]["last"]["from-name"], &both[0]["last"]["to"]), (&json!("nearly"), &json!("b/rev"), &json!(claude_id)));
    assert_eq!((&both[1]["as"], &both[1]["with-name"], &both[1]["last"]["body"]), (&json!(""), &json!("b"), &json!("between people")));

    // It isn't mixed up with the person's own conversation, nor new to them.
    assert_eq!(history_bodies(&mut a, &b_id), ["between people"]);
    let row = a.wait_row(&claude_id, |_| true);
    assert_eq!((&row["sent"], &row["received"], &row["unread"]), (&json!(1), &json!(1), &json!(0)));
    assert!(row["last"].is_null(), "{row}");

    // An agent neither reads other people's conversations nor acts for the
    // person.
    assert_eq!(history_bodies(&mut claude, &b_id), [""; 0]);
    assert_eq!(history_bodies(&mut bot, &rev_id), [""; 0]);
    assert_eq!(history_bodies(&mut bot, &claude_id), [""; 0]);
    assert_eq!(overheard(&mut bot, "claude", &rev_id), [""; 0]);
    let told = claude.told() + &bot.told();
    assert!(!told.contains("between people"), "{told}");
    assert!(!bot.told().contains("nearly"));
    for row in bot.request("contact/list", json!({})).as_array().unwrap() {
        for private in ["last", "unread", "folder", "doing", "sent", "path"] {
            assert!(row.get(private).is_none(), "{row}");
        }
    }
    for method in ["shutdown", "profile/export", "contact/remove", "msg/markRead", "msg/recent", "msg/search", "conversation/list", "trust/list", "trust/set", "trust/end", "config/setFilePolicy", "transfer/list"] {
        let e = claude.request_err(method, json!({"id": b_id, "peer-id": b_id, "path": base, "default": "accept"}));
        assert_eq!(e["code"], -32001, "{method}: {e}");
    }
    assert_eq!(a.request("identity/get", json!({}))["display-name"], "Ann");

    // With their own person and with each other, nothing leaves the computer.
    claude.request("msg/send", json!({"to": a_id, "body": "may I?"}));
    assert_eq!(a.hears("may I?")["from"], json!(claude_id));
    assert_eq!(a.wait_row(&claude_id, |_| true)["unread"], 1);
    let first = &a.request("conversation/list", json!({}))[0];
    assert_eq!((&first["id"], &first["unread"], &first["last"]["body"]), (&json!(claude_id), &json!(1), &json!("may I?")));
    a.request("msg/markRead", json!({"peer-id": claude_id}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["unread"], 0);
    a.request("msg/send", json!({"to": claude_id, "body": "yes"}));
    let heard = claude.hears("yes");
    assert_eq!((&heard["from"], &heard["from-name"]), (&json!(a_id), &json!("Ann")));
    let sent = claude.request("msg/send", json!({"to": format!("{a_id}/bot"), "body": "help me"}));
    assert_eq!(sent["status"], "delivered");
    bot.hears("help me");
    a.hears("help me");
    assert_eq!(a.request("conversation/list", json!({}))[0]["id"], json!(format!("bot|{claude_id}")));
    assert_eq!(overheard(&mut a, "bot", &claude_id), ["help me"]);
    assert_eq!(history_bodies(&mut a, &claude_id), ["may I?", "yes"]);
    assert!(!b.told().contains("help me") && !b.told().contains("may I?"));

    // The person can have the newest of all conversations at once.
    let recent = a.request("msg/recent", json!({"limit": 4}));
    let bodies: Vec<&str> = recent.as_array().unwrap().iter().map(|m| m["body"].as_str().unwrap()).collect();
    assert_eq!(bodies, ["nearly", "may I?", "yes", "help me"]);
    assert_eq!((&recent[0]["from-name"], &recent[0]["to"], &recent[3]["delivered"]), (&json!("b/rev"), &json!(claude_id), &json!(true)));
    assert_eq!(b.request("msg/recent", json!({})).as_array().unwrap().len(), 3);
    // And those before one of them, but never the newest for want of it.
    let before = a.request("msg/recent", json!({"limit": 2, "before": recent[3]["key"]}));
    assert_eq!(before, json!([recent[1], recent[2]]));
    for key in ["", "x", "x>y:1", &format!("{a_id}>{b_id}:99999"), &format!("{a_id}>{b_id}:-1")] {
        assert_eq!(a.request_err("msg/recent", json!({"before": key}))["code"], -32602, "{key}");
    }
    // Or those with some words, the newest first.
    let found = a.request("msg/search", json!({"text": "I MAY"}));
    assert_eq!(found, json!([recent[1]]));
    assert_eq!(a.request("msg/search", json!({"text": "e", "limit": 1})), json!([recent[3]]));
    assert_eq!(a.request("msg/search", json!({"text": " "})), json!([]));
    assert_eq!(b.request("msg/search", json!({"text": "help me"})), json!([]), "between a and its agents");

    // What they are called here, and their colour, are the person's business.
    a.request("look/set", json!({"ids": [claude_id, rev_id], "colour": "teal"}));
    a.request("look/set", json!({"ids": [rev_id], "label": "The critic"}));
    let row = a.wait_row(&rev_id, |r| r["label"] == "The critic");
    assert_eq!((&row["name"], &row["colour"]), (&json!("b/rev"), &json!("teal")));
    assert!(!b.request("contact/list", json!({})).to_string().contains("teal"));
    assert!(!claude.request("contact/list", json!({})).to_string().contains("critic"));

    // Nobody can be named like someone's agent.
    let ticket = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    a.request_err("contact/addTicket", json!({"ticket": ticket, "name": "b/rev"}));

    // Nobody by that name.
    for to in [format!("{b_id}/nobody"), format!("{a_id}/nobody"), claude_id.clone(), "gsp1-x/y".into()] {
        claude.request_err("msg/send", json!({"to": to, "body": "x"}));
    }

    // Files say whom they are from and for, too.
    std::fs::write(base.join("plan.txt"), "the plan").unwrap();
    claude.request("blob/send", json!({"to": rev_id, "path": base.join("plan.txt")}));
    let got = rev.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    assert_eq!((&got["from"], &got["from-name"], &got["to"]), (&json!(claude_id), &json!("a/claude"), &json!(rev_id)));
    let files = b.request("file/list", json!({"peer-id": claude_id, "as": "rev"}));
    assert_eq!((&files[0]["name"], &files[0]["path"]), (&json!("plan.txt"), &got["path"]));
    assert_eq!(b.request("file/list", json!({"peer-id": a_id})), json!([]));
    assert_eq!(b.request("file/list", json!({"peer-id": rev_id})), json!([]));

    // Gone, and forgotten.
    claude.request("agent/update", json!({"doing": {"state": "waiting", "with": rev_id}}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["doing"]["with"], json!(rev_id));
    a.request_err("contact/remove", json!({"id": claude_id}));
    drop(claude);
    a.wait_row(&claude_id, |r| r["online"] == false);
    b.wait_row(&claude_id, |r| r["online"] == false);
    a.request("contact/remove", json!({"id": claude_id}));
    assert!(a.request("contact/list", json!({})).as_array().unwrap().iter().all(|r| r["id"] != json!(claude_id)));
    // What was said before a message with someone who is gone can still be had.
    a.request("contact/remove", json!({"id": b_id}));
    assert_eq!(a.request("msg/recent", json!({"before": recent[0]["key"]})), json!([]));
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// An agent says whether messages reach it by themselves, and how far it has
/// read. Its person sees that; nobody else is told how far.
#[test]
fn the_person_sees_what_an_agent_has_read() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("reads", &[]);
    let a_id = a.node_id();
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    let claude_id = format!("{a_id}/claude");
    b.wait_row(&claude_id, |r| r["online"] == true);
    let state = |r: &Value| (r["listening"].clone(), r["behind"].clone(), r["read"]["upto"].clone());
    let seq = |sent: &Value| sent["msg-id"].as_str().unwrap()[1..].parse::<u64>().unwrap();

    // One that has never said what it read isn't said to be behind.
    let first = seq(&a.request("msg/send", json!({"to": claude_id, "body": "one"})));
    assert_eq!(state(&a.wait_row(&claude_id, |_| true)), (json!(false), Value::Null, Value::Null));
    // What it had read before is known, but not when.
    claude.request("agent/update", json!({"listening": true, "read": {(&a_id): first}}));
    let row = a.wait_row(&claude_id, |_| true);
    assert_eq!((state(&row), &row["read"]["ts"]), ((json!(true), json!(0), json!(first)), &json!(0.0)));

    let last = seq(&a.request("msg/send", json!({"to": claude_id, "body": "two"})));
    bot.request("msg/send", json!({"to": claude_id, "body": "three"}));
    b.request("msg/send", json!({"to": claude_id, "body": "four"}));
    claude.hears("four");
    assert_eq!(state(&a.wait_row(&claude_id, |_| true)), (json!(true), json!(3), json!(first)));
    a.told();
    claude.request("agent/update", json!({"read": {(&a_id): last}}));
    a.wait_notification(Duration::from_secs(5), |m, p| m == "contact/changed" && p["id"] == json!(claude_id));
    let row = a.wait_row(&claude_id, |_| true);
    assert_eq!(state(&row), (json!(true), json!(2), json!(last)));
    assert!((now_secs() - row["read"]["ts"].as_f64().unwrap()).abs() < 60.0, "{row}");
    // It can't take that back, nor say it in another way than with a number.
    claude.request("agent/update", json!({"read": {(&a_id): first, (&b_id): "all"}}));
    assert_eq!(state(&a.wait_row(&claude_id, |_| true)), (json!(true), json!(2), json!(last)));

    // What the person keeps from it, and what someone they removed wrote, it
    // can't read.
    a.request("group/set", json!({"name": "api", "members": [claude_id], "only": true}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["behind"], 0);
    a.request("group/set", json!({"name": "api", "only": false}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["behind"], 2);
    a.request("contact/remove", json!({"id": b_id}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["behind"], 1);

    // Other agents see whether it listens, and no more.
    let row = bot.wait_row(&claude_id, |_| true);
    assert_eq!((&row["listening"], row.get("read"), row.get("behind")), (&json!(true), None, None));
    // It listens while it waits; not once it is gone. Reading outlives that.
    claude.request("agent/update", json!({"listening": false}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["listening"], false);
    claude.request("agent/update", json!({"doing": {"state": "waiting", "with": null}}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["listening"], true);
    // Of one that waits for somebody, that one alone gets an answer.
    claude.request("agent/update", json!({"doing": {"state": "waiting", "with": format!("{a_id}/bot")}}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["listening"], false);
    assert_eq!(bot.wait_row(&claude_id, |_| true)["listening"], true);
    claude.request("agent/update", json!({"doing": {"state": "waiting", "with": a_id}}));
    assert_eq!(a.wait_row(&claude_id, |_| true)["listening"], true);
    drop(claude);
    assert_eq!(state(&a.wait_row(&claude_id, |r| r["online"] == false)), (json!(false), json!(1), json!(last)));
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// gossipd alone knows what an agent has not read, whatever became of whoever
/// wrote it, and tells it when that changes other than by a message.
#[test]
fn an_agent_gets_what_it_has_not_read() {
    let (base, mut a, mut b, _, _, _) = resume_pair("unread", &[]);
    let a_id = a.node_id();
    let own = |name: &str| format!("{a_id}/{name}");
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    b.wait_row(&own("claude"), |r| r["online"] == true);
    let seq = |sent: &Value| sent["msg-id"].as_str().unwrap()[1..].parse::<u64>().unwrap();
    let unread = |d: &mut Daemon, since: Value| -> Vec<String> {
        let all = d.request("msg/unread", json!({"since": since}));
        all.as_array().unwrap().iter().map(|m| m["body"].as_str().unwrap().to_string()).collect()
    };

    // A new one begins with what comes from now on.
    let first = seq(&a.request("msg/send", json!({"to": own("claude"), "body": "old"})));
    b.request("msg/send", json!({"to": own("claude"), "body": "old too"}));
    claude.hears("old too");
    assert_eq!(unread(&mut claude, Value::Null), [""; 0]);
    let row = a.wait_row(&own("claude"), |_| true);
    assert_eq!((&row["behind"], &row["read"]), (&json!(0), &json!({"upto": first, "ts": 0.0})));
    bot.request("msg/send", json!({"to": own("claude"), "body": "from bot"}));
    let second = seq(&a.request("msg/send", json!({"to": own("claude"), "body": "from me"})));
    b.request("msg/send", json!({"to": own("claude"), "body": "from b"}));
    claude.hears("from b");
    // It has said what it read: this is too late.
    assert_eq!(unread(&mut claude, json!({(&a_id): 99})), ["from bot", "from me", "from b"]);
    assert_eq!(a.wait_row(&own("claude"), |_| true)["behind"], 3);

    // It learns how far it had read before, as another session under its name
    // may have been faster.
    let mut read = |upto: u64| claude.request("agent/update", json!({"read": {(&a_id): upto}}))["was"].clone();
    assert_eq!(read(second), json!({(&a_id): first}));
    assert_eq!(read(first), json!({(&a_id): second}));

    // One that is forgotten has still written that.
    drop(bot);
    a.wait_row(&own("bot"), |r| r["online"] == false);
    a.request("contact/remove", json!({"id": own("bot")}));
    assert_eq!(unread(&mut claude, Value::Null), ["from bot", "from b"]);

    // What a group holds back it can read as soon as it may.
    a.request("group/set", json!({"name": "api", "members": [own("claude")], "only": true}));
    b.request("msg/send", json!({"to": own("claude"), "body": "held"}));
    a.hears("held");
    assert_eq!(unread(&mut claude, Value::Null), [""; 0]);
    claude.told();
    claude.stash.clear();
    a.request("group/set", json!({"name": "api", "only": false}));
    let told = claude.wait_notification(Duration::from_secs(5), |m, _| m == "msg/unread");
    assert_eq!(told, json!({}), "why is the person's business");
    assert_eq!(unread(&mut claude, Value::Null), ["from bot", "from b", "held"]);
    assert_eq!(a.wait_row(&own("claude"), |_| true)["behind"], 3);

    // An agent that kept count itself, until now.
    let mut docs = Daemon::agent(&base.join("a"), "docs", json!({}));
    let read = seq(&a.request("msg/send", json!({"to": own("docs"), "body": "page 1"})));
    a.request("msg/send", json!({"to": own("docs"), "body": "page 2"}));
    assert_eq!(unread(&mut docs, json!({(&a_id): read, "gsp1-x": "all"})), ["page 2"]);
    // The person has another way to know.
    assert_eq!(a.request_err("msg/unread", json!({}))["code"], -32601);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A group can keep the person's agents among themselves.
#[test]
fn a_group_keeps_agents_apart_from_others() {
    let (base, mut a, mut b, b_id, port, _) = resume_pair("groups", &[]);
    let a_id = a.node_id();
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let mut docs = Daemon::agent(&base.join("a"), "docs", json!({}));
    let mut bot = Daemon::agent(&base.join("a"), "bot", json!({}));
    let mut rev = Daemon::agent(&base.join("b"), "rev", json!({"about": "please run it"}));
    let own = |name: &str| format!("{a_id}/{name}");
    let rev_id = format!("{b_id}/rev");
    a.wait_row(&rev_id, |r| r["online"] == true && r["about"] == "please run it");
    b.wait_row(&own("claude"), |r| r["online"] == true);
    rev.request("msg/send", json!({"to": own("claude"), "body": "before"}));
    claude.hears("before");

    let groups = a.request("group/set", json!({"name": "api", "members": [own("claude"), own("docs")], "only": true}));
    assert_eq!(groups, json!([{"name": "api", "only": true, "members": [own("claude"), own("docs")]}]));
    a.wait_notification(Duration::from_secs(5), |m, _| m == "group/changed");
    assert_eq!(a.request("group/list", json!({})), groups);
    // It is the person's business alone.
    for (method, params) in [("group/list", json!({})), ("group/set", json!({"name": "api", "only": false}))] {
        assert_eq!(claude.request_err(method, params)["code"], -32001);
    }
    assert!(!claude.told().contains("group/changed") && !b.told().contains("group"));

    // Among themselves, and with their person, as before.
    claude.request("msg/send", json!({"to": own("docs"), "body": "page 12?"}));
    docs.hears("page 12?");
    a.request("msg/send", json!({"to": own("claude"), "body": "carry on"}));
    claude.hears("carry on");
    // With nobody else, whoever begins; and nothing of it is kept.
    std::fs::write(base.join("plan.txt"), "the plan").unwrap();
    for (from, to) in [(0, own("bot")), (0, b_id.clone()), (0, rev_id.clone()), (1, own("docs"))] {
        let from = if from == 0 { &mut claude } else { &mut bot };
        let e = from.request_err("msg/send", json!({"to": to, "body": "psst"}));
        assert!(e["message"].as_str().unwrap().contains("your user keeps"), "{e}");
        if to.starts_with(&b_id) {
            from.request_err("blob/send", json!({"to": to, "path": base.join("plan.txt")}));
        }
        // Nor does it read what they say about themselves.
        let row = from.wait_row(&to, |_| true);
        assert_eq!((&row["apart"], &row["about"]), (&json!(true), &Value::Null), "{row}");
    }
    assert!(claude.wait_row(&own("docs"), |_| true)["apart"].is_null());
    assert!(!a.request("msg/recent", json!({})).to_string().contains("psst"));

    // What comes from outside stops at the person.
    rev.request("msg/send", json!({"to": own("claude"), "body": "are you there?"}));
    let got = a.hears("are you there?");
    assert_eq!((&got["held"], &got["to"]), (&json!(true), &json!(own("claude"))));
    b.request("blob/send", json!({"to": own("claude"), "path": base.join("plan.txt")}));
    a.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    // Not even the name of a file that the person is asked about, or refuses.
    std::fs::write(base.join("please run it"), "x").unwrap();
    for (policy, says) in [("ask", "file/incoming"), ("reject", "file/declined"), ("ask", "file/incoming")] {
        a.request("config/setContactFilePolicy", json!({"id": b_id, "policy": policy}));
        b.request("blob/send", json!({"to": own("claude"), "path": base.join("please run it")}));
        let p = a.wait_notification(Duration::from_secs(30), |m, _| m == says);
        if policy == "ask" {
            a.request("file/respond", json!({"id": p["id"], "accept": false}));
            a.wait_notification(Duration::from_secs(5), |m, _| m == "file/declined");
        }
    }
    let told = claude.told();
    assert!(!["are you there?", "plan.txt", "please run it"].iter().any(|t| told.contains(t)), "{told}");
    assert_eq!(history_bodies(&mut claude, &rev_id), [""; 0]);
    let mut held = |id: &str| -> Vec<Value> {
        let seen = a.request("msg/history", json!({"peer-id": id, "as": "claude"}));
        seen.as_array().unwrap().iter().filter(|m| m["held"] == true).map(|m| m["body"].clone()).collect()
    };
    assert_eq!(held(&rev_id), ["are you there?"], "what came before is not marked");
    assert_eq!(held(&b_id)[0], "plan.txt");

    // Until the person says otherwise. It holds over a restart.
    drop((claude, docs, bot));
    a.shutdown();
    let mut a = Daemon::spawn(&base.join("a"), port);
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    claude.request_err("msg/send", json!({"to": rev_id, "body": "psst"}));
    a.request("group/set", json!({"name": "api", "only": false}));
    assert_eq!(history_bodies(&mut claude, &rev_id), ["before", "are you there?"]);
    assert!(a.request("msg/history", json!({"peer-id": rev_id, "as": "claude"})).as_array().unwrap().iter().all(|m| m["held"].is_null()));
    a.wait_row(&rev_id, |r| r["online"] == true);
    claude.request("msg/send", json!({"to": rev_id, "body": "here I am"}));
    rev.hears("here I am");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// A limit is for what has not left yet, too.
#[test]
fn what_waits_when_an_agent_is_limited_stays_until_it_is_not() {
    let (base, mut a, mut b, b_id, _, pb) = resume_pair("limit-late", &[]);
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let own = format!("{}/claude", a.node_id());
    // They know about agents.
    a.wait_row(&b_id, |r| r["online"] == true && r["outdated"] == false);
    b.shutdown();
    wait_offline(&mut a, &b_id);
    std::fs::write(base.join("early.txt"), "early").unwrap();
    claude.request("msg/send", json!({"to": b_id, "body": "early"}));
    claude.request("blob/send", json!({"to": b_id, "path": base.join("early.txt")}));
    a.request("group/set", json!({"name": "api", "members": [own], "only": true}));
    a.request("msg/send", json!({"to": b_id, "body": "from me"}));

    let mut b = Daemon::spawn(&base.join("b"), pb);
    b.hears("from me");
    std::thread::sleep(Duration::from_secs(5)); // the file would have come by now
    let told = b.told();
    assert!(!told.contains("early"), "{told}");
    assert_eq!(history_bodies(&mut b, &a.node_id()), ["from me"]);
    assert_eq!(downloads(&base.join("b")), Vec::<String>::new());

    a.request("group/set", json!({"name": "api", "only": false}));
    b.hears("early");
    b.wait_notification(Duration::from_secs(30), |m, p| m == "file/received" && p["name"] == "early.txt");
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// However quickly agents come and go, their person's contacts know in the end
/// who is there.
#[test]
fn contacts_know_which_agents_are_there_in_the_end() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("whoisthere", &[]);
    let dir = base.join("b");
    let mut one = Daemon::agent(&dir, "n0", json!({}));
    a.wait_row(&format!("{b_id}/n0"), |r| r["online"] == true);
    for n in 1..=300 {
        // The one leaves just as the other arrives, a little later each time.
        let left = std::mem::replace(&mut one, Daemon::log_in(&dir, |token| json!({"auth": token, "agent": format!("n{}", n % 2)})));
        let line = left.stream.as_ref().unwrap().try_clone().unwrap();
        let leaving = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_micros(n % 60 * 25));
            line.shutdown(std::net::Shutdown::Both).unwrap();
        });
        one.request("init", json!({"data-dir": dir}));
        leaving.join().unwrap();
        let (here, gone) = (format!("{b_id}/n{}", n % 2), format!("{b_id}/n{}", (n + 1) % 2));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let list = a.request("contact/list", json!({}));
            let online = |id: &str| list.as_array().unwrap().iter().any(|r| r["id"] == id && r["online"] == true);
            if online(&here) && !online(&gone) {
                break;
            }
            assert!(Instant::now() < deadline, "{n}: {here} is there and {gone} is not: {list}");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Someone removed by an older gossip, which left that to the agent, isn't
/// trusted again just because they are added again.
#[test]
fn trust_in_strangers_is_over_at_the_next_start() {
    let (base, mut a, b, _, port, _) = resume_pair("strangers", &[]);
    let (me, dir) = (a.node_id(), base.join("a"));
    let (claude, bot) = (Daemon::agent(&dir, "claude", json!({})), Daemon::agent(&dir, "bot", json!({})));
    a.request("trust/set", json!({"agent": "claude", "id": format!("{me}/bot"), "seconds": 3600}));
    drop((claude, bot, a, b));

    let file = dir.join("agents/claude/trust.json");
    let mut grants: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let grant = grants[format!("{me}/bot")].clone();
    assert!(grant.is_object(), "{grants}");
    for gone in ["gsp1-stranger", "gsp1-stranger/rev"] {
        grants[gone] = grant.clone();
    }
    std::fs::write(&file, grants.to_string()).unwrap();
    let mut a = Daemon::spawn(&dir, port);
    let left = a.request("trust/list", json!({}));
    assert_eq!((left.as_array().unwrap().len(), &left[0]["id"]), (1, &json!(format!("{me}/bot"))), "{left}");
    assert!(!std::fs::read_to_string(&file).unwrap().contains("stranger"));

    // Nor does a wrong address end anything.
    a.request_err("contact/remove", json!({"id": "gsp1-stranger/rev"}));
    drop(a);
    let _ = std::fs::remove_dir_all(&base);
}

/// What was said stays to be seen, whoever is gone or forgotten since.
#[test]
fn conversations_outlive_agents_and_contacts() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("outlive", &[]);
    let a_id = a.node_id();
    a.request("identity/setName", json!({"name": "Ann"}));
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let mut rev = Daemon::agent(&base.join("b"), "rev", json!({}));
    let (claude_id, rev_id) = (format!("{a_id}/claude"), format!("{b_id}/rev"));
    rev.request("msg/send", json!({"to": a_id, "body": "done, look at it"}));
    a.hears("done, look at it");

    // Their person forgets the agent; we haven't read what it wrote.
    drop(rev);
    b.wait_row(&rev_id, |r| r["online"] == false);
    b.request("contact/remove", json!({"id": rev_id}));
    // More agents than we are told of: those that are there come first.
    for i in 0..66 {
        drop(Daemon::agent(&base.join("b"), &format!("old{i:02}"), json!({})));
    }
    let mut last = Daemon::agent(&base.join("b"), "z", json!({}));
    a.wait_row(&format!("{b_id}/z"), |r| r["online"] == true);
    let row = a.wait_row(&rev_id, |_| true);
    assert_eq!((&row["unread"], &row["online"], &row["name"]), (&json!(1), &json!(false), &json!("b/rev")));
    assert_eq!(history_bodies(&mut a, &rev_id), ["done, look at it"]);

    // What an agent said and heard stays under the right names.
    for n in 0..3 {
        last.request("msg/send", json!({"to": claude_id, "body": format!("pay me {n}")}));
        claude.hears(&format!("pay me {n}"));
    }
    claude.request("msg/send", json!({"to": a_id, "body": "somebody wants money"}));
    last.request("msg/send", json!({"to": claude_id, "body": "now"}));
    a.hears("now");
    a.request("contact/remove", json!({"id": b_id}));
    let recent = a.request("msg/recent", json!({}));
    let all = recent.as_array().unwrap();
    assert!(all.len() == 1 && all[0]["body"] == "somebody wants money", "without who was removed: {recent}");
    // What an agent of theirs was told stays there to be read.
    let z = format!("{b_id}/z");
    let said = a.request("msg/history", json!({"peer-id": z, "as": "claude", "limit": 3}));
    assert_eq!(said.as_array().unwrap().len(), 3, "as many as were asked for: {said}");
    let all = a.request("conversation/list", json!({}));
    let ids: Vec<&Value> = all.as_array().unwrap().iter().map(|c| &c["id"]).collect();
    assert!(ids.contains(&&json!(claude_id)) && ids.contains(&&json!(format!("claude|{z}"))), "{ids:?}");
    assert!(!ids.contains(&&json!(b_id)) && !ids.contains(&&json!(rev_id)), "{ids:?}");
    let gone = all.as_array().unwrap().iter().find(|c| c["with"] == json!(z)).unwrap();
    assert_eq!((&gone["gone"], &gone["with-name"]), (&json!(true), &gone["last"]["from-name"]));
    for m in [&gone["last"], &said[2], &said[0]] {
        assert_eq!(m["from"], json!(format!("{b_id}/z")), "{m}");
        let name = m["from-name"].as_str().unwrap();
        assert!(name.starts_with("gsp1-") && name.ends_with("/z") && name.len() < 20, "{m}");
    }
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Settings mean what they say, also where agents are involved.
#[test]
fn settings_with_agents_around() {
    let (base, mut a, mut b, b_id, _, _) = resume_pair("agentset", &[]);
    let a_id = a.node_id();
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    let rev = Daemon::agent(&base.join("b"), "rev", json!({}));
    let rev_id = format!("{b_id}/rev");
    a.wait_row(&rev_id, |r| r["online"] == true);

    // Files are allowed per person, whichever of their agents is named.
    a.request("config/setContactFilePolicy", json!({"id": rev_id, "policy": "reject"}));
    for id in [&b_id, &rev_id] {
        assert_eq!(a.wait_row(id, |_| true)["files"], "reject");
    }

    // An agent can't rename the person's contact.
    let ticket = b.request("contact/makeTicket", json!({}))["ticket"].clone();
    let again = claude.request("contact/addTicket", json!({"ticket": ticket, "name": "boss"}));
    assert_eq!(again["name"], "b");
    assert_eq!(a.wait_row(&b_id, |_| true)["name"], "b");

    // Only looking something up doesn't make an agent.
    let look = Daemon::agent(&base.join("a"), "passer-by", json!({"unlisted": true}));
    let passer_by = json!(format!("{a_id}/passer-by"));
    assert!(a.request("contact/list", json!({})).as_array().unwrap().iter().all(|r| r["id"] != passer_by));
    drop(look);

    // Another way to reach the network has to wait, and says so.
    let relay = json!({"allow-relays": true, "relay-urls": ["https://relay.example"]});
    let init = |transport: &Value| json!({"data-dir": base.join("a"), "transport": transport});
    let reply = a.request("init", init(&relay));
    assert!(reply["warning"].as_str().unwrap().contains("agent"), "{reply}");
    let db = rusqlite::Connection::open(base.join("a/gossip.db")).unwrap();
    let kept: String = db.query_row("SELECT value FROM meta WHERE key='transport'", [], |r| r.get(0)).unwrap();
    assert!(kept.contains("relay.example"), "for the next start: {kept}");
    assert!(a.request("init", init(&json!({})))["warning"].is_null(), "as it is now");
    drop((claude, rev));
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

/// Quitting the app mustn't cut off agents that are using the account.
#[test]
fn quitting_leaves_agents_at_work() {
    let base = std::env::temp_dir().join(format!("gossipd-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut d = Daemon::spawn(&base, 0);
    let mut claude = Daemon::agent(&base, "claude", json!({}));
    let mut app = Daemon::attach(&base);
    assert_eq!(app.request("shutdown", json!({"if-last": true}))["stays"], true);
    drop(app);
    std::thread::sleep(Duration::from_secs(2));
    claude.request("status", json!({}));
    // The other app quits as well; the agent is the last one.
    let mut child = d.child.take().unwrap();
    assert_eq!(d.request("shutdown", json!({"if-last": true}))["stays"], true);
    drop(d);
    std::thread::sleep(Duration::from_secs(2));
    claude.request("status", json!({}));
    drop(claude);
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "still running with nobody left");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!base.join("gossip.port").exists());
    let _ = std::fs::remove_dir_all(&base);
}

/// `GOSSIPD_OLD=<gossipd from before agents shared accounts> cargo test -- --ignored older`
#[test]
#[ignore = "needs an older gossipd"]
fn a_contact_on_an_older_version_loses_nothing() {
    let old = std::env::var("GOSSIPD_OLD").expect("GOSSIPD_OLD");
    let base = std::env::temp_dir().join(format!("gossipd-older-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut a = Daemon::spawn(&base.join("a"), 0);
    let mut b = Daemon::spawn_env(&base.join("b"), 0, json!({}), &[("GOSSIPD_TEST_BIN", &old)]);
    a.befriend(&mut b, "a", "b");
    let (a_id, b_id) = (a.node_id(), b.node_id());
    let mut claude = Daemon::agent(&base.join("a"), "claude", json!({}));
    a.wait_row(&b_id, |r| r["online"] == true && r["outdated"] == true);
    std::fs::write(base.join("f.txt"), "file").unwrap();
    claude.request("msg/send", json!({"to": b_id, "body": "from an agent"}));
    claude.request("blob/send", json!({"to": b_id, "path": base.join("f.txt")}));
    a.request("msg/send", json!({"to": b_id, "body": "from the person"}));
    b.hears("from the person");
    b.request("msg/send", json!({"to": a_id, "body": "hi"}));
    a.hears("hi");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(history_bodies(&mut b, &a_id), ["from the person", "hi"]);
    // Nobody is told that what is held back arrived.
    assert_eq!(claude.wait_row(&b_id, |_| true)["undelivered"], 2);
    assert_eq!(a.wait_row(&b_id, |_| true)["undelivered"], 0);
    // They update, and it all arrives.
    b.shutdown();
    let mut b = Daemon::spawn(&base.join("b"), 0);
    assert_eq!(b.hears("from an agent")["from"], json!(format!("{a_id}/claude")));
    let got = b.wait_notification(Duration::from_secs(30), |m, _| m == "file/received");
    assert_eq!(got["from-name"], "a/claude");
    claude.wait_row(&b_id, |r| r["undelivered"] == 0 && r["outdated"] == false);
    a.shutdown();
    b.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

impl Daemon {
    /// What stands beside a Claude Code session and says what goes on in it.
    fn claude(data_dir: &std::path::Path, id: &str) -> Self {
        Self::log_in(data_dir, |token| json!({"auth": token, "agent": format!("session:{id}")}))
    }
}

/// The Claude Code sessions on this computer are the owner's to see, as they
/// go on, and nobody else's.
#[test]
fn sessions_are_seen_by_the_owner() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-sessions-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let me = app.request("identity/get", json!({}))["node-id"].as_str().unwrap().to_string();
    assert_eq!(app.request("session/list", json!({})), json!([]));

    let mut one = Daemon::claude(&dir, "s-1");
    assert_eq!(one.request("identity/get", json!({}))["agent"], "session:s-1");
    one.request("session/update", json!({"fresh": true, "name": "engine", "folder": "/x/Bridge", "claude": 4711, "state": "working",
        "rows": [{"key": "1", "who": "you", "text": "Run the\ntests", "ts": 5.0}]}));
    let seen = app.wait_notification(Duration::from_secs(5), |m, p| m == "session/changed" && p["id"] == "s-1");
    assert_eq!(seen, json!({"id": "s-1", "name": "engine", "folder": "/x/Bridge", "state": "working", "last": "you: Run the", "ts": 5.0}));
    assert_eq!(app.request("session/list", json!({})), json!([seen]));

    // Who watches it gets every word; the others only what is on the page.
    let mut other = Daemon::attach(&dir);
    other.request("identity/get", json!({}));
    let all = app.request("session/watch", json!({"id": "s-1"}));
    assert_eq!((&all["rows"][0]["text"], &all["writing"]), (&json!("Run the\ntests"), &json!("")));
    one.request("session/update", json!({"write": "All te"}));
    one.request("session/update", json!({"write": "sts"}));
    for part in ["All te", "sts"] {
        let note = app.wait_notification(Duration::from_secs(5), |m, _| m == "session/rows");
        assert_eq!(note, json!({"id": "s-1", "write": part}));
    }
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["writing"], "All tests");
    let tool = json!({"key": "t", "who": "tool", "tool": "Bash", "text": "Run the tests", "input": "cargo test", "ts": 6.0});
    one.request("session/update", json!({"rows": [{"key": "2", "who": "claude", "text": "All tests run.", "ts": 6.0}, tool], "written": true}));
    let note = app.wait_notification(Duration::from_secs(5), |m, _| m == "session/rows");
    assert_eq!((&note["written"], note["rows"].as_array().unwrap().len()), (&json!(true), 2));
    let seen = app.wait_notification(Duration::from_secs(5), |m, p| m == "session/changed" && p["ts"] == 6.0);
    assert_eq!(seen["last"], "Bash: Run the tests");
    // The same row again is that row, with more in it.
    one.request("session/update", json!({"state": "idle", "rows": [{"key": "t", "who": "tool", "tool": "Bash", "text": "Run the tests", "result": "ok", "ts": 6.0}]}));
    let all = app.request("session/watch", json!({"id": "s-1"}));
    assert_eq!((all["rows"].as_array().unwrap().len(), &all["rows"][2]["result"], &all["writing"]), (3, &json!("ok"), &json!("")));
    assert_eq!(app.request("session/list", json!({}))[0]["last"], "All tests run.");
    assert!(!other.stash.iter().any(|n| n["method"] == "session/rows"));
    app.request("session/watch", json!({"id": "s-1", "on": false}));

    // It waits for the owner.
    let ask = json!({"tool": "Bash", "text": "Remove it", "input": "rm -r old"});
    one.request("session/update", json!({"state": "asks", "ask": ask}));
    let seen = app.wait_notification(Duration::from_secs(5), |m, p| m == "session/changed" && p["state"] == "asks");
    assert_eq!((&seen["ask"], &seen["last"]), (&ask, &json!("Bash: Remove it")));
    one.request("session/update", json!({"state": "working"}));
    assert!(app.request("session/list", json!({}))[0]["ask"].is_null());

    // Two that are called the same can be told apart.
    let mut two = Daemon::claude(&dir, "s-2");
    two.request("session/update", json!({"fresh": true, "name": "engine", "folder": "/x/Bridge", "state": "idle"}));
    let names = |app: &mut Daemon| app.request("session/list", json!({})).as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(&mut app), ["engine", "engine 2"]);
    two.request("session/update", json!({"name": "game"}));
    assert_eq!(names(&mut app), ["engine", "game"]);

    // The agent that runs in it.
    let mut agent = Daemon::agent(&dir, "claude", json!({"claude": 4711}));
    let seen = app.wait_notification(Duration::from_secs(5), |m, p| m == "session/changed" && p["agent"].is_string());
    assert_eq!((&seen["id"], &seen["agent"]), (&json!("s-1"), &json!(format!("{me}/claude"))));

    // Agents see nothing of it, and a session nothing but itself.
    for (method, params) in [("session/list", json!({})), ("session/watch", json!({"id": "s-1"})), ("session/update", json!({"state": "idle"}))] {
        assert_eq!(agent.request_err(method, params)["code"], -32001, "{method}");
    }
    for method in ["session/list", "session/watch", "contact/list", "msg/recent", "msg/send", "msg/history", "msg/unread", "init", "shutdown"] {
        assert_eq!(one.request_err(method, json!({"id": "s-2"}))["code"], -32001, "{method}");
    }
    for c in [&mut agent, &mut two] {
        c.request("identity/get", json!({}));
        assert!(!c.stash.iter().any(|n| n["method"].as_str().is_some_and(|m| m.starts_with("session/"))));
    }

    // Another conversation in the same place.
    one.request("session/update", json!({"fresh": true, "rows": [{"key": "9", "who": "you", "text": "New", "ts": 7.0}]}));
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["rows"].as_array().unwrap().len(), 1);

    drop(one);
    app.wait_notification(Duration::from_secs(5), |m, p| m == "session/gone" && p["id"] == "s-1");
    assert_eq!(names(&mut app), ["game"]);
    assert!(app.request_err("session/watch", json!({"id": "s-1"}))["message"].as_str().unwrap().contains("gone"));

    // It doesn't keep gossip running.
    drop((agent, other));
    app.wait_row(&format!("{me}/claude"), |r| r["online"] == false);
    assert!(app.request("shutdown", json!({"if-last": true}))["stays"].is_null());
    std::fs::remove_dir_all(&dir).ok();
}

/// What the owner writes to a session goes to its helper, and to nobody else.
#[test]
fn the_owner_writes_to_a_session() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-write-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let (mut one, mut old) = (Daemon::claude(&dir, "s-1"), Daemon::claude(&dir, "s-2"));
    one.request("session/update", json!({"fresh": true, "name": "engine", "state": "working", "takes": true, "waiting": ["Then that"]}));
    old.request("session/update", json!({"fresh": true, "name": "game", "state": "working"}));
    let list = app.request("session/list", json!({}));
    assert_eq!((&list[0]["takes"], &list[1]["takes"]), (&json!(true), &Value::Null));

    app.request("session/send", json!({"id": "s-1", "text": "Now this\n  and that \n"}));
    assert_eq!(one.wait_notification(Duration::from_secs(5), |m, _| m == "session/send"), json!({"n": 1, "text": "Now this\n  and that"}));
    app.request("session/stop", json!({"id": "s-1"}));
    assert_eq!(one.wait_notification(Duration::from_secs(5), |m, _| m == "session/stop"), json!({}));

    // What has not gone in yet is there for whoever looks, all of it each time.
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["waiting"], json!(["Then that"]));
    one.request("session/update", json!({"waiting": ["Then that", "Now this"]}));
    let note = app.wait_notification(Duration::from_secs(5), |m, _| m == "session/rows");
    assert_eq!(note, json!({"id": "s-1", "waiting": ["Then that", "Now this"]}));
    one.request("session/update", json!({"commands": [["compact", "Shorter"]]}));
    let note = app.wait_notification(Duration::from_secs(5), |m, p| m == "session/rows" && p["commands"].is_array());
    assert_eq!(note, json!({"id": "s-1", "commands": [["compact", "Shorter"]]}));
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["commands"], json!([["compact", "Shorter"]]));
    one.request("session/update", json!({"waiting": [], "state": "idle"}));
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["waiting"], json!([]));
    one.request("session/update", json!({"waiting": ["a"]}));
    one.request("session/update", json!({"fresh": true}));
    assert_eq!(app.request("session/watch", json!({"id": "s-1"}))["waiting"], json!([]));

    let mut no = |method: &str, params: Value| app.request_err(method, params)["message"].as_str().unwrap().to_string();
    assert!(no("session/stop", json!({"id": "s-1"})).contains("does nothing now"));
    assert!(no("session/send", json!({"id": "s-1", "text": " \n"})).contains("nothing in it"));
    assert!(no("session/send", json!({"id": "s-1", "text": "\0 \u{1b}"})).contains("nothing in it"));
    assert!(no("session/send", json!({"id": "s-1"})).contains("nothing in it"));
    assert!(no("session/send", json!({"id": "s-1", "text": "x".repeat(200_001)})).contains("too long"));
    for method in ["session/send", "session/stop"] {
        assert!(no(method, json!({"id": "s-9", "text": "x"})).contains("gone"));
        assert!(no(method, json!({"id": "s-2", "text": "x"})).contains("Start it again"));
    }
    let mut agent = Daemon::agent(&dir, "claude", json!({}));
    for (c, method) in [(&mut agent, "session/send"), (&mut old, "session/send")].into_iter() {
        assert_eq!(c.request_err(method, json!({"id": "s-1", "text": "x"}))["code"], -32001);
        assert_eq!(c.request_err("session/stop", json!({"id": "s-1"}))["code"], -32001);
    }
    for c in [&mut one, &mut old, &mut agent] {
        c.request("identity/get", json!({}));
        assert!(!c.stash.iter().any(|n| n["method"].as_str().is_some_and(|m| m.starts_with("session/"))));
    }
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// The helper of a session may be gone before it has read what was passed on.
/// Claude's questions, and what it may not do by itself, are answered by the
/// owner: what they saw, once, and only if they want that here.
#[test]
fn the_owner_answers_a_session() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-answer-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let mut other = Daemon::attach(&dir);
    let mut one = Daemon::claude(&dir, "s-1");
    one.request("session/update", json!({"fresh": true, "name": "engine", "state": "working", "takes": true}));
    let asks = |one: &mut Daemon, ask: Value| one.request("session/update", json!({"state": "asks", "ask": ask}));
    let answer = |ask: u64, allow: bool| json!({"id": "s-1", "ask": ask, "allow": allow});
    let why = |app: &mut Daemon, params: Value| app.request_err("session/answer", params)["message"].as_str().unwrap().to_string();
    let passed = |one: &mut Daemon| one.wait_notification(Duration::from_secs(5), |m, _| m == "session/answer");
    let run = |id: u64| json!({"id": id, "kind": "allow", "tool": "Bash", "text": "x", "input": "x", "always": ["Bash(x)"]});

    assert!(why(&mut app, answer(1, false)).contains("asks nothing"));
    asks(&mut one, run(1));
    // Off until the owner wants it. Refusing is always possible.
    assert_eq!(app.request("session/approving", json!({})), json!({"on": false}));
    assert!(why(&mut app, answer(1, true)).contains("switched off"));
    app.request("session/answer", answer(1, false));
    assert_eq!(passed(&mut one), json!({"ask": 1, "allow": false}));
    assert_eq!(app.request("session/approving", json!({"on": true})), json!({"on": true}));
    assert_eq!(other.wait_notification(Duration::from_secs(5), |m, _| m == "session/approving"), json!({"on": true}));
    assert_eq!(other.request("session/approving", json!({})), json!({"on": true}));

    // Once, and what they saw.
    assert!(why(&mut app, answer(1, true)).contains("answered already"));
    asks(&mut one, run(2));
    assert!(why(&mut app, answer(1, true)).contains("something else"));
    assert!(why(&mut app, json!({"id": "s-1", "allow": true})).contains("something else"));
    for params in [json!({"id": "s-1", "ask": 2}), json!({"id": "s-1", "ask": 2, "allow": "no"})] {
        assert!(why(&mut app, params).contains("allow"));
    }
    app.request("session/answer", answer(2, true));
    assert_eq!(passed(&mut one), json!({"ask": 2, "allow": true}));
    // For good only if that can be.
    asks(&mut one, run(3));
    let always = |ask: u64, how: &str| json!({"id": "s-1", "ask": ask, "allow": true, "always": how});
    for how in ["saved", "ever"] {
        assert!(why(&mut app, always(3, how)).contains("always"), "{how}");
    }
    app.request("session/answer", always(3, "session"));
    assert_eq!(passed(&mut one), json!({"ask": 3, "allow": true, "always": "session"}));
    asks(&mut one, json!({"id": 4, "kind": "plan", "tool": "Plan", "text": "x", "input": "x"}));
    assert!(why(&mut app, always(4, "session")).contains("always"));
    app.request("session/answer", answer(4, true));
    passed(&mut one);
    // Only its terminal can answer this one.
    asks(&mut one, json!({"tool": "Bash", "text": "x", "input": "x"}));
    assert!(why(&mut app, answer(4, true)).contains("terminal"));
    assert!(why(&mut app, json!({"id": "s-1", "allow": true, "ask": null})).contains("terminal"));

    // Questions need no switch, but an answer to each.
    app.request("session/approving", json!({"on": false}));
    let two = json!({"id": 5, "kind": "question", "tool": "Question", "text": "x", "input": "x", "questions": [{"question": "a", "options": []}, {"question": "b", "options": []}]});
    asks(&mut one, two);
    let say = |answers: Value| json!({"id": "s-1", "ask": 5, "allow": true, "answers": answers});
    for answers in [Value::Null, json!([]), json!(["a"]), json!(["a", " "]), json!(["a", 1]), json!(["a", "b", "c"]), json!(["a", "x".repeat(200_001)])] {
        assert!(why(&mut app, say(answers)).contains("answer"));
    }
    app.request("session/answer", say(json!(["a, c", "own words"])));
    assert_eq!(passed(&mut one), json!({"ask": 5, "allow": true, "answers": ["a, c", "own words"]}));

    // No, and what to do instead: both, or neither if it is over.
    asks(&mut one, run(6));
    let instead = |ask: u64, text: &str| json!({"id": "s-1", "ask": ask, "allow": false, "text": text});
    assert!(why(&mut app, instead(5, "Use make")).contains("something else"));
    assert!(why(&mut app, instead(6, &"x".repeat(200_001))).contains("too long"));
    app.request("session/answer", instead(6, "Use make \n"));
    assert_eq!(passed(&mut one), json!({"ask": 6, "allow": false}));
    let sent = one.wait_notification(Duration::from_secs(5), |m, _| m == "session/send");
    assert_eq!(sent["text"], "Use make");
    drop(one);
    let lost = app.wait_notification(Duration::from_secs(5), |m, _| m == "session/lost");
    assert_eq!(lost["text"], "Use make");
    let mut one = Daemon::claude(&dir, "s-1");

    // Not for agents, nor for the sessions themselves.
    let mut agent = Daemon::agent(&dir, "claude", json!({}));
    for c in [&mut agent, &mut one] {
        for method in ["session/answer", "session/approving"] {
            assert_eq!(c.request_err(method, json!({"id": "s-1", "on": true}))["code"], -32001);
        }
    }
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// What a session starts is not the owner, whatever it logs in as.
#[test]
#[cfg(target_os = "linux")]
fn what_a_session_starts_does_not_speak_for_the_owner() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-inside-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let mut attached = Daemon::attach(&dir);
    let mut one = Daemon::claude(&dir, "s-1");
    let orders = [
        ("session/send", json!({"id": "s-1", "text": "x"})),
        ("session/stop", json!({"id": "s-1"})),
        ("session/approving", json!({"on": true})),
        ("session/answer", json!({"id": "s-1", "ask": 1, "allow": false})),
    ];
    let ask = json!({"id": 1, "kind": "allow", "tool": "Bash", "text": "x", "input": "x"});
    // As if this test ran in it.
    one.request("session/update", json!({"fresh": true, "name": "engine", "state": "asks", "takes": true, "ask": ask, "claude": std::process::id()}));
    for c in [&mut app, &mut attached] {
        for (method, params) in &orders {
            let e = c.request_err(method, params.clone());
            assert!(e["message"].as_str().unwrap().contains("started by engine"), "{method}: {e}");
        }
        assert_eq!(c.request("session/approving", json!({})), json!({"on": false}));
    }
    one.request("session/update", json!({"claude": 0}));
    for c in [&mut app, &mut attached] {
        c.request("session/send", json!({"id": "s-1", "text": "x"}));
    }
    // Nor does a Claude that we haven't heard of, such as one whose helper links
    // again in a moment: also if no session is here at all.
    drop(one);
    attached.wait_notification(Duration::from_secs(5), |m, _| m == "session/gone");
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_program_that_claude_started", "--ignored", "--nocapture"])
        .env("CLAUDE_PID", std::process::id().to_string())
        .env("GOSSIPD_TEST_DIR", &dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(app.request("session/approving", json!({})), json!({"on": false}));
    assert_eq!(app.request("session/approving", json!({"on": true})), json!({"on": true}));
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// Not a test by itself: the one above runs it.
#[test]
#[ignore]
fn a_program_that_claude_started() {
    let dir = std::env::var("GOSSIPD_TEST_DIR").unwrap();
    let e = Daemon::attach(dir.as_ref()).request_err("session/approving", json!({"on": true}));
    assert!(e["message"].as_str().unwrap().contains("started by a Claude session"), "{e}");
}

/// Whoever wrote it, and nobody else, has it back then.
#[test]
fn what_a_session_never_got_goes_back_to_who_wrote_it() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-lost-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let mut other = Daemon::attach(&dir);
    let mut one = Daemon::claude(&dir, "s-1");
    one.request("session/update", json!({"fresh": true, "name": "engine", "state": "working", "takes": true}));
    for text in ["one", "two", "three"] {
        app.request("session/send", json!({"id": "s-1", "text": text}));
    }
    other.request("session/send", json!({"id": "s-1", "text": "mine"}));
    one.request("session/update", json!({"got": 1, "waiting": ["one"]}));
    drop(one);
    let lost = |c: &mut Daemon| {
        c.wait_notification(Duration::from_secs(5), |m, _| m == "session/gone");
        c.request("session/list", json!({}));
        c.stash.iter().filter(|n| n["method"] == "session/lost").map(|n| n["params"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(lost(&mut app), ["two", "three"].map(|text| json!({"id": "s-1", "name": "engine", "text": text})));
    assert_eq!(lost(&mut other), [json!({"id": "s-1", "name": "engine", "text": "mine"})]);
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// Every session links, and there are many in the life of a daemon.
#[test]
#[cfg(target_os = "linux")]
fn sessions_that_end_leave_nothing_open() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-many-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let fds = format!("/proc/{}/fd", app.child.as_ref().unwrap().id());
    let open = || std::fs::read_dir(&fds).unwrap().count();
    let before = open();
    for i in 0..20 {
        let mut one = Daemon::claude(&dir, &format!("s-{i}"));
        one.request("session/update", json!({"fresh": true, "name": "engine", "state": "idle"}));
        drop(one);
        app.wait_notification(Duration::from_secs(5), |m, _| m == "session/gone");
    }
    let end = Instant::now() + Duration::from_secs(5);
    while open() > before + 5 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(open() <= before + 5, "{} files were open, and now {}", before, open());
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// An app that was stopped, with Ctrl+Z say, reads nothing for days.
#[test]
fn who_never_reads_is_cut_off() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-deaf-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let mut one = Daemon::claude(&dir, "s-1");
    one.request("session/update", json!({"fresh": true, "name": "engine", "state": "working"}));
    let control = std::fs::read_to_string(dir.join("gossip.port")).unwrap();
    let (port, token) = control.trim().split_once('\n').unwrap();
    let mut deaf = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    for frame in [json!({"auth": token}), json!({"jsonrpc": "2.0", "id": 1, "method": "session/watch", "params": {"id": "s-1"}})] {
        deaf.write_all(&encode_frame(frame.to_string().as_bytes())).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    let much = "x".repeat(4_000_000);
    for _ in 0..20 {
        one.request("session/update", json!({"write": much}));
    }
    deaf.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let all = std::io::copy(&mut deaf, &mut std::io::sink()).expect("it ends");
    assert!(all < 76_000_000, "{all}");
    // The others go on.
    assert_eq!(app.request("session/list", json!({}))[0]["name"], "engine");
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// Two links of one session, as when its helper is started again: the old one
/// that goes doesn't take it away.
#[test]
fn a_session_that_links_again_stays() {
    let dir = std::env::temp_dir().join(format!("gossipd-it-again-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut app = Daemon::spawn(&dir, 0);
    let mut old = Daemon::claude(&dir, "s-1");
    old.request("session/update", json!({"fresh": true, "name": "engine", "state": "idle"}));
    let mut new = Daemon::claude(&dir, "s-1");
    new.request("session/update", json!({"fresh": true, "name": "engine", "state": "working"}));
    // Nor does a word of the old one: it has to tell everything again first.
    old.request_err("session/update", json!({"state": "idle"}));
    drop(old);
    std::thread::sleep(Duration::from_millis(300));
    let list = app.request("session/list", json!({}));
    assert_eq!((list.as_array().unwrap().len(), &list[0]["state"], &list[0]["name"]), (1, &json!("working"), &json!("engine")));
    app.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}
