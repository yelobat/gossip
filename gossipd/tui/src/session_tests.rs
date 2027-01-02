//! The sessions of Claude Code: their lines on the page, and one in view.

use gossip_client::serde_json::{json, Value};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::app::Event;
use crate::status_tests::{desk, fixture, here, keys, page_is, text, to};
use crate::tests::{Desk, NONE};

const CTRL: KeyModifiers = KeyModifiers::CONTROL;

/// Answers with what is in the session, as gossipd does to whoever opens it.
fn answer(d: &mut Desk) {
    let (tag, params) = d.take("session/watch").expect("nobody asked what is in it");
    assert_eq!(params, json!({"id": "s-1", "on": true}));
    d.go(Event::Reply(tag, Ok(fixture("session"))));
}

fn open(width: u16) -> Desk {
    let mut d = desk(width);
    to(&mut d, "physics");
    keys(&mut d, "\n");
    d.sees("Loading");
    answer(&mut d);
    d
}

#[test]
fn a_session_opens_on_the_page() {
    let mut d = desk(120);
    to(&mut d, "physics");
    keys(&mut d, "\t");
    answer(&mut d);
    to(&mut d, "site");
    keys(&mut d, "\t");
    page_is("sessions-open", &text(&mut d));
    d.note("session/rows", json!({"id": "s-1", "rows": [{"key": "8", "who": "tool", "tool": "Bash", "text": "Run the tests", "failed": true, "ts": 1.0}], "written": true}));
    d.note("session/rows", json!({"id": "s-1", "write": "Now all pass"}));
    let page = text(&mut d);
    assert!(page.contains("Now all pass") && !page.contains("Two of them"), "{page}");
    // Closed, nobody has to tell us.
    to(&mut d, "physics");
    d.take("session/watch");
    keys(&mut d, "\t");
    assert_eq!(d.take("session/watch").unwrap().1, json!({"id": "s-1", "on": false}));
}

#[test]
fn what_it_asks_needs_you() {
    let mut d = desk(120);
    to(&mut d, "site");
    keys(&mut d, "\t");
    assert!(here(&mut d).contains("asks"), "{}", here(&mut d));
    let page = text(&mut d);
    let needs = &page[..page.find("Sessions").unwrap()];
    assert!(needs.contains("Needs you (4)") && needs.contains("rm -r cache") && needs.contains("a answers it, d refuses"), "{page}");
    // Answered there.
    d.note("session/changed", json!({"id": "s-2", "name": "site", "folder": "/srv/docs", "state": "working", "last": "Bash: Remove the old build", "ts": 5.0}));
    assert!(text(&mut d).contains("Needs you (3)"));
}

#[test]
fn a_session_in_view() {
    let mut d = open(100);
    let screen = d.screen();
    let rows: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(rows[0], "physics  working");
    assert_eq!(rows[1], "/srv/physics");
    let (talk, foot) = rows[2..].split_at(rows.len() - 5);
    assert!(foot[0].starts_with("To physics ─") && foot[1].trim() == "›" && foot[2].contains("Ctrl+X stop it"), "{foot:#?}");
    let talk: Vec<&str> = talk.iter().map(|l| l.trim_matches([' ', '─'])).collect();
    assert_eq!(
        talk,
        [
            "you", "Hi", "physics", "Hello. What shall we do?",
            "you  14:05", "Run the tests, then tidy up",
            "physics  14:05", "I'll run all of them.", "▸ 2 tool calls, 1 failed",
            "14:06  the conversation was made shorter",
            "physics  14:07", "▸ Bash: Run the tests", "Two of them",
            "you  waiting", "Then look at the docs",
        ]
    );
    d.key(KeyCode::Tab, NONE);
    for what in ["▾ 2 tool calls, 1 failed", "Bash: Build it", "cargo build", "error: no such file", "cargo test --all"] {
        d.sees(what);
    }
    d.key(KeyCode::Tab, NONE);
    d.misses("error: no such file");
    d.key(KeyCode::Esc, NONE);
    assert!(here(&mut d).contains("/srv/physics"));
    assert_eq!(d.take("session/watch").unwrap().1["on"], false);
}

#[test]
fn it_grows_as_it_is_written_and_stays_where_one_reads() {
    let mut d = open(80);
    d.note("session/rows", json!({"id": "s-1", "write": " fail."}));
    d.sees("Two of them fail.");
    d.note("session/rows", json!({"id": "s-1", "rows": [{"key": "9", "who": "claude", "text": "Two of them fail. The rest is fine.", "ts": 1.0}], "written": true}));
    d.sees("The rest is fine.");
    d.app.size = (80, 14);
    d.key(KeyCode::PageUp, NONE);
    let before = reads(&mut d);
    let many: Vec<Value> = (0..40).map(|i| json!({"key": format!("n{i}"), "who": "claude", "text": format!("line {i}"), "ts": 1.0})).collect();
    d.note("session/rows", json!({"id": "s-1", "rows": many, "write": "and more"}));
    assert_eq!(reads(&mut d), before);
    // It asks, which is at the end too. Only the line at the top says so here.
    d.note("session/changed", json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "asks", "last": "", "ts": 5.0, "takes": true,
        "ask": {"tool": "Bash", "text": "Remove it", "input": "rm -r old"}}));
    assert_eq!(reads(&mut d), before.replacen("working", "asks", 1));
    d.key(KeyCode::End, NONE);
    d.sees("and more");
    // After /clear.
    d.note("session/rows", json!({"id": "s-1", "fresh": true, "rows": []}));
    d.misses("line 39");
    d.note("session/rows", json!({"id": "s-1", "rows": [{"key": "s", "who": "note", "text": "stopped", "ts": 0.0}]}));
    d.sees("─ stopped ─");
}

#[test]
fn a_question_is_at_the_end_of_the_session() {
    let mut d = open(80);
    d.note("session/changed", json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "asks", "last": "", "ts": 5.0,
        "ask": {"tool": "Bash", "text": "Remove it", "input": "rm -r old"}}));
    d.sees("physics asks: Bash: Remove it");
    d.sees("rm -r old");
    d.sees("Answer it in the terminal");
}

#[test]
fn a_session_that_ended_can_still_be_read() {
    let mut d = open(80);
    d.note("session/gone", json!({"id": "s-1"}));
    d.sees("physics  ended");
    d.sees("Two of them");
    d.key(KeyCode::Esc, NONE);
    assert!(!text(&mut d).contains("physics"));
    // The daemon was away, and it is there again.
    let mut d = open(80);
    d.go(Event::Lost);
    d.sees("Two of them");
    d.go(Event::Linked);
    let (tag, _) = d.take("session/list").unwrap();
    d.go(Event::Reply(tag, Ok(json!([{"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "idle", "last": "Done.", "ts": 5.0}]))));
    answer(&mut d);
    d.sees("physics  idle");
    // An older one doesn't know of any.
    d.go(Event::Lost);
    d.go(Event::Linked);
    let (tag, _) = d.take("session/list").unwrap();
    d.go(Event::Reply(tag, Err("unknown method: session/list".into())));
    d.misses("unknown");
    d.app.now += 6.0;
    d.go(Event::Tick);
    d.sees("physics  ended");
}

#[test]
fn nothing_is_written_where_nobody_reads_it() {
    let mut d = open(80);
    let old = || json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "working", "last": "", "ts": 5.0});
    d.note("session/changed", old());
    d.misses("To physics");
    let before = d.screen();
    d.typed("rx hello");
    d.key(KeyCode::Enter, NONE);
    d.go(Event::Paste("some text".into()));
    d.sees("Start it again to write to it here");
    assert!(d.take("session/send").is_none());
    d.key(KeyCode::Esc, NONE);
    d.take("session/watch");
    to(&mut d, "physics");
    for (key, say) in [("r", "Start it again to write to it here"), ("x", "Start it again")] {
        keys(&mut d, key);
        assert!(d.app.over.is_none() && d.app.toast.as_ref().is_some_and(|t| t.text.contains(say)), "{key}");
    }
    keys(&mut d, "\n");
    answer(&mut d);
    d.app.toast = None;
    assert_eq!(d.screen(), before);
    d.key(KeyCode::Char('y'), CTRL);
    d.sees("There is no code or link to copy here");
}

#[test]
fn keys_on_a_session_act_on_its_agent() {
    let mut d = desk(120);
    d.go(Event::Tick);
    // In no group, it is not listed a second time.
    let (tag, _) = {
        d.note("group/changed", json!({}));
        d.take("group/list").unwrap()
    };
    d.go(Event::Reply(tag, Ok(json!([]))));
    let page = text(&mut d);
    assert!(!page.contains("Agents (3)") && page.contains("Agents (1)"), "{page}");
    to(&mut d, "books");
    keys(&mut d, "r");
    d.sees("claude");
    d.key(KeyCode::Esc, NONE);
    to(&mut d, "physics");
    keys(&mut d, "t");
    d.sees("no agent of gossip runs in it");
    // Found by name too.
    d.key(KeyCode::Char('k'), CTRL);
    d.typed("physics");
    d.key(KeyCode::Enter, NONE);
    d.sees("Loading");
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, "/physics\n");
    assert!(text(&mut d).contains("Sessions (1)"));
}

#[test]
fn writing_in_a_session() {
    let mut d = open(80);
    d.typed("Also rx");
    d.key(KeyCode::Char('j'), CTRL);
    d.go(Event::Paste("/srv/docs\n".into()));
    d.enter("it");
    let (tag, params) = d.take("session/send").unwrap();
    assert_eq!(params, json!({"id": "s-1", "text": "Also rx\n/srv/docs\nit"}));
    d.misses("/srv/docs");
    d.go(Event::Reply(tag, Ok(json!({"ok": true}))));
    // What waits is at the end, until it went in.
    d.note("session/rows", json!({"id": "s-1", "waiting": ["Also rx", "/rename lake"]}));
    let screen = d.screen();
    let at = |what: &str| screen.find(what).unwrap_or_else(|| panic!("no {what} in:\n{screen}"));
    assert!(at("Two of them") < at("you  waiting") && at("you  waiting") < at("Also rx") && at("Also rx") < at("/rename lake"));
    d.note("session/rows", json!({"id": "s-1", "rows": [says("9", "you", "Also rx")], "waiting": []}));
    d.sees("Also rx");
    d.misses("waiting");
    d.misses("/rename lake");
    // It wasn't taken: it can be sent again.
    d.enter("Once more");
    let (tag, _) = d.take("session/send").unwrap();
    d.go(Event::Reply(tag, Err("that session is gone".into())));
    d.sees("that session is gone");
    d.app.toast = None;
    d.sees("› Once more");
    d.key(KeyCode::Enter, NONE);
    d.take("session/send").unwrap();
    for nothing in ["", "  "] {
        d.enter(nothing);
        assert!(d.take("session/send").is_none());
    }
    d.go(Event::Lost);
    d.enter("Later");
    assert!(d.take("session/send").is_none());
    d.sees("Later");
}

/// They are Claude Code's own there, not ours.
#[test]
fn commands_of_a_session() {
    let mut d = open(80);
    d.typed("/");
    for what in ["/compact", "Make the conversation shorter", "/rename", "/release"] {
        d.sees(what);
    }
    d.misses("/ticket");
    d.typed("re");
    d.misses("/compact");
    // The first that fits is filled in, not run: it can't be taken back.
    d.key(KeyCode::Enter, NONE);
    d.sees("› /rename");
    assert!(d.take("session/send").is_none());
    d.enter("lake");
    assert_eq!(d.take("session/send").unwrap().1["text"], "/rename lake");
    d.typed("/re");
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Tab, NONE);
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("session/send").unwrap().1["text"], "/release");
    for line in ["/compact", "/help", "/quit", "/srv/docs is gone"] {
        d.enter(line);
        assert_eq!(d.take("session/send").unwrap().1["text"], line);
    }
    assert!(d.app.over.is_none() && d.other.is_empty());
    // There are fewer now: one of them is still the one that is chosen.
    d.typed("/re");
    d.key(KeyCode::Down, NONE);
    d.note("session/rows", json!({"id": "s-1", "commands": [["rename", "Another name"]]}));
    d.key(KeyCode::Enter, NONE);
    d.sees("› /rename");
    // One of ours elsewhere has nothing to do with it.
    d.app.talks.get_mut("session:s-1").unwrap().draft.take();
    d.typed("/help");
    d.key(KeyCode::Esc, NONE);
    to(&mut d, "mira");
    keys(&mut d, "\n");
    d.enter("/help");
    assert_eq!(d.app.talks["session:s-1"].draft.text, "/help");
}

#[test]
fn keys_where_one_writes() {
    let mut d = open(80);
    d.note("session/rows", json!({"id": "s-1", "rows": (0..60).map(|i| says(&format!("n{i}"), "claude", &format!("line {i}"))).collect::<Vec<_>>()}));
    // What is written has them while there is anything.
    d.key(KeyCode::Home, NONE);
    d.sees("Hi");
    d.key(KeyCode::End, NONE);
    d.typed("bc");
    d.key(KeyCode::Home, NONE);
    d.typed("a");
    d.sees("› abc");
    d.misses("Hi");
    d.key(KeyCode::Tab, NONE);
    d.sees("› abc");
    d.key(KeyCode::Esc, NONE);
    to(&mut d, "physics");
    keys(&mut d, "\n");
    // It was followed meanwhile.
    assert!(d.take("session/watch").is_none());
    d.sees("› abc");
    d.app.size = (80, 16);
    // Further up: sending goes down to it.
    d.key(KeyCode::PageUp, NONE);
    d.sees("lines up");
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("session/send").is_some());
    d.misses("lines up");
}

#[test]
fn stopping_a_session() {
    let mut d = open(110);
    d.sees("Ctrl+X");
    d.key(KeyCode::Char('x'), CTRL);
    assert_eq!(d.take("session/stop").unwrap().1, json!({"id": "s-1"}));
    // It does nothing: nothing to stop.
    d.note("session/changed", json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "idle", "last": "", "ts": 5.0, "takes": true}));
    d.app.toast = None;
    d.misses("Ctrl+X");
    d.key(KeyCode::Char('x'), CTRL);
    assert!(d.take("session/stop").is_none());
    d.sees("physics does nothing now");

    // One from before the update can't be.
    d.note("session/changed", json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "working", "last": "", "ts": 5.0}));
    d.app.toast = None;
    d.misses("Ctrl+X");

    let mut d = desk(120);
    to(&mut d, "physics");
    keys(&mut d, "x");
    assert_eq!(d.take("session/stop").unwrap().1, json!({"id": "s-1"}));
}

#[test]
fn stopping_several_sessions() {
    let mut d = desk(120);
    for (id, name, state) in [("s-3", "marsh", "idle"), ("s-4", "hill", "working")] {
        d.note("session/changed", json!({"id": id, "name": name, "folder": "/x", "state": state, "last": "", "ts": 5.0, "takes": true}));
    }
    for name in ["hill", "marsh", "physics"] {
        to(&mut d, name);
        keys(&mut d, "m");
    }
    keys(&mut d, "x");
    let (tag, one) = d.take("session/stop").unwrap();
    assert_eq!((one, d.take("session/stop").unwrap().1), (json!({"id": "s-4"}), json!({"id": "s-1"})));
    d.go(Event::Reply(tag, Ok(json!({"ok": true}))));
    d.sees("Told hill and physics to stop. marsh does nothing now");
    assert!(d.app.status.marked.is_empty());
}

/// The cursor goes to the next line then, and the key was meant for this one.
#[test]
fn a_session_that_ends_just_before_the_key() {
    let mut d = desk(120);
    d.note("session/changed", json!({"id": "s-3", "name": "quarry", "folder": "/x", "state": "working", "last": "", "ts": 5.0, "takes": true}));
    to(&mut d, "physics");
    d.note("session/gone", json!({"id": "s-1"}));
    assert!(here(&mut d).contains("quarry"), "{}", here(&mut d));
    keys(&mut d, "x");
    assert!(d.take("session/stop").is_none());
    d.sees("What you pointed at is gone");
    d.app.now += 1.5;
    keys(&mut d, "x");
    assert_eq!(d.take("session/stop").unwrap().1, json!({"id": "s-3"}));
}

#[test]
fn writing_to_a_session_from_the_page() {
    let mut d = desk(120);
    to(&mut d, "physics");
    keys(&mut d, "r");
    d.sees("To physics");
    d.enter("Also the docs");
    let (tag, params) = d.take("session/send").unwrap();
    assert_eq!(params, json!({"id": "s-1", "text": "Also the docs"}));
    d.go(Event::Reply(tag, Err("that is too long".into())));
    d.sees("that is too long");
    assert_eq!(d.app.talks["session:s-1"].draft.text, "Also the docs");
    // With somebody else: each gets it their way, an agent's session from
    // before the update as a message.
    to(&mut d, "physics");
    keys(&mut d, "m");
    to(&mut d, "books");
    keys(&mut d, "mr");
    d.sees("To claude and physics");
    d.sees("a session as if you had typed it there");
    d.enter("Stop for today");
    assert_eq!(d.take("session/send").unwrap().1["id"], "s-1");
    assert_eq!(d.take("msg/send").unwrap().1["to"], "gsp1-me/claude");
}

/// It goes on without us, and so does what waits in it.
#[test]
fn while_the_daemon_is_away_nothing_is_said_to_be_over() {
    let mut d = open(80);
    d.go(Event::Lost);
    d.sees("physics  not connected");
    d.sees("you  waiting");
    d.misses("Ctrl+X");
    d.enter("In the meantime");
    d.sees("kept here");
    d.app.toast = None;
    d.sees("› In the meantime");
    assert!(d.take("session/send").is_none());
    // There again, but not yet what sessions there are.
    d.go(Event::Linked);
    d.misses("ended");
    let (tag, _) = d.take("session/list").unwrap();
    d.go(Event::Reply(tag, Ok(fixture("state")["session/list"].clone())));
    answer(&mut d);
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("session/send").unwrap().1["text"], "In the meantime");
    // Its helper links again a moment after us: until then it isn't over.
    d.go(Event::Lost);
    d.go(Event::Linked);
    let (tag, _) = d.take("session/list").unwrap();
    d.go(Event::Reply(tag, Ok(json!([]))));
    d.sees("physics  not connected");
    d.sees("you  waiting");
    assert!(d.app.next_frame().is_some());
    d.app.now += 6.0;
    d.go(Event::Tick);
    d.sees("physics  ended");
    d.sees("you  not sent");
}

#[test]
fn a_draft_outlives_its_session() {
    let mut d = open(80);
    d.typed("A long thought");
    d.note("session/gone", json!({"id": "s-1"}));
    d.sees("› A long thought");
    d.sees("you  not sent");
    d.key(KeyCode::Enter, NONE);
    d.sees("physics ended");
    d.sees("› A long thought");
    assert!(d.take("session/send").is_none());
    // It stays on the page for as long as that is there.
    d.key(KeyCode::Esc, NONE);
    to(&mut d, "physics");
    keys(&mut d, "\n");
    d.sees("› A long thought");
    d.key(KeyCode::Char('u'), CTRL);
    d.key(KeyCode::Esc, NONE);
    assert!(!text(&mut d).contains("physics"));
}

/// An older window of it is only there while it does something, or somebody
/// reads it or writes to it here.
#[test]
fn a_session_in_two_windows() {
    let mut d = desk(100);
    to(&mut d, "books");
    keys(&mut d, "\t");
    d.sees("2 windows  All 24");
    d.sees("Windows   This is the newest of 2. Close the others in their terminals");
    let mut d = open(100);
    d.typed("A long thought");
    d.key(KeyCode::Esc, NONE);
    while d.take("session/watch").is_some_and(|(_, p)| p["on"] != false) {}
    d.go(Event::Tick);
    assert!(!d.app.session("s-1").unwrap().ended());
    assert!(d.take("session/watch").is_none(), "nobody reads the one that a draft is for");
}

/// What it never got is where one writes to it, wherever one is by then.
#[test]
fn what_a_session_did_not_get_comes_back() {
    let gone = |d: &mut Desk| d.note("session/gone", json!({"id": "s-1"}));
    let back = |d: &mut Desk, what: &str| {
        d.app.toast = None;
        to(d, "physics ended");
        keys(d, "\n");
        d.sees(&format!("› {what}"));
    };
    // Refused after it ended, and one is on the page already.
    let mut d = open(100);
    d.enter("Sent from in there");
    let (tag, _) = d.take("session/send").unwrap();
    d.key(KeyCode::Esc, NONE);
    gone(&mut d);
    d.go(Event::Reply(tag, Err("that session is gone".into())));
    d.sees("Not sent to physics: that session is gone");
    back(&mut d, "Sent from in there");
    // It ends while one writes to it from the page.
    let mut d = desk(120);
    to(&mut d, "physics");
    keys(&mut d, "r");
    d.typed("Sent from the page");
    gone(&mut d);
    d.sees("To physics");
    d.key(KeyCode::Enter, NONE);
    let (tag, _) = d.take("session/send").unwrap();
    d.go(Event::Reply(tag, Err("that session is gone".into())));
    back(&mut d, "Sent from the page");
    // It was passed on, but the session ended before it got there.
    let mut d = desk(120);
    d.note("session/lost", json!({"id": "s-1", "name": "physics", "text": "Just before"}));
    gone(&mut d);
    d.sees("physics ended before it got what you wrote");
    back(&mut d, "Just before");
}

#[test]
fn what_comes_back_splits_nothing() {
    let mut d = open(100);
    let sent = |d: &mut Desk, what: &str| {
        d.enter(what);
        d.take("session/send").unwrap().0
    };
    let (one, two, three) = (sent(&mut d, "Run the tests"), sent(&mut d, "Then the docs"), sent(&mut d, "And rest"));
    d.go(Event::Reply(one, Err("no".into())));
    d.typed(" please");
    d.go(Event::Reply(two, Err("no".into())));
    assert_eq!(d.app.draft().text, "Run the tests please\nThen the docs");
    d.key(KeyCode::Char('u'), CTRL);
    d.app.talks.get_mut("session:s-1").unwrap().draft.take();
    // Whoever writes goes on where they were.
    d.typed("ac");
    d.key(KeyCode::Left, NONE);
    d.go(Event::Reply(three, Err("no".into())));
    d.typed("b");
    assert_eq!(d.app.draft().text, "And rest\nabc");
}

/// It may be a Makefile.
#[test]
fn tabs_stay_tabs() {
    let mut d = open(80);
    d.go(Event::Paste("all:\n\tcc -O2".into()));
    d.sees("cc -O2");
    d.typed("x");
    d.sees(" cc -O2x");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("session/send").unwrap().1["text"], "all:\n\tcc -O2x");
}

#[test]
fn what_was_cut_has_no_count() {
    let mut d = open(80);
    let long = (1..=30).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
    let row = |result: String| json!({"id": "s-1", "fresh": true, "rows": [{"key": "1", "who": "tool", "tool": "Bash", "text": "a", "input": "seq", "result": result, "ts": 1.0}]});
    d.note("session/rows", row(long.clone()));
    d.key(KeyCode::Tab, NONE);
    d.sees("and 20 more lines");
    d.note("session/rows", row(long + "…"));
    d.sees("and more");
    d.misses("more lines");
}

/// Many tools and replies, in a small window.
fn long(rows: Vec<Value>) -> Desk {
    let mut d = open(80);
    d.note("session/rows", json!({"id": "s-1", "fresh": true, "rows": rows}));
    d.go(Event::Resize(80, 16));
    d
}

fn tool(key: &str, result: &str) -> Value {
    json!({"key": key, "who": "tool", "tool": "Bash", "text": format!("do {key}"), "input": "a\nb", "result": result, "ts": 1.0})
}

fn says(key: &str, who: &str, text: &str) -> Value {
    json!({"key": key, "who": who, "text": text, "ts": 1.0})
}

/// What there is to read, without how far from the end that is.
fn reads(d: &mut Desk) -> String {
    d.screen().split("\nTo physics").next().unwrap().to_string()
}

/// What is on the first line of the conversation.
fn top(d: &mut Desk) -> String {
    d.screen().lines().nth(3).unwrap().trim().to_string()
}

#[test]
fn opening_and_closing_tools_keeps_the_place() {
    let mut d = long((0..40).flat_map(|i| [tool(&format!("t{i}"), "x\ny"), says(&format!("c{i}"), "claude", &format!("done {i}"))]).collect());
    d.key(KeyCode::Tab, NONE);
    d.key(KeyCode::Home, NONE);
    d.key(KeyCode::Tab, NONE);
    assert!(d.screen().contains("done 0"), "{}", d.screen());
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Down, NONE);
    while !top(&mut d).contains("done 20") {
        d.key(KeyCode::Down, NONE);
    }
    d.key(KeyCode::Tab, NONE);
    assert!(top(&mut d).contains("done 20"), "{}", d.screen());
    // A larger window has no holes in it, and the next key moves at once.
    d.key(KeyCode::Tab, NONE);
    d.key(KeyCode::Home, NONE);
    d.go(Event::Resize(80, 40));
    assert!(d.screen().contains("done 0") && d.screen().contains("done 15"), "{}", d.screen());
    let before = d.screen();
    d.key(KeyCode::Down, NONE);
    assert_ne!(d.screen(), before);
}

#[test]
fn what_one_reads_stays_whatever_comes_above_it() {
    // A reply that is being written, and somebody's next prompt.
    let text: String = (1..=40).map(|i| format!("\nline {i}")).collect();
    let mut d = long(vec![says("1", "you", "Go on")]);
    d.note("session/rows", json!({"id": "s-1", "write": text}));
    (0..15).for_each(|_| d.key(KeyCode::Up, NONE));
    let before = reads(&mut d);
    d.note("session/rows", json!({"id": "s-1", "rows": [says("2", "you", "And the docs")]}));
    assert_eq!(reads(&mut d), before);
    // It is all there now, and is a row.
    d.note("session/rows", json!({"id": "s-1", "rows": [says("3", "claude", &(text + "\nend"))], "written": true}));
    assert_eq!(reads(&mut d), before);
    // A late result of a tool further up.
    let many = (0..30).map(|i| says(&format!("n{i}"), "claude", &format!("line {i}")));
    let mut d = long([tool("t", "")].into_iter().chain(many).collect());
    d.key(KeyCode::Tab, NONE);
    (0..5).for_each(|_| d.key(KeyCode::Up, NONE));
    let before = reads(&mut d);
    d.note("session/rows", json!({"id": "s-1", "rows": [tool("t", "a\nb\nc\nd\ne\nf")]}));
    assert_eq!(reads(&mut d), before);
    // In a question, which is always at the end.
    let asks = |input: &str| json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "asks", "last": "", "ts": 5.0, "ask": {"tool": "Bash", "text": "Remove it", "input": input}});
    d.note("session/changed", asks(&(0..30).map(|i| format!("rm {i}\n")).collect::<String>()));
    d.go(Event::Resize(80, 10));
    d.key(KeyCode::End, NONE);
    (0..4).for_each(|_| d.key(KeyCode::Up, NONE));
    let before = reads(&mut d);
    assert!(top(&mut d).contains("rm "), "{before}");
    d.note("session/rows", json!({"id": "s-1", "rows": [says("x", "note", "one more")]}));
    assert_eq!(reads(&mut d), before);
    // Answered: what there is now is there.
    d.note("session/changed", json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "working", "last": "", "ts": 5.0}));
    assert!(d.screen().contains("one more"), "{}", d.screen());
}

#[test]
fn without_the_daemon_nobody_asks() {
    let mut d = desk(120);
    assert!(text(&mut d).contains("Needs you (4)"));
    d.go(Event::Lost);
    let page = text(&mut d);
    assert!(page.contains("Needs you (3)") && !page.contains("/srv/physics"), "{page}");
}

#[test]
fn f5_asks_for_everything_again() {
    let mut d = desk(100);
    to(&mut d, "physics");
    keys(&mut d, "\n");
    let (tag, _) = d.take("session/watch").unwrap();
    d.go(Event::Reply(tag, Err("that session is gone".into())));
    d.sees("Loading");
    d.key(KeyCode::F(5), NONE);
    let (tag, _) = d.take("session/list").expect("F5 asks nothing");
    d.go(Event::Reply(tag, Ok(fixture("state")["session/list"].clone())));
    answer(&mut d);
    d.sees("Two of them");
}

/// The page with the cursor on the session that asks, and allowing switched on.
fn asked(width: u16, height: u16) -> Desk {
    let mut d = desk(width);
    d.app.size = (width, height);
    d.note("session/approving", json!({"on": true}));
    to(&mut d, "site asks");
    // It was there for a while.
    d.app.now += 2.0;
    d
}

/// Another request of that session, which one has had time to see.
fn then(d: &mut Desk, ask: Value) {
    d.note("session/changed", asks(ask));
    d.app.now += 2.0;
}

fn toast(d: &Desk) -> String {
    d.app.toast.as_ref().map(|t| t.text.clone()).unwrap_or_default()
}

fn asks(ask: Value) -> Value {
    json!({"id": "s-2", "name": "site", "folder": "/srv/docs", "state": "asks", "last": "", "ts": 5.0, "takes": true, "ask": ask})
}

/// What was answered, and nothing else was.
fn said(d: &mut Desk) -> Value {
    let (_, params) = d.take("session/answer").expect("nothing was answered");
    assert!(d.take("session/answer").is_none());
    params
}

#[test]
fn what_it_asks_is_answered_on_the_page() {
    let mut d = asked(100, 30);
    keys(&mut d, "a");
    for what in ["site asks: Bash: Remove the old build", "rm -r dist", "rm -r cache", "y  Allow it, this once", "a  Always allow", "n  Refuse it", "w  Refuse it, and say what to do instead"] {
        d.sees(what);
    }
    assert!(d.take("session/answer").is_none());
    keys(&mut d, "y");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 7, "allow": true}));
    assert!(d.app.over.is_none());

    // What it may do from then on is shown before it may.
    keys(&mut d, "a");
    d.misses("Bash(rm -r *)");
    keys(&mut d, "a");
    for what in ["without asking", "Bash(rm -r *)", "y  Allow it in this session", "g  Allow it for good", "For good: in every session in this project."] {
        d.sees(what);
    }
    assert!(d.take("session/answer").is_none());
    keys(&mut d, "g");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 7, "allow": true, "always": "saved"}));
    keys(&mut d, "aay");
    assert_eq!(said(&mut d)["always"], "session");

    keys(&mut d, "an");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 7, "allow": false}));
    keys(&mut d, "d");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 7, "allow": false}));
    keys(&mut d, "aw");
    d.sees("instead");
    keys(&mut d, "Use make\n");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 7, "allow": false, "text": "Use make"}));
    // Without always there is none.
    then(&mut d, json!({"id": 8, "kind": "allow", "tool": "Bash", "text": "x", "input": "x"}));
    keys(&mut d, "a");
    d.misses("Always");
    keys(&mut d, "a");
    assert!(d.take("session/answer").is_none() && d.app.over.is_some());
    // What is pasted is no key.
    d.go(Event::Paste("y\n".into()));
    assert!(d.take("session/answer").is_none());
}

#[test]
fn allowing_is_off_until_it_is_switched_on() {
    let mut d = asked(100, 30);
    d.note("session/approving", json!({"on": false}));
    keys(&mut d, "a");
    d.sees("first this has to be switched on");
    keys(&mut d, "yyyy\n");
    assert!(d.app.over.is_none(), "what is marked is to leave it off");
    keys(&mut d, "aa");
    d.sees("Allow things from here?");
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, "ay");
    d.sees("Allow things from here?");
    assert!(d.take("session/answer").is_none() && d.take("session/approving").is_none());
    d.key(KeyCode::Esc, NONE);
    assert!(d.app.over.is_none());
    keys(&mut d, "ays");
    assert_eq!(d.take("session/approving").unwrap().1, json!({"on": true}));
    // That was a yes to the switch, not to the command: nor is any key that is
    // held down a yes to both.
    assert!(d.take("session/answer").is_none());
    d.sees("rm -r cache");
    d.note("session/approving", json!({"on": true}));
    keys(&mut d, "y");
    assert_eq!(said(&mut d)["allow"], true);
    // Switched off elsewhere while the rules are in view.
    keys(&mut d, "aa");
    d.note("session/approving", json!({"on": false}));
    keys(&mut d, "g");
    d.sees("Allow things from here?");
    assert!(d.take("session/answer").is_none());
    d.key(KeyCode::Esc, NONE);
    // Refusing needs no switch.
    d.note("session/approving", json!({"on": false}));
    keys(&mut d, "d");
    assert_eq!(said(&mut d)["allow"], false);
    // Not where one can't read what it means.
    d.app.size = (40, 9);
    keys(&mut d, "ays");
    assert!(d.take("session/approving").is_none());
    d.app.size = (100, 30);
    // And in the settings, both ways.
    keys(&mut d, ",c");
    d.sees("Allow things from here?");
    keys(&mut d, "s");
    assert_eq!(d.take("session/approving").unwrap().1, json!({"on": true}));
    d.note("session/approving", json!({"on": true}));
    assert!(d.app.over.is_none());
    keys(&mut d, ",c");
    assert_eq!(d.take("session/approving").unwrap().1, json!({"on": false}));
}

/// What one reads is what one answers.
#[test]
fn another_request_is_never_answered_by_mistake() {
    let next = json!({"id": 8, "kind": "allow", "tool": "Bash", "text": "Push", "input": "git push"});
    let mut d = asked(100, 30);
    keys(&mut d, "a");
    d.note("session/changed", asks(next.clone()));
    // Keys that were meant for it do nothing, nor to what is behind it.
    keys(&mut d, "y\nd");
    d.sees("site no longer asks that");
    d.misses("rm -r cache");
    assert!(d.take("session/answer").is_none() && d.take("session/watch").is_none());
    d.key(KeyCode::Esc, NONE);
    assert!(d.app.over.is_none());
    // Others that come behind it change nothing.
    d.note("session/changed", asks(next.clone()));
    keys(&mut d, "a");
    let mut more = next.clone();
    more["more"] = json!(2);
    d.note("session/changed", asks(more));
    d.sees("git push");
    d.sees("2 more");
    d.note("session/gone", json!({"id": "s-2"}));
    d.sees("no longer asks");
}

/// `d` refuses at once, so it must be meant for what it refuses.
#[test]
fn what_was_not_seen_is_not_refused() {
    let next = json!({"id": 8, "kind": "allow", "tool": "Bash", "text": "Push", "input": "git push"});
    let mut d = asked(100, 30);
    d.note("session/changed", asks(next));
    for _ in 0..5 {
        d.app.now += 0.9;
        keys(&mut d, "d");
        assert!(d.take("session/answer").is_none() && toast(&d).contains("look at it first"), "{}", toast(&d));
    }
    d.app.now += 1.1;
    keys(&mut d, "d");
    assert_eq!(said(&mut d)["ask"], 8);
    // Nor what comes under the cursor because it is gone: someone's file.
    d.note("session/changed", asks(Value::Null));
    for _ in 0..5 {
        d.app.now += 0.9;
        keys(&mut d, "d");
        assert!(d.take("file/respond").is_none() && toast(&d).contains("is gone"), "{}", toast(&d));
    }
    d.app.now += 1.1;
    keys(&mut d, "d");
    assert!(d.take("file/respond").is_some());
}

#[test]
fn with_ctrl_or_alt_a_letter_is_no_answer() {
    let mut d = asked(100, 30);
    for on in [CTRL, KeyModifiers::ALT] {
        keys(&mut d, "aa");
        for c in "yg".chars() {
            d.key(KeyCode::Char(c), on);
        }
        d.sees("Bash(rm -r *)");
        assert!(d.take("session/answer").is_none());
        d.key(KeyCode::Esc, NONE);
        d.key(KeyCode::Esc, NONE);
    }
}

/// Whatever becomes of it, what one wrote is where one writes to the session.
#[test]
fn own_words_are_never_lost() {
    let draft = |d: &Desk| d.app.talks.values().find(|t| !t.draft.text.is_empty()).map(|t| t.draft.text.clone());
    let q = |t: &str| question(t, &[("A", ""), ("B", "")], false);
    let two = json!({"id": 9, "kind": "question", "tool": "Question", "text": "x", "input": "", "questions": [q("Which?"), q("When?")]});
    // Another app was first.
    let mut d = asked(100, 30);
    keys(&mut d, "awUse make\n");
    let (tag, _) = d.take("session/answer").unwrap();
    d.go(Event::Reply(tag, Err("that was answered already".into())));
    assert_eq!(draft(&d).as_deref(), Some("Use make"));
    assert!(toast(&d).contains("answered already") && toast(&d).contains("is kept"), "{}", toast(&d));
    // It is over while one writes: nothing happens to it until one is done.
    let mut d = asked(100, 30);
    keys(&mut d, "awUse m");
    d.note("session/changed", asks(Value::Null));
    keys(&mut d, "ake\n");
    assert!(d.take("session/answer").is_none());
    d.sees("What you wrote is kept there");
    assert_eq!(draft(&d).as_deref(), Some("Use make"));
    // And while one is at the second question.
    let mut d = asked(100, 30);
    then(&mut d, two.clone());
    keys(&mut d, "aoLong and careful\n");
    d.sees("When?");
    d.note("session/changed", asks(Value::Null));
    assert_eq!(draft(&d).as_deref(), Some("Long and careful"));
    // Or one doesn't answer after all.
    let mut d = asked(100, 30);
    then(&mut d, two.clone());
    keys(&mut d, "aoLong and careful\n");
    d.key(KeyCode::Esc, NONE);
    assert!(d.take("session/answer").is_none() && d.app.over.is_none());
    assert_eq!(draft(&d).as_deref(), Some("Long and careful"));
    // Keys that go elsewhere, and what is pasted, leave it.
    let mut d = asked(100, 30);
    then(&mut d, two);
    keys(&mut d, "aoLong and careful");
    for (c, on) in [('k', CTRL), ('n', CTRL), ('t', CTRL), ('o', CTRL)] {
        d.key(KeyCode::Char(c), on);
        d.sees("Long and careful");
    }
    keys(&mut d, "\n");
    d.key(KeyCode::Char('k'), CTRL);
    d.go(Event::Paste("Some words".into()));
    d.sees("When?");
    keys(&mut d, "1");
    assert_eq!(said(&mut d)["answers"], json!(["Long and careful", "A"]));
}

/// All that are marked get the same, and what came of it is said of each.
#[test]
fn several_are_refused_at_once() {
    let physics = |ask: Value| json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "asks", "last": "", "ts": 5.0, "takes": true, "ask": ask});
    let build = json!({"id": 5, "kind": "allow", "tool": "Bash", "text": "Build it", "input": "make"});
    let mark = |d: &mut Desk, what: &str| {
        to(d, what);
        keys(d, "m");
    };
    let mut d = asked(100, 60);
    d.note("session/changed", physics(build.clone()));
    d.app.now += 2.0;
    for what in ["physics asks", "site asks", "offers a file"] {
        mark(&mut d, what);
    }
    keys(&mut d, "d");
    assert!(d.take("file/respond").is_some());
    while let Some((tag, p)) = d.take("session/answer") {
        d.go(Event::Reply(tag, if p["ask"] == 5 { Err("that was answered already".into()) } else { Ok(json!({"ok": true})) }));
    }
    assert!(toast(&d).contains("physics: that was answered already") && toast(&d).contains("site waits for you"), "{}", toast(&d));
    // One of them only its terminal can answer.
    let mut d = asked(100, 60);
    d.note("session/changed", physics(build));
    d.note("session/changed", asks(json!({"tool": "Bash", "text": "x", "input": "x"})));
    d.app.now += 2.0;
    for what in ["physics asks", "site asks"] {
        mark(&mut d, what);
    }
    keys(&mut d, "d");
    assert_eq!(said(&mut d)["id"], "s-1");
    assert!(toast(&d).contains("Answer site in the terminal"), "{}", toast(&d));
    // One of them nobody has seen yet: then nothing happens, and all stay marked.
    let mut d = asked(100, 60);
    for what in ["site asks", "offers a file"] {
        mark(&mut d, what);
    }
    d.note("session/changed", asks(json!({"id": 8, "kind": "allow", "tool": "Bash", "text": "Push", "input": "git push"})));
    keys(&mut d, "d");
    assert!(d.take("session/answer").is_none() && d.take("file/respond").is_none());
    assert_eq!(d.app.status.marked.len(), 2);
}

/// In every window, or it can't be answered there.
#[test]
fn all_that_will_run_can_be_read() {
    let lines: Vec<String> = (0..60).map(|i| format!("step{i}.\t{}|", "x".repeat(i % 50))).collect();
    let options: Vec<(&str, &str)> = ["A", "B", "C", "D"].iter().map(|o| (*o, "what it means")).collect();
    let run = json!({"id": 9, "kind": "allow", "tool": "Bash", "text": "x", "input": lines.join("\n"), "always": ["Bash(x)"]});
    let choose = json!({"id": 9, "kind": "question", "tool": "Question", "text": "x", "input": "", "questions": [question(&lines.join("\n"), &options, false)]});
    for (ask, yes) in [(run, "y"), (choose, "1")] {
        for (w, h) in [60, 80, 100].into_iter().flat_map(|w| (5..=40).map(move |h| (w, h))) {
            let mut d = asked(w, h);
            then(&mut d, ask.clone());
            keys(&mut d, "a");
            if d.screen().contains("Make this window larger") {
                assert!(h < 8, "{w}x{h}");
                keys(&mut d, yes);
                assert!(d.take("session/answer").is_none());
                continue;
            }
            let mut now = d.screen();
            let (mut seen, mut pages) = (now.clone(), 0);
            while now.contains("more lines") {
                d.key(KeyCode::PageDown, NONE);
                (now, pages) = (d.screen(), pages + 1);
                seen += &now;
                assert!(pages < 200, "{w}x{h}: it never ends");
            }
            assert!(pages > 0);
            // And no further.
            d.key(KeyCode::PageDown, NONE);
            assert_eq!(d.screen(), now);
            for i in 0..60 {
                assert!(seen.contains(&format!("step{i}.")), "{w}x{h}: step {i} is never shown\n{}", d.screen());
            }
            // To the end of each line, tabs or not.
            assert_eq!((seen.matches('|').count() >= 60, seen.lines().any(|l| l.starts_with("    ") && l.ends_with('…'))), (true, false), "{w}x{h}");
            d.key(KeyCode::PageUp, NONE);
            d.sees("more lines");
            keys(&mut d, yes);
            assert_eq!(said(&mut d)["allow"], true);
        }
    }
}

/// What one chooses from may be longer than a line, or more than there are keys for.
#[test]
fn every_option_can_be_read() {
    let long = "Keep the old one and write the new one next to it, then compare both, and delete neither of them";
    let mut d = asked(60, 20);
    then(&mut d, json!({"id": 9, "kind": "question", "tool": "Question", "text": "x", "input": "", "questions": [question("Which?", &[(long, ""), ("No", "")], false)]}));
    keys(&mut d, "a");
    d.sees("neither of them");
    keys(&mut d, "1");
    assert_eq!(said(&mut d)["answers"], json!([long]));
}

fn question(text: &str, options: &[(&str, &str)], many: bool) -> Value {
    json!({"question": text, "options": options, "many": many})
}

#[test]
fn questions_are_answered() {
    let mut d = asked(80, 24);
    d.note("session/approving", json!({"on": false}));
    let one = question("Which colour?", &[("Red", "warm, and seen from far away"), ("Blue", "")], false);
    d.note("session/changed", asks(json!({"id": 9, "kind": "question", "tool": "Question", "text": "Which colour?", "input": "", "questions": [one]})));
    keys(&mut d, "a");
    for what in ["Which colour?", "1. Red: warm, and seen from far away", "2  Blue", "o  Something else", "n  Don't answer"] {
        d.sees(what);
    }
    keys(&mut d, "2");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 9, "allow": true, "answers": ["Blue"]}));
    keys(&mut d, "ao");
    d.sees("Which colour?");
    d.key(KeyCode::Esc, NONE);
    d.sees("2  Blue");
    keys(&mut d, "oGreen, as grass\n");
    assert_eq!(said(&mut d)["answers"], json!(["Green, as grass"]));
    keys(&mut d, "an");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 9, "allow": false}));

    // One after the other, and several answers to one of them.
    let sizes = question("Which sizes?", &[("S", ""), ("M", ""), ("L", "")], true);
    let last = question("When?", &[("Now", ""), ("Later", "")], false);
    d.note("session/changed", asks(json!({"id": 10, "kind": "question", "tool": "Question", "text": "x", "input": "", "questions": [sizes, last]})));
    keys(&mut d, "a");
    d.sees("1 of 2");
    keys(&mut d, "132");
    d.sees("[x] S");
    keys(&mut d, "2");
    d.sees("[ ] M");
    assert!(d.take("session/answer").is_none());
    keys(&mut d, "\n");
    d.sees("2 of 2");
    d.sees("When?");
    keys(&mut d, "1");
    assert_eq!(said(&mut d)["answers"], json!(["S, L", "Now"]));
    // None of them is no answer; with own words.
    keys(&mut d, "a");
    keys(&mut d, "\n");
    d.sees("1 of 2");
    keys(&mut d, "1oXXL\n");
    d.sees("When?");
    d.key(KeyCode::Down, NONE);
    keys(&mut d, "\n");
    assert_eq!(said(&mut d)["answers"], json!(["S, XXL", "Later"]));
}

#[test]
fn a_plan_is_approved() {
    let mut d = asked(80, 24);
    d.note("session/changed", asks(json!({"id": 9, "kind": "plan", "tool": "Plan", "text": "Greet them", "input": "# Greet them\n\n1. Write hello.txt"})));
    keys(&mut d, "a");
    d.sees("1. Write hello.txt");
    d.misses("Always");
    keys(&mut d, "y");
    assert_eq!(said(&mut d), json!({"id": "s-2", "ask": 9, "allow": true}));
}

#[test]
fn it_is_answered_in_the_session_too() {
    let mut d = open(80);
    let ask = json!({"id": 9, "kind": "allow", "tool": "Bash", "text": "Remove it", "input": "rm -r old"});
    let now = json!({"id": "s-1", "name": "physics", "folder": "/srv/physics", "state": "asks", "last": "", "ts": 5.0, "takes": true, "ask": ask});
    d.note("session/approving", json!({"on": true}));
    d.note("session/changed", now);
    d.app.now += 2.0;
    d.sees("F2");
    d.misses("in the terminal");
    d.key(KeyCode::F(2), NONE);
    keys(&mut d, "y");
    assert_eq!(said(&mut d), json!({"id": "s-1", "ask": 9, "allow": true}));
    d.key(KeyCode::F(4), NONE);
    assert_eq!(said(&mut d), json!({"id": "s-1", "ask": 9, "allow": false}));
    // And back to what one was writing.
    d.sees("To physics");
}

/// Some can only be answered where the session runs.
#[test]
fn what_only_the_terminal_can_answer_is_not_answered_here() {
    for key in ["a", "d"] {
        let mut d = asked(120, 30);
        d.note("session/changed", asks(json!({"tool": "Bash", "text": "x", "input": "x"})));
        keys(&mut d, key);
        assert!(d.app.over.is_none() && d.app.toast.as_ref().is_some_and(|t| t.text.contains("terminal it runs in")), "{key}");
        assert!(d.take("session/answer").is_none());
    }
}

/// As in Claude Code: what there is starts at the top and grows downwards, and
/// only once the window is full does it move up.
#[test]
fn it_starts_at_the_top() {
    let mut d = long(vec![says("1", "you", "line 1")]);
    d.app.size = (80, 20);
    let rows = |d: &mut Desk| d.screen().lines().map(|l| l.trim().to_string()).collect::<Vec<_>>();
    let all = rows(&mut d);
    assert!(all[0].starts_with("physics") && all[2].is_empty() && all[3].starts_with("you") && all[4] == "line 1", "{all:#?}");
    let mut before = all;
    for i in 2..40 {
        d.note("session/rows", json!({"id": "s-1", "rows": [says("1", "you", &(1..=i).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n"))]}));
        let now = rows(&mut d);
        let at = |rows: &[String], what: &str| rows.iter().position(|r| r == what);
        let (new, last) = (at(&now, &format!("line {i}")).expect("the newest is there"), format!("line {}", i - 1));
        let (was, is) = (at(&before, &last).unwrap(), at(&now, &last).unwrap());
        assert!(new == was + 1 || (new == was && is + 1 == was), "line {i}: {was} {is} {new}\n{now:#?}");
        before = now;
    }
    d.misses("line 1\n");
}
