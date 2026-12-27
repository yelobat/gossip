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
