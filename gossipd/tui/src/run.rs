//! Runs the app: keys, news from the daemon and time go into it; what it
//! wants done is done here.

use std::io::Write;
use std::process::Stdio;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gossip_client::serde_json::{json, Value};
use gossip_client::{Client, Notification};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::{execute, terminal::SetTitle};
use ratatui::DefaultTerminal;

use crate::app::{App, Effect, Event};
use crate::theme::Theme;
use crate::{text, ui, Args};

enum Msg {
    App(Event),
    /// A connection, `init` done, and the user's id.
    Up(Arc<Client>, String),
    /// It cannot be reached or started.
    Down(String),
    /// We were told to end.
    #[cfg(unix)]
    End,
}

pub fn run(args: Args) -> Result<(), String> {
    let (tx, rx) = channel();
    // Before anything is drawn.
    #[cfg(unix)]
    {
        let tx = tx.clone();
        heed_signals(move || {
            tx.send(Msg::End).ok();
        });
    }
    let terminal = ratatui::try_init().map_err(|e| format!("cannot draw on this terminal: {e}"))?;
    // Of any thread: the rest would go on drawing over the message.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        report(info);
        std::process::exit(101);
    }));
    execute!(std::io::stdout(), EnableBracketedPaste, EnableFocusChange).ok();
    let result = drive(terminal, args, tx, rx);
    restore();
    result
}

/// Give the shell its terminal back.
fn restore() {
    execute!(std::io::stdout(), DisableFocusChange, DisableBracketedPaste, SetTitle("")).ok();
    ratatui::restore();
}

/// End properly when asked to, or when the terminal is closed.
#[cfg(unix)]
pub fn heed_signals(end: impl FnOnce() + Send + 'static) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) else { return };
    std::thread::spawn(move || {
        let signal = signals.forever().next().unwrap_or(SIGTERM);
        end();
        // Should the terminal be stuck, so that nothing can be drawn.
        std::thread::sleep(Duration::from_secs(3));
        std::process::exit(128 + signal);
    });
}

fn drive(mut terminal: DefaultTerminal, args: Args, tx: Sender<Msg>, rx: Receiver<Msg>) -> Result<(), String> {
    let theme = Theme::detect();
    let mut app = App::new(String::new());
    app.paper = theme.paper();
    app.agent_command = crate::agent_command(&args.data_dir);
    app.mcp_missing = crate::mcp_missing();
    if let Ok(size) = terminal.size() {
        app.size = (size.width, size.height);
    }
    let keys = tx.clone();
    std::thread::spawn(move || read_keys(keys));
    let link = tx.clone();
    std::thread::spawn(move || stay_linked(args, link));

    let start = Instant::now();
    let mut link: Option<(Arc<Client>, Sender<Effect>)> = None;
    let mut ever = false;
    let mut title = String::new();
    let mut draw = true;
    loop {
        if draw {
            let now = format!("gossip{}", match app.unread() { 0 => String::new(), n => format!(" ({n})") });
            if now != title {
                execute!(std::io::stdout(), SetTitle(&now)).ok();
                title = now;
            }
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    app.size = (area.width, area.height);
                    if let Some(at) = ui::draw(&mut app, theme, frame.buffer_mut()) {
                        frame.set_cursor_position(at);
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        let next = match app.next_frame() {
            Some(wait) => match rx.recv_timeout(Duration::from_secs_f64(wait)) {
                Err(RecvTimeoutError::Timeout) => Some(Msg::App(Event::Tick)),
                other => other.ok(),
            },
            None => rx.recv().ok(),
        };
        // Everything that is already waiting goes into the same picture.
        let mut news: Vec<Msg> = next.into_iter().collect();
        news.extend(rx.try_iter().take(500));
        if news.is_empty() {
            return Ok(());
        }
        draw = false;
        for msg in news {
            app.now = start.elapsed().as_secs_f64();
            app.clock = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            let event = match msg {
                Msg::App(e) => {
                    if matches!(e, Event::Lost) {
                        link = None;
                    }
                    e
                }
                Msg::Up(client, id) => {
                    app.me = id;
                    ever = true;
                    link = Some((client.clone(), worker(client, tx.clone())));
                    Event::Linked
                }
                Msg::Down(why) if ever => {
                    app.say(why);
                    Event::Tick
                }
                Msg::Down(why) => return Err(why),
                #[cfg(unix)]
                Msg::End => {
                    leave(link.map(|(client, _)| client));
                    return Ok(());
                }
            };
            draw = true;
            for effect in app.update(event) {
                match effect {
                    Effect::Quit => {
                        leave(link.map(|(client, _)| client));
                        return Ok(());
                    }
                    Effect::Copy(what) => {
                        let copied = copy(&what);
                        tx.send(Msg::App(Event::Copied(copied))).ok();
                    }
                    Effect::Show(path) => show(&path),
                    Effect::Ask { slow: true, .. } => {
                        if let Some((client, _)) = &link {
                            let (client, tx) = (client.clone(), tx.clone());
                            std::thread::spawn(move || ask(&client, effect, &tx));
                        }
                    }
                    ask => {
                        if let Some((_, worker)) = &link {
                            worker.send(ask).ok();
                        }
                    }
                }
            }
        }
    }
}

/// The daemon stops too, unless an agent or another app uses it.
pub fn leave(client: Option<Arc<Client>>) {
    if let Some(client) = client {
        client.request_timeout("shutdown", json!({"if-last": true}), Duration::from_secs(2)).ok();
    }
}

fn read_keys(tx: Sender<Msg>) {
    while let Ok(first) = event::read() {
        let mut batch = vec![first];
        // Windows has no word for a paste: its keys just come all at once.
        while cfg!(windows) && event::poll(Duration::from_millis(5)).unwrap_or(false) {
            match event::read() {
                Ok(e) => batch.push(e),
                Err(_) => return,
            }
        }
        for e in events(batch) {
            if tx.send(Msg::App(e)).is_err() {
                return;
            }
        }
    }
}

/// What happened. Three or more characters at once are a paste: nobody types
/// that fast, and an Enter among them must not send half of it.
fn events(batch: Vec<event::Event>) -> Vec<Event> {
    let (mut out, mut run) = (Vec::new(), Vec::new());
    let end = |out: &mut Vec<Event>, run: &mut Vec<(char, KeyEvent)>| {
        if run.len() > 2 {
            out.push(Event::Paste(run.drain(..).map(|(c, _)| c).collect()));
        } else {
            out.extend(run.drain(..).map(|(_, k)| Event::Key(k)));
        }
    };
    for e in batch {
        if let event::Event::Key(k) = e {
            // Both together are AltGr, which writes characters too.
            let held = k.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT);
            let plain = held.is_empty() || held == KeyModifiers::CONTROL | KeyModifiers::ALT;
            let c = match k.code {
                _ if k.kind == KeyEventKind::Release => continue,
                KeyCode::Char(c) if plain => Some(c),
                KeyCode::Enter if plain => Some('\n'),
                KeyCode::Tab if plain => Some('\t'),
                _ => None,
            };
            if let Some(c) = c {
                run.push((c, k));
                continue;
            }
        }
        end(&mut out, &mut run);
        out.push(match e {
            event::Event::Key(k) => Event::Key(k),
            event::Event::Paste(p) => Event::Paste(p),
            event::Event::FocusGained => Event::Focus(true),
            event::Event::FocusLost => Event::Focus(false),
            event::Event::Resize(w, h) => Event::Resize(w, h),
            _ => continue,
        });
    }
    end(&mut out, &mut run);
    out
}

fn ask(client: &Client, effect: Effect, tx: &Sender<Msg>) {
    let Effect::Ask { tag, method, params, .. } = effect else { return };
    let result = client.request(method, params).map(text::clean_value).map_err(|e| text::clean(&e));
    tx.send(Msg::App(Event::Reply(tag, result))).ok();
}

/// Asks one thing after another, so messages leave in the order they were
/// written.
fn worker(client: Arc<Client>, tx: Sender<Msg>) -> Sender<Effect> {
    let (queue, work) = channel();
    std::thread::spawn(move || work.iter().for_each(|effect| ask(&client, effect, &tx)));
    queue
}

/// Reach the daemon, starting it if need be; and again whenever it goes away.
fn stay_linked(args: Args, tx: Sender<Msg>) {
    let mut wait = Duration::from_millis(500);
    loop {
        match reach(&args) {
            Ok((client, notes, init)) => {
                wait = Duration::from_millis(500);
                let id = init["node-id"].as_str().unwrap_or("?").to_string();
                if tx.send(Msg::Up(Arc::new(client), id)).is_err() {
                    return;
                }
                if let Some(warning) = init["warning"].as_str() {
                    tx.send(Msg::App(Event::Note("log".into(), json!({"message": warning})))).ok();
                }
                for n in notes {
                    tx.send(Msg::App(Event::Note(n.method, text::clean_value(n.params)))).ok();
                }
                if tx.send(Msg::App(Event::Lost)).is_err() {
                    return;
                }
            }
            Err(e) => {
                if tx.send(Msg::Down(e)).is_err() {
                    return;
                }
                wait = (wait * 2).min(Duration::from_secs(10));
            }
        }
        std::thread::sleep(wait);
    }
}

/// A connection, its news, and what `init` answered.
fn reach(args: &Args) -> Result<(Client, Receiver<Notification>, Value), String> {
    let log = format!("{}/gossipd.log", args.data_dir);
    std::fs::create_dir_all(&args.data_dir).ok();
    let sink = || std::fs::File::create(&log).map_or_else(|_| Stdio::null(), Stdio::from);
    let (client, notes) = Client::connect_or_spawn_logging(&args.control_file(), &args.daemon_cmd, None, sink).map_err(|e| {
        let last = std::fs::read_to_string(&log).ok().and_then(|l| l.lines().rfind(|l| !l.trim().is_empty()).map(text::clean));
        let why = last.map_or(String::new(), |l| format!("\n{l}"));
        format!("cannot reach or start the background service {}: {e}{why}", args.daemon_cmd[0])
    })?;
    let init = client.request("init", args.init_params())?;
    Ok((client, notes, init))
}

/// Whether `path` is only looked at or listened to, going by its name, as the
/// system does. Files come from others: opening one must not run it.
fn harmless(path: &str) -> bool {
    const KINDS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif", "pdf", "txt", "md", "log", "csv", "json", "toml", "yaml",
        "yml", "diff", "patch", "mp3", "ogg", "opus", "flac", "wav", "m4a", "mp4", "mkv", "webm", "mov",
    ];
    let kind = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    KINDS.contains(&&*kind.to_lowercase())
}

/// Open `path` with the system's program for it, or else the folder that has
/// it. macOS is asked to point at it: to open a folder there can mean to run it.
fn show(path: &str) {
    let at = std::path::Path::new(path);
    let mut c = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" });
    match at.is_file() && harmless(path) {
        true => c.arg(path),
        false if cfg!(target_os = "macos") => c.args(["-R", path]),
        false => c.arg(at.parent().unwrap_or(at)),
    };
    let started = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = started {
        std::thread::spawn(move || child.wait());
    }
}

/// Put `what` on the clipboard. `None` if only the terminal was asked, which
/// never says whether it did.
fn copy(what: &str) -> Option<bool> {
    let var = |k| std::env::var_os(k).is_some();
    let tool: &[&str] = match () {
        // Over ssh the clipboard is on the other end.
        _ if var("SSH_CONNECTION") => &[],
        _ if cfg!(windows) => &["clip"],
        _ if cfg!(target_os = "macos") => &["pbcopy"],
        _ if var("WAYLAND_DISPLAY") => &["wl-copy"],
        _ if var("DISPLAY") => &["xclip", "-selection", "clipboard"],
        _ => &[],
    };
    if let [program, args @ ..] = tool {
        let child = std::process::Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut child) = child {
            let wrote = child.stdin.take().is_some_and(|mut s| s.write_all(what.as_bytes()).is_ok());
            if wrote && child.wait().is_ok_and(|s| s.success()) {
                return Some(true);
            }
        }
    }
    let mut out = std::io::stdout();
    let code = data_encoding::BASE64.encode(what.as_bytes());
    write!(out, "\x1b]52;c;{code}\x07").and_then(|()| out.flush()).ok().map_or(Some(false), |()| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files come from others: only what is looked at or listened to is
    /// opened, and of what may run its folder.
    #[test]
    fn what_can_run_is_not_opened() {
        for name in ["board.jpg", "a b.PNG", "notes.txt", "totals.csv", "plan.pdf", "talk.mp4"] {
            assert!(harmless(&format!("/srv/in/{name}")), "{name}");
        }
        for name in ["setup.exe", "run.sh", "x.desktop", "page.html", "picture.svg", "sheet.xlsm", "board.jpg.exe", "png", ".png", "folder", "tool.jar", "a.lnk"] {
            assert!(!harmless(&format!("/srv/in/{name}")), "{name}");
        }
    }

    #[test]
    fn keys_that_come_all_at_once_are_a_paste() {
        let key = |code, m| event::Event::Key(KeyEvent::new(code, m));
        let plain = |s: &str| -> Vec<event::Event> {
            s.chars().map(|c| key(if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) }, KeyModifiers::NONE)).collect()
        };
        let kinds = |batch| -> Vec<String> {
            events(batch).into_iter().map(|e| match e {
                Event::Paste(p) => format!("paste {p:?}"),
                Event::Key(k) => format!("{}", k.code),
                _ => "other".into(),
            }).collect()
        };
        assert_eq!(kinds(plain("one\ntwo")), [r#"paste "one\ntwo""#]);
        // Two fingers can be that quick.
        assert_eq!(kinds(plain("k\n")), ["k", "Enter"]);
        let mut path = plain("C:");
        path.push(key(KeyCode::Char('\\'), KeyModifiers::CONTROL | KeyModifiers::ALT));
        let mut up = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        up.kind = KeyEventKind::Release;
        path.push(event::Event::Key(up));
        path.extend(plain("a"));
        assert_eq!(kinds(path), [r#"paste "C:\\a""#]);
        let mut mixed = plain("ab");
        mixed.push(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
        mixed.push(event::Event::FocusLost);
        assert_eq!(kinds(mixed), ["a", "b", "c", "other"]);
    }
}
