//! Options that must answer without starting a daemon.
use std::process::{Command, Output, Stdio};

fn gossip(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gossip"))
        .args(["--data-dir", "/nonexistent/gossip", "--daemon", "/nonexistent/gossipd"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn help_explains_the_options_instead_of_starting() {
    for flag in ["--help", "-h"] {
        let out = gossip(&[flag]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(text.contains("--relay") && text.contains("/ticket"), "{text}");
    }
}

#[test]
fn a_mistyped_option_is_refused() {
    let out = gossip(&["--realy", "public"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown option --realy"), "{out:?}");
}

/// The daemon logs to our terminal, so by default only its own problems: with
/// no internet, a library of ours reports an error every two seconds.
#[cfg(unix)]
#[test]
fn the_daemon_is_told_to_log_only_problems() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("gossip-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let daemon = dir.join("gossipd");
    std::fs::write(&daemon, "#!/bin/sh\necho \"level=$RUST_LOG\" >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
    let level = |set: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gossip"));
        c.arg("--data-dir").arg(&dir).arg("--daemon").arg(&daemon).stdin(Stdio::null()).env_remove("RUST_LOG");
        if let Some(l) = set {
            c.env("RUST_LOG", l);
        }
        String::from_utf8_lossy(&c.output().unwrap().stderr).into_owned()
    };
    assert!(level(None).contains("level=gossipd=warn\n"));
    assert!(level(Some("debug")).contains("level=debug\n"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// However it ends, the shell gets its terminal back.
#[cfg(unix)]
#[test]
fn a_signal_leaves_the_terminal_as_it_was() {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let dir = std::env::temp_dir().join(format!("gossip-signal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // It is still waiting for its daemon when the signal comes.
    let daemon = dir.join("gossipd");
    std::fs::write(&daemon, "#!/bin/sh\nexec sleep 5\n").unwrap();
    std::fs::set_permissions(&daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
        let made = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &size) };
        assert_eq!(made, 0);
        let (mut screen, tty) = unsafe { (std::fs::File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let end = || Stdio::from(tty.try_clone().unwrap());
        let mut app = Command::new(env!("CARGO_BIN_EXE_gossip"))
            .arg("--data-dir").arg(&dir).arg("--daemon").arg(&daemon)
            .env("TERM", "xterm-256color").stdin(end()).stdout(end()).stderr(end()).spawn().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = screen.read(&mut buf) {
                tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).ok();
            }
        });
        let mut out = String::new();
        let mut until = |what: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !out.contains(what) {
                let left = deadline.saturating_duration_since(Instant::now());
                out += &rx.recv_timeout(left).unwrap_or_else(|_| panic!("signal {signal}: no {what:?}"));
            }
        };
        until("\x1b[?1049h");
        until("\x1b[?2004h");
        std::thread::sleep(Duration::from_millis(200));
        unsafe { libc::kill(app.id() as i32, signal) };
        for undone in ["\x1b[?1049l", "\x1b[?2004l", "\x1b[?1004l"] {
            until(undone);
        }
        app.wait().unwrap();
        let mut mode = unsafe { std::mem::zeroed::<libc::termios>() };
        unsafe { libc::tcgetattr(tty.as_raw_fd(), &mut mode) };
        assert_ne!(mode.c_lflag & libc::ICANON, 0, "signal {signal}: still in raw mode");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
