//! The app as someone meets it: keys and news go in, screens and requests
//! come out.

use gossip_client::serde_json::{json, Value};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::app::{App, Effect, Event, Tag};
use crate::theme::Theme;
use crate::ui;

pub const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
pub const DARK: Theme = Theme::Full { bg: (20, 20, 20), fg: (220, 220, 220) };
const NOON: f64 = 1_798_000_000.0;

pub struct Desk {
    pub app: App,
    /// Requests nobody has looked at yet.
    pub asked: Vec<(Tag, &'static str, Value)>,
    pub other: Vec<Effect>,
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
    pub fn new(contacts: Value) -> Self {
        let mut app = App::new("me".into());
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
        d.to("mira");
        d.answer("msg/history", json!([line("1", "mira", "are you there?", true), line("2", "me", "yes", true)]));
        d
    }

    pub fn go(&mut self, e: Event) {
        for effect in self.app.update(e) {
            match effect {
                Effect::Ask { tag, method, params, .. } => self.asked.push((tag, method, params)),
                e => self.other.push(e),
            }
        }
    }

    pub fn key(&mut self, code: KeyCode, m: KeyModifiers) {
        self.go(Event::Key(KeyEvent::new(code, m)));
    }

    pub fn typed(&mut self, s: &str) {
        s.chars().for_each(|c| self.key(KeyCode::Char(c), NONE));
    }

    pub fn enter(&mut self, s: &str) {
        self.typed(s);
        self.key(KeyCode::Enter, NONE);
    }

    pub fn take(&mut self, method: &str) -> Option<(Tag, Value)> {
        let i = self.asked.iter().position(|(_, m, _)| *m == method)?;
        let (tag, _, params) = self.asked.remove(i);
        Some((tag, params))
    }

    pub fn answer(&mut self, method: &str, v: Value) {
        let (tag, _) = self.take(method).unwrap_or_else(|| panic!("{method} was not asked: {:?}", self.asked));
        let talks = (method == "contact/list").then(|| talks(&v));
        self.go(Event::Reply(tag, Ok(v)));
        if let Some(talks) = talks {
            self.answer("conversation/list", talks);
        }
    }

    /// With this conversation open.
    pub fn to(&mut self, id: &str) {
        self.app.open(id);
        self.go(Event::Tick);
    }

    pub fn note(&mut self, method: &str, v: Value) {
        self.go(Event::Note(method.into(), v));
    }

    fn offer(&mut self, id: &str, from: &str) {
        self.offered(json!([{"key": format!("{from}>me:{id}"), "mine": false, "from": from, "from-name": from, "kind": "file", "body": "photos.zip", "state": "asked", "offer-id": id, "size": 48_000_000, "ts": NOON}]));
    }

    /// Something happened to files, and now they are like this.
    pub fn offered(&mut self, files: Value) {
        self.take("file/recent");
        self.go(Event::Reply(Tag::Files, Ok(json!([]))));
        self.note("file/incoming", json!({}));
        self.answer("file/recent", files);
    }

    pub fn draw(&mut self, theme: Theme) -> (Buffer, Option<(u16, u16)>) {
        let mut buf = Buffer::empty(Rect::new(0, 0, self.app.size.0, self.app.size.1));
        let cursor = ui::draw(&mut self.app, theme, &mut buf);
        (buf, cursor)
    }

    pub fn screen(&mut self) -> String {
        let (buf, _) = self.draw(DARK);
        let rows = buf.content.chunks(buf.area.width.max(1) as usize);
        rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    #[track_caller]
    pub fn sees(&mut self, what: &str) {
        let s = self.screen();
        assert!(s.contains(what), "no {what:?} in:\n{s}");
    }

    #[track_caller]
    pub fn misses(&mut self, what: &str) {
        let s = self.screen();
        assert!(!s.contains(what), "{what:?} in:\n{s}");
    }
}

#[test]
fn a_conversation_has_a_page_of_its_own_and_esc_goes_back() {
    let mut d = Desk::usual();
    for s in ["mira  online", "are you there?", "yes  delivered", "To mira", "Esc back", "Ctrl+K find"] {
        d.sees(s);
    }
    d.misses("sam");
    d.typed("not yet s");
    d.key(KeyCode::Esc, NONE);
    d.sees("Needs you (0)");
    d.sees("People (2)");
    d.misses("are you there?");
    // What was begun is still there.
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.app.current, None, "the cursor was not on her");
    d.to("mira");
    d.sees("not yet s");
}

#[test]
fn a_short_conversation_starts_at_the_top() {
    let mut d = Desk::usual();
    let s = d.screen();
    let rows: Vec<&str> = s.lines().collect();
    assert!(rows[2].is_empty() && !rows[3].trim().is_empty(), "{s}");
    assert!(rows[rows.len() - 4].trim().is_empty(), "nothing is above the line to write on:\n{s}");
}

#[test]
fn a_message_goes_out_and_shows_how_far_it_got() {
    let mut d = Desk::usual();
    d.enter("on my way");
    let (_, params) = d.take("msg/send").unwrap();
    assert_eq!(params, json!({"to": "mira", "body": "on my way"}));
    assert_eq!(d.app.draft().text, "");
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "on my way", "ts": NOON}));
    d.sees("on my way  sending");
    // The daemon tells every client; one that asked meanwhile must not show it twice.
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "on my way", "ts": NOON}));
    assert_eq!(d.screen().matches("on my way").count(), 1);
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "3"}));
    d.sees("on my way  delivered");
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
    d.to("mira");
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
    d.sees("yes  delivered");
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
    d.sees("a file waits for your answer");
    d.key(KeyCode::F(2), NONE);
    assert!(d.take("file/respond").is_none(), "answered a file that was not in view");
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    d.sees("F3 save elsewhere");
}

#[test]
fn losing_the_daemon_is_said_and_costs_no_words() {
    let mut d = Desk::usual();
    d.typed("half a tho");
    d.go(Event::Lost);
    d.sees("not connected, trying again");
    d.sees("mira  offline");
    d.enter("ught");
    assert!(d.take("msg/send").is_none());
    assert_eq!(d.app.draft().text, "half a thought");
    d.go(Event::Linked);
    d.misses("not connected");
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
    d.sees(top.trim());
    d.misses("brand new");
    d.key(KeyCode::End, CTRL);
    d.sees("brand new");
}

#[test]
fn tab_goes_to_what_is_new_and_drafts_stay_with_their_person() {
    let mut d = Desk::usual();
    d.typed("for mira");
    d.note("msg/received", json!({"id": "9", "from": "sam", "kind": "chat", "body": "hey", "ts": NOON}));
    d.answer("contact/list", json!([contact("mira", true, 0, 5.0), contact("sam", true, 2, NOON)]));
    d.sees("sam wrote to you");
    d.key(KeyCode::Tab, NONE);
    assert_eq!(d.app.current.as_deref(), Some("sam"));
    assert_eq!(d.app.draft().text, "");
    d.to("mira");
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
    d.typed("/sta");
    d.sees("who, what was said, and files");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.app.current, None, "/sta + Enter runs /status");
    d.to("mira");
    assert_eq!(d.app.draft().text, "");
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
    d.sees("Nobody is here yet");
    d.typed("ct");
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
    d.sees("Send mira which file or folder?");
    d.key(KeyCode::Esc, NONE);
    assert_eq!(d.app.draft().text, path);
    d.key(KeyCode::Char('u'), CTRL);
    d.go(Event::Paste(path.clone()));
    d.key(KeyCode::Char('c'), CTRL);
    assert_eq!(d.app.draft().text, path);
    d.key(KeyCode::Char('u'), CTRL);
    d.go(Event::Paste(path.clone()));
    d.key(KeyCode::Enter, NONE);
    // Nothing goes before it was said what goes to whom.
    assert!(d.take("blob/send").is_none());
    d.sees("to mira");
    d.key(KeyCode::Enter, NONE);
    assert_eq!(d.take("blob/send").unwrap().1, json!({"to": "mira", "path": path}));
}

#[test]
fn a_file_that_did_not_get_there_never_looks_delivered() {
    let mut d = Desk::usual();
    let mut sent = json!({"id": "7", "from": "me", "kind": "file", "body": "build.tar", "ts": NOON, "delivered": false});
    d.note("msg/sent", json!({"id": "7", "to": "mira", "kind": "file", "body": "build.tar", "ts": NOON}));
    d.sees("file  build.tar  sending");
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("file  build.tar  sending");
    d.asked.clear();
    d.note("transfer/failed", json!({"transfer-id": "t", "to": "mira", "name": "build.tar", "error": "mira declined it"}));
    sent["failed"] = json!("mira declined it");
    d.answer("msg/history", json!([sent]));
    d.sees("file  build.tar  mira declined it");
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("file  build.tar  mira declined it");
    d.note("transfer/update", json!({"id": "t2", "to": "mira", "to-name": "mira", "name": "build.tar", "size": 5, "sent": 5, "state": "done"}));
    sent["failed"] = json!(null);
    sent["delivered"] = json!(true);
    d.answer("msg/history", json!([sent]));
    d.sees("file  build.tar  delivered");
    // The word that it was announced can come after the file.
    d.note("msg/delivered", json!({"to": "mira", "msg-id": "7"}));
    d.sees("file  build.tar  delivered");
}

#[test]
fn nothing_a_contact_chose_is_drawn_as_a_command() {
    let mut d = Desk::usual();
    let evil = "\x1b[2J\x1b]52;c;AAAA\x07\r\u{202e}evil";
    let clean = |v| crate::text::clean_value(v);
    d.note("msg/received", clean(json!({"id": "9", "from": "mira", "kind": "chat", "body": evil, "ts": f64::MAX})));
    d.offered(clean(json!([{"key": "k", "offer-id": "o", "from": "mira", "from-name": evil, "body": evil, "size": u64::MAX, "state": "asked", "ts": NOON}, {}, null])));
    let mut c = contact("mira", true, 1, -1e300);
    c["name"] = json!(evil);
    d.answer("contact/list", clean(json!([c, {}, null])));
    for page in ["mira", ""] {
        d.app.current = Some(page.to_string()).filter(|p| !p.is_empty());
        d.sees("evil");
        let (buf, _) = d.draw(DARK);
        for cell in &buf.content {
            assert!(!cell.symbol().chars().any(|c| c.is_control() || c == '\u{202e}'), "{:?}", cell.symbol());
        }
    }
}

#[test]
fn every_screen_fits_every_window() {
    let mut d = Desk::new(json!([contact("👩‍👩‍👧‍👦 日本語のとても長い名前です、本当に長い", true, 120, NOON), contact("b", false, 0, 1.0), contact("c", true, 1, 2.0)]));
    let id = "👩‍👩‍👧‍👦 日本語のとても長い名前です、本当に長い";
    let odd = "日本語のとても長い名前です、本当に長い (3 files)";
    d.to(id);
    d.answer("msg/history", json!([line("1", id, "日本語のテキスト 👍🏽👍🏽👍🏽 é\n\n\tindented", true), line("2", "me", "ok 👩‍👩‍👧‍👦", false)]));
    let file = |key: &str, from: &str, to: &str, name: &str, state: &str, size: u64| json!({"key": key, "mine": from == "me", "from": from, "to": to, "body": name, "state": state, "size": size, "so-far": 9, "ts": NOON, "offer-id": key, "paths": [format!("/srv/{name}")]});
    d.offered(json!([file("k1", id, "me", odd, "asked", 3), file("k2", "b", "me", "x.tar.gz", "asked", 0), file("k3", "me", "b", odd, "sending", 0), file("k4", "nobody", "me", "", "no such state", 1 << 60), file("k5", id, "me", "名前.png", "here", 5)]));
    d.app.say("a toast that goes on for a good while so that it has to wrap somewhere");
    let draft = "日本語 text\nand more ".repeat(6);
    type Prepare = fn(&mut Desk);
    let screens: [Prepare; 18] = [
        |_| {},
        |d| d.key(KeyCode::Char('k'), CTRL),
        |d| d.key(KeyCode::Char('o'), CTRL),
        |d| d.key(KeyCode::Char('n'), CTRL),
        |d| d.key(KeyCode::Char('t'), CTRL),
        |d| d.key(KeyCode::F(1), NONE),
        |d| d.typed("/"),
        |d| {
            d.key(KeyCode::Char('c'), CTRL);
            d.app.current = None;
            d.app.people = Some(Vec::new());
        },
        |d| {
            d.note("contact/changed", json!({}));
            d.go(Event::Reply(Tag::People, Ok(with_agents())));
            d.go(Event::Reply(Tag::Labels, Ok(json!({"labels": [{"name": "日本語のとても長い", "colour": "pink"}, {"name": "b", "colour": "no such"}], "on": {"me/claude": ["日本語のとても長い", "b"], "k5": ["日本語のとても長い", "b"]}}))));
            d.go(Event::Reply(Tag::Groups, Ok(json!([{"name": "日本語のとても長い名前です、本当に長い", "only": true, "members": ["me/claude", "sam"]}, {"name": "b", "only": false, "members": ["me/bot"]}]))));
            d.note("msg/received", said("e1", "sam/rev", "me/claude", "日本語のテキスト 👍🏽👍🏽👍🏽 é\n\n\tindented"));
        },
        // Everything open that can be.
        |d| {
            d.app.paper = Some([1, 2, 3]);
            for _ in 0..200 {
                let lines = d.app.steady();
                if lines[d.app.row()].open == Some(false) {
                    d.key(KeyCode::Tab, NONE);
                }
                d.key(KeyCode::Down, NONE);
            }
            d.go(Event::Reply(Tag::Inside("k2".into()), Ok(json!({"files": 1, "first": [{"name": "日本語".repeat(40), "size": 1}]}))));
            let pixels = data_encoding::BASE64.encode(&[200; 48 * 31 * 3]);
            d.go(Event::Reply(Tag::Picture("k5".into()), Ok(json!({"width": 48, "height": 31, "of": [96, 62], "data": pixels}))));
        },
        |d| d.typed("s"),
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.app.start_form(vec!["/tmp".into()], vec!["sam".into(), "mira".into()]);
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.go(Event::Paste(String::new()));
            d.key(KeyCode::Home, NONE);
            d.typed("nnnl");
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.typed("M");
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.typed(",");
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.typed("/sa");
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.typed("r");
        },
        |d| {
            d.key(KeyCode::Esc, NONE);
            d.typed("ma");
        },
    ];
    for (i, prepare) in screens.iter().enumerate() {
        prepare(&mut d);
        if i == 0 {
            d.go(Event::Paste(draft.clone()));
        }
        // Around every size where the layout changes.
        for w in [0, 1, 2, 3, 6, 11, 20, 33, 47, 48, 71, 72, 73, 200] {
            for h in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 13, 15, 16, 18, 23, 24, 80] {
                d.go(Event::Resize(w, h));
                // Colours don't change where things are.
                let (_, cursor) = d.draw([DARK, Theme::Basic, Theme::Mono][(w + h) as usize % 3]);
                if let Some((x, y)) = cursor {
                    assert!(x < w && y < h, "cursor {x},{y} outside {w}x{h} on screen {i}");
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

/// Nothing moves by itself. Only words that go, and time that runs out, are
/// drawn again.
#[test]
fn it_rests_when_nothing_happens() {
    let mut d = Desk::usual();
    d.go(Event::Tick);
    assert_eq!(d.app.next_frame(), None);
    d.note("msg/received", json!({"id": "9", "from": "mira", "kind": "chat", "body": "hi", "ts": NOON}));
    d.note("msg/sent", json!({"id": "3", "to": "mira", "kind": "chat", "body": "x", "ts": NOON}));
    assert_eq!(d.app.next_frame(), None);
    d.app.say("bye");
    assert!(d.app.next_frame().unwrap() > 1.0);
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
    d.to("claude|sam/rev");
    assert_eq!(d.take("file/list").unwrap().1, json!({"peer-id": "sam/rev", "as": "claude"}));
    let (tag, asked) = d.take("msg/history").unwrap();
    assert_eq!((&asked["peer-id"], &asked["as"]), (&json!("sam/rev"), &json!("claude")));
    d.go(Event::Reply(tag, Ok(msgs)));
    d
}

#[test]
fn what_two_others_say_has_a_page_of_its_own() {
    let mut first = said("a1", "me/claude", "sam/rev", "is it ready?");
    first["delivered"] = json!(true);
    let mut d = listening(json!([first]));
    d.sees("claude and sam/rev  running; running");
    // What goes between them joins in; nothing of it counts as unread or as
    // said by me.
    d.note("msg/received", said("a2", "sam/rev", "me/claude", "nearly"));
    d.sees("nearly");
    d.note("msg/sent", said("a3", "me/claude", "sam/rev", "thanks"));
    d.sees("thanks  sending");
    d.note("msg/delivered", json!({"msg-id": "a3", "key": "a3", "from": "me/claude", "to": "sam/rev"}));
    d.sees("thanks  delivered");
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
    d.enter("don't do that");
    assert_eq!(d.take("msg/send").unwrap().1, json!({"to": "me/claude", "body": "don't do that"}));
    // The answer will be in the conversation with it.
    assert_eq!(d.app.current.as_deref(), Some("me/claude"));
    d.answer("msg/history", json!([]));
    for method in ["msg/sent", "msg/received"] {
        d.note(method, said("a5", "me", "me/claude", "don't do that"));
    }
    d.sees("You  ");
    d.sees("don't do that  delivered");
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
    assert_eq!(d.screen().matches("your turn").count(), 1);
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
    d.sees("claude and zoe");
    d.sees("no contact any more");
    d.sees("To claude");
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
    d.sees("  Two ways:");
    d.misses("**");
    d.sees("│     cargo test");
    // The keys come back once the word about it is gone.
    d.misses("Ctrl+Y");
    d.app.toast = None;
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
    d.to("me/claude");
    d.key(KeyCode::F(5), NONE);
    d.sees("Nobody but you may give claude work");
    trusts(&mut d, json!([grant("claude", "mira", 7200.0)]));
    d.sees("mira may give claude work for 2 h");
    d.key(KeyCode::F(5), NONE);
    d.key(KeyCode::Enter, NONE);
    d.sees("End it now");
    d.key(KeyCode::Esc, NONE);
    d.to("sam");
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
}

/// It lists no conversations, but everyone can still be written to.
#[test]
fn an_older_gossipd_still_lists_people() {
    let mut app = App::new("me".into());
    (app.clock, app.size) = (NOON, (112, 32));
    let mut d = Desk { app, asked: Vec::new(), other: Vec::new() };
    d.go(Event::Linked);
    let (tag, _) = d.take("contact/list").unwrap();
    d.go(Event::Reply(tag, Ok(json!([contact("mira", true, 0, NOON)]))));
    let (tag, _) = d.take("conversation/list").unwrap();
    d.go(Event::Reply(tag, Err("unknown method conversation/list".into())));
    d.go(Event::Reply(Tag::Labels, Err("unknown method label/list".into())));
    d.misses("unknown method");
    d.sees("mira");
}

/// Ids are numbered per pair of accounts, so an agent's page has many alike.
#[test]
fn messages_with_the_same_number_are_all_shown() {
    let mut d = Desk::new(with_agents());
    d.to("claude|sam/rev");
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
    d.to("claude|sam/rev");
    let mut held = said("a1", "me/claude", "sam/rev", "hello");
    held["delivered"] = json!(false);
    d.answer("msg/history", json!([held]));
    d.sees("hello  waits until sam updates gossip");
    d.to("sam");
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
    d.sees("waits for sam/rev");
    let mut list = with_agents();
    list[3]["doing"] = json!({"state": "waiting", "with": "me"});
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", list);
    d.sees("waits for you");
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
    d.sees("not listening");
    d.to("me/claude");
    let tag = std::iter::from_fn(|| d.take("msg/history")).filter(|(_, p)| p["peer-id"] == "me/claude").last().unwrap().0;
    let mine = |key: &str, body: &str| said(key, "me", "me/claude", body);
    d.go(Event::Reply(tag, Ok(json!([mine("m3", "hello"), mine("m4", "the endpoint"), mine("m5", "and the codes")]))));
    d.sees("claude  not listening");
    d.sees("sees messages only when you use it  ·  the api");
    d.sees("the endpoint  not read yet");
    d.sees("and the codes  not read yet");
    d.misses("hello  not");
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
    d.sees("claude  listening");
    d.sees("messages wake it  ·  the api");
    d.sees(&format!("and the codes  read {}", crate::plain::hhmm(ts)));
    for gone in ["not read", "hasn't read", "Nothing tells", "F8", "delivered"] {
        d.misses(gone);
    }
    // Not today: a time alone would say so.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 0, 5, ts - 2.0 * 86400.0));
    d.sees(&format!("and the codes  read {}", crate::ui::when(ts - 2.0 * 86400.0, ts)));
    d.misses(&crate::plain::hhmm(ts));
    // From before it said what it reads: an older version said so of what the
    // agent never got to see.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 0, 5, 0.0));
    d.sees("and the codes  delivered");
    d.misses("codes  read");
    // It is told, and will get to them.
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", people(json!(true), 2, 3, ts));
    d.sees("not read yet");
    for not in ["Nothing tells", "F8"] {
        d.misses(not);
    }
    // One that isn't there at all.
    let mut list = people(json!(false), 2, 3, 0.0);
    list[3]["online"] = json!(false);
    d.note("contact/changed", json!({"id": "me/claude"}));
    d.answer("contact/list", list);
    d.sees("claude  offline");
    d.sees("not read yet");
    d.misses("F8");
    d.key(KeyCode::Esc, NONE);
    d.sees("2 it hasn't read");
}

#[test]
fn a_file_for_an_agent_waits_on_its_page() {
    let mut d = Desk::new(with_agents());
    d.to("mira");
    d.offered(json!([{"key": "k", "offer-id": "o1", "from": "sam/rev", "from-name": "sam/rev", "to": "me/claude", "body": "plan.txt", "size": 5, "state": "asked", "ts": NOON}]));
    d.sees("a file waits for your answer");
    d.key(KeyCode::Tab, NONE);
    assert_eq!(d.app.current.as_deref(), Some("claude|sam/rev"));
    d.sees("sam/rev offers plan.txt, 5 B for claude");
    d.key(KeyCode::F(2), NONE);
    assert_eq!(d.take("file/respond").unwrap().1, json!({"id": "o1", "accept": true}));
}

#[test]
fn agents_are_managed_as_agents() {
    let mut d = Desk::new(with_agents());
    d.to("me/claude");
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
