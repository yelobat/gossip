//! Runs the app: keys, news from the daemon and time go into it; what it
//! wants done is done here.

use std::io::Write;
use std::process::Stdio;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gossip_client::serde_json::json;
use gossip_client::{Client, Notification};
use ratatui::crossterm::event::{self, DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange, KeyEventKind};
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
}

pub fn run(args: Args) -> Result<(), String> {
    let terminal = ratatui::try_init().map_err(|e| format!("cannot draw on this terminal: {e}"))?;
    execute!(std::io::stdout(), EnableBracketedPaste, EnableFocusChange).ok();
    let result = drive(terminal, args);
    execute!(std::io::stdout(), DisableFocusChange, DisableBracketedPaste, SetTitle("")).ok();
    ratatui::restore();
    result
}

fn drive(mut terminal: DefaultTerminal, args: Args) -> Result<(), String> {
    let theme = Theme::detect();
    let (tx, rx) = channel();
    let mut app = App::new(String::new());
    app.still = args.still;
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
                    if let Some(at) = ui::draw(&app, theme, frame.buffer_mut()) {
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
            };
            draw = true;
            for effect in app.update(event) {
                match effect {
                    Effect::Quit => {
                        if let Some((client, _)) = &link {
                            client.request_timeout("shutdown", json!({}), Duration::from_secs(3)).ok();
                        }
                        return Ok(());
                    }
                    Effect::Copy(what) => {
                        let copied = copy(&what);
                        tx.send(Msg::App(Event::Copied(copied))).ok();
                    }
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

fn read_keys(tx: Sender<Msg>) {
    while let Ok(e) = event::read() {
        let e = match e {
            event::Event::Key(k) if k.kind != KeyEventKind::Release => Event::Key(k),
            event::Event::Paste(p) => Event::Paste(p),
            event::Event::FocusGained => Event::Focus(true),
            event::Event::FocusLost => Event::Focus(false),
            event::Event::Resize(w, h) => Event::Resize(w, h),
            _ => continue,
        };
        if tx.send(Msg::App(e)).is_err() {
            return;
        }
    }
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
            Ok((client, notes, id)) => {
                wait = Duration::from_millis(500);
                if tx.send(Msg::Up(Arc::new(client), id)).is_err() {
                    return;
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

fn reach(args: &Args) -> Result<(Client, Receiver<Notification>, String), String> {
    let log = format!("{}/gossipd.log", args.data_dir);
    std::fs::create_dir_all(&args.data_dir).ok();
    let sink = std::fs::File::create(&log).map_or_else(|_| Stdio::null(), Stdio::from);
    let (client, notes) = Client::connect_or_spawn_logging(&args.control_file(), &args.daemon_cmd, sink).map_err(|e| {
        let last = std::fs::read_to_string(&log).ok().and_then(|l| l.lines().rfind(|l| !l.trim().is_empty()).map(text::clean));
        let why = last.map_or(String::new(), |l| format!("\n{l}"));
        format!("cannot reach or start the background service {}: {e}{why}", args.daemon_cmd[0])
    })?;
    let init = client.request("init", args.init_params())?;
    let id = init["node-id"].as_str().unwrap_or("?").to_string();
    Ok((client, notes, id))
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
