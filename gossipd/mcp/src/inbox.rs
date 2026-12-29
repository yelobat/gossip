//! Unread messages received since this harness started.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

/// Longest message text handed to the session (bytes). A contact can send
/// up to 64 MiB; the rest stays in `history`.
pub const MAX_TEXT: usize = 16 * 1024;

/// Most unread entries kept; the oldest go first. A session may never read its
/// inbox, and a chatty contact shouldn't grow it forever.
pub const MAX_ENTRIES: usize = 1000;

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
    /// Its number among what this contact wrote; only chat messages have one.
    pub fn seq(&self) -> Option<u64> {
        crate::seen::seq_of(self.msg_id.as_deref()?.rsplit('/').next()?)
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
    /// How many ever came, and how often waiting was called off.
    came: u64,
    stops: u64,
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

    /// All unread (optionally only `from_id`), oldest first; they are read then.
    pub fn take_unread(&self, from_id: Option<&str>) -> Vec<Entry> {
        let mut s = self.state.lock().unwrap();
        let (taken, left) = std::mem::take(&mut s.entries).into_iter().partition(|e| is_from(e, from_id));
        s.entries = left;
        self.changed.notify_all();
        taken
    }

    /// Oldest unread matching `from_id`, waiting up to `timeout`; it is read
    /// then. `None` also if `stop_waits` was called meanwhile.
    pub fn wait(&self, timeout: Duration, from_id: Option<&str>) -> Option<Entry> {
        let s = self.state.lock().unwrap();
        let stops = s.stops;
        let nothing = |s: &mut State| s.stops == stops && !s.entries.iter().any(|e| is_from(e, from_id));
        let (mut s, _) = self.changed.wait_timeout_while(s, timeout, nothing).unwrap();
        if s.stops != stops {
            return None;
        }
        let at = s.entries.iter().position(|e| is_from(e, from_id))?;
        self.changed.notify_all();
        Some(s.entries.remove(at))
    }

    /// Whoever called `wait` no longer looks at the answer.
    pub fn stop_waits(&self) {
        self.state.lock().unwrap().stops += 1;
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

    fn e(id: &str, text: &str) -> Entry {
        Entry { msg_id: None, from: id.into(), from_id: id.into(), text: text.into(), ts: 0.0, files: vec![], trusted: false, kind: None }
    }

    #[test]
    fn take_unread_marks_read() {
        let i = Inbox::new();
        i.push(e("a", "1"));
        i.push(e("b", "2"));
        assert_eq!(i.take_unread(None).len(), 2);
        assert!(i.take_unread(None).is_empty());
    }

    #[test]
    fn take_unread_filters_sender() {
        let i = Inbox::new();
        i.push(e("a", "1"));
        i.push(e("b", "2"));
        assert_eq!(i.take_unread(Some("b"))[0].text, "2");
        assert_eq!(i.take_unread(None)[0].text, "1");
    }

    #[test]
    fn wait_returns_existing_immediately() {
        let i = Inbox::new();
        i.push(e("a", "1"));
        assert_eq!(i.wait(Duration::from_secs(5), None).unwrap().text, "1");
    }

    #[test]
    fn wait_wakes_on_push_from_other_thread() {
        let i = Arc::new(Inbox::new());
        let j = i.clone();
        let t = std::thread::spawn(move || j.wait(Duration::from_secs(5), Some("b")));
        std::thread::sleep(Duration::from_millis(100));
        i.push(e("a", "ignored"));
        i.push(e("b", "hit"));
        assert_eq!(t.join().unwrap().unwrap().text, "hit");
        assert_eq!(i.take_unread(None)[0].text, "ignored");
    }

    #[test]
    fn wait_times_out() {
        let i = Inbox::new();
        let t0 = Instant::now();
        assert!(i.wait(Duration::from_millis(200), None).is_none());
        assert!(t0.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn read_entries_are_dropped() {
        let i = Inbox::new();
        i.push(e("a", "1"));
        i.push(e("b", "2"));
        i.take_unread(Some("a"));
        assert_eq!(i.unread(None), 1);
        i.wait(Duration::from_millis(10), None);
        assert_eq!(i.unread(None), 0);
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
        assert_eq!(i.take_unread(None)[0].text, "10");
    }

    #[test]
    fn a_wait_that_was_called_off_takes_nothing() {
        let i = Arc::new(Inbox::new());
        let j = i.clone();
        let t = std::thread::spawn(move || j.wait(Duration::from_secs(20), None));
        std::thread::sleep(Duration::from_millis(100));
        i.stop_waits();
        i.push(e("a", "1"));
        assert_eq!(t.join().unwrap(), None);
        assert_eq!(i.wait(Duration::ZERO, None).unwrap().text, "1", "one that begins later isn't");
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
        i.take_unread(None);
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
