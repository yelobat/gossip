use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gossipd_core::frame::{encode_frame, FrameDecoder};
use serde_json::{json, Value};

pub use gossipd_core::trust::parse_duration;
pub use serde_json;

type Answer = Result<Value, String>;

pub struct Notification {
    pub method: String,
    pub params: Value,
    /// It is the answer to this `Client::post` instead.
    pub answer: Option<(u64, Answer)>,
}

/// Who waits for which reply (nobody: it goes with the notifications); `None`
/// once the daemon is gone.
type Pending = Arc<Mutex<Option<HashMap<u64, Option<Sender<Answer>>>>>>;

pub struct Client {
    child: Option<Child>,
    writer: Mutex<Box<dyn Write + Send>>,
    next_id: AtomicU64,
    pending: Pending,
    /// Of a shared daemon: our reader holds it open too.
    stream: Option<TcpStream>,
}

impl Client {
    /// Launch a private daemon and talk to it over its stdio. The daemon dies
    /// when this client is dropped.
    pub fn spawn(command: &[String]) -> std::io::Result<(Self, Receiver<Notification>)> {
        let mut child = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let writer = Box::new(child.stdin.take().expect("piped stdin"));
        let reader = Box::new(child.stdout.take().expect("piped stdout"));
        Ok(Self::from_io(reader, writer, Some(child)))
    }

    /// Attach to a daemon already listening on its control port. `control_file`
    /// holds `port\ntoken` (written by the daemon). Dropping this client leaves
    /// the daemon running for other clients.
    pub fn connect(control_file: &str) -> std::io::Result<(Self, Receiver<Notification>)> {
        Self::connect_as(control_file, None)
    }

    /// The same, as `agent` of the person whose profile it is, if given.
    pub fn connect_as(control_file: &str, agent: Option<&str>) -> std::io::Result<(Self, Receiver<Notification>)> {
        let (port, token) = read_control(control_file)?;
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_nodelay(true).ok();
        let reader = Box::new(stream.try_clone()?);
        let mut login = json!({"auth": token});
        if let Some(agent) = agent {
            login["agent"] = json!(agent);
        }
        let auth = encode_frame(login.to_string().as_bytes());
        stream.write_all(&auth)?;
        stream.flush()?;
        let ours = stream.try_clone()?;
        let (mut client, notes) = Self::from_io(reader, Box::new(stream), None);
        client.stream = Some(ours);
        // A TCP accept proves nothing: a stale control file may point at a
        // port some other program (or another profile's daemon) now owns.
        let me = client
            .request_timeout("identity/get", json!({}), Duration::from_secs(2))
            .map_err(|e| std::io::Error::other(format!("no gossipd answering on port {port}: {e}")))?;
        if agent.is_some_and(|a| me["agent"] != a) {
            // It let us in as the person themselves.
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "the gossip that is running is an older version, without agents; update and restart it",
            ));
        }
        Ok((client, notes))
    }

    /// Attach to the shared daemon for this profile, starting it as a background
    /// service (listening on a loopback control port) if nothing is up yet.
    pub fn connect_or_spawn(
        control_file: &str,
        command: &[String],
    ) -> std::io::Result<(Self, Receiver<Notification>)> {
        Self::connect_or_spawn_logging(control_file, command, None, Stdio::inherit)
    }

    /// The same, with the log of a daemon we start going to `log`: a program
    /// that draws on the whole terminal can't have it written there. Only called
    /// if we do start one, as another may be writing to the same file. `agent`:
    /// see `connect_as`.
    pub fn connect_or_spawn_logging(
        control_file: &str,
        command: &[String],
        agent: Option<&str>,
        log: impl FnOnce() -> Stdio,
    ) -> std::io::Result<(Self, Receiver<Notification>)> {
        // None: nobody there (yet).
        let attach = || match Self::connect_as(control_file, agent) {
            Err(e) if e.kind() != std::io::ErrorKind::Unsupported => None,
            done => Some(done),
        };
        if let Some(done) = attach() {
            return done;
        }
        #[cfg(windows)]
        keep_our_pipes();
        let mut start = Command::new(&command[0]);
        start
            .args(&command[1..])
            .env("GOSSIPD_CONTROL", control_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log());
        // Not in our terminal: closing that, or Ctrl+C there, would end it for
        // every agent and app that uses it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut start, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut start, 0x0800_0000); // CREATE_NO_WINDOW
        let mut child = start.spawn()?;
        // Up to 15s: a previous daemon for this profile may still be shutting
        // down, and ours waits for its lock before it listens.
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut exited = None;
        loop {
            if let Some(done) = attach() {
                std::thread::spawn(move || child.wait());
                return done;
            }
            if exited.is_none() {
                if let Ok(Some(status)) = child.try_wait() {
                    if !status.success() {
                        return Err(std::io::Error::other(format!(
                            "{} exited ({status}) before it was ready",
                            command[0]
                        )));
                    }
                    // exit 0: another daemon owns the profile; keep trying it.
                    exited = Some(status);
                }
            }
            if std::time::Instant::now() > deadline {
                if exited.is_none() {
                    std::thread::spawn(move || child.wait());
                }
                return Err(std::io::Error::other(format!(
                    "{} started but never answered on {control_file}",
                    command[0]
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn from_io(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        child: Option<Child>,
    ) -> (Self, Receiver<Notification>) {
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (ntx, nrx) = channel();
        let reader_pending = pending.clone();
        std::thread::spawn(move || reader_loop(reader, reader_pending, ntx));
        (
            Self {
                child,
                writer: Mutex::new(writer),
                next_id: AtomicU64::new(0),
                pending,
                stream: None,
            },
            nrx,
        )
    }

    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with(method, params, None)
    }

    /// Like `request`, giving up after `timeout`.
    pub fn request_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.request_with(method, params, Some(timeout))
    }

    /// Ask, and go on: the answer comes among the notifications, so that what
    /// the daemon said before and after it stays before and after it.
    pub fn post(&self, method: &str, params: Value) -> Result<u64, String> {
        self.send(method, params, None)
    }

    fn send(&self, method: &str, params: Value, waiter: Option<Sender<Answer>>) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending.lock().unwrap().as_mut().ok_or("daemon exited")?.insert(id, waiter);
        let frame = encode_frame(
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
                .to_string()
                .as_bytes(),
        );
        {
            let mut writer = self.writer.lock().unwrap();
            writer
                .write_all(&frame)
                .and_then(|_| writer.flush())
                .map_err(|e| e.to_string())?;
        }
        Ok(id)
    }

    fn request_with(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value, String> {
        let (tx, rx) = channel();
        let id = self.send(method, params, Some(tx))?;
        match timeout {
            None => rx.recv().map_err(|_| "daemon closed connection".to_string())?,
            Some(t) => {
                let reply = rx.recv_timeout(t);
                if reply.is_err() {
                    self.pending.lock().unwrap().as_mut().map(|p| p.remove(&id));
                }
                reply.map_err(|_| format!("no reply to {method} within {t:?}"))?
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            child.kill().ok();
            child.wait().ok();
        }
        if let Some(stream) = &self.stream {
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
    }
}

/// The daemon to start when nobody names one: the `gossipd` beside this
/// program (how the downloads ship it), else whichever one PATH finds.
pub fn default_daemon() -> String {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(format!("gossipd{}", std::env::consts::EXE_SUFFIX)))
        .filter(|p| p.is_file())
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or_else(|| "gossipd".into())
}

/// On Windows a new process inherits our own pipes too, whatever it is given.
/// The daemon outlives us, so whoever reads our output would wait for its end.
#[cfg(windows)]
fn keep_our_pipes() {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    let ours = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in ours {
        // Fails for a handle that isn't there, which has nothing to inherit.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// The human's default gossip profile directory (TUI, bevy, agents' parent).
pub fn default_data_dir() -> String {
    if cfg!(windows) {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return format!("{appdata}/gossip");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        return format!("{xdg}/gossip");
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    format!("{home}/.local/share/gossip")
}

/// Unpack a profile archive into `data_dir` (identity keys + database), before
/// any daemon opens it. Returns the profile's node id.
pub fn import_profile(archive_path: &str, data_dir: &str) -> Result<String, String> {
    let bytes = std::fs::read(archive_path)
        .map_err(|e| format!("cannot read {archive_path}: {e}"))?;
    let archive = gossipd_core::profile::ProfileArchive::decode(&bytes)?;
    archive
        .unpack_into_dir(std::path::Path::new(data_dir))
        .map_err(|e| format!("cannot write profile: {e}"))?;
    let id: [u8; 32] = archive.identity[..]
        .try_into()
        .map_err(|_| "archive has an invalid identity key".to_string())?;
    Ok(gossipd_core::identity::node_id(
        &gossipd_core::identity::MasterKey::from_bytes(&id).public(),
    ))
}

/// Parse the daemon's control file: first line is the port, second the token.
fn read_control(path: &str) -> std::io::Result<(u16, String)> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines();
    let port = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad control file"))?;
    let token = lines.next().unwrap_or("").trim().to_string();
    Ok((port, token))
}

enum Dispatch {
    Response(u64, Result<Value, String>),
    Notify(Notification),
    Ignore,
}

fn dispatch(msg: Value) -> Dispatch {
    if let Some(id) = msg["id"].as_u64() {
        let result = if msg["error"].is_null() {
            Ok(msg["result"].clone())
        } else {
            Err(msg["error"]["message"]
                .as_str()
                .unwrap_or("daemon error")
                .to_string())
        };
        Dispatch::Response(id, result)
    } else if let Some(method) = msg["method"].as_str() {
        Dispatch::Notify(Notification {
            method: method.to_string(),
            params: msg["params"].clone(),
            answer: None,
        })
    } else {
        Dispatch::Ignore
    }
}

fn reader_loop(mut reader: Box<dyn Read + Send>, pending: Pending, ntx: Sender<Notification>) {
    let mut decoder = FrameDecoder::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        decoder.feed(&buf[..n]);
        while let Ok(Some(body)) = decoder.next_frame() {
            let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
                continue;
            };
            match dispatch(msg) {
                Dispatch::Response(id, res) => {
                    let waiter = pending.lock().unwrap().as_mut().and_then(|p| p.remove(&id));
                    if let Some(waiter) = waiter {
                        answer(id, res, waiter, &ntx);
                    }
                }
                Dispatch::Notify(n) => {
                    ntx.send(n).ok();
                }
                Dispatch::Ignore => {}
            }
        }
    }
    for (id, waiter) in pending.lock().unwrap().take().unwrap_or_default() {
        answer(id, Err("daemon exited".into()), waiter, &ntx);
    }
}

fn answer(id: u64, res: Answer, waiter: Option<Sender<Answer>>, ntx: &Sender<Notification>) {
    match waiter {
        Some(tx) => tx.send(res).ok(),
        None => ntx.send(Notification { method: String::new(), params: Value::Null, answer: Some((id, res)) }).ok(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon that answers what was asked, with news before and after it, and
    /// ends once it hears nothing more.
    #[test]
    fn answers_keep_their_place_among_the_news() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (mut theirs, _) = server.accept().unwrap();
        let (mut client, notes) = Client::from_io(Box::new(ours.try_clone().unwrap()), Box::new(ours.try_clone().unwrap()), None);
        client.stream = Some(ours);
        let (id, lost) = (client.post("session/list", json!({})).unwrap(), client.post("never", json!({})).unwrap());
        for said in [json!({"method": "a"}), json!({"id": id, "result": [1]}), json!({"method": "b"})] {
            theirs.write_all(&encode_frame(said.to_string().as_bytes())).unwrap();
        }
        let next = || notes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((next().method, next().answer, next().method), ("a".into(), Some((id, Ok(json!([1])))), "b".into()));
        // Dropped, it hangs up, and whoever still waits for an answer is told.
        drop(client);
        theirs.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        theirs.read_to_end(&mut Vec::new()).unwrap();
        // On Windows our reader only ends once the daemon hangs up too.
        drop(theirs);
        assert_eq!(next().answer, Some((lost, Err("daemon exited".into()))));
    }

    /// Asking a daemon that has just gone must not wait forever.
    #[test]
    fn a_request_after_the_end_fails_at_once() {
        let (client, notes) = Client::from_io(Box::new(std::io::empty()), Box::new(std::io::sink()), None);
        assert!(notes.recv().is_err()); // the reader is done
        let (tx, rx) = channel();
        std::thread::spawn(move || tx.send(client.request("status", json!({}))));
        let reply = rx.recv_timeout(Duration::from_secs(5)).expect("still waiting");
        assert_eq!(reply, Err("daemon exited".to_string()));
    }

    /// Closing the terminal we run in, or Ctrl+C there, ends whatever is in
    /// its foreground group. Others may be using the daemon.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_daemon_we_start_is_not_part_of_our_terminal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gossip-client-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let daemon = dir.join("gossipd");
        std::fs::write(&daemon, "#!/bin/sh\ncat /proc/$$/stat > \"$GOSSIPD_CONTROL.stat\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
        let control = dir.join("gossip.port").display().to_string();
        assert!(Client::connect_or_spawn(&control, &[daemon.display().to_string()]).is_err());
        let group = |stat: &str| stat.rsplit(") ").next().unwrap().split(' ').nth(2).unwrap().to_string();
        let theirs = group(&std::fs::read_to_string(control + ".stat").unwrap());
        assert_ne!(theirs, group(&std::fs::read_to_string("/proc/self/stat").unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn routes_response_result_error_and_notification() {
        match dispatch(json!({"id": 7, "result": {"ok": true}})) {
            Dispatch::Response(7, Ok(v)) => assert_eq!(v["ok"], json!(true)),
            _ => panic!("expected ok response for id 7"),
        }
        match dispatch(json!({"id": 8, "error": {"code": -1, "message": "boom"}})) {
            Dispatch::Response(8, Err(m)) => assert_eq!(m, "boom"),
            _ => panic!("expected error response for id 8"),
        }
        match dispatch(json!({"method": "msg/received", "params": {"body": "hi"}})) {
            Dispatch::Notify(n) => {
                assert_eq!(n.method, "msg/received");
                assert_eq!(n.params["body"], json!("hi"));
            }
            _ => panic!("expected notification"),
        }
        assert!(matches!(dispatch(json!({"junk": 1})), Dispatch::Ignore));
    }
}
