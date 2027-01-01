//! The page with everything, as someone meets it.

use gossip_client::serde_json::{from_str, json, Value};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::app::{App, Effect, Event, Tag};
use crate::tests::{Desk, NONE};

const ALT: KeyModifiers = KeyModifiers::ALT;

/// When it is in those files.
fn clock() -> f64 {
    use chrono::{Local, NaiveDate, TimeZone};
    Local.from_local_datetime(&NaiveDate::from_ymd_opt(2026, 12, 29).unwrap().and_hms_opt(14, 8, 0).unwrap()).unwrap().timestamp() as f64
}

/// What Emacs is tested with too, at 14:08 on 29 December 2026, wherever this
/// runs: "@13:12" is that time then, "@-1 13:51" a day before.
pub fn fixture(name: &str) -> Value {
    use chrono::{Duration, Local, NaiveDate, NaiveTime, TimeZone};
    let at = |days: i64, time: &str| {
        let day = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap() - Duration::days(days);
        Local.from_local_datetime(&day.and_time(NaiveTime::parse_from_str(time, "%H:%M").unwrap())).unwrap().timestamp() as f64
    };
    fn walk(v: &mut Value, at: &dyn Fn(i64, &str) -> f64) {
        match v {
            Value::String(s) => {
                if let Some(t) = s.strip_prefix("@") {
                    *v = json!(t.strip_prefix("-1 ").map_or_else(|| at(0, t), |t| at(1, t)));
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, at)),
            Value::Object(o) => o.values_mut().for_each(|v| walk(v, at)),
            _ => {}
        }
    }
    let path = format!("{}/../../tests/status/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let mut v: Value = from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    walk(&mut v, &at);
    v
}

fn state() -> (Value, f64) {
    (fixture("state"), clock())
}

pub fn desk(width: u16) -> Desk {
    let (state, clock) = state();
    let mut app = App::new("gsp1-me".into());
    (app.clock, app.size, app.paper) = (clock, (width, 60), Some([20, 20, 20]));
    let mut d = Desk { app, asked: Vec::new(), other: Vec::new() };
    d.go(Event::Linked);
    for (method, answer) in state.as_object().unwrap() {
        let (tag, _) = d.take(method).unwrap_or_else(|| panic!("{method} was not asked"));
        d.go(Event::Reply(tag, Ok(answer.clone())));
    }
    assert!(d.asked.is_empty(), "{:?}", d.asked);
    d
}

/// The page as text, with the cursor's line and the marked ones shown.
pub fn text(d: &mut Desk) -> String {
    let lines = d.app.steady();
    let mut out = String::new();
    for l in &lines {
        let mut row = String::new();
        let mut cells: Vec<_> = l.cells.iter().collect();
        cells.sort_by_key(|c| c.x);
        for c in cells {
            row += &" ".repeat((c.x as usize).saturating_sub(crate::text::width(&row)));
            row += &c.text;
        }
        out += row.trim_end();
        out.push('\n');
    }
    out
}

/// What the line with the cursor says, and what is before it if marked.
pub fn here(d: &mut Desk) -> String {
    let lines = d.app.steady();
    lines[d.app.row()].cells.iter().map(|c| &c.text[..]).collect::<Vec<_>>().join(" ")
}

pub fn keys(d: &mut Desk, keys: &str) {
    for c in keys.chars() {
        d.key(if c == '\t' { KeyCode::Tab } else if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) }, NONE);
    }
}

/// Down to the first line that has `what` in it.
#[track_caller]
pub fn to(d: &mut Desk, what: &str) {
    d.key(KeyCode::Home, NONE);
    for _ in 0..200 {
        if here(d).contains(what) {
            return;
        }
        keys(d, "n");
    }
    panic!("no line with {what:?} in:\n{}", text(d));
}

/// `text` is what the file `name` in `tests/status` says; with
/// GOSSIP_WRITE_PAGES set the file is written instead, to be read by a person.
#[track_caller]
pub fn page_is(name: &str, text: &str) {
    let path = format!("{}/../../tests/status/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("GOSSIP_WRITE_PAGES").is_some() {
        std::fs::write(&path, text).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert!(want == text, "{name} should be:\n{want}\nbut is:\n{text}");
}

#[test]
fn both_apps_show_the_same_pages() {
    for width in [60, 80, 120] {
        let mut d = desk(width);
        page_is(&format!("all-{width}"), &text(&mut d));
    }
    let mut d = desk(120);
    to(&mut d, "Files");
    keys(&mut d, "\t");
    to(&mut d, "board.jpg");
    keys(&mut d, "\t");
    let (tag, params) = d.take("file/preview").unwrap();
    assert_eq!((&params["key"], &params["as"], &params["on"]), (&json!("gsp1-mira>gsp1-me:3"), &json!("rgb"), &json!([20, 20, 20])));
    d.go(Event::Reply(tag, Err("no preview: the file is too large".into())));
    to(&mut d, "Messages");
    keys(&mut d, "\t");
    to(&mut d, "delivered 14:07 docs");
    keys(&mut d, "\t");
    page_is("files-and-messages", &text(&mut d));

    let mut d = desk(120);
    for who in ["claude", "build-box"] {
        to(&mut d, &format!("{who} "));
        keys(&mut d, "\t");
        d.take("msg/history").unwrap();
    }
    page_is("people-open", &text(&mut d));
    let mut d = desk(120);
    keys(&mut d, "/release\n");
    page_is("only-release", &text(&mut d));
}

/// So the two apps say the same to someone who has nobody yet.
#[test]
fn an_empty_page_says_what_to_do() {
    let mut app = App::new("gsp1-me".into());
    (app.clock, app.size) = (state().1, (120, 30));
    let mut d = Desk { app, asked: Vec::new(), other: Vec::new() };
    d.go(Event::Linked);
    for (method, answer) in [("identity/get", json!({"node-id": "gsp1-me", "display-name": "luke"})), ("contact/list", json!([])), ("conversation/list", json!([])), ("group/list", json!([])),
                             ("label/list", json!({"labels": [], "on": {}})), ("trust/list", json!([])), ("file/recent", json!([])), ("msg/recent", json!([])), ("session/list", json!([]))] {
        let (tag, _) = d.take(method).unwrap_or_else(|| panic!("{method} was not asked"));
        d.go(Event::Reply(tag, Ok(answer)));
    }
    page_is("empty", &text(&mut d));
}

#[test]
fn the_cursor_and_the_marks_stay_on_what_they_were_on() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    keys(&mut d, "p");
    let mira = here(&mut d);
    assert!(mira.contains("mira"), "{mira}");
    keys(&mut d, "m");
    assert!(here(&mut d).contains("sam"), "m goes on to the next");
    // Two more lines above, and one that goes away.
    let (state, clock) = state();
    let mut list = state["contact/list"].clone();
    list[3]["unread"] = json!(1);
    list[0]["unread"] = json!(4);
    list[1]["unread"] = json!(0);
    d.note("contact/changed", json!({}));
    d.answer("contact/list", list.clone());
    assert!(here(&mut d).contains("1 new"), "still on sam: {}", here(&mut d));
    assert!(here(&mut d).contains("person"), "in the same section: {}", here(&mut d));
    keys(&mut d, "r");
    d.sees("To mira");
    d.key(KeyCode::Esc, NONE);
    // Somebody removed leaves the cursor on who comes next, or before.
    list.as_array_mut().unwrap().remove(3);
    d.note("contact/changed", json!({}));
    d.answer("contact/list", list);
    assert!(here(&mut d).contains("mira") && here(&mut d).contains("person"), "{}", here(&mut d));
    // A file that has come goes from Transfers to Files, and the cursor stays.
    to(&mut d, "release.tar.gz");
    let mut files = state["file/recent"].clone();
    files[3]["state"] = json!("done");
    files.as_array_mut().unwrap().push(json!({"key": "x>gsp1-me:9", "mine": false, "from": "gsp1-sam", "body": "new.txt", "ts": clock, "state": "arriving", "size": 5}));
    d.note("transfer/update", json!({"state": "done"}));
    d.answer("file/recent", files);
    assert!(here(&mut d).contains("new.txt") || here(&mut d).contains("offsite photos/"), "{}", here(&mut d));
}

#[test]
fn n_and_p_go_by_line_and_with_alt_by_section() {
    let mut d = desk(120);
    d.key(KeyCode::Home, NONE);
    let mut seen = vec![here(&mut d)];
    for _ in 0..4 {
        d.key(KeyCode::Char('n'), ALT);
        seen.push(here(&mut d));
    }
    for (at, want) in seen.iter().zip(["Needs you", "Sessions", "invoices", "test devices", "People"]) {
        assert!(at.contains(want), "{at}");
    }
    d.key(KeyCode::Char('p'), ALT);
    assert!(here(&mut d).contains("test devices"));
    d.key(KeyCode::End, NONE);
    assert!(here(&mut d).contains("Messages"));
    // Shift+Tab closes everything, and opens it again as it was.
    let before = text(&mut d);
    d.key(KeyCode::BackTab, NONE);
    assert_eq!(text(&mut d).matches('▸').count(), 8, "{}", text(&mut d));
    d.key(KeyCode::BackTab, NONE);
    assert_eq!(text(&mut d), before);
    // Tab inside something open closes it.
    to(&mut d, "claude agent");
    keys(&mut d, "\tnnn\t");
    assert_eq!(text(&mut d), before);
    assert!(here(&mut d).contains("agent"), "{}", here(&mut d));
}

#[test]
fn enter_opens_the_conversation_or_the_file() {
    let mut d = desk(120);
    for (line, page) in [("1 not sent yet", "gsp1-box"), ("claude agent", "gsp1-me/claude")] {
        to(&mut d, line);
        keys(&mut d, "\n");
        assert_eq!(d.app.current.as_deref(), Some(page));
        d.key(KeyCode::Esc, NONE);
        assert!(here(&mut d).contains(line), "back where it was: {}", here(&mut d));
    }
    to(&mut d, "Messages");
    keys(&mut d, "\t");
    to(&mut d, "The total is still");
    keys(&mut d, "\n");
    assert_eq!(d.app.current.as_deref(), Some("claude|gsp1-sam/rev"), "the conversation it was said in");
    d.key(KeyCode::Esc, NONE);
    to(&mut d, "Files");
    keys(&mut d, "\t");
    to(&mut d, "board.jpg");
    keys(&mut d, "\n");
    assert_eq!(d.other.pop(), Some(Effect::Show("/srv/in/board.jpg".into())));
    to(&mut d, "notes.pdf");
    keys(&mut d, "\n");
    d.sees("notes.pdf is not there any more");
    assert_eq!(d.other, []);
}

#[test]
fn what_was_held_back_from_an_agent_says_so() {
    let mut d = desk(120);
    let (_, clock) = state();
    let held = json!({"id": "9", "key": "k9", "from": "gsp1-mira", "from-name": "mira", "to": "gsp1-me/claude", "to-name": "claude", "kind": "chat", "body": "psst", "ts": clock + 1.0, "held": true});
    d.go(Event::Reply(Tag::Recent, Ok(json!([held]))));
    to(&mut d, "Messages");
    keys(&mut d, "\t");
    to(&mut d, "held back");
    keys(&mut d, "\t");
    assert!(text(&mut d).contains("held back: claude talks only to others in its group"), "{}", text(&mut d));
}

#[test]
fn older_ones_open_below_the_cursor() {
    let mut d = desk(120);
    let (_, clock) = state();
    let many: Vec<Value> = (0..60).map(|i| json!({"id": "9", "key": format!("k{i}"), "from": "gsp1-sam", "from-name": "sam", "to": "gsp1-me", "kind": "chat", "body": format!("number {i}."), "ts": clock + f64::from(i)})).collect();
    d.go(Event::Reply(Tag::Recent, Ok(json!(many))));
    to(&mut d, "Messages");
    keys(&mut d, "\t");
    to(&mut d, "+ 50 older");
    keys(&mut d, "\t");
    let lines = d.app.steady();
    let here: String = lines[d.app.row()].cells.iter().map(|c| c.text.clone()).collect::<Vec<_>>().join(" ");
    assert!(here.contains("number 49."), "{here}");
}

#[test]
fn an_open_message_is_there_as_it_was_written() {
    let mut d = desk(80);
    let (_, clock) = state();
    let body = format!("one\n\n  two\n{}the end", "many words ".repeat(80));
    d.go(Event::Reply(Tag::Recent, Ok(json!([{"id": "9", "key": "k9", "from": "gsp1-sam", "from-name": "sam", "to": "gsp1-me", "kind": "chat", "body": body, "ts": clock + 1.0}]))));
    to(&mut d, "Messages");
    keys(&mut d, "\t");
    to(&mut d, "sam to you one two");
    keys(&mut d, "\t");
    let page = text(&mut d);
    assert!(page.contains("    one\n\n      two\n    many words"), "{page}");
    assert!(page.contains("the end\n"), "{page}");
}

#[test]
fn r_writes_an_ordinary_message_to_each() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    keys(&mut d, "pmm");
    d.sees("2 marked");
    keys(&mut d, "r");
    d.sees("To mira and sam");
    keys(&mut d, "Hello, you two\n");
    for who in ["gsp1-mira", "gsp1-sam"] {
        assert_eq!(d.take("msg/send").unwrap().1, json!({"to": who, "body": "Hello, you two"}));
    }
    assert!(d.take("msg/send").is_none());
    // On the name of a group: to all in it.
    keys(&mut d, "U");
    to(&mut d, "test devices");
    keys(&mut d, "rhi\n");
    assert_eq!(d.take("msg/send").unwrap().1["to"], "gsp1-box");
    // Nobody is meant by a section of files.
    to(&mut d, "Transfers");
    keys(&mut d, "r");
    d.sees("Go to the line of somebody first");
}

#[test]
fn s_says_what_goes_to_whom_before_it_is_sent() {
    let mut d = desk(120);
    to(&mut d, "Files");
    keys(&mut d, "\t");
    to(&mut d, "board.jpg");
    keys(&mut d, "s");
    d.sees("Send board.jpg to nobody yet");
    d.sees("in /srv/in");
    // Not without anybody.
    keys(&mut d, "\n");
    d.sees("Choose who gets it first");
    assert!(d.take("blob/send").is_none());
    keys(&mut d, "sm");
    d.sees("to sam and mira");
    keys(&mut d, "b");
    d.sees("build-box is offline and gets it once back.");
    keys(&mut d, "bm");
    d.sees("to sam");
    keys(&mut d, "\n");
    // With a drive before it on Windows.
    let full = |p: &str| std::path::absolute(p).unwrap().display().to_string();
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "gsp1-sam", "path": full("/srv/in/board.jpg")}));
    assert!(d.take("blob/send").is_none());

    // A folder goes as one package, without what git leaves out.
    let folder = env!("CARGO_MANIFEST_DIR").to_string();
    to(&mut d, "sam person");
    keys(&mut d, "s");
    d.sees("Send sam which file or folder?");
    d.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    keys(&mut d, &format!("{folder}/\n"));
    let (tag, _) = d.take("file/look").unwrap();
    d.go(Event::Reply(tag, Ok(json!({"files": 20, "size": 9_000_000, "kept": {"files": 12, "size": 3_000_000}}))));
    d.sees("Send tui/ to sam  12 files, 3.0 MB");
    d.sees("pack it as one .tar.gz  on");
    keys(&mut d, "2");
    d.sees("20 files, 9.0 MB");
    keys(&mut d, "\n");
    let (tag, params) = d.take("file/pack").unwrap();
    assert_eq!(params, json!({"path": full(&folder), "ignored": false}));
    assert!(d.take("blob/send").is_none());
    d.go(Event::Reply(tag, Ok(json!({"path": "/tmp/tui.tar.gz"}))));
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "gsp1-sam", "path": "/tmp/tui.tar.gz"}));
    // My own agents read files where they are.
    to(&mut d, "claude agent");
    keys(&mut d, "s");
    d.sees("just tell them where the file is");
}

#[test]
fn a_and_d_answer_a_file() {
    let mut d = desk(120);
    // Wherever the cursor is, if it is not on another file.
    keys(&mut d, "a");
    d.sees("totals.csv, 5.1 kB, from mira");
    d.misses("unpack it");
    keys(&mut d, "a");
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": true, "unpack": false}));
    to(&mut d, "offers a file");
    keys(&mut d, "as");
    let answer = d.take("file/respond").unwrap().1;
    assert_eq!((&answer["id"], &answer["accept"]), (&json!("o1"), &json!(true)));
    assert_eq!(d.take("config/setContactFilePolicy").unwrap().1, json!({"id": "gsp1-mira", "policy": "accept"}));
    keys(&mut d, "d");
    let (tag, params) = d.take("file/respond").unwrap();
    assert_eq!(params, json!({"id": "o1", "accept": false}));
    d.go(Event::Reply(tag, Ok(json!({}))));
    d.sees("Declined totals.csv");
}

#[test]
fn d_declines_nothing_that_was_not_pointed_at() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    // The menu says which file it is about.
    keys(&mut d, "d");
    assert!(d.asked.is_empty(), "{:?}", d.asked);
    d.sees("totals.csv, 5.1 kB, from mira");
    keys(&mut d, "d");
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": false}));
    // Several that are marked are declined together.
    let mut files = state().0["file/recent"].clone();
    let mut two = files.as_array().unwrap().iter().find(|f| f["offer-id"] == "o1").unwrap().clone();
    (two["key"], two["offer-id"], two["body"]) = (json!("gsp1-mira>gsp1-me:99"), json!("o2"), json!("more.csv"));
    files.as_array_mut().unwrap().push(two);
    d.go(Event::Reply(Tag::Files, Ok(files)));
    for name in ["totals.csv", "more.csv"] {
        to(&mut d, name);
        keys(&mut d, "m");
    }
    keys(&mut d, "d");
    let mut ids: Vec<Value> = std::iter::from_fn(|| d.take("file/respond")).map(|(_, p)| p["id"].clone()).collect();
    ids.sort_by_key(|v| v.to_string());
    assert_eq!(ids, ["o1", "o2"]);
    // Without a connection it says so.
    d.go(Event::Lost);
    to(&mut d, "totals.csv");
    keys(&mut d, "d");
    assert!(d.asked.is_empty(), "{:?}", d.asked);
    d.sees("Not connected right now");
}

#[test]
fn no_key_acts_on_something_else_when_what_was_marked_is_gone() {
    let mut d = desk(120);
    to(&mut d, "offsite photos/");
    keys(&mut d, "m");
    let mut files = state().0["file/recent"].clone();
    files.as_array_mut().unwrap().iter_mut().find(|f| f["body"].as_str().unwrap().starts_with("offsite")).unwrap()["state"] = json!("here");
    d.go(Event::Reply(Tag::Files, Ok(files)));
    to(&mut d, "release.tar.gz");
    keys(&mut d, "x");
    assert!(d.asked.is_empty(), "{:?}", d.asked);
    d.sees("What you marked is not on the page any more");
    // Having heard it, they mean this line.
    keys(&mut d, "x");
    assert_eq!(d.take("transfer/stop").unwrap().1, json!({"id": "t1"}));
}

/// Someone who uses Emacs may press Alt+x here.
#[test]
fn with_alt_a_letter_is_no_key() {
    let mut d = desk(120);
    to(&mut d, "release.tar.gz");
    d.key(KeyCode::Char('x'), ALT);
    assert!(d.asked.is_empty(), "{:?}", d.asked);
}

#[test]
fn everyone_who_gets_it_is_named_before_it_is_sent() {
    let mut d = desk(80);
    let mut list = state().0["contact/list"].clone();
    let sam = list.as_array().unwrap().iter().find(|p| p["id"] == "gsp1-sam").unwrap().clone();
    let names: Vec<String> = (10..24).map(|i| format!("guest{i}")).collect();
    for name in &names {
        let mut p = sam.clone();
        (p["id"], p["name"]) = (json!(format!("gsp1-{name}")), json!(name));
        list.as_array_mut().unwrap().push(p);
    }
    d.go(Event::Reply(Tag::People, Ok(list)));
    for name in &names {
        to(&mut d, name);
        keys(&mut d, "m");
    }
    keys(&mut d, "r");
    let said = d.screen();
    let title = &said[said.rfind("To guest").expect("a title")..];
    assert!(names.iter().all(|n| title.contains(&n[..])), "{title}");
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, "s");
    d.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    keys(&mut d, concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml\n"));
    let said = d.screen();
    let title = &said[said.rfind("Send Cargo.toml").expect("a title")..said.rfind("choose another file").unwrap()];
    assert!(names.iter().all(|n| title.contains(&n[..])), "{title}");
}

#[test]
fn what_is_older_is_not_hidden_when_only_some_is_shown() {
    let mut d = desk(120);
    let (_, clock) = state();
    let between: Value = (0..200).map(|i| json!({"id": i, "key": format!("k{i}"), "from": "gsp1-me/claude", "to": "gsp1-me/docs", "kind": "chat", "body": format!("number {i}"), "ts": clock - 200.0 + i as f64})).collect();
    let files: Value = (0..200).map(|i| json!({"key": format!("f{i}"), "mine": false, "from": "gsp1-mira", "from-name": "mira", "to": "gsp1-me", "kind": "file", "body": format!("file {i}.txt"), "ts": clock - i as f64, "state": "here", "size": 5, "paths": ["/srv/in/x"]})).collect();
    d.go(Event::Reply(Tag::People, Ok(json!([{"id": "gsp1-zoe", "name": "zoe", "kind": "person", "online": true, "unread": 0}]))));
    d.go(Event::Reply(Tag::Recent, Ok(between)));
    d.go(Event::Reply(Tag::Files, Ok(files.clone())));
    keys(&mut d, "/zoe\n");
    // There may be some, and they are asked for.
    d.sees("Files (0+)");
    d.sees("Messages (0+)");
    let (tag, params) = d.take("file/recent").unwrap();
    assert_eq!(params, json!({"limit": 1000}));
    d.go(Event::Reply(tag, Ok(files)));
    d.misses("Files (0");
    to(&mut d, "+ older");
    keys(&mut d, "\t");
    assert_eq!(d.take("msg/recent").unwrap().1["before"], "k0");
    // Of what was searched for there may be more, too.
    keys(&mut d, "//number\n");
    let (tag, params) = d.take("msg/search").unwrap();
    assert_eq!(params["limit"], 1000);
    let hits: Value = (0..1000).map(|i| json!({"id": i, "key": format!("h{i}"), "from": "gsp1-sam", "to": "gsp1-me", "kind": "chat", "body": format!("number {i}"), "ts": clock - i as f64})).collect();
    d.go(Event::Reply(tag, Ok(hits)));
    d.sees("Messages (1000+)");
}

#[test]
fn who_was_added_is_where_the_cursor_is() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    d.go(Event::Reply(Tag::Added, Ok(json!({"id": "gsp1-zoe", "name": "zoe"}))));
    assert!(here(&mut d).contains("sam"));
    let mut list = state().0["contact/list"].clone();
    let mut zoe = list.as_array().unwrap().iter().find(|p| p["id"] == "gsp1-sam").unwrap().clone();
    (zoe["id"], zoe["name"]) = (json!("gsp1-zoe"), json!("zoe"));
    list.as_array_mut().unwrap().push(zoe);
    d.go(Event::Reply(Tag::People, Ok(list)));
    assert!(here(&mut d).contains("zoe"), "{}", here(&mut d));
}

#[test]
fn no_menu_is_empty() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    keys(&mut d, "l");
    d.go(Event::Note("label/changed".into(), json!({"labels": [], "on": {}})));
    keys(&mut d, "=");
    d.sees("There are no labels any more");
    keys(&mut d, "\n");
}

#[test]
fn a_picture_that_arrives_while_its_line_is_open_is_shown() {
    let mut d = desk(120);
    let mut files = state().0["file/recent"].clone();
    let board = |files: &mut Value, state: &str, paths: Value| {
        let f = files.as_array_mut().unwrap().iter_mut().find(|f| f["body"] == "board.jpg").unwrap();
        (f["state"], f["paths"]) = (json!(state), paths);
    };
    board(&mut files, "arriving", json!([]));
    d.go(Event::Reply(Tag::Files, Ok(files.clone())));
    to(&mut d, "Files");
    keys(&mut d, "\t");
    to(&mut d, "board.jpg");
    keys(&mut d, "\t");
    assert!(d.take("file/preview").is_none());
    board(&mut files, "here", json!(["/srv/in/board.jpg"]));
    d.go(Event::Reply(Tag::Files, Ok(files.clone())));
    assert_eq!(d.take("file/preview").unwrap().1["key"], "gsp1-mira>gsp1-me:3");
    d.go(Event::Reply(Tag::Files, Ok(files)));
    assert!(d.take("file/preview").is_none(), "once");
}

#[test]
fn z_and_x_hold_what_i_send_and_no_one_elses() {
    let mut d = desk(120);
    to(&mut d, "release.tar.gz");
    keys(&mut d, "z");
    assert_eq!(d.take("transfer/pause").unwrap().1, json!({"id": "t1"}));
    keys(&mut d, "x");
    assert_eq!(d.take("transfer/stop").unwrap().1, json!({"id": "t1"}));
    to(&mut d, "offsite photos/");
    keys(&mut d, "x");
    d.sees("mira sends offsite photos/, and only they can hold it back");
    assert!(d.asked.is_empty(), "{:?}", d.asked);
    to(&mut d, "sam person");
    keys(&mut d, "z");
    d.sees("Choose a transfer first");
}

#[test]
fn l_labels_people_and_files() {
    let mut d = desk(120);
    to(&mut d, "claude agent");
    keys(&mut d, "mm");
    keys(&mut d, "l");
    d.sees("Labels for claude and docs");
    d.sees("release");
    d.sees("on some");
    // On some of them: now on all. On all of them: off.
    keys(&mut d, "r");
    let me = |who: &str| format!("gsp1-me/{who}");
    assert_eq!(d.take("label/set").unwrap().1, json!({"name": "release", "add": [me("claude"), me("docs")]}));
    keys(&mut d, "U");
    to(&mut d, "claude agent");
    keys(&mut d, "li");
    assert_eq!(d.take("label/set").unwrap().1, json!({"name": "invoice", "remove": [me("claude")]}));
    keys(&mut d, "l+to check\n");
    assert_eq!(d.take("label/set").unwrap().1, json!({"name": "to check", "add": [me("claude")]}));
    keys(&mut d, "l=r");
    d.sees("The label release");
    keys(&mut d, "x");
    assert_eq!(d.take("label/set").unwrap().1, json!({"name": "release", "gone": true}));
    keys(&mut d, "l=ir");
    d.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    keys(&mut d, "bills\n");
    assert_eq!(d.take("label/set").unwrap().1, json!({"name": "invoice", "rename": "bills"}));
}

#[test]
fn capital_m_moves_to_a_group() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    keys(&mut d, "M");
    d.sees("Move sam to");
    keys(&mut d, "t");
    assert_eq!(d.take("group/set").unwrap().1, json!({"name": "test devices", "members": ["gsp1-box", "gsp1-sam"]}));
    keys(&mut d, "M+");
    keys(&mut d, "friends\n");
    assert_eq!(d.take("group/set").unwrap().1["members"], json!(["gsp1-sam"]));
    to(&mut d, "1 not sent yet");
    keys(&mut d, "M-");
    assert_eq!(d.take("group/set").unwrap().1, json!({"name": "test devices", "members": []}));
    // On the group itself.
    to(&mut d, "invoices");
    keys(&mut d, "M");
    d.sees("invoices");
    d.sees("Break up");
}

#[test]
fn t_lets_somebody_give_work() {
    let mut d = desk(120);
    to(&mut d, "mira person");
    keys(&mut d, "t");
    d.sees("Which agent may mira give work to?");
    keys(&mut d, "c");
    d.sees("May mira give claude work?");
    d.key(KeyCode::Enter, NONE);
    let asked = d.take("trust/set").unwrap().1;
    assert_eq!((&asked["agent"], &asked["id"]), (&json!("claude"), &json!("gsp1-mira")));
}

#[test]
fn slash_shows_only_some_and_then_everything_again() {
    let mut d = desk(120);
    to(&mut d, "claude agent");
    keys(&mut d, "\t");
    d.take("msg/history");
    let before = text(&mut d);
    keys(&mut d, "/mi");
    d.sees("mira");
    d.key(KeyCode::Tab, NONE);
    keys(&mut d, "\n");
    d.sees("Showing   mira");
    d.misses("build-box");
    d.misses("sam/rev");
    // As it was, the cursor too.
    keys(&mut d, "/");
    assert_eq!(text(&mut d), before);
    assert!(here(&mut d).contains("claude"));
    // Anything else is looked for, in messages from long ago as well.
    keys(&mut d, "/five cents\n");
    let (tag, params) = d.take("msg/search").unwrap();
    assert_eq!(params["text"], "five cents");
    let (state, _) = state();
    d.go(Event::Reply(tag, Ok(json!([state["msg/recent"][3]]))));
    d.sees("what has \"five cents\" in it");
    d.sees("The total is still five cents off.");
    d.misses("Thanks!");
    // An answer to what is no longer asked changes nothing.
    keys(&mut d, "/");
    d.go(Event::Reply(Tag::Found("five cents".into()), Ok(json!([state["msg/recent"][3]]))));
    assert_eq!(text(&mut d), before);
}

#[test]
fn the_other_keys_do_what_the_list_of_keys_says() {
    let mut d = desk(120);
    to(&mut d, "sam person");
    keys(&mut d, "y");
    assert_eq!(d.other.pop(), Some(Effect::Copy("gsp1-sam".into())));
    keys(&mut d, "k");
    d.sees("Remove sam?");
    assert!(d.asked.is_empty());
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, "cn");
    d.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    keys(&mut d, "Sam S\n");
    let asked = d.take("look/set").unwrap().1;
    assert_eq!((&asked["ids"], &asked["label"]), (&json!(["gsp1-sam"]), &json!("Sam S")));
    keys(&mut d, "ca");
    keys(&mut d, "gossip:abc\n");
    d.sees("What do you call them?");
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, ",n");
    d.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    keys(&mut d, "Luke\n");
    assert_eq!(d.take("identity/setName").unwrap().1, json!({"name": "Luke"}));
    keys(&mut d, ",2");
    assert_eq!(d.take("config/setFilePolicy").unwrap().1, json!({"default": "accept"}));
    keys(&mut d, ",6");
    assert_eq!(d.take("config/setContactFilePolicy").unwrap().1, json!({"id": "gsp1-sam", "policy": "reject"}));
    keys(&mut d, ",u");
    assert_eq!(d.take("contact/setUnpack").unwrap().1, json!({"id": "gsp1-sam", "on": true}));
    d.asked.clear();
    keys(&mut d, "g");
    assert!(d.take("identity/get").is_some() && d.take("file/recent").is_some());
    keys(&mut d, "?");
    d.sees("Everything, on one page");
    d.key(KeyCode::Esc, NONE);
    keys(&mut d, "q");
    assert_eq!(d.other.pop(), Some(Effect::Quit));
}

/// Each key in a menu belongs to one thing, however many there are.
#[test]
fn no_two_things_in_a_menu_have_the_same_key() {
    let names: Vec<String> = (0..40).map(|i| format!("label {i}")).collect();
    let got = crate::app::letters(names.iter().map(|n| &n[..]), "+=q");
    let mut keys: Vec<char> = got.iter().flatten().copied().collect();
    assert!(keys.len() > 25 && !keys.contains(&'q'));
    keys.sort();
    let n = keys.len();
    keys.dedup();
    assert_eq!(keys.len(), n);
}

#[test]
fn a_picture_is_drawn_two_pixels_to_a_letter() {
    let mut d = desk(120);
    to(&mut d, "Files");
    keys(&mut d, "\t");
    to(&mut d, "board.jpg");
    keys(&mut d, "\t");
    let (tag, _) = d.take("file/preview").unwrap();
    // Red over green over blue: three rows of pixels are two of letters.
    let rows = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
    let pixels: Vec<u8> = rows.iter().flat_map(|p| p.repeat(4)).collect();
    d.go(Event::Reply(tag, Ok(json!({"width": 4, "height": 3, "of": [400, 300], "data": data_encoding::BASE64.encode(&pixels)}))));
    d.sees("Picture   400 x 300");
    let page = d.app.steady();
    let drawn: Vec<_> = page.iter().filter(|l| l.cells.first().is_some_and(|c| c.text == "▀")).collect();
    assert_eq!(drawn.len(), 2);
    use crate::page::Ink::Pixels;
    assert!(drawn.iter().all(|l| l.cells.len() == 4));
    assert_eq!([drawn[0].cells[0].ink, drawn[1].cells[3].ink], [Pixels([255, 0, 0], [0, 255, 0]), Pixels([0, 0, 255], [20, 20, 20])]);
    // Asked for once, and again only for a new look at it.
    keys(&mut d, "\t\t");
    assert!(d.take("file/preview").is_none());
}

#[test]
fn older_ones_are_asked_for_when_there_are_no_more_here() {
    let mut d = desk(120);
    let (_, clock) = state();
    let many = |from: usize, to: usize| -> Value { (from..to).map(|i| json!({"id": i, "key": format!("k{i}"), "from": "gsp1-sam", "from-name": "sam", "to": "gsp1-me", "kind": "chat", "body": format!("number {i}"), "ts": clock + i as f64})).collect() };
    // As many as were asked for: there may be more.
    d.go(Event::Reply(Tag::Recent, Ok(many(1000, 1200))));
    to(&mut d, "Messages");
    d.sees("Messages (200+)");
    keys(&mut d, "\t");
    d.sees("number 1199");
    d.misses("number 1189");
    d.key(KeyCode::End, NONE);
    let mut asked = None;
    for _ in 0..6 {
        keys(&mut d, "\t");
        asked = asked.or(d.take("msg/recent"));
        d.key(KeyCode::End, NONE);
    }
    let (tag, params) = asked.expect("older ones are asked for");
    assert_eq!(params["before"], "k1000");
    assert!(d.take("msg/recent").is_none(), "once");
    d.go(Event::Reply(tag, Ok(many(990, 1000))));
    assert!(text(&mut d).contains("Messages (210)"), "that was all");
    assert!(text(&mut d).contains("number 990"));
}

/// Thousands of messages and files must not make a key wait.
#[test]
fn a_long_history_is_drawn_at_once() {
    let mut d = desk(120);
    let (_, clock) = state();
    let messages: Value = (0..5000).map(|i| json!({"id": i, "key": format!("k{i}"), "from": "gsp1-sam", "from-name": "sam", "to": "gsp1-me", "kind": "chat", "body": format!("number {i} of many, as long as people write"), "ts": clock - i as f64})).collect();
    let files: Value = (0..1000).map(|i| json!({"key": format!("f{i}"), "mine": false, "from": "gsp1-sam", "from-name": "sam", "kind": "file", "body": format!("file {i}.txt"), "ts": clock - i as f64, "state": "here", "size": 5, "paths": ["/srv/in/x"]})).collect();
    d.go(Event::Reply(Tag::Recent, Ok(messages)));
    d.go(Event::Reply(Tag::Files, Ok(files)));
    to(&mut d, "Files");
    keys(&mut d, "\t");
    for _ in 0..5 {
        to(&mut d, "+ ");
        keys(&mut d, "\t");
    }
    let start = std::time::Instant::now();
    for _ in 0..20 {
        keys(&mut d, "n");
        d.draw(crate::tests::DARK);
    }
    let each = start.elapsed().as_secs_f64() / 20.0;
    // The promise is 16 ms; without optimisation it takes about ten times as long.
    let most = if cfg!(debug_assertions) { 0.16 } else { 0.016 };
    println!("{:.1} ms for a key", each * 1000.0);
    assert!(each < most, "{each} s for a key");
}
