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
