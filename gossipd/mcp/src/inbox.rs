//! What this session has not read yet.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

/// Longest message text handed to the session (bytes). A contact can send
/// up to 64 MiB; the rest stays in `history`.
pub const MAX_TEXT: usize = 16 * 1024;

/// Most unread entries kept; the oldest go first. A session may never read its
/// inbox, and a chatty contact shouldn't grow it forever.
pub const MAX_ENTRIES: usize = 1000;

/// Most that is handed out at once (bytes of JSON). It counts as read then,
/// and Claude Code cuts what is much longer.
const MAX_REPLY: usize = 48 * 1024;

/// A message: who wrote it, and its number among what they wrote to us.
pub type Mark = (String, u64);

/// Daemon message ids are `m<seq>`, numbered per sender and recipient.
pub fn seq_of(msg_id: &str) -> Option<u64> {
    msg_id.strip_prefix('m')?.parse().ok()
}

pub fn cap(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated: {} bytes in total; use the history tool for all of it]", &text[..end], text.len())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Chat messages only.
    pub msg_id: Option<String>,
    /// Contact name.
    pub from: String,
    pub from_id: String,
    pub text: String,
    pub ts: f64,
    /// Saved paths; empty for chat.
    pub files: Vec<String>,
    /// From a contact the local user has authorised to give work.
    pub trusted: bool,
    /// For notes from gossip itself (`transfer_failed`, `trust_ended`), and
    /// about a contact's file (`file_offered`).
    pub kind: Option<String>,
}

impl Entry {
    /// Only chat messages have one.
    pub fn mark(&self) -> Option<Mark> {
        let (from, id) = self.msg_id.as_deref()?.rsplit_once('/')?;
        Some((from.into(), seq_of(id)?))
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({"from": self.from, "from_id": self.from_id, "text": self.text, "ts": self.ts});
        if let Some(id) = &self.msg_id {
            v["msg_id"] = json!(id);
        }
        if !self.files.is_empty() {
            v["files"] = json!(self.files);
        }
        if self.kind.is_some() {
            v["kind"] = json!(self.kind);
        }
        // Not said of what gossip itself has to say.
        if self.kind.is_none() || !self.from_id.is_empty() {
            v["trusted"] = json!(self.trusted);
        }
        v
    }
}

#[derive(Default)]
struct State {
    /// Unread, oldest first.
    entries: Vec<Entry>,
    /// How many ever came.
    came: u64,
}

#[derive(Default)]
pub struct Inbox {
    state: Mutex<State>,
    changed: Condvar,
}

fn is_from(e: &Entry, from_id: Option<&str>) -> bool {
    from_id.is_none_or(|f| e.from_id == f)
}

impl Inbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, e: Entry) {
        let mut s = self.state.lock().unwrap();
        s.entries.push(e);
        s.came += 1;
        let extra = s.entries.len().saturating_sub(MAX_ENTRIES);
        s.entries.drain(..extra);
        self.changed.notify_all();
    }

    /// How many are unread (of `from_id` only, if given).
    pub fn unread(&self, from_id: Option<&str>) -> usize {
        self.state.lock().unwrap().entries.iter().filter(|e| is_from(e, from_id)).count()
    }

    /// Drop the messages that are none of `unread`, and say which.
    pub fn keep(&self, unread: &HashSet<Mark>) -> Vec<Mark> {
        let mut s = self.state.lock().unwrap();
        let (left, gone): (Vec<_>, Vec<_>) =
            std::mem::take(&mut s.entries).into_iter().partition(|e| e.mark().is_none_or(|m| unread.contains(&m)));
        s.entries = left;
        self.changed.notify_all();
        gone.iter().filter_map(Entry::mark).collect()
    }

    /// The oldest unread (of `from_id` only, if given), at most `most` and as
    /// many as fit in one answer. Nothing for a call that was `cancelled`.
    pub fn take(&self, from_id: Option<&str>, most: usize, cancelled: &AtomicBool) -> Vec<Entry> {
        let mut s = self.state.lock().unwrap();
        let (mut taken, mut size, mut at) = (vec![], 0, 0);
        while !cancelled.load(Ordering::SeqCst) && taken.len() < most && at < s.entries.len() {
            if !is_from(&s.entries[at], from_id) {
                at += 1;
                continue;
            }
            size += s.entries[at].to_json().to_string().len();
            if size > MAX_REPLY && !taken.is_empty() {
                break;
            }
            taken.push(s.entries.remove(at));
        }
        self.changed.notify_all();
        taken
    }

    /// Blocks until something is unread (from `from_id`), for `timeout` at
    /// most. False if nothing is, or if the call was `cancelled` (see `wake`).
    pub fn wait(&self, timeout: Duration, from_id: Option<&str>, cancelled: &AtomicBool) -> bool {
        let off = || cancelled.load(Ordering::SeqCst);
        let nothing = |s: &State| !s.entries.iter().any(|e| is_from(e, from_id));
        let s = self.state.lock().unwrap();
        let (s, _) = self.changed.wait_timeout_while(s, timeout, |s| !off() && nothing(s)).unwrap();
        !off() && !nothing(&s)
    }

    /// Some call was cancelled: whoever waits looks whether it was theirs.
    pub fn wake(&self) {
        let _state = self.state.lock().unwrap();
        self.changed.notify_all();
    }

    /// Blocks until something is unread and more than `after` have come.
    pub fn news(&self, after: u64) {
        let s = self.state.lock().unwrap();
        drop(self.changed.wait_while(s, |s| s.came <= after || s.entries.is_empty()).unwrap());
    }

    /// How many ever came, and how many of them are unread.
    pub fn count(&self) -> (u64, usize) {
        let s = self.state.lock().unwrap();
        (s.came, s.entries.len())
    }

    /// Blocks until all is read, or for `limit`.
    pub fn all_read(&self, limit: Duration) {
        let s = self.state.lock().unwrap();
        drop(self.changed.wait_timeout_while(s, limit, |s| !s.entries.is_empty()).unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    static GO: AtomicBool = AtomicBool::new(false);

    fn e(id: &str, text: &str) -> Entry {
        Entry { msg_id: None, from: id.into(), from_id: id.into(), text: text.into(), ts: 0.0, files: vec![], trusted: false, kind: None }
    }

    fn take(i: &Inbox, from: Option<&str>) -> Vec<String> {
        i.take(from, usize::MAX, &GO).into_iter().map(|e| e.text).collect()
    }

    fn inbox(all: &[(&str, &str)]) -> Arc<Inbox> {
        let i = Inbox::new();
        all.iter().for_each(|(id, text)| i.push(e(id, text)));
        Arc::new(i)
    }

    #[test]
    fn what_is_taken_is_read() {
        let i = inbox(&[("a", "1"), ("b", "2"), ("a", "3"), ("a", "4")]);
        assert_eq!(take(&i, Some("b")), ["2"]);
        assert_eq!(i.take(None, 1, &GO)[0].text, "1");
        assert_eq!(i.unread(None), 2);
        assert_eq!(take(&i, None), ["3", "4"]);
        assert_eq!((take(&i, None).len(), i.unread(None)), (0, 0));
    }

    #[test]
    fn no_more_is_taken_than_fits_in_an_answer() {
        let long = "x".repeat(MAX_REPLY / 2 - 200);
        let i = inbox(&[("a", &long), ("b", &long), ("a", &long), ("a", "short"), ("a", &"\u{1}".repeat(MAX_REPLY))]);
        assert_eq!(take(&i, None).len(), 2);
        assert_eq!(take(&i, None), [long.as_str(), "short"], "in order, so what comes later waits too");
        assert_eq!(take(&i, None).len(), 1, "at least one, however long");
    }

    #[test]
    fn what_is_not_unread_any_more_goes() {
        let i = Inbox::new();
        for id in ["gsp1-a/m1", "gsp1-a/bot/m1", "gsp1-a/m2"] {
            i.push(Entry { msg_id: Some(id.into()), ..e("a", id) });
        }
        i.push(e("", "a note"));
        let gone = i.keep(&HashSet::from([("gsp1-a/bot".to_string(), 1), ("gsp1-a".to_string(), 2)]));
        assert_eq!(gone, [("gsp1-a".to_string(), 1)]);
        assert_eq!(take(&i, None), ["gsp1-a/bot/m1", "gsp1-a/m2", "a note"]);
    }

    #[test]
    fn wait_ends_when_something_comes_or_the_time_is_over() {
        let i = inbox(&[("a", "1")]);
        assert!(i.wait(Duration::from_secs(5), None, &GO));
        let j = i.clone();
        let t = std::thread::spawn(move || j.wait(Duration::from_secs(5), Some("b"), &GO));
        std::thread::sleep(Duration::from_millis(100));
        i.push(e("a", "ignored"));
        assert!(!t.is_finished());
        i.push(e("b", "hit"));
        assert!(t.join().unwrap());
        let t0 = Instant::now();
        assert!(!i.wait(Duration::from_millis(200), Some("c"), &GO));
        assert!(t0.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn a_cancelled_call_takes_nothing() {
        let i = inbox(&[]);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (j, c) = (i.clone(), cancelled.clone());
        let t = std::thread::spawn(move || (j.wait(Duration::from_secs(20), None, &c), j.take(None, 1, &c)));
        std::thread::sleep(Duration::from_millis(100));
        cancelled.store(true, Ordering::SeqCst);
        i.wake();
        assert_eq!(t.join().unwrap(), (false, vec![]));
        i.push(e("a", "1"));
        assert!(!i.wait(Duration::from_secs(20), None, &cancelled), "also when it was before it began");
        assert!(i.take(None, 1, &cancelled).is_empty());
        assert!(i.wait(Duration::ZERO, None, &GO), "others aren't");
    }

    #[test]
    fn numbers_of_messages() {
        assert_eq!((seq_of("m0007"), seq_of("m12345"), seq_of("x1")), (Some(7), Some(12345), None));
    }

    #[test]
    fn cap_truncates_long_text_on_a_char_boundary() {
        let long = "é".repeat(MAX_TEXT); // 2 bytes each
        let c = cap(&long);
        assert!(c.len() < MAX_TEXT + 200, "{}", c.len());
        assert!(c.contains("truncated"), "{c}");
        assert_eq!(cap("short"), "short");
    }

    #[test]
    fn unread_backlog_is_capped_dropping_the_oldest() {
        let i = Inbox::new();
        for n in 0..MAX_ENTRIES + 10 {
            i.push(e("a", &n.to_string()));
        }
        assert_eq!(i.unread(None), MAX_ENTRIES);
        assert_eq!(take(&i, None)[0], "10");
    }

    #[test]
    fn news_is_what_came_after_and_is_unread() {
        let i = Arc::new(Inbox::new());
        i.push(e("a", "1"));
        i.news(0);
        assert_eq!(i.count(), (1, 1));
        let j = i.clone();
        let t = std::thread::spawn(move || {
            j.news(1);
            j.count()
        });
        take(&i, None);
        i.all_read(Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!t.is_finished());
        i.push(e("a", "2"));
        assert_eq!(t.join().unwrap(), (2, 1));
    }

    #[test]
    fn json_shape() {
        assert_eq!(e("a", "hi").to_json(), json!({"from":"a","from_id":"a","text":"hi","ts":0.0,"trusted":false}));
    }
}
