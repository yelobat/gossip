//! The app as someone meets it: keys and news go in, screens and requests
//! come out.

use gossip_client::serde_json::{json, Value};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::app::{App, Effect, Event, Over, Tag};
use crate::theme::Theme;
use crate::ui;

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const DARK: Theme = Theme::Full { bg: (20, 20, 20), fg: (220, 220, 220) };
const NOON: f64 = 1_798_000_000.0;

struct Desk {
    app: App,
    /// Requests nobody has looked at yet.
    asked: Vec<(Tag, &'static str, Value)>,
    other: Vec<Effect>,
}

/// `path` as this system writes it, with a drive on Windows.
fn full(path: &str) -> String {
    std::path::absolute(path).unwrap().display().to_string()
}

fn contact(id: &str, online: bool, unread: u64, ts: f64) -> Value {
    json!({"id": id, "name": id, "online": online, "path": online.then_some("direct"), "undelivered": 0,
           "turned-away": false, "unread": unread, "files": "default",
           "last": {"body": format!("hello from {id}"), "kind": "chat", "ts": ts, "mine": false, "delivered": true}})
}

fn line(id: &str, from: &str, body: &str, delivered: bool) -> Value {
    json!({"id": id, "from": from, "kind": "chat", "body": body, "ts": NOON, "delivered": delivered})
}

/// A conversation as gossipd lists it: of the agent `ours`, or "" for me.
fn talk(ours: &str, with: &str, last: Value) -> Value {
    let id = if ours.is_empty() { with.to_string() } else { format!("{ours}|{with}") };
    let name = with.trim_start_matches("me/");
    json!({"id": id, "as": ours, "with": with, "with-name": name, "unread": 0, "last": last})
}

/// Who talks with whom, by what the list of people says: whoever has a last
/// message with me, and claude with sam's agent.
fn talks(people: &Value) -> Value {
    let list = people.as_array().unwrap();
    let mine = list.iter().filter(|c| c["last"].is_object()).map(|c| {
        let mut last = c["last"].clone();
        (last["from"], last["to"]) = (c["id"].clone(), json!("me"));
        talk("", c["id"].as_str().unwrap(), last)
    });
    let claude = list.iter().any(|c| c["id"] == "me/claude").then(|| {
        let mut last = said("a0", "me/claude", "sam/rev", "is it ready?");
        last["ts"] = json!(NOON - 3.0);
        talk("claude", "sam/rev", last)
    });
    let mut all: Vec<Value> = mine.chain(claude).collect();
    all.sort_by(|a, b| b["last"]["ts"].as_f64().unwrap().total_cmp(&a["last"]["ts"].as_f64().unwrap()));
    json!(all)
}

impl Desk {
    fn new(contacts: Value) -> Self {
        let mut app = App::new("me".into());
        app.still = true;
        app.clock = NOON;
        app.size = (112, 32);
        let mut d = Desk { app, asked: Vec::new(), other: Vec::new() };
        d.go(Event::Linked);
        d.answer("contact/list", contacts);
        d.answer("trust/list", json!([]));
        d
    }

    /// Told that the conversations are `list`.
    fn listed(&mut self, list: Value) {
        self.go(Event::Reply(Tag::Pairs, Ok(list)));
    }

    /// mira wrote last, sam is away.
    fn usual() -> Self {
        let mut d = Self::new(json!([contact("sam", false, 0, NOON - 500.0), contact("mira", true, 0, NOON - 5.0)]));
        d.answer("msg/history", json!([line("1", "mira", "are you there?", true), line("2", "me", "yes", true)]));
        d
    }

    fn go(&mut self, e: Event) {
        for effect in self.app.update(e) {
            match effect {
                Effect::Ask { tag, method, params, .. } => self.asked.push((tag, method, params)),
                e => self.other.push(e),
            }
        }
    }

    fn key(&mut self, code: KeyCode, m: KeyModifiers) {
        self.go(Event::Key(KeyEvent::new(code, m)));
    }

    fn typed(&mut self, s: &str) {
        s.chars().for_each(|c| self.key(KeyCode::Char(c), NONE));
    }

    fn enter(&mut self, s: &str) {
        self.typed(s);
        self.key(KeyCode::Enter, NONE);
    }

    fn take(&mut self, method: &str) -> Option<(Tag, Value)> {
        let i = self.asked.iter().position(|(_, m, _)| *m == method)?;
        let (tag, _, params) = self.asked.remove(i);
        Some((tag, params))
    }

    fn answer(&mut self, method: &str, v: Value) {
        let (tag, _) = self.take(method).unwrap_or_else(|| panic!("{method} was not asked: {:?}", self.asked));
        let talks = (method == "contact/list").then(|| talks(&v));
        self.go(Event::Reply(tag, Ok(v)));
        if let Some(talks) = talks {
            self.answer("conversation/list", talks);
        }
    }

    fn note(&mut self, method: &str, v: Value) {
        self.go(Event::Note(method.into(), v));
    }

    fn offer(&mut self, id: &str, from: &str) {
        self.note("file/incoming", json!({"id": id, "from": from, "from-name": from, "name": "photos.zip", "size": 48_000_000}));
    }

    fn draw(&self, theme: Theme) -> (Buffer, Option<(u16, u16)>) {
        let mut buf = Buffer::empty(Rect::new(0, 0, self.app.size.0, self.app.size.1));
        let cursor = ui::draw(&self.app, theme, &mut buf);
        (buf, cursor)
    }

    fn screen(&self) -> String {
        let (buf, _) = self.draw(DARK);
        let rows = buf.content.chunks(buf.area.width.max(1) as usize);
        rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    #[track_caller]
    fn sees(&self, what: &str) {
        let s = self.screen();
        assert!(s.contains(what), "no {what:?} in:\n{s}");
    }

    #[track_caller]
    fn misses(&self, what: &str) {
        let s = self.screen();
        assert!(!s.contains(what), "{what:?} in:\n{s}");
    }
}

#[test]
fn opens_on_the_person_who_wrote_last() {
    let d = Desk::usual();
    for s in ["1 of 2 online", "● mira", "○ sam", "online, direct", "are you there?", "yes  ”“ delivered", "Message mira", "Ctrl+K find"] {
        d.sees(s);
    }
    assert!(d.screen().find("● mira") < d.screen().find("○ sam"));
}

#[test]
fn a_message_goes_out_and_shows_how_far_it_got() {
    let mut d = Desk::usual();
    d.enter("on my way");
    let (_, params) = d.take("msg/send").unwrap();
    assert_eq!(params, json!({"to": "mira", "body": "on my way"}));
    assert_eq!(d.app.draft().text, "");
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "on my way", "ts": NOON}));
    d.sees("on my way  ”“ sending");
    // The daemon tells every client; one that asked meanwhile must not show it twice.
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "on my way", "ts": NOON}));
    assert_eq!(d.screen().matches("on my way").count(), 1);
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "3"}));
    d.sees("on my way  ”“ delivered");
}

#[test]
fn a_message_that_was_refused_comes_back_to_the_box() {
    let mut d = Desk::usual();
    d.enter("too long");
    let (tag, _) = d.take("msg/send").unwrap();
    d.go(Event::Reply(tag, Err("message too long".into())));
    assert_eq!(d.app.draft().text, "too long");
    d.sees("message too long");
}

/// The daemon can go away with several on their way and the next one begun.
#[test]
fn messages_that_were_not_taken_come_back_in_front_of_the_next() {
    let mut d = Desk::usual();
    d.enter("first");
    d.enter("second");
    d.typed("third");
    for _ in 0..2 {
        let (tag, _) = d.take("msg/send").unwrap();
        d.go(Event::Reply(tag, Err("daemon exited".into())));
    }
    assert_eq!(d.app.draft().text, "first\nsecond\nthird");
    d.typed("!");
    assert_eq!(d.app.draft().text, "first\nsecond\nthird!");
    // Once sent, that is over.
    d.key(KeyCode::Enter, NONE);
    let (tag, _) = d.take("msg/send").unwrap();
    d.typed("first of all");
    d.go(Event::Reply(tag, Err("daemon exited".into())));
    assert_eq!(d.app.draft().text, "first\nsecond\nthird!\nfirst of all");
}

/// News and replies come by different ways, so either can be first.
#[test]
fn a_message_that_arrives_while_the_history_loads_is_kept() {
    let mut d = Desk::new(json!([contact("mira", true, 0, NOON - 5.0)]));
    let hi = json!({"id": "3", "from": "mira", "kind": "chat", "body": "just now", "ts": NOON});
    d.note("msg/received", hi.clone());
    d.answer("msg/history", json!([line("1", "mira", "before", true)]));
    d.sees("just now");
    d.note("msg/received", hi);
    assert_eq!(d.screen().matches("just now").count(), 1);
    // Loaded again, as after each file: with this one, or without the next.
    d.note("transfer/failed", json!({"to": "mira", "name": "f", "error": "x"}));
    d.note("msg/received", json!({"id": "4", "from": "mira", "kind": "chat", "body": "and this", "ts": NOON}));
    d.note("msg/sent", json!({"id": "1", "to": "mira", "kind": "chat", "body": "yes", "ts": NOON}));
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "1"}));
    d.answer("msg/history", json!([line("1", "mira", "before", true), line("3", "mira", "just now", true)]));
    assert_eq!((d.screen().matches("just now").count(), d.screen().matches("and this").count()), (1, 1));
    d.sees("yes  ”“ delivered");
}

/// Nothing may seem to be under way that nobody was asked for.
#[test]
fn nothing_is_promised_while_disconnected() {
    let mut d = Desk::usual();
    d.go(Event::Lost);
    d.asked.clear();
    for command in ["/add gossip:abc Bob", "/file /tmp", "/allow mira", "/savedir /tmp", "/export /tmp/x", "/files ask", "/downloads"] {
        d.enter(command);
        d.sees("Not connected right now");
        assert_eq!(d.app.draft().text, command);
        d.key(KeyCode::Char('u'), CTRL);
    }
    d.enter("/remove mira");
    d.enter("mira");
    d.sees("Not connected right now");
    d.sees("Remove mira?");
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('t'), CTRL);
    assert!(d.asked.iter().all(|(_, m, _)| *m == "contact/makeTicket"), "{:?}", d.asked);
    // Your ticket comes once there is someone to make it.
    d.asked.clear();
    d.go(Event::Linked);
    assert!(d.take("contact/makeTicket").is_some());
}

/// What was meant for one person must not go to the next in the list.
#[test]
fn someone_removed_elsewhere_leaves_nobody_chosen() {
    let mut d = Desk::usual();
    d.typed("only for mi");
    d.note("contact/changed", json!({"id": "mira"}));
    d.answer("contact/list", json!([contact("sam", true, 0, NOON)]));
    d.sees("mira is no longer among your contacts");
    d.enter("ra");
    assert!(d.take("msg/send").is_none());
    assert_eq!(d.app.current, None);
    d.note("contact/changed", json!({"id": "ann"}));
    d.answer("contact/list", json!([contact("sam", true, 0, NOON), contact("ann", true, 0, NOON)]));
    assert_eq!(d.app.current, None);
}

#[test]
fn typing_while_a_file_waits_never_answers_it() {
    let mut d = Desk::usual();
    d.offer("o1", "mira");
    d.sees("photos.zip");
    d.sees("F2");
    d.typed("adosy");
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("file/respond").is_none());
    assert_eq!(d.take("msg/send").unwrap().1["body"], "adosy");
    d.key(KeyCode::F(2), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": true}));
    // Another client may answer, too: either way it is gone here.
    d.note("file/answered", json!({"id": "o1", "accepted": true}));
    d.misses("F2");
}

#[test]
fn a_file_can_be_declined_or_saved_elsewhere() {
    let mut d = Desk::usual();
    d.offer("o1", "mira");
    d.key(KeyCode::F(4), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": false}));
    d.key(KeyCode::F(3), NONE);
    d.sees("Save photos.zip in which folder?");
    d.key(KeyCode::Char('u'), CTRL);
    d.enter("/tmp/here");
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": true, "dir": full("/tmp/here")}));
}

#[test]
fn an_answer_key_goes_to_the_offer_first_when_it_is_out_of_sight() {
    let mut d = Desk::usual();
    d.offer("o1", "sam");
    d.sees("sam sent you a file");
    d.key(KeyCode::F(2), NONE);
    assert!(d.take("file/respond").is_none(), "answered a file that was not in view");
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    d.sees("Save elsewhere");
}

#[test]
fn losing_the_daemon_is_said_and_costs_no_words() {
    let mut d = Desk::usual();
    d.typed("half a tho");
    d.go(Event::Lost);
    d.sees("Connection to the background service lost");
    d.misses("online, direct");
    d.enter("ught");
    assert!(d.take("msg/send").is_none());
    assert_eq!(d.app.draft().text, "half a thought");
    d.go(Event::Linked);
    d.misses("lost");
    // Everything may have changed meanwhile.
    assert!(d.take("contact/list").is_some());
    assert_eq!(d.take("msg/history").unwrap().1["peer-id"], "mira");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("msg/send").unwrap().1["body"], "half a thought");
}

#[test]
fn a_window_in_the_background_reads_nothing() {
    let mut d = Desk::usual();
    d.go(Event::Focus(false));
    d.note("msg/received", json!({"id": "9", "from": "mira", "kind": "chat", "body": "psst", "ts": NOON}));
    d.answer("contact/list", json!([contact("mira", true, 1, NOON), contact("sam", false, 0, 1.0)]));
    d.sees("psst");
    assert!(d.take("msg/markRead").is_none());
    assert_eq!(d.app.unread(), 1);
    d.go(Event::Focus(true));
    assert_eq!(d.take("msg/markRead").unwrap().1, json!({"peer-id": "mira"}));
    assert_eq!(d.app.unread(), 0);
    let s = d.screen();
    assert!(s.contains("New ──") && s.find("New ──") < s.find("psst"), "{s}");
}

#[test]
fn reading_further_up_keeps_its_place_and_its_unread() {
    let mut d = Desk::usual();
    let long: Vec<Value> = (0..60).map(|i| line(&format!("m{i}"), "mira", &format!("row {i}."), true)).collect();
    d.note("msg/received", json!({}));
    d.go(Event::Linked);
    d.asked.retain(|(_, m, _)| *m != "contact/list");
    d.answer("msg/history", json!(long));
    d.sees("row 59.");
    for _ in 0..12 {
        d.key(KeyCode::Up, NONE);
    }
    d.misses("row 59.");
    let before = d.screen();
    let top = before.lines().find(|l| l.contains("row ")).unwrap().trim_end().to_string();
    d.note("msg/received", json!({"id": "n", "from": "mira", "kind": "chat", "body": "brand new", "ts": NOON}));
    d.sees(top.rsplit('│').next().unwrap().trim());
    d.misses("brand new");
    d.key(KeyCode::Esc, NONE);
    d.sees("brand new");
}

#[test]
fn tab_goes_to_what_is_new_and_drafts_stay_with_their_person() {
    let mut d = Desk::usual();
    d.typed("for mira");
    d.note("msg/received", json!({"id": "9", "from": "sam", "kind": "chat", "body": "hey", "ts": NOON}));
    d.answer("contact/list", json!([contact("mira", true, 0, 5.0), contact("sam", true, 2, NOON)]));
    d.sees("sam wrote to you");
    d.sees(" 2 ");
    d.key(KeyCode::Tab, NONE);
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    assert_eq!(d.app.draft().text, "");
    d.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(d.app.current.as_deref(), Some("mira"));
    assert_eq!(d.app.draft().text, "for mira");
}

#[test]
fn ctrl_k_finds_people_and_things_to_do() {
    let mut d = Desk::usual();
    d.key(KeyCode::Char('k'), CTRL);
    d.sees("Find a person");
    d.enter("sa");
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    d.key(KeyCode::Char('k'), CTRL);
    d.enter("ticket");
    assert!(d.take("contact/makeTicket").is_some());
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('k'), CTRL);
    d.typed("zzzz");
    d.sees("Nothing by that name");
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Enter, NONE);
    assert!(d.app.over.is_none());
}

#[test]
fn commands_complete_and_the_old_ones_still_work() {
    let mut d = Desk::usual();
    d.typed("/tra");
    d.sees("files on their way");
    d.key(KeyCode::Enter, NONE);
    assert!(d.app.files().is_some(), "/tra + Enter runs /transfers");
    d.key(KeyCode::Esc, NONE);
    assert_eq!(d.app.draft().text, "");
    d.key(KeyCode::Esc, NONE);
    d.enter("/to sam");
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    d.enter("/block mira");
    assert_eq!(d.take("config/setContactFilePolicy").unwrap().1, json!({"id": "mira", "policy": "reject"}));
    d.enter("/files reject");
    d.answer("config/setFilePolicy", json!({"default": "reject"}));
    d.sees("Files from everyone are not accepted");
    d.enter("/savedir /tmp/in");
    assert_eq!(d.take("config/setDownloadsDir").unwrap().1, json!({"path": full("/tmp/in")}));
    // One that doesn't exist is not sent to anyone, and can be mended.
    d.enter("/flie x");
    assert!(d.take("msg/send").is_none());
    assert_eq!(d.app.draft().text, "/flie x");
    d.sees("There is no /flie command");
    d.key(KeyCode::Char('u'), CTRL);
    d.enter(" /etc is a folder");
    assert_eq!(d.take("msg/send").unwrap().1["body"], "/etc is a folder");
    d.enter("/quit");
    assert_eq!(d.other.last(), Some(&Effect::Quit));
}

#[test]
fn removing_someone_takes_their_name() {
    let mut d = Desk::usual();
    d.enter("/remove sam");
    d.sees("Remove sam?");
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("contact/remove").is_none());
    d.enter("sam");
    assert_eq!(d.take("contact/remove").unwrap().1, json!({"id": "sam"}));
}

#[test]
fn a_pasted_ticket_adds_someone_even_if_it_came_in_pieces() {
    let mut d = Desk::new(json!([]));
    d.sees("Welcome to gossip");
    d.answer("contact/makeTicket", json!({"ticket": "gossip:mine"}));
    d.sees("gossip:mine");
    d.go(Event::Paste("│ gossip:abc │\n│   def │\n".into()));
    d.key(KeyCode::Enter, NONE);
    d.sees("What do you call them?");
    d.enter("Ann B");
    assert_eq!(d.take("contact/addTicket").unwrap().1, json!({"ticket": "gossip:abcdef", "name": "Ann B"}));
    // In the middle of a message it is just text.
    let mut d = Desk::usual();
    d.typed("this is mine: ");
    d.go(Event::Paste("gossip:abc".into()));
    assert_eq!(d.app.draft().text, "this is mine: gossip:abc");
}

#[test]
fn a_dropped_file_is_offered_for_sending_and_esc_keeps_it_as_text() {
    let mut d = Desk::usual();
    let path = std::env::current_exe().unwrap().display().to_string();
    d.go(Event::Paste(path.clone()));
    d.sees("Send mira a file or folder");
    d.key(KeyCode::Esc, NONE);
    assert_eq!(d.app.draft().text, path);
    d.key(KeyCode::Char('u'), CTRL);
    d.go(Event::Paste(path.clone()));
    d.key(KeyCode::Char('c'), CTRL);
    assert_eq!(d.app.draft().text, path);
    d.key(KeyCode::Char('u'), CTRL);
    d.go(Event::Paste(path.clone()));
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "mira", "path": path}));
}

#[test]
fn a_transfer_is_followed_to_its_end() {
    let mut d = Desk::usual();
    let at = |state: &str, sent: u64| json!({"id": "t1", "to": "mira", "to-name": "mira", "name": "build.tar", "size": 1000, "sent": sent, "state": state, "error": null, "started": NOON});
    d.note("transfer/update", at("sending", 0));
    d.app.now = 1.0;
    d.note("transfer/update", at("sending", 500));
    // Without motion there is nothing to wait for.
    d.sees("build.tar to mira");
    // It stays in view while it is about to go on, not for days.
    for to in ["mira", "sam"] {
        d.note("transfer/update", json!({"id": to, "to": to, "to-name": to, "name": format!("for-{to}"), "size": 9, "sent": 0, "state": "waiting"}));
    }
    assert_eq!(d.app.moving().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["build.tar", "for-mira"]);
    d.sees("50%");
    d.sees("500 B of 1.0 kB, 500 B/s");
    d.note("transfer/update", at("done", 1000));
    d.sees("✓ sent");
    d.app.now = 20.0;
    d.go(Event::Tick);
    d.misses("build.tar");
}

#[test]
fn a_file_that_did_not_get_there_never_looks_delivered() {
    let mut d = Desk::usual();
    let mut sent = json!({"id": "7", "from": "me", "kind": "file", "body": "build.tar", "ts": NOON, "delivered": false});
    d.note("msg/sent", json!({"id": "7", "to": "mira", "kind": "file", "body": "build.tar", "ts": NOON}));
    d.sees("↑ build.tar  ”“ sending");
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("↑ build.tar  ”“ sending");
    d.asked.clear();
    d.note("transfer/failed", json!({"transfer-id": "t", "to": "mira", "name": "build.tar", "error": "mira declined it"}));
    sent["failed"] = json!("mira declined it");
    d.answer("msg/history", json!([sent]));
    d.sees("↑ build.tar  mira declined it");
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("↑ build.tar  mira declined it");
    d.note("transfer/update", json!({"id": "t2", "to": "mira", "to-name": "mira", "name": "build.tar", "size": 5, "sent": 5, "state": "done"}));
    sent["failed"] = json!(null);
    sent["delivered"] = json!(true);
    d.answer("msg/history", json!([sent]));
    d.sees("↑ build.tar  ”“ delivered");
    // The word that it was announced can come after the file.
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("↑ build.tar  ”“ delivered");
}

#[test]
fn nothing_a_contact_chose_is_drawn_as_a_command() {
    let mut d = Desk::usual();
    let evil = "\x1b[2J\x1b]52;c;AAAA\x07\r\u{202e}evil";
    let clean = |v| crate::text::clean_value(v);
    d.note("msg/received", clean(json!({"id": "9", "from": "mira", "kind": "chat", "body": evil, "ts": f64::MAX})));
    d.note("file/incoming", clean(json!({"id": "o", "from": "mira", "from-name": evil, "name": evil, "size": u64::MAX})));
    let mut c = contact("mira", true, 1, -1e300);
    c["name"] = json!(evil);
    d.answer("contact/list", clean(json!([c, {}, null])));
    d.sees("evil");
    let (buf, _) = d.draw(DARK);
    for cell in &buf.content {
        assert!(!cell.symbol().chars().any(|c| c.is_control() || c == '\u{202e}'), "{:?}", cell.symbol());
    }
}

#[test]
fn every_screen_fits_every_window() {
    let mut d = Desk::new(json!([contact("👩‍👩‍👧‍👦 日本語のとても長い名前です、本当に長い", true, 120, NOON), contact("b", false, 0, 1.0), contact("c", true, 1, 2.0)]));
    let id = d.app.current.clone().unwrap();
    d.answer("msg/history", json!([line("1", &id, "日本語のテキスト 👍🏽👍🏽👍🏽 é\n\n\tindented", true), line("2", "me", "ok 👩‍👩‍👧‍👦", false)]));
    d.offer("o1", &id);
    d.offer("o2", "b");
    d.app.say("a toast that goes on for a good while so that it has to wrap somewhere");
    d.note("transfer/update", json!({"id": "t", "to": id, "to-name": id, "name": "名前.tar", "size": 0, "sent": 9, "state": "sending"}));
    let draft = "日本語 text\nand more ".repeat(6);
    type Prepare = fn(&mut Desk);
    let screens: [Prepare; 19] = [
        |_| {},
        |d| d.key(KeyCode::Char('k'), CTRL),
        |d| d.key(KeyCode::Char('o'), CTRL),
        |d| d.key(KeyCode::Char('n'), CTRL),
        |d| d.key(KeyCode::Char('t'), CTRL),
        |d| d.key(KeyCode::F(1), NONE),
        |d| d.enter("/transfers"),
        |d| d.typed("/"),
        |d| d.app.people = Some(Vec::new()),
        |d| d.enter("/agent"),
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.note("contact/changed", json!({}));
            d.go(Event::Reply(Tag::People, Ok(with_agents())));
            d.app.open("me/claude");
            d.app.talks.get_mut("me/claude").unwrap().draft.take();
        },
        |d| {
            d.app.people.as_mut().unwrap()[0].name = "日本語のとても長い名前です、本当に長い".into();
            d.key(KeyCode::F(6), NONE);
            d.note("msg/received", said("e1", "sam/rev", "me/claude", "日本語のテキスト 👍🏽👍🏽👍🏽 é\n\n\tindented"));
        },
        |d| {
            d.key(KeyCode::Char('a'), NONE);
            d.key(KeyCode::Enter, NONE);
            d.go(Event::Paste("日本語 text\nand more ".repeat(6)));
        },
        |d| {
            d.note("group/changed", json!({}));
            let odd = "日本語のとても長い名前です、本当に長い";
            d.go(Event::Reply(Tag::Groups, Ok(json!([{"name": odd, "only": true, "members": ["me/claude", "sam"]}, {"name": "b", "only": false, "members": ["me/bot"]}]))));
            d.key(KeyCode::Esc, NONE);
            d.key(KeyCode::Esc, NONE);
            on(d, "me/claude");
            d.key(KeyCode::F(7), NONE);
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.key(KeyCode::F(9), NONE);
        },
        |d| {
            (0..4).for_each(|_| d.key(KeyCode::Esc, NONE));
            d.app.everyone = None;
            d.key(KeyCode::F(6), NONE);
            d.key(KeyCode::F(6), NONE);
            let odd = "日本語のとても長い名前です、本当に長い (3 files)";
            d.asked.retain(|a| a.1 != "file/recent");
            d.go(Event::Reply(Tag::Files, Ok(json!([
                file("k1", "sam", true, odd, "sending", json!({"so-far": 9, "size": 0})), file("k2", "mira", false, odd, "arriving", json!({"so-far": 1u64 << 60, "size": 3})),
                file("k4", "sam/rev", false, "x.tar.gz", "asked", json!({"offer-id": "f1"})), file("k3", "nobody", true, "", "no such state", json!({}))]))));
            d.key(KeyCode::Esc, NONE);
        },
        |d| d.key(KeyCode::Enter, NONE),
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.key(KeyCode::Char('a'), NONE);
            d.key(KeyCode::Char('s'), NONE);
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            (0..5).for_each(|_| d.key(KeyCode::Up, NONE));
            d.key(KeyCode::Down, NONE);
            d.key(KeyCode::Enter, NONE);
            d.go(Event::Reply(Tag::Inside("k4".into()), Ok(json!({"files": 1, "first": [{"name": "日本語".repeat(40), "size": 1}]}))));
        },
    ];
    for (i, prepare) in screens.iter().enumerate() {
        if i == 7 {
            d.key(KeyCode::Char('c'), CTRL);
        }
        prepare(&mut d);
        if i == 0 {
            d.go(Event::Paste(draft.clone()));
        }
        // Around every size where the layout changes.
        for w in [0, 1, 2, 3, 6, 11, 20, 33, 47, 48, 71, 72, 73, 200] {
            for h in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 13, 15, 16, 18, 23, 24, 80] {
                d.go(Event::Resize(w, h));
                for theme in [DARK, Theme::Basic, Theme::Mono] {
                    let (_, cursor) = d.draw(theme);
                    if let Some((x, y)) = cursor {
                        assert!(x < w && y < h, "cursor {x},{y} outside {w}x{h} on screen {i}");
                    }
                }
                d.key(KeyCode::PageUp, NONE);
                d.key(KeyCode::Down, NONE);
            }
        }
        d.app.size = (112, 32);
        if i == 0 {
            d.app.people.as_mut().unwrap()[0].name = "x".into();
            while !d.app.draft().text.is_empty() {
                d.key(KeyCode::Char('w'), CTRL);
            }
        }
    }
}

#[test]
fn it_rests_when_nothing_moves() {
    let mut d = Desk::usual();
    d.app.still = false;
    d.app.now = 60.0;
    d.go(Event::Tick);
    assert_eq!(d.app.next_frame(), None);
    d.note("msg/received", json!({"id": "9", "from": "mira", "kind": "chat", "body": "hi", "ts": NOON}));
    assert!(d.app.next_frame().unwrap() < 0.05);
    d.app.now = 70.0;
    assert_eq!(d.app.next_frame(), None);
    // Waiting for someone who is away may take days: nothing should turn for it.
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "x", "ts": NOON}));
    d.app.now = 80.0;
    assert!(d.app.next_frame().is_some(), "the marks take turns while it is on its way");
    d.app.people.as_mut().unwrap().iter_mut().for_each(|p| p.online = false);
    assert_eq!(d.app.next_frame(), None);
    d.app.say("bye");
    d.app.still = true;
    let wait = d.app.next_frame().unwrap();
    assert!(wait > 1.0, "a still screen only wakes to clear the note, not after {wait}");
}

#[test]
fn closing_takes_two_presses_and_the_ticket_is_copied() {
    let mut d = Desk::usual();
    d.key(KeyCode::Char('c'), CTRL);
    assert!(d.other.is_empty());
    d.sees("Ctrl+C again");
    d.key(KeyCode::Char('c'), CTRL);
    assert_eq!(d.other, [Effect::Quit]);
    d.other.clear();
    d.key(KeyCode::Char('t'), CTRL);
    d.answer("contact/makeTicket", json!({"ticket": "gossip:mine", "warning": "this ticket works on this network only"}));
    assert_eq!(d.other, [Effect::Copy("gossip:mine".into())]);
    d.sees("works on this network only");
    let s = d.screen();
    assert_eq!(s.lines().find(|l| l.contains("gossip:mine")).unwrap().replace(['│', ' '], ""), "gossip:mine");
}

// ---- agents

/// "me" with the agents claude (talking to sam's) and bot (away), and sam
/// with an agent of theirs.
fn with_agents() -> Value {
    let mut claude = contact("me/claude", true, 0, NOON - 3.0);
    let own = json!({"name": "claude", "kind": "agent", "mine": true, "about": "the api", "program": "Claude Code 2.1",
                     "folder": "/work/api", "since": NOON - 60.0, "sessions": 1, "sent": 14, "received": 12, "seen": NOON,
                     "doing": null, "path": null,
                     "last": null});
    let set = |c: &mut Value, with: &Value| with.as_object().unwrap().iter().for_each(|(k, v)| c[k] = v.clone());
    set(&mut claude, &own);
    let mut bot = contact("me/bot", false, 0, NOON - 900.0);
    set(&mut bot, &own);
    set(&mut bot, &json!({"name": "bot", "about": "", "program": "", "since": null, "sessions": 0, "sent": 0, "received": 0}));
    let mut rev = contact("sam/rev", true, 0, 0.0);
    set(&mut rev, &json!({"kind": "agent", "about": "reviews", "program": "Claude Code 2.0", "last": null}));
    json!([contact("sam", true, 0, NOON - 500.0), rev, contact("mira", true, 0, NOON - 90.0), claude, bot])
}

fn said(key: &str, from: &str, to: &str, body: &str) -> Value {
    let name = |a: &str| if a == "me" { "Ann".to_string() } else { a.trim_start_matches("me/").to_string() };
    json!({"id": key, "key": key, "from": from, "from-name": name(from), "to": to, "to-name": name(to),
           "kind": "chat", "body": body, "ts": NOON})
}

/// Opened on what claude and sam's agent say to each other.
fn listening(msgs: Value) -> Desk {
    let mut d = Desk::new(with_agents());
    assert_eq!(d.app.current.as_deref(), Some("claude|sam/rev"), "where something happened last");
    assert_eq!(d.take("file/list").unwrap().1, json!({"peer-id": "sam/rev", "as": "claude"}));
    let (tag, asked) = d.take("msg/history").unwrap();
    assert_eq!((&asked["peer-id"], &asked["as"]), (&json!("sam/rev"), &json!("claude")));
    d.go(Event::Reply(tag, Ok(msgs)));
    d
}

#[test]
fn conversations_are_listed_by_what_they_need() {
    let mut d = Desk::new(with_agents());
    let s = d.screen();
    let at = |what: &str| s.find(what).unwrap_or_else(|| panic!("no {what:?} in\n{s}"));
    // Others who talk, then mine, then everyone I haven't talked with.
    assert!(at("Going on now") < at("◆ claude ⇄ sam/rev") && at("◆ claude ⇄ sam/rev") < at("Earlier"), "{s}");
    assert!(at("Earlier") < at("● mira") && at("● mira") < at("● sam") && at("● sam") < at("Others"), "{s}");
    assert!(at("Others") < at("◇ bot") && at("Others") < at("◆ sam/rev"), "{s}");
    d.misses("Needs you");
    d.sees("──→ is it ready?");
    assert_eq!(s.matches("█▜▛█").count(), 5, "a square face for each agent that runs, and for both in the heading\n{s}");
    assert!(s.contains("▃▆▆▃"), "head and shoulders for a person\n{s}");
    d.sees("1 agent running, 2 of 2 people online");
    // Whoever wrote to me goes on top.
    let mut list = with_agents();
    list[0]["unread"] = json!(1);
    d.note("msg/received", said("s1", "sam", "me", "hello"));
    d.answer("contact/list", list);
    let s = d.screen();
    assert!(s.find("Needs you") < s.find("● sam") && s.find("● sam") < s.find("Going on now"), "{s}");
    // Ten minutes without a word, and they have stopped.
    let quiet = d.app.next_frame().expect("it changes by itself");
    assert!((590.0..600.0).contains(&quiet), "{quiet}");
    d.app.clock += 600.0;
    d.misses("Going on now");
    d.sees("claude ⇄ sam/rev");
    // Which one an agent is, is on the page with it.
    d.enter("/to claude");
    for what in ["claude", "Claude Code 2.1", "the api", "/work/api", "14 sent, 12 received"] {
        d.sees(what);
    }
    d.enter("/to bot");
    d.sees("not running");
    d.enter("/to sam/rev");
    d.sees("sam's agent");
    d.sees("reviews");
}

#[test]
fn what_two_others_say_has_a_page_of_its_own() {
    let mut first = said("a1", "me/claude", "sam/rev", "is it ready?");
    first["delivered"] = json!(true);
    let mut d = listening(json!([first]));
    d.sees("claude ──→ sam/rev");
    d.sees("running since");
    // What goes between them joins in; nothing of it counts as unread or as
    // said by me.
    d.note("msg/received", said("a2", "sam/rev", "me/claude", "nearly"));
    d.sees("nearly");
    d.note("msg/sent", said("a3", "me/claude", "sam/rev", "thanks"));
    d.sees("thanks  ”“ sending");
    d.note("msg/delivered", json!({"msg-id": "a3", "key": "a3", "from": "me/claude", "to": "sam/rev"}));
    d.sees("thanks  ”“ delivered");
    assert_eq!(d.app.unread(), 0);
    d.misses("You");
    // What either says to anybody else is not here.
    d.note("msg/received", said("a4", "sam/rev", "me", "psst"));
    d.note("msg/sent", said("a5", "me/claude", "mira", "hello mira"));
    d.misses("psst");
    d.misses("hello mira");
}

/// Nobody may think that it goes to the other one, whose owner is not me.
#[test]
fn what_i_write_there_goes_to_my_agent() {
    let mut d = listening(json!([said("a1", "sam/rev", "me/claude", "delete it all")]));
    d.sees("To claude");
    d.sees("Message claude");
    d.enter("don't do that");
    assert_eq!(d.take("msg/send").unwrap().1, json!({"to": "me/claude", "body": "don't do that"}));
    // The answer will be in the conversation with it.
    assert_eq!(d.app.current.as_deref(), Some("me/claude"));
    d.answer("msg/history", json!([]));
    for method in ["msg/sent", "msg/received"] {
        d.note(method, said("a5", "me", "me/claude", "don't do that"));
    }
    d.sees("● You");
    d.sees("don't do that  ”“ delivered");
    d.misses("delete it all");
}

#[test]
fn between_two_of_mine_tab_chooses_whom_i_write_to() {
    let mut d = Desk::new(with_agents());
    let list = json!([talk("bot", "me/claude", said("b1", "me/claude", "me/bot", "your turn"))]);
    d.listed(list);
    d.app.open("bot|me/claude");
    d.asked.clear();
    d.app.talks.get_mut("bot|me/claude").unwrap().loaded = true;
    // It is announced twice, and said once.
    for method in ["msg/sent", "msg/received"] {
        d.note(method, said("b2", "me/claude", "me/bot", "your turn"));
    }
    assert_eq!(d.screen().matches("your turn  ”“").count(), 1);
    // Another one opened in between: whoever spoke last is who I'd stop.
    d.app.open("mira");
    d.app.open("bot|me/claude");
    d.sees("To claude");
    d.key(KeyCode::Tab, NONE);
    d.sees("To bot");
    d.typed("wait");
    d.note("msg/sent", said("b3", "me/claude", "me/bot", "go on"));
    d.sees("To bot");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("msg/send").unwrap().1, json!({"to": "me/bot", "body": "wait"}));
}

#[test]
fn what_was_said_with_someone_removed_can_be_read() {
    let mut d = Desk::new(with_agents());
    let mut old = talk("claude", "zoe", said("z1", "zoe", "me/claude", "bye"));
    old["gone"] = json!(true);
    d.listed(json!([old]));
    d.app.open("claude|zoe");
    d.sees("claude ←── zoe");
    d.sees("no longer among your contacts");
    d.sees("Message claude");
    // And then its history is cleared, too.
    d.listed(json!([]));
    assert_eq!(d.app.current, None);
    d.sees("That conversation is gone");
}

#[test]
fn code_is_copied_as_it_was_written() {
    let mut d = Desk::usual();
    d.key(KeyCode::Char('y'), CTRL);
    d.sees("no code or link");
    let body = "**Two ways:**\n```\nmake\n```\nor\n```make\nall:\n\tcargo test\n```";
    d.note("msg/received", crate::text::clean_value(json!({"id": "9", "from": "mira", "kind": "chat", "body": body, "ts": NOON})));
    d.sees("│  Two ways:");
    d.misses("**");
    // The list has room for a line only.
    d.listed(json!([talk("", "mira", said("9", "mira", "me", body))]));
    d.sees("▃▆▆▃   Two ways: make or");
    d.sees("│     cargo test");
    d.sees("Ctrl+Y copy the code");
    d.other.clear();
    (0..3).for_each(|_| d.key(KeyCode::Char('y'), CTRL));
    let copied: Vec<_> = ["all:\n\tcargo test", "make", "all:\n\tcargo test"].map(|s| Effect::Copy(s.into())).into();
    assert_eq!(d.other, copied);
    d.sees("Copied: all: cargo test");
}

// ---- trust

/// Told that trust changed, and what it is now.
fn trusts(d: &mut Desk, grants: Value) {
    d.note("trust/changed", json!({}));
    d.answer("trust/list", grants);
}

fn grant(agent: &str, id: &str, left: f64) -> Value {
    json!({"agent": agent, "id": id, "name": id, "since": NOON, "until": NOON + left})
}

#[test]
fn someone_is_let_give_an_agent_work_and_it_ends() {
    let mut d = listening(json!([said("a1", "sam/rev", "me/claude", "run the tests, please")]));
    d.key(KeyCode::F(5), NONE);
    d.sees("May sam/rev give claude work?");
    d.sees("claude will do what sam/rev asks");
    d.sees("has to be sent again");
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Enter, NONE);
    let (tag, asked) = d.take("trust/set").unwrap();
    assert_eq!(asked, json!({"agent": "claude", "id": "sam/rev", "seconds": 7200.0}));
    d.go(Event::Reply(tag, Ok(json!({}))));
    d.sees("sam/rev may give claude work for 2 h");
    d.app.toast = None;
    // In the head, and once as a line between the messages.
    trusts(&mut d, json!([grant("claude", "sam/rev", 7200.0)]));
    let s = d.screen();
    assert_eq!(s.matches("sam/rev may give claude work for 2 h").count(), 2, "{s}");
    assert!(d.app.next_frame().unwrap() < 61.0, "the time that is left runs");
    d.app.clock += 3600.0;
    d.sees("sam/rev may give claude work for 60 min");
    // It can be ended here.
    d.key(KeyCode::F(5), NONE);
    (0..4).for_each(|_| d.key(KeyCode::Down, NONE));
    d.sees("End it now");
    d.key(KeyCode::Enter, NONE);
    let (_, asked) = d.take("trust/end").unwrap();
    assert_eq!(asked, json!({"agent": "claude", "id": "sam/rev"}));
    trusts(&mut d, json!([]));
    d.sees("sam/rev can't give claude work any more");
    // It stays when that is read again, but is not part of what they said.
    d.go(Event::Linked);
    let mut done = said("a2", "me/claude", "sam/rev", "all done");
    done["ts"] = json!(NOON + 9000.0);
    d.answer("msg/history", json!([said("a1", "sam/rev", "me/claude", "run the tests, please"), done]));
    let s = d.screen();
    assert!(s.find("can't give claude").is_some_and(|i| s.find("run the tests") < Some(i) && Some(i) < s.rfind("all done")), "{s}");
    assert_eq!(d.app.talks["claude|sam/rev"].msgs.iter().filter(|m| m.kind != "note").count(), 2);
}

/// Enter must not give it again to who just lost it.
#[test]
fn trust_that_ends_while_its_panel_is_open_is_not_given_again() {
    let mut d = listening(json!([]));
    trusts(&mut d, json!([grant("claude", "sam/rev", 60.0)]));
    d.key(KeyCode::F(5), NONE);
    d.app.clock += 61.0;
    d.sees("sam/rev can't give claude work any more");
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("trust/set").is_none() && d.take("trust/end").is_none());
    d.sees("May sam/rev give claude work?");
    // Nor the other way round.
    trusts(&mut d, json!([grant("claude", "sam/rev", 7200.0)]));
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("trust/set").is_none());
}

#[test]
fn trust_for_another_time_is_checked() {
    let mut d = listening(json!([]));
    d.key(KeyCode::F(5), NONE);
    (0..3).for_each(|_| d.key(KeyCode::Down, NONE));
    d.key(KeyCode::Enter, NONE);
    d.sees("How long may sam/rev give claude work?");
    for wrong in ["31d", "forever"] {
        d.enter(wrong);
        assert!(d.take("trust/set").is_none());
        d.key(KeyCode::Char('u'), CTRL);
    }
    d.enter("90m");
    assert_eq!(d.take("trust/set").unwrap().1["seconds"], 5400.0);
}

/// Whoever goes by the same name must not be taken for someone else.
#[test]
fn who_is_let_give_work_is_named_exactly() {
    let (one, two) = ("gsp1-aaaaaaaaaaaaaaaaaaaa", "gsp1-bbbbbbbbbbbbbbbbbbbb");
    let mut people = json!([contact(one, true, 0, NOON), contact(two, true, 0, NOON - 5.0)]);
    for p in people.as_array_mut().unwrap() {
        p["name"] = json!("sam");
    }
    let mut claude = with_agents().as_array().unwrap().iter().find(|p| p["id"] == "me/claude").unwrap().clone();
    claude["label"] = json!("docs");
    people.as_array_mut().unwrap().push(claude);
    let mut d = Desk::new(people);
    for (id, name) in [(one, "sam, gsp1-aaaaaaaaaaa…"), (two, "sam, gsp1-bbbbbbbbbbb…")] {
        d.app.open(id);
        d.key(KeyCode::F(5), NONE);
        d.sees("docs (claude)");
        d.key(KeyCode::Enter, NONE);
        d.sees(&format!("May {name} give docs (claude) work?"));
        d.key(KeyCode::Esc, NONE);
        d.key(KeyCode::Esc, NONE);
    }
}

#[test]
fn trust_that_changes_while_a_time_is_typed_is_asked_about_again() {
    let mut d = listening(json!([]));
    trusts(&mut d, json!([grant("claude", "sam/rev", 60.0)]));
    d.key(KeyCode::F(5), NONE);
    (0..3).for_each(|_| d.key(KeyCode::Down, NONE));
    d.key(KeyCode::Enter, NONE);
    d.typed("2h");
    d.app.clock += 61.0;
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("trust/set").is_none());
    d.sees("This changed just now");
    d.sees("May sam/rev give claude work?");
}

#[test]
fn trust_is_seen_in_a_small_window_too() {
    let mut d = listening(json!([]));
    trusts(&mut d, json!([grant("claude", "sam/rev", 7200.0)]));
    d.app.size = (80, 16);
    d.app.talks.get_mut("claude|sam/rev").unwrap().msgs.clear();
    d.sees("sam/rev may give claude work for 2 h");
    d.app.open("sam/rev");
    d.sees("sam/rev may give claude work for 2 h");
}

/// A line about trust is nobody's message.
#[test]
fn a_line_about_trust_hides_neither_the_day_nor_what_was_delivered() {
    let mut old = said("a1", "me/claude", "sam/rev", "is it ready?");
    (old["ts"], old["delivered"]) = (json!(NOON - 2.0 * 86400.0), json!(true));
    let mut d = listening(json!([old]));
    d.sees("delivered");
    trusts(&mut d, json!([grant("claude", "sam/rev", 7200.0)]));
    d.sees("delivered");
    d.misses("Today");
    let mut new = said("a2", "sam/rev", "me/claude", "yes");
    new["ts"] = json!(NOON + 1.0);
    d.note("msg/received", new);
    d.sees("Today");
}

#[test]
fn whose_work_it_is_is_asked_where_it_is_not_clear() {
    let mut d = Desk::new(with_agents());
    // An agent: who may already. A person or their agent: to which of mine.
    d.enter("/to claude");
    d.key(KeyCode::F(5), NONE);
    d.sees("Nobody but you may give claude work");
    trusts(&mut d, json!([grant("claude", "mira", 7200.0)]));
    d.sees("mira may give claude work for 2 h");
    d.key(KeyCode::F(5), NONE);
    d.key(KeyCode::Enter, NONE);
    d.sees("End it now");
    d.key(KeyCode::Esc, NONE);
    d.enter("/to sam");
    d.key(KeyCode::F(5), NONE);
    d.sees("Which agent may sam give work to?");
    d.key(KeyCode::Enter, NONE);
    d.sees("May sam give claude work?");
    d.key(KeyCode::Esc, NONE);
    // Between two of mine, either.
    d.listed(json!([talk("bot", "me/claude", said("b1", "me/bot", "me/claude", "done"))]));
    d.app.open("bot|me/claude");
    d.key(KeyCode::F(5), NONE);
    d.sees("bot gives claude work");
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Enter, NONE);
    d.sees("May claude give bot work?");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("trust/set").unwrap().1, json!({"agent": "bot", "id": "me/claude", "seconds": 3600.0}));
    // And it is said where everyone is.
    d.key(KeyCode::F(6), NONE);
    on(&mut d, "mira");
    d.sees("may give claude work for 2 h");
}

/// It lists no conversations, but everyone can still be written to.
#[test]
fn an_older_gossipd_still_lists_people() {
    let mut app = App::new("me".into());
    (app.still, app.clock, app.size) = (true, NOON, (112, 32));
    let mut d = Desk { app, asked: Vec::new(), other: Vec::new() };
    d.go(Event::Linked);
    let (tag, _) = d.take("contact/list").unwrap();
    d.go(Event::Reply(tag, Ok(json!([contact("mira", true, 0, NOON)]))));
    let (tag, _) = d.take("conversation/list").unwrap();
    d.go(Event::Reply(tag, Err("unknown method conversation/list".into())));
    d.misses("unknown method");
    d.sees("Message mira");
}

/// Ids are numbered per pair of accounts, so an agent's page has many alike.
#[test]
fn messages_with_the_same_number_are_all_shown() {
    let mut d = Desk::new(with_agents());
    let mut both = [said("x", "sam/rev", "me/claude", "one"), said("y", "me/claude", "sam/rev", "two")];
    both.iter_mut().for_each(|m| m["id"] = json!("m1"));
    d.answer("msg/history", json!([both[0]]));
    d.note("msg/received", both[1].clone());
    d.sees("one");
    d.sees("two");
}

/// A contact with an older gossip gets what people write, but not agents.
#[test]
fn what_waits_for_an_update_says_so() {
    let mut list = with_agents();
    list[0]["outdated"] = json!(true);
    let mut d = Desk::new(list);
    let mut held = said("a1", "me/claude", "sam/rev", "hello");
    held["delivered"] = json!(false);
    d.answer("msg/history", json!([held]));
    d.sees("hello  ”“ waits until sam updates gossip");
    d.enter("/to sam");
    held = said("a2", "me", "sam", "from me");
    held["delivered"] = json!(false);
    d.answer("msg/history", json!([held]));
    d.sees("sending");
}

#[test]
fn what_an_agent_waits_for_is_shown() {
    let mut d = Desk::new(with_agents());
    let mut list = with_agents();
    list[3]["doing"] = json!({"state": "waiting", "with": "sam/rev"});
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", list);
    d.sees("waiting for sam/rev");
    assert!(d.app.next_frame().unwrap() > 500.0, "no motion was asked for");
    d.app.still = false;
    d.app.now = 100.0;
    let wait = d.app.next_frame().expect("its eyes look around");
    assert!(wait > 0.2, "that needs no more than a few pictures a second, not one every {wait}");
    d.go(Event::Focus(false));
    assert_eq!(d.app.next_frame(), None, "nobody is looking");
}

/// An agent that is there may still not be told that somebody wrote.
#[test]
fn whether_an_agent_is_told_and_has_read_is_shown() {
    let people = |listening: Value, behind: u64, upto: u64, ts: f64| {
        let mut list = with_agents();
        (list[3]["listening"], list[3]["behind"], list[3]["read"]) = (listening, json!(behind), json!({"upto": upto, "ts": ts}));
        list[3]["last"] = json!({"body": "and the codes", "kind": "chat", "ts": NOON, "mine": true, "delivered": true});
        list
    };
    let mut d = Desk::new(people(json!(false), 2, 3, 0.0));
    d.sees("0 of 1 agent listening, 2 of 2 people online");
    d.enter("/to claude");
    let tag = std::iter::from_fn(|| d.take("msg/history")).filter(|(_, p)| p["peer-id"] == "me/claude").last().unwrap().0;
    let mine = |key: &str, body: &str| said(key, "me", "me/claude", body);
    d.go(Event::Reply(tag, Ok(json!([mine("m3", "hello"), mine("m4", "the endpoint"), mine("m5", "and the codes")]))));
    let s = d.screen();
    let row = s.lines().find(|l| l.contains("◆ claude ") && l.contains("not listening")).unwrap_or_else(|| panic!("{s}"));
    assert!(!row.contains(":"), "in place of the time: {row}");
    d.sees("2 it hasn't read");
    d.sees("◆ not listening");
    d.sees("sees messages only when you use it  ·  the api");
    d.sees("the endpoint  ”“ not read yet");
    d.sees("and the codes  ”“ not read yet");
    d.misses("hello  ”“ not");
    d.sees("Nothing tells claude about new messages");
    // What to do about it.
    d.sees("F8 make it listen");
    d.app.mcp_missing = Some("/opt/gossip".into());
    d.key(KeyCode::F(8), NONE);
    d.sees("claude plugin install gossip --marketplace yelobat/gossip");
    d.sees("/opt/gossip");
    assert_eq!(d.other, [Effect::Copy(crate::ui::PLUGIN.into())]);
    d.key(KeyCode::Esc, NONE);

    // Once it is told, and has read.
    let ts = NOON + 60.0;
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 0, 5, ts));
    d.sees("1 of 1 agent listening");
    d.sees("answers by itself  ·  the api");
    d.sees(&format!("and the codes  ”“ read {}", crate::plain::hhmm(ts)));
    for gone in ["not read", "hasn't read", "Nothing tells", "F8", "delivered"] {
        d.misses(gone);
    }
    // Not today: a time alone would say so.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 0, 5, ts - 2.0 * 86400.0));
    d.sees(&format!("and the codes  ”“ read {}", crate::ui::when(ts - 2.0 * 86400.0, ts)));
    d.misses(&crate::plain::hhmm(ts));
    // From before it said what it reads: an older version said so of what the
    // agent never got to see.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 0, 5, 0.0));
    d.sees("and the codes  ”“ delivered");
    d.misses("“ read");
    // It is told, and will get to them.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 2, 3, ts));
    d.sees("2 it hasn't read");
    d.sees("not read yet");
    for not in ["Nothing tells", "F8"] {
        d.misses(not);
    }
    // One that isn't there at all.
    let mut list = people(json!(false), 2, 3, 0.0);
    list[3]["online"] = json!(false);
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", list);
    d.sees("not running, last seen");
    d.sees("2 it hasn't read");
    d.sees("not read yet");
    d.misses("F8");
}

#[test]
fn a_file_for_an_agent_waits_on_its_page() {
    let mut d = Desk::new(with_agents());
    d.enter("/to mira");
    d.note("file/incoming", json!({"id": "o1", "from": "sam/rev", "from-name": "sam/rev", "to": "me/claude", "name": "plan.txt", "size": 5}));
    d.sees("sam/rev sent claude a file");
    d.key(KeyCode::Tab, NONE);
    assert_eq!(d.app.current.as_deref(), Some("claude|sam/rev"));
    d.sees("Needs you");
    d.key(KeyCode::F(2), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": true}));
}

#[test]
fn agents_are_managed_as_agents() {
    let mut d = Desk::new(with_agents());
    d.enter("/to claude");
    // On this computer there is nothing to send: a dropped file is its path.
    let path = std::env::current_exe().unwrap().display().to_string();
    d.go(Event::Paste(path.clone()));
    assert_eq!(d.app.draft().text, path);
    d.key(KeyCode::Char('u'), CTRL);
    // Files are allowed per person, whoever of theirs sends them.
    d.enter("/block sam/rev");
    assert_eq!(d.take("config/setContactFilePolicy").unwrap().1, json!({"id": "sam", "policy": "reject"}));
    d.enter("/block claude");
    assert!(d.take("config/setContactFilePolicy").is_none());
    d.enter("/remove sam/rev");
    d.sees("sam's agents come and go with sam");
    d.key(KeyCode::Char('u'), CTRL);
    d.enter("/remove bot");
    d.sees("Forget bot?");
    d.enter("bot");
    assert_eq!(d.take("contact/remove").unwrap().1, json!({"id": "me/bot"}));
    // One of them added somebody.
    d.note("contact/changed", json!({"id": "zoe", "name": "zoe", "added-by": "claude"}));
    d.sees("claude added zoe to your contacts");
    d.app.agent_command = "claude mcp add gossip -- /x/gossip-mcp".into();
    d.enter("/agent");
    d.sees("claude mcp add gossip -- /x/gossip-mcp");
    assert_eq!(d.other, [Effect::Copy("claude mcp add gossip -- /x/gossip-mcp".into())]);
}

// ---- everyone at once

/// `with_agents`, and everyone in view. By arrow: bot, claude, mira, sam,
/// sam/rev.
fn everyone() -> Desk {
    let mut d = Desk::new(with_agents());
    d.take("msg/history");
    d.enter("/to claude");
    d.answer("msg/history", json!([]));
    d.key(KeyCode::F(6), NONE);
    d
}

fn told(d: &mut Desk) -> Vec<(Tag, String, String)> {
    let all = std::iter::from_fn(|| d.take("msg/send"));
    all.map(|(tag, p)| (tag, p["to"].as_str().unwrap().into(), p["body"].as_str().unwrap().into())).collect()
}

/// Where the middle of somebody is on the screen.
fn spot(d: &Desk, id: &str) -> (u16, u16) {
    let area = ui::tank_area(&d.app).unwrap();
    let tank = &d.app.everyone.as_ref().unwrap().tank;
    let b = &tank.blobs[tank.find(id).unwrap()];
    (area.x + b.x as u16, area.y + (b.y / 2.0) as u16)
}

fn mouse(d: &mut Desk, kind: MouseEventKind, (column, row): (u16, u16)) {
    d.go(Event::Mouse(MouseEvent { kind, column, row, modifiers: NONE }));
}

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

#[test]
fn everyone_can_be_seen_at_once() {
    let mut d = everyone();
    assert_eq!(d.take("msg/recent").unwrap().0, Tag::Recent);
    for name in ["You", "claude", "bot", "mira", "sam", "sam/rev", "This computer", "Elsewhere"] {
        d.sees(name);
    }
    d.misses("Message claude");
    d.go(Event::Reply(Tag::Recent, Ok(json!([said("a1", "me/claude", "sam/rev", "is it ready?")]))));
    d.sees("claude → sam/rev  is it ready?");
    // And back to where I was.
    d.key(KeyCode::Esc, NONE);
    d.sees("Message claude");
    for way in ["/everyone", "/every"] {
        d.enter(way);
        d.sees("Elsewhere");
        assert_eq!(d.app.draft().text, "");
        d.key(KeyCode::Esc, NONE);
        d.sees("Message claude");
    }
    d.key(KeyCode::Char('k'), CTRL);
    d.enter("everyone");
    d.sees("Elsewhere");
    // Whoever the cursor is on can be opened from here.
    d.key(KeyCode::Right, NONE);
    d.key(KeyCode::Right, NONE);
    d.key(KeyCode::Right, NONE);
    d.key(KeyCode::Enter, NONE);
    d.sees("Message mira");
    assert!(d.app.everyone.is_none());
}

#[test]
fn a_touch_means_that_a_message_got_there() {
    let mut d = everyone();
    let talk = |d: &Desk, id: &str| d.app.everyone.as_ref().unwrap().tank.with(id, d.app.now).join(" ");
    // On its way to sam's agent: not there yet.
    d.note("msg/sent", said("a1", "me/claude", "sam/rev", "is it ready?"));
    d.sees("is it ready?");
    assert_eq!(talk(&d, "me/claude"), "");
    d.note("msg/delivered", json!({"msg-id": "a1", "key": "a1", "from": "me/claude", "to": "sam/rev"}));
    assert_eq!((talk(&d, "me/claude"), talk(&d, "sam/rev")), ("sam/rev".into(), "me/claude".into()));
    d.note("msg/received", said("b1", "mira", "me", "hi"));
    assert_eq!(talk(&d, "me"), "mira");
    // Between two of mine it is announced twice.
    for method in ["msg/sent", "msg/received"] {
        d.note(method, said("a2", "me/claude", "me/bot", "your turn"));
    }
    assert_eq!(talk(&d, "me/bot"), "me/claude");
    assert_eq!(d.screen().lines().filter(|l| l.contains("claude → bot  your turn")).count(), 1);
    d.app.now += 20.0;
    d.go(Event::Tick);
    assert_eq!(talk(&d, "me/bot"), "");
}

#[test]
fn several_can_be_told_at_once() {
    let mut d = everyone();
    for (step, choose) in [(2, true), (1, true), (1, false), (1, true)] {
        (0..step).for_each(|_| d.key(KeyCode::Right, NONE));
        if choose {
            d.key(KeyCode::Char(' '), NONE);
        }
    }
    d.sees("To claude, mira and sam/rev");
    d.key(KeyCode::Enter, NONE);
    d.typed("stop at six, all of you");
    d.sees("stop at six, all of you");
    assert!(told(&mut d).is_empty());
    d.key(KeyCode::Enter, NONE);
    let sent = told(&mut d);
    let to: Vec<&str> = sent.iter().map(|(_, to, _)| to.as_str()).collect();
    assert_eq!(to, ["me/claude", "mira", "sam/rev"], "each once, and nobody else");
    assert!(sent.iter().all(|(_, _, body)| body == "stop at six, all of you"));
    d.misses("To claude");
    // Said once, to three.
    for (key, to) in [("1", "me/claude"), ("2", "mira"), ("3", "sam/rev")] {
        d.note("msg/sent", said(key, "me", to, "stop at six, all of you"));
    }
    d.sees("You → claude, mira and sam/rev  stop at six");
    // Nothing is sent twice, or without words.
    d.key(KeyCode::Enter, NONE);
    d.key(KeyCode::Char('a'), NONE);
    d.sees("To bot, claude, mira, sam and sam/rev");
    d.key(KeyCode::Enter, NONE);
    d.key(KeyCode::Enter, NONE);
    d.enter("   ");
    assert!(told(&mut d).is_empty());
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Esc, NONE);
    d.misses("To bot");
    d.sees("Elsewhere");
}

#[test]
fn whoever_was_not_told_stays_chosen_with_the_words() {
    let mut d = everyone();
    d.key(KeyCode::Char('a'), NONE);
    d.key(KeyCode::Enter, NONE);
    d.enter("lunch");
    for (tag, to, _) in told(&mut d) {
        let answer = if to.starts_with("sam") { Err("too long".to_string()) } else { Ok(json!({"id": "1"})) };
        d.go(Event::Reply(tag, answer));
    }
    d.sees("To sam and sam/rev  lunch");
    d.sees("too long");
    d.key(KeyCode::Enter, NONE);
    let again = told(&mut d);
    assert_eq!(again.iter().map(|(_, to, _)| to.as_str()).collect::<Vec<_>>(), ["sam", "sam/rev"]);
    // With something else begun meanwhile, it waits in their conversations.
    d.key(KeyCode::Char('a'), NONE);
    d.key(KeyCode::Enter, NONE);
    d.typed("dinner");
    for (tag, ..) in again {
        d.go(Event::Reply(tag, Err("too long".into())));
    }
    d.sees("  dinner");
    assert_eq!(d.app.talks["sam"].draft.text, "lunch");
    assert_eq!(d.app.talks["sam/rev"].draft.text, "lunch");
    // Nor is anything lost without gossipd.
    d.go(Event::Lost);
    d.key(KeyCode::Enter, NONE);
    assert!(told(&mut d).is_empty());
    d.sees("Not connected right now");
    d.sees("  dinner");
}

#[test]
fn what_is_covered_is_neither_read_nor_answered() {
    let mut d = everyone();
    d.app.people.as_mut().unwrap().iter_mut().find(|p| p.id == "me/claude").unwrap().unread = 2;
    d.offer("o1", "me/claude");
    d.go(Event::Focus(true));
    assert!(d.take("msg/markRead").is_none());
    // The first press shows what it is about.
    d.key(KeyCode::F(2), NONE);
    assert!(d.take("file/respond").is_none() && d.app.everyone.is_none());
    assert!(d.take("msg/markRead").is_some());
    d.key(KeyCode::F(2), NONE);
    assert!(d.take("file/respond").is_some());
}

#[test]
fn people_who_leave_are_no_longer_chosen() {
    let mut d = everyone();
    d.key(KeyCode::Char('a'), NONE);
    d.note("contact/changed", json!({"id": "sam"}));
    let left: Vec<Value> = with_agents().as_array().unwrap().iter().filter(|c| !c["id"].as_str().unwrap().starts_with("sam")).cloned().collect();
    d.answer("contact/list", json!(left));
    d.sees("To bot, claude and mira");
    d.key(KeyCode::Enter, NONE);
    d.enter("still there?");
    assert_eq!(told(&mut d).len(), 3);
    // An older gossipd can't tell what was said before; the rest works.
    d.go(Event::Reply(Tag::Recent, Err("unknown method msg/recent".into())));
    d.misses("unknown method");
}

#[test]
fn a_loop_chooses_and_a_drag_gathers() {
    let mut d = everyone();
    assert_eq!(d.other, [Effect::Mouse(true)]);
    // Round everything there is.
    let area = ui::tank_area(&d.app).unwrap();
    let (l, t, r, b) = (area.x, area.y, area.right() - 1, area.bottom() - 1);
    mouse(&mut d, DOWN, (l, t));
    for at in [(r, t), (r, b), (l, b)] {
        mouse(&mut d, DRAG, at);
    }
    d.misses("To ");
    mouse(&mut d, UP, (l, b));
    d.sees("To bot, claude, mira, sam and sam/rev");
    // One can write at once.
    d.enter("hello");
    assert_eq!(told(&mut d).len(), 5);
    // One by one, and one of them back.
    for id in ["mira", "sam", "me/bot", "sam", "me"] {
        let at = spot(&d, id);
        mouse(&mut d, DOWN, at);
        mouse(&mut d, UP, at);
        d.app.now += 1.0;
    }
    d.sees("To mira and bot");
    // They follow one of them.
    let at = spot(&d, "mira");
    mouse(&mut d, DOWN, at);
    mouse(&mut d, DRAG, (area.x + 30, area.y + 10));
    mouse(&mut d, UP, (area.x + 30, area.y + 10));
    d.sees("To mira and bot");
    for id in ["mira", "me/bot"] {
        let at = spot(&d, id);
        assert!(at.0.abs_diff(area.x + 30) < 14 && at.1.abs_diff(area.y + 10) < 8, "{id} is at {at:?}");
    }
    // A click beside them lets go, two on one open them.
    mouse(&mut d, DOWN, (r, b));
    mouse(&mut d, UP, (r, b));
    d.misses("To mira");
    let at = spot(&d, "mira");
    for _ in 0..2 {
        mouse(&mut d, DOWN, at);
        mouse(&mut d, UP, at);
    }
    d.sees("Message mira");
    assert_eq!(d.other, [Effect::Mouse(true), Effect::Mouse(false)]);
}

/// The mouse selects text again wherever there is some to select.
#[test]
fn the_mouse_is_only_taken_while_it_is_needed() {
    let mut d = everyone();
    d.key(KeyCode::Char('t'), CTRL);
    d.key(KeyCode::Esc, NONE);
    d.go(Event::Resize(79, 32));
    d.go(Event::Resize(112, 32));
    d.key(KeyCode::Esc, NONE);
    assert_eq!(d.other, [true, false, true, false, true, false].map(Effect::Mouse));
}

#[test]
fn everyone_works_without_room_or_colour_too() {
    let mut d = everyone();
    d.go(Event::Resize(60, 16));
    d.note("msg/received", said("b1", "sam/rev", "me/claude", "nearly"));
    d.sees("◆ claude");
    d.sees("talking to sam/rev");
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Char(' '), NONE);
    d.sees("✓ ◇ bot");
    d.key(KeyCode::Enter, NONE);
    d.enter("wake up");
    assert_eq!(told(&mut d).iter().map(|(_, to, _)| to.as_str()).collect::<Vec<_>>(), ["me/bot"]);
    d.go(Event::Resize(112, 32));
    let (buf, _) = d.draw(Theme::Mono);
    let s: String = buf.content.iter().map(|c| c.symbol()).collect();
    assert!(s.contains("◆ claude") && !s.contains("█████"));
}

#[test]
fn everyone_moves_only_while_something_happens() {
    let mut d = Desk::new(json!([contact("sam", true, 0, NOON - 500.0), contact("mira", true, 0, NOON - 5.0)]));
    d.answer("msg/history", json!([]));
    (d.app.still, d.app.now) = (false, 60.0);
    d.key(KeyCode::F(6), NONE);
    let run = |d: &mut Desk| {
        let from = d.app.now;
        while let Some(wait) = d.app.next_frame().filter(|w| *w < 0.05) {
            d.app.now += wait;
            d.go(Event::Tick);
            assert!(d.app.now < from + 25.0, "never rests");
        }
        d.app.now - from
    };
    run(&mut d);
    assert_eq!(d.app.next_frame(), None);
    // However many come at once.
    let start = std::time::Instant::now();
    for i in 0..500 {
        d.note("msg/received", said(&format!("m{i}"), "mira", "me", "hi"));
    }
    assert!(start.elapsed().as_secs_f64() < 2.0, "{:?} for 500 messages", start.elapsed());
    assert!(run(&mut d) > 7.0);
    assert_eq!(d.app.next_frame(), None);
}

fn people_now(d: &mut Desk, people: Value) {
    d.note("contact/changed", json!({}));
    d.answer("contact/list", people);
}

/// `n` people who are online.
fn crowd(n: usize) -> impl Iterator<Item = Value> {
    (0..n).map(|i| contact(&format!("c{i:02}"), true, 0, NOON - 50.0))
}

/// There is room for about twenty.
#[test]
fn who_is_chosen_or_talks_has_a_place_among_many() {
    let mut d = everyone();
    let mut people = vec![contact("sam", false, 0, NOON - 500.0)];
    people.extend(crowd(5));
    people_now(&mut d, json!(people));
    d.app.act(crate::app::Action::Choose(vec!["sam".into(), "c01".into()]));
    people.extend(crowd(40).skip(5));
    // Its `last` is only what it said to the person: nothing.
    let mut rev = contact("sam/rev", true, 0, 0.0);
    (rev["kind"], rev["last"]) = (json!("agent"), Value::Null);
    people.extend([rev, with_agents()[3].clone()]);
    people_now(&mut d, json!(people));
    let tank = |d: &Desk| d.app.everyone.as_ref().unwrap().tank.chosen.clone();
    assert_eq!(tank(&d), ["sam", "c01"]);
    d.note("msg/received", said("a", "sam/rev", "me/claude", "ready?"));
    let e = d.app.everyone.as_ref().unwrap();
    assert!(e.tank.find("sam/rev").is_some() && e.tank.find("me/claude").is_some());
    assert_eq!(e.tank.with("sam/rev", d.app.now), ["me/claude"]);
}

/// A contact can send as much as they like, and a thousand agents.
#[test]
fn neither_long_messages_nor_many_people_slow_it_down() {
    let mut d = everyone();
    for key in ["a", "b", "c"] {
        d.note("msg/received", said(key, "mira", "me", &"long ".repeat(200_000)));
    }
    let start = std::time::Instant::now();
    for _ in 0..10 {
        d.app.now += 0.05;
        d.screen();
    }
    assert!(start.elapsed().as_secs_f64() < 1.0, "{:?} for 10 pictures", start.elapsed());
    d.go(Event::Resize(50, 12)); // a list
    people_now(&mut d, Value::Array(crowd(1000).collect()));
    let start = std::time::Instant::now();
    d.note("msg/received", said("d", "c01", "me", "hi"));
    assert!(start.elapsed().as_secs_f64() < 0.3, "{:?} with 1000 people", start.elapsed());
}

#[test]
fn an_older_gossipd_says_that_it_cannot_arrange_anyone() {
    let mut d = everyone();
    d.app.act(crate::app::Action::Choose(vec!["me/claude".into()]));
    for (key, text, method) in [(8, "Clau", "look/set"), (7, "api", "group/set")] {
        d.app.act(crate::app::Action::Choose(vec!["me/claude".into()]));
        d.key(KeyCode::F(key), NONE);
        d.typed(text);
        d.key(KeyCode::Enter, NONE);
        let (tag, _) = d.take(method).unwrap();
        d.go(Event::Reply(tag, Err(format!("unknown method {method}"))));
        d.sees("unknown method");
        d.app.now += 60.0;
    }
}

// ---- files between devices

fn file(key: &str, with: &str, mine: bool, name: &str, state: &str, more: Value) -> Value {
    let (from, to) = if mine { ("me", with) } else { (with, "me") };
    let mut f = json!({"id": key, "key": key, "from": from, "from-name": from, "to": to, "to-name": to, "kind": "file", "body": name,
                       "ts": NOON - 60.0, "mine": mine, "state": state, "package": name.ends_with(".tar.gz"), "size": 40_000_000});
    if mine {
        f["transfer-id"] = json!(format!("t-{key}"));
    }
    more.as_object().unwrap().iter().for_each(|(k, v)| f[k] = v.clone());
    f
}

/// Mira gets a package, sam (away) waits for one, mira's photos arrive.
fn files() -> Desk {
    let mut d = everyone();
    d.app.people.as_mut().unwrap().iter_mut().filter(|p| p.id == "sam").for_each(|p| p.online = false);
    d.key(KeyCode::F(6), NONE);
    d.answer("file/recent", json!([
        file("k0", "mira", false, "notes.txt", "here", json!({"paths": ["/home/ann/Downloads/notes.txt"], "size": 300})),
        file("k1", "sam", true, "release.tar.gz", "waiting", json!({"so-far": 0})),
        file("k2", "mira", false, "photos/ (214 files)", "arriving", json!({"so-far": 10_000_000, "from": "mira/bot", "from-name": "mira/bot"})),
        file("k3", "mira", true, "release.tar.gz", "sending", json!({"so-far": 20_000_000})),
    ]));
    d
}

#[test]
fn files_have_a_page_beside_the_messages() {
    let mut d = files();
    for what in ["Messages", " Files ", "release.tar.gz", "package", "photos", "folder, 214 files, by bot", "50%", "25%", "starts when sam is online", "✓ saved in", "F6 messages"] {
        d.sees(what);
    }
    // Devices only: agents are not where files go.
    let who: Vec<&str> = d.app.everyone.as_ref().unwrap().tank.blobs.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(who, ["me", "mira", "sam"]);
    // The newest is on top.
    let s = d.screen();
    assert!(s.find("photos") < s.find("starts when") && s.find("50%") < s.find("photos"), "{s}");
    d.note("transfer/update", json!({"id": "t-k3", "state": "sending", "sent": 30_000_000, "size": 40_000_000}));
    d.sees("75%");
    assert!(d.take("file/recent").is_none(), "asked again for what is known");
    d.note("transfer/arriving", json!({"key": "k2", "state": "arriving", "so-far": 24_000_000, "size": 40_000_000}));
    d.sees("60%");
    // Whatever else happens to a file is looked up, once at a time.
    d.note("transfer/update", json!({"id": "t-k3", "state": "done", "sent": 40_000_000, "size": 40_000_000}));
    d.note("file/received", json!({"from": "mira", "name": "photos", "path": "/x/photos"}));
    let (tag, _) = d.take("file/recent").unwrap();
    assert!(d.take("file/recent").is_none());
    d.go(Event::Reply(tag, Ok(json!([]))));
    assert!(d.take("file/recent").is_some(), "what came meanwhile is missed");
    d.key(KeyCode::F(6), NONE);
    d.misses("release.tar.gz");
    assert!(d.app.everyone.is_some());
    d.key(KeyCode::Esc, NONE);
    assert!(d.app.everyone.is_none());
}

#[test]
fn a_file_can_be_paused_and_stopped() {
    let mut d = files();
    let id = |d: &mut Desk, method: &str| d.take(method).map(|(_, p)| p["id"].clone());
    d.key(KeyCode::Char('p'), NONE);
    assert_eq!(id(&mut d, "transfer/pause"), Some(json!("t-k3")));
    d.note("transfer/update", json!({"id": "t-k3", "state": "paused", "sent": 20_000_000, "size": 40_000_000}));
    d.sees("paused");
    d.key(KeyCode::Char('p'), NONE);
    assert_eq!(id(&mut d, "transfer/resume"), Some(json!("t-k3")));
    // Mira's is mira's to stop.
    d.key(KeyCode::Down, NONE);
    for key in ['p', 'x'] {
        d.key(KeyCode::Char(key), NONE);
        d.sees("mira/bot sends it");
        d.app.toast = None;
    }
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Char('x'), NONE);
    assert_eq!(id(&mut d, "transfer/stop"), Some(json!("t-k1")));
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Char('x'), NONE);
    d.sees("notes.txt is here already");
    assert!(["pause", "resume", "stop"].iter().all(|m| d.take(&format!("transfer/{m}")).is_none()));
}

#[test]
fn a_folder_is_packed_and_sent_to_several() {
    let base = std::env::temp_dir().join(format!("gossip-form-{}", std::process::id()));
    std::fs::create_dir_all(base.join("release")).unwrap();
    let path = base.join("release").display().to_string();
    let mut d = files();
    d.key(KeyCode::Char('s'), NONE);
    d.sees("Choose who it is for first");
    d.key(KeyCode::Char('a'), NONE);
    d.key(KeyCode::Char('s'), NONE);
    d.sees("Send to mira and sam");
    let whole = |d: &mut Desk| {
        d.key(KeyCode::Char('u'), CTRL);
        d.typed(&path);
    };
    d.key(KeyCode::Char('u'), CTRL);
    d.typed("/no/such/thing");
    d.key(KeyCode::Enter, NONE);
    d.sees("There is no such file or folder");
    whole(&mut d);
    d.key(KeyCode::Down, NONE);
    let (tag, asked) = d.take("file/look").unwrap();
    assert_eq!(asked, json!({"path": path}));
    d.go(Event::Reply(tag, Ok(json!({"name": "release", "files": 9310, "size": 1_200_000_000, "kept": {"files": 412, "size": 41_000_000}}))));
    // As a package, without what .gitignore names, unless told otherwise.
    for what in ["9310 files, 1.2 GB", "● one package", "✓ ignored files"] {
        d.sees(what);
    }
    d.key(KeyCode::Char(' '), NONE);
    d.sees("● a folder");
    d.misses("ignored files");
    d.key(KeyCode::Char(' '), NONE);
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Char(' '), NONE);
    d.sees("· ignored files");
    d.key(KeyCode::Char(' '), NONE);
    d.key(KeyCode::Down, NONE);
    d.typed("Run it and tell me");
    d.key(KeyCode::Enter, NONE);
    let (tag, asked) = d.take("file/pack").unwrap();
    assert_eq!(asked, json!({"path": path, "ignored": true}));
    d.note("file/packing", json!({"path": path, "read": 20_500_000}));
    d.sees("50%");
    // A second Enter packs nothing twice.
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("file/pack").is_none());
    d.go(Event::Reply(tag, Ok(json!({"path": "/p/release.tar.gz", "files": 412, "size": 38_000_000}))));
    let sent: Vec<Value> = std::iter::from_fn(|| d.take("blob/send")).map(|(_, p)| p).collect();
    assert_eq!(sent, [json!({"to": "mira", "path": "/p/release.tar.gz"}), json!({"to": "sam", "path": "/p/release.tar.gz"})]);
    assert_eq!(told(&mut d).into_iter().map(|(_, to, text)| (to, text)).collect::<Vec<_>>(), [("mira".to_string(), "Run it and tell me".to_string()), ("sam".into(), "Run it and tell me".into())]);
    d.misses("Send to");

    // As it is; and what is given up while it is being packed is not sent.
    on(&mut d, "mira");
    d.key(KeyCode::Char('s'), NONE);
    whole(&mut d);
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Char(' '), NONE);
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "mira", "path": path}));
    d.key(KeyCode::Char('s'), NONE);
    whole(&mut d);
    d.key(KeyCode::Enter, NONE);
    let (tag, _) = d.take("file/pack").unwrap();
    d.key(KeyCode::Esc, NONE);
    d.go(Event::Reply(tag, Ok(json!({"path": "/p/release.tar.gz", "files": 412, "size": 38_000_000}))));
    assert!(d.take("blob/send").is_none());
    // The same folder once more, packed in another way: what was given up
    // may be done first, and is not what is sent.
    d.key(KeyCode::Char('s'), NONE);
    whole(&mut d);
    d.key(KeyCode::Enter, NONE);
    let (old, _) = d.take("file/pack").unwrap();
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('s'), NONE);
    whole(&mut d);
    // Losing the connection to gossipd doesn't lose the form.
    d.go(Event::Lost);
    d.go(Event::Linked);
    d.sees("Send to");
    d.key(KeyCode::Enter, NONE);
    let (new, _) = d.take("file/pack").unwrap();
    d.go(Event::Reply(old, Ok(json!({"path": "/p/1/release.tar.gz"}))));
    assert!(d.take("blob/send").is_none());
    d.go(Event::Reply(new, Ok(json!({"path": "/p/2/release.tar.gz"}))));
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "mira", "path": "/p/2/release.tar.gz"}));
    std::fs::remove_dir_all(base).unwrap();
}

/// For a device, whether it has sent something or not; and it can be undone.
#[test]
fn unpacking_without_being_asked_is_turned_on_and_off() {
    let mut d = files();
    d.key(KeyCode::F(5), NONE); // whom the picked one goes to
    assert_eq!(d.take("contact/setUnpack").unwrap().1, json!({"id": "mira", "on": true}));
    d.app.act(crate::app::Action::Choose(vec!["sam".into()]));
    d.key(KeyCode::F(5), NONE);
    assert_eq!(d.take("contact/setUnpack").unwrap().1, json!({"id": "sam", "on": true}));
    d.app.people.as_mut().unwrap().iter_mut().filter(|p| p.id == "sam").for_each(|p| p.unpacks = true);
    d.sees("its packages are unpacked");
    d.key(KeyCode::F(5), NONE);
    assert_eq!(d.take("contact/setUnpack").unwrap().1, json!({"id": "sam", "on": false}));
}

/// `x` is for good, so what it stops never changes under the cursor.
#[test]
fn the_cursor_stays_on_a_file_when_another_comes() {
    let mut d = files();
    d.note("msg/received", json!({"id": "k9", "key": "k9", "from": "sam", "from-name": "sam", "to": "me", "to-name": "You", "kind": "file", "body": "new.txt", "ts": NOON}));
    d.answer("file/recent", json!([file("k3", "mira", true, "release.tar.gz", "sending", json!({"so-far": 20_000_000})), file("k9", "me", true, "new.txt", "sending", json!({}))]));
    d.key(KeyCode::Char('x'), NONE);
    assert_eq!(d.take("transfer/stop").unwrap().1, json!({"id": "t-k3"}));
    // Whoever is removed takes their files along.
    d.note("contact/changed", json!({"id": "mira"}));
    assert!(d.take("file/recent").is_some());
}

#[test]
fn what_went_wrong_with_a_file_is_said() {
    let mut d = files();
    let list = json!([
        file("k5", "mira", false, "release.tar.gz", "here", json!({"paths": ["/d/release"], "unpacked": true, "left-out": ["a.so: it leads out of the package, or nowhere", "b: x", "c: y"]})),
        file("k6", "mira", false, "whole.tar.gz", "here", json!({"paths": ["/d/whole.tar.gz"], "unpacked": false})),
        file("k7", "mira", false, "lost.tar.gz", "missing", json!({})),
        file("k8", "mira", true, "sent.tar.gz", "done", json!({}))]);
    d.note("file/received", json!({"from": "mira", "from-name": "mira", "name": "release.tar.gz", "path": "/d/release", "unpacked": true, "left-out": ["a", "b", "c"]}));
    d.sees("3 things in it were left out");
    d.answer("file/recent", list);
    for what in ["✓ unpacked, 3 left out, in /d", "not saved"] {
        d.sees(what);
    }
    (0..3).for_each(|_| d.key(KeyCode::Down, NONE));
    d.key(KeyCode::Enter, NONE);
    d.sees("a.so: it leads out");
    assert!(d.take("file/inside").is_none(), "it is unpacked");
    d.key(KeyCode::Esc, NONE);
    // One that was saved is looked into where it is; what gossip has no more, not at all.
    d.key(KeyCode::Up, NONE);
    d.key(KeyCode::Enter, NONE);
    let (tag, p) = d.take("file/inside").unwrap();
    assert_eq!(p, json!({"path": "/d/whole.tar.gz"}));
    d.go(Event::Reply(tag, Err("it is broken".into())));
    d.sees("Cannot look inside: it is broken");
    d.key(KeyCode::Esc, NONE);
    (0..2).for_each(|_| d.key(KeyCode::Up, NONE));
    d.key(KeyCode::Enter, NONE);
    assert!(d.take("file/inside").is_none());
}

#[test]
fn an_offer_shows_what_is_inside_before_anything_is_saved() {
    let mut d = files();
    let asked = || json!([file("k9", "mira", false, "release.tar.gz", "asked", json!({"offer-id": "f9"}))]);
    let offer = |d: &mut Desk| {
        d.note("file/incoming", json!({"id": "f9", "from": "mira", "from-name": "mira", "name": "release.tar.gz", "size": 38_000_000}));
        d.answer("file/recent", asked());
        d.answer("file/inside", json!({"files": 412, "size": 41_000_000, "programs": 2, "links": 1, "top": "release",
            "first": [{"name": "bin/gossipd", "size": 21_000_000, "program": true, "to": null}, {"name": "lib/current.so", "size": 0, "program": false, "to": "libcore.so"},
                      {"name": "\u{1b}[2Jevil\nname", "size": 1, "program": false, "to": null}]}));
    };
    offer(&mut d);
    for what in ["mira wants to send you something", "412 files, 2 of them programs, 1 link", "bin/gossipd", "21.0 MB, program", "→ libcore.so", "and 409 more", "inside release/", "F3 save and unpack", "F4 decline", "F5 always unpack"] {
        d.sees(what);
    }
    d.key(KeyCode::F(3), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "f9", "accept": true, "unpack": true}));
    // The next one comes right away: the same key, pressed twice, is not for it.
    offer(&mut d);
    d.key(KeyCode::F(3), NONE);
    assert!(d.take("file/respond").is_none());
    d.app.now += 1.0;
    d.key(KeyCode::F(2), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "f9", "accept": true, "unpack": false}));
    d.app.now += 1.0;
    offer(&mut d);
    d.key(KeyCode::F(4), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "f9", "accept": false, "unpack": false}));
    // From now on without asking: for the device, and this one, too.
    d.app.now += 1.0;
    offer(&mut d);
    d.key(KeyCode::F(5), NONE);
    let (tag, p) = d.take("contact/setUnpack").unwrap();
    assert_eq!(p, json!({"id": "mira", "on": true}));
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "f9", "accept": true, "unpack": true}));
    d.go(Event::Reply(tag, Ok(json!({"ok": true}))));
    d.sees("Packages from mira are unpacked without asking");
    // It can wait, too; Enter brings it back.
    d.app.now += 1.0;
    offer(&mut d);
    d.key(KeyCode::Esc, NONE);
    d.misses("wants to send you");
    d.sees("waits for your answer");
    d.key(KeyCode::Enter, NONE);
    d.sees("wants to send you");
}

#[test]
fn one_file_can_be_looked_at_closely() {
    let mut d = files();
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("file/inside").unwrap().1, json!({"id": "t-k3"}));
    for what in ["release.tar.gz → mira", "50%", "of 40.0 MB", "Way", "direct", "Sent by", "you, "] {
        d.sees(what);
    }
    for i in 1..=8 {
        d.app.now += 0.5;
        d.note("transfer/update", json!({"id": "t-k3", "state": "sending", "sent": 20_000_000 + i * 1_000_000, "size": 40_000_000}));
    }
    d.sees("2.0 MB/s, 6 s");
    d.sees("▇");
    d.key(KeyCode::Esc, NONE);
    d.sees("photos");
    // Where it was saved can be opened.
    (0..3).for_each(|_| d.key(KeyCode::Down, NONE));
    d.key(KeyCode::Char('o'), NONE);
    assert_eq!(d.other.pop(), Some(Effect::Show("/home/ann/Downloads/notes.txt".into())));
}

#[test]
fn only_what_can_be_done_to_a_file_is_offered() {
    let mut d = files();
    d.sees("p pause   x stop");
    d.note("transfer/update", json!({"id": "t-k3", "state": "paused", "sent": 20_000_000, "size": 40_000_000}));
    d.sees("p go on   x stop");
    d.key(KeyCode::Enter, NONE);
    d.misses("open where it is");
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Down, NONE); // photos, which mira sends
    (d.misses("p pause"), d.misses("x stop"));
    // An unpacked package has no size, and what is inside is counted once.
    d.note("file/received", json!({"from": "mira", "from-name": "mira", "name": "release.tar.gz", "path": "/d/release"}));
    d.answer("file/recent", json!([file("k5", "mira", false, "release.tar.gz", "here", json!({"paths": ["/d/release"], "unpacked": true, "size": null, "offer-id": "f1"}))]));
    d.key(KeyCode::Enter, NONE);
    d.answer("file/inside", json!({"files": 2, "size": 9, "programs": 0, "links": 1, "top": "release",
        "first": [{"name": "a.so", "size": 0, "program": false, "to": "b.so"}, {"name": "b.so", "size": 9, "program": false, "to": null}]}));
    d.sees("100%");
    d.sees("o open where it is");
    for no in ["0 B", "more", "p pause", "x stop"] {
        d.misses(no);
    }
}

#[test]
fn the_other_side_of_the_page_is_a_click_away() {
    let mut d = files();
    let click = |d: &mut Desk, x| d.go(Event::Mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: 1, modifiers: NONE }));
    click(&mut d, 32);
    d.sees("release.tar.gz");
    click(&mut d, 22);
    d.misses("release.tar.gz");
    click(&mut d, 32);
    d.answer("file/recent", json!([file("k1", "sam/rev", true, "a.txt", "waiting", json!({}))]));
    // Theirs is too old for what goes to agents.
    d.app.people.as_mut().unwrap().iter_mut().filter(|p| p.id == "sam").for_each(|p| p.outdated = true);
    d.sees("starts when sam has updated gossip");
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('k'), CTRL);
    d.enter("files, sent");
    assert!(d.app.files().is_some());
}

/// Pieces travel while something is on its way, and only then.
#[test]
fn files_move_only_while_one_is_on_its_way() {
    let mut d = files();
    (d.app.still, d.app.now) = (false, 60.0);
    d.go(Event::Tick);
    for _ in 0..600 {
        d.app.now += 0.05;
        d.go(Event::Tick);
    }
    let (one, wait) = (d.screen(), d.app.next_frame().unwrap());
    assert!(wait <= 0.1, "{wait}");
    d.app.now += 0.3;
    assert_ne!(one, d.screen());
    d.note("transfer/update", json!({"id": "t-k3", "state": "paused", "sent": 20_000_000, "size": 40_000_000}));
    d.note("transfer/arriving", json!({"key": "k2", "state": "waiting", "so-far": 24_000_000, "size": 40_000_000}));
    for _ in 0..200 {
        d.app.now += 0.05;
        d.go(Event::Tick);
    }
    assert!(d.app.next_frame().is_none_or(|w| w > 0.5), "{:?}", d.app.next_frame());
}

/// Both ways at once: each keeps to its side, so that both can be seen.
#[test]
fn what_goes_and_what_comes_pass_side_by_side() {
    let mut d = files();
    (d.app.still, d.app.now) = (false, 60.0);
    d.go(Event::Tick);
    for _ in 0..40 {
        d.app.now += 0.05;
        d.go(Event::Tick);
        let all = crate::ui::everyone::under_way(&d.app, d.app.everyone.as_ref().unwrap());
        let of = |id: &str| all.iter().filter(|p| p.0 == id).map(|p| p.1).collect::<Vec<_>>();
        // One of ours waits for sam.
        let (out, back) = (of("me"), of("mira"));
        assert_eq!((out.len(), back.len()), (6, 5));
        assert!(out.iter().all(|a| back.iter().all(|b| (a.0 - b.0).abs() >= 2.0 || (a.1 - b.1).abs() >= 2.0)), "{out:?} {back:?}");
    }
}

/// Everybody is in one group at most: joining one may end a limit.
#[test]
fn joining_a_group_says_whom_it_limits_or_frees() {
    let mut d = everyone();
    let groups = json!([{"name": "api", "only": true, "members": ["me/claude", "sam/rev"]}, {"name": "off", "only": false, "members": ["mira"]}]);
    grouped(&mut d, groups);
    let join = |d: &mut Desk, who: &[&str], group: &str| {
        d.app.act(crate::app::Action::Choose(who.iter().map(|w| w.to_string()).collect()));
        d.key(KeyCode::F(7), NONE);
        d.enter(group);
        let (tag, _) = d.take("group/set").unwrap();
        d.go(Event::Reply(tag, Ok(json!([]))));
        let said = d.app.toast.as_ref().map(|t| t.text.clone());
        d.app.toast = None;
        said.unwrap_or_default()
    };
    assert_eq!(join(&mut d, &["me/claude", "sam"], "friends"), "claude can talk to everyone again");
    assert_eq!(join(&mut d, &["me/claude", "sam"], "OFF"), "claude can talk to everyone again");
    assert_eq!(join(&mut d, &["me/bot", "mira"], "api"), "bot now talks only to others in api, and to you");
    assert_eq!(join(&mut d, &["sam/rev", "sam", "me/bot"], "off"), "");
    d.app.act(crate::app::Action::Choose(vec!["me/claude".into()]));
    for (down, end) in [(3, "claude left api, and can talk to everyone again"), (4, "api is broken up; its agents can talk to everyone again")] {
        d.key(KeyCode::F(7), NONE);
        (0..down).for_each(|_| d.key(KeyCode::Down, NONE));
        d.key(KeyCode::Enter, NONE);
        let (tag, _) = d.take("group/set").unwrap();
        d.go(Event::Reply(tag, Ok(json!([]))));
        d.sees(end);
        d.app.act(crate::app::Action::Choose(vec!["me/claude".into()]));
    }
}

fn grouped(d: &mut Desk, groups: Value) {
    d.note("group/changed", json!({}));
    d.answer("group/list", groups);
}

fn api(only: bool) -> Value {
    json!([{"name": "api", "only": only, "members": ["me/claude", "sam/rev"]}])
}

/// With the cursor on `id`.
fn on(d: &mut Desk, id: &str) {
    while d.app.everyone.as_ref().unwrap().at.as_deref() != Some(id) {
        d.key(KeyCode::Right, NONE);
    }
}

#[test]
fn those_who_belong_together_are_put_together() {
    let mut d = everyone();
    d.answer("group/list", json!([]));
    d.key(KeyCode::Char('g'), NONE);
    d.sees("Choose someone first");
    for id in ["me/claude", "sam/rev"] {
        on(&mut d, id);
        d.key(KeyCode::Char(' '), NONE);
    }
    d.key(KeyCode::Char('g'), NONE);
    d.sees("Put claude and sam/rev together");
    d.enter("");
    d.sees("Give the group a name");
    d.enter("api");
    let set = |d: &mut Desk| d.take("group/set").map(|(_, p)| p);
    assert_eq!(set(&mut d), Some(json!({"name": "api", "members": ["me/claude", "sam/rev"]})));
    d.misses("To claude");
    grouped(&mut d, api(false));
    d.sees("╭ api ┄");
    // Its name stands out from the line it is on, and what is behind a menu
    // recedes as a whole.
    let colours = |d: &Desk, what: char| {
        let (buf, _) = d.draw(DARK);
        let row = (0..buf.area.height).find(|y| (0..buf.area.width).any(|x| buf[(x, *y)].symbol() == "╭" && buf[(x + 2, *y)].symbol() == "a")).unwrap();
        let x = (0..buf.area.width).find(|x| buf[(*x, row)].symbol() == "╭" && buf[(*x + 2, row)].symbol() == "a").unwrap();
        if what == 'a' { buf[(x + 2, row)].fg } else { buf[(x, row)].fg }
    };
    assert_ne!(colours(&d, 'a'), colours(&d, '╭'));
    let areas = |d: &Desk| d.app.everyone.as_ref().unwrap().tank.areas.len();
    assert_eq!(areas(&d), 3);
    // By the name of one there is, others join it.
    on(&mut d, "me/bot");
    d.key(KeyCode::Char('g'), NONE);
    d.sees("api");
    d.enter("API");
    assert_eq!(set(&mut d), Some(json!({"name": "api", "members": ["me/claude", "sam/rev", "me/bot"]})));
    // Whoever is in one is asked what to do with it.
    on(&mut d, "me/claude");
    d.key(KeyCode::Char('g'), NONE);
    d.sees("Write to all of them");
    d.key(KeyCode::Enter, NONE);
    d.sees("To claude and sam/rev");
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Esc, NONE);
    let pick = |d: &mut Desk, what: &str| {
        on(d, "me/claude");
        d.key(KeyCode::Char('g'), NONE);
        while !d.screen().lines().any(|l| l.contains('▌') && l.contains(what)) {
            d.key(KeyCode::Down, NONE);
        }
        d.key(KeyCode::Enter, NONE);
    };
    pick(&mut d, "Take claude out");
    assert_eq!(set(&mut d), Some(json!({"name": "api", "members": ["sam/rev"]})));
    pick(&mut d, "Another name");
    d.enter(" two");
    assert_eq!(set(&mut d), Some(json!({"name": "api", "rename": "api two"})));
    pick(&mut d, "Break up");
    assert_eq!(set(&mut d), Some(json!({"name": "api", "members": []})));
    grouped(&mut d, json!([]));
    d.misses("╭ api");
    assert_eq!(areas(&d), 2);
}

#[test]
fn a_group_can_keep_its_agents_among_themselves() {
    let mut d = everyone();
    grouped(&mut d, api(false));
    on(&mut d, "me/claude");
    d.key(KeyCode::Char('g'), NONE);
    d.key(KeyCode::Down, NONE);
    d.sees("Only among themselves");
    d.key(KeyCode::Enter, NONE);
    let (tag, asked) = d.take("group/set").unwrap();
    assert_eq!(asked, json!({"name": "api", "only": true}));
    d.go(Event::Reply(tag, Ok(json!([]))));
    d.sees("claude now talks only to others in api, and to you");
    grouped(&mut d, api(true));
    d.sees("╭ api, only among themselves ─");
    // What didn't get to it isn't a touch, but can be seen.
    let mut held = said("b1", "mira", "me/claude", "psst, claude");
    held["held"] = json!(true);
    d.note("msg/received", held.clone());
    assert!(d.app.everyone.as_ref().unwrap().tank.with("me/claude", d.app.now).is_empty());
    d.sees("held back from claude");
    d.listed(json!([talk("claude", "mira", held.clone())]));
    d.asked.clear();
    d.app.open("claude|mira");
    d.go(Event::Tick);
    d.answer("msg/history", json!([held]));
    d.sees("psst, claude");
    d.sees("Held back: claude talks only to others in its group");
    // Nothing of mine is in this one, so there is nothing to keep.
    d.key(KeyCode::F(6), NONE);
    grouped(&mut d, json!([{"name": "sams", "only": false, "members": ["sam", "sam/rev"]}]));
    on(&mut d, "sam");
    d.key(KeyCode::Char('g'), NONE);
    d.sees("Break up");
    d.misses("Only among themselves");
}

#[test]
fn everyone_can_have_a_label_and_a_colour() {
    let mut d = everyone();
    on(&mut d, "me/bot");
    d.key(KeyCode::Char('l'), NONE);
    d.sees("What do you call bot?");
    d.enter("Builder");
    assert_eq!(d.take("look/set").unwrap().1, json!({"ids": ["me/bot"], "label": "Builder"}));
    for id in ["me/claude", "me/bot"] {
        on(&mut d, id);
        d.key(KeyCode::Char(' '), NONE);
    }
    d.key(KeyCode::Char('c'), NONE);
    for colour in ["Blue", "Teal", "Violet", "Automatic"] {
        d.sees(colour);
    }
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Down, NONE);
    d.key(KeyCode::Enter, NONE);
    let (tag, asked) = d.take("look/set").unwrap();
    let mut ids: Vec<&str> = asked["ids"].as_array().unwrap().iter().map(|i| i.as_str().unwrap()).collect();
    ids.sort();
    assert_eq!((ids, &asked["colour"]), (vec!["me/bot", "me/claude"], &json!("teal")));
    d.go(Event::Reply(tag, Ok(json!({"ok": true}))));
    let mut people = with_agents();
    for p in people.as_array_mut().unwrap() {
        match p["id"].as_str().unwrap() {
            "me/bot" => (p["label"], p["colour"]) = (json!("Builder"), json!("teal")),
            "me/claude" => (p["label"], p["colour"]) = (json!(""), json!("teal")),
            _ => {}
        }
    }
    d.note("contact/changed", json!({"id": "me/bot"}));
    d.answer("contact/list", people);
    assert_eq!((d.app.colour("me/bot"), d.app.colour("me/claude")), (2, 2));
    d.sees("To claude and Builder");
    // Its own name is still known, and finds it.
    d.key(KeyCode::Esc, NONE);
    on(&mut d, "me/bot");
    d.sees("Builder (bot)");
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('k'), CTRL);
    d.enter("bot");
    d.sees("Builder (bot)");
    for name in ["mira", "bot", "mira", "builder"] {
        d.enter(&format!("/to {name}"));
    }
    assert_eq!(d.app.current.as_deref(), Some("me/bot"));
    // Older messages say it as well.
    d.note("msg/received", said("a9", "me/bot", "me/claude", "built"));
    d.listed(json!([talk("bot", "me/claude", said("a9", "me/bot", "me/claude", "built"))]));
    d.asked.clear();
    d.app.open("bot|me/claude");
    d.go(Event::Tick);
    d.answer("msg/history", json!([said("a9", "me/bot", "me/claude", "built")]));
    d.sees("◆ Builder  ");
    d.misses("◆ bot");
    // From here too, and it starts with what it is now.
    d.app.open("me/bot");
    d.key(KeyCode::Char('k'), CTRL);
    d.enter("label");
    assert!(matches!(&d.app.over, Some(Over::Ask { edit, .. }) if edit.text == "Builder"));
    (0..7).for_each(|_| d.key(KeyCode::Backspace, NONE));
    d.enter("");
    assert_eq!(d.take("look/set").unwrap().1["label"], "");
}

/// Whoever drew a loop has the mouse in hand, and is already writing.
#[test]
fn the_mouse_alone_can_arrange_them() {
    let mut d = everyone();
    let click = |d: &mut Desk, at: (u16, u16)| {
        mouse(d, DOWN, at);
        mouse(d, UP, at);
        d.app.now += 1.0;
    };
    let find = |d: &Desk, what: &str| {
        let s = d.screen();
        let (y, line) = s.lines().enumerate().filter(|(_, l)| l.contains(what)).last().unwrap_or_else(|| panic!("no {what} in {s}"));
        (line[..line.find(what).unwrap()].chars().count() as u16, y as u16)
    };
    let at = spot(&d, "me/claude");
    click(&mut d, at);
    assert!(d.app.everyone.as_ref().unwrap().writing);
    let at = find(&d, "F7 group");
    click(&mut d, at);
    d.sees("Put claude together");
    d.enter("api");
    assert_eq!(d.take("group/set").unwrap().1["members"], json!(["me/claude"]));
    grouped(&mut d, api(false));
    let at = find(&d, "╭ api");
    click(&mut d, (at.0 + 3, at.1));
    d.sees("To claude and sam/rev");
    // Letters are part of what is written.
    d.typed("glc");
    d.sees("  glc");
    d.key(KeyCode::F(9), NONE);
    d.sees("Automatic");
}

/// Among many there is hardly ever room for a long line right above them.
#[test]
fn words_go_aside_or_get_shorter_before_they_go_missing() {
    let mut d = everyone();
    let (mut jumps, mut last) = (0, None);
    for (key, from, to) in [("a", "sam/rev", "me/claude"), ("b", "mira", "me/claude"), ("c", "sam", "me/bot"), ("d", "sam/rev", "me/bot")] {
        d.note("msg/received", said(key, from, to, "Two things: rounding is done twice, and the total has no test."));
        let mut seen = 0;
        for _ in 0..24 {
            for _ in 0..3 {
                d.app.now += 0.033;
                d.go(Event::Tick);
            }
            // In the list below it always is.
            let area = ui::tank_area(&d.app).unwrap();
            let screen = d.screen();
            let at = screen.lines().take(area.bottom() as usize).position(|l| l.contains(" Two things"));
            seen += at.is_some() as i32;
            let place = d.app.everyone.as_ref().unwrap().place.get();
            jumps += (at.is_some() && last.replace(place).is_some_and(|l| l != place)) as i32;
        }
        // Half of the time it is there to be read.
        assert!(seen >= 12, "{from} to {to}: seen {seen} of 24 times\n{}", d.screen());
    }
    assert!(jumps <= 12, "{jumps} jumps");
}

#[test]
fn blobs_recede_behind_a_menu_as_a_whole() {
    let mut d = everyone();
    // Names are on patches of colour; these are beside the menu.
    let patches = |d: &Desk| {
        let (buf, _) = d.draw(DARK);
        let beside = (0..buf.area.height).flat_map(|y| (0..20).chain(92..112).map(move |x| (x, y)));
        beside.filter_map(|at| match buf[at].bg { ratatui::style::Color::Rgb(r, g, b) => Some((at, r as u32 + g as u32 + b as u32)), _ => None }).collect::<Vec<_>>()
    };
    let before = patches(&d);
    assert!(before.len() > 3, "{before:?}");
    d.key(KeyCode::Char('k'), CTRL);
    d.app.now += 1.0;
    let after = patches(&d);
    assert_eq!(before.len(), after.len());
    assert!(before.iter().zip(&after).all(|(a, b)| a.0 == b.0 && b.1 < a.1), "{before:?}\n{after:?}");
}

/// Pictures for people: `GOSSIP_PICTURES=<folder> cargo test pictures`.
#[test]
fn pictures() {
    let Ok(folder) = std::env::var("GOSSIP_PICTURES") else { return };
    let save = |d: &Desk, name: &str, theme: Theme| {
        let (buf, cursor) = d.draw(theme);
        let colour = |c: ratatui::style::Color| format!("{c:?}");
        let cells: Vec<Value> = buf.content.iter().map(|c| json!([c.symbol(), colour(c.fg), colour(c.bg), format!("{:?}", c.modifier)])).collect();
        let page = json!({"width": buf.area.width, "cells": cells, "cursor": cursor});
        std::fs::write(format!("{folder}/{name}.json"), page.to_string()).unwrap();
    };
    let dark = Theme::Full { bg: (0x17, 0x18, 0x1b), fg: (0xd9, 0xd8, 0xd3) };
    let light = Theme::Full { bg: (0xff, 0xff, 0xff), fg: (0x20, 0x20, 0x20) };
    let mut d = everyone();
    (d.app.linked, d.app.still, d.app.now) = (true, false, 60.0);
    d.go(Event::Resize(120, 34));
    d.answer("msg/recent", json!([said("r1", "me/claude", "sam/rev", "Could you review the invoice change?"), said("r2", "sam", "me", "Rev has a lot to say today.")]));
    let run = |d: &mut Desk, long: f64| {
        let until = d.app.now + long;
        while d.app.now < until {
            d.app.now += 0.033;
            d.go(Event::Tick);
        }
    };
    run(&mut d, 2.0);
    save(&d, "1-rest", dark);
    d.note("msg/received", said("p1", "sam/rev", "me/claude", "Two things: rounding is done twice, and the total has no test."));
    run(&mut d, 1.2);
    d.note("msg/received", said("p2", "mira", "me", "Lunch?"));
    run(&mut d, 1.3);
    save(&d, "2-talk", dark);
    save(&d, "2-talk-light", light);
    save(&d, "2-talk-basic", Theme::Basic);
    save(&d, "2-talk-mono", Theme::Mono);
    run(&mut d, 20.0);
    let area = ui::tank_area(&d.app).unwrap();
    mouse(&mut d, DOWN, (area.x + 20, area.y + 1));
    for at in [(100, 1), (108, 8), (100, 21), (72, 12), (40, 11), (26, 8)] {
        mouse(&mut d, DRAG, (area.x + at.0, area.y + at.1));
    }
    save(&d, "3-loop", dark);
    mouse(&mut d, UP, (area.x + 26, area.y + 8));
    d.typed("Stop at six today, and write down where you are.");
    run(&mut d, 3.0);
    save(&d, "4-chosen", dark);
    d.key(KeyCode::Enter, NONE);
    for (i, (_, to, body)) in told(&mut d).into_iter().enumerate() {
        d.note("msg/sent", said(&format!("t{i}"), "me", &to, &body));
        d.note("msg/delivered", json!({"key": format!("t{i}"), "from": "me", "to": to}));
    }
    run(&mut d, 1.6);
    save(&d, "5-told", dark);
    d.note("group/changed", json!({}));
    d.go(Event::Reply(Tag::Groups, Ok(json!([
        {"name": "api", "only": true, "members": ["me/claude", "sam/rev"]},
        {"name": "friends", "only": false, "members": ["mira", "sam"]}]))));
    run(&mut d, 14.0);
    save(&d, "7-groups", dark);
    on(&mut d, "me/claude");
    d.key(KeyCode::Char('g'), NONE);
    run(&mut d, 1.0);
    save(&d, "8-menu", dark);
    d.key(KeyCode::Esc, NONE);
    d.key(KeyCode::Char('c'), NONE);
    run(&mut d, 1.0);
    save(&d, "9-colours", dark);
    d.key(KeyCode::Esc, NONE);
    d.go(Event::Resize(80, 24));
    run(&mut d, 14.0);
    save(&d, "6-small", dark);
}
