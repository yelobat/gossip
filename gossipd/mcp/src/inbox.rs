//! Messages received since this harness started, with read state.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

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
    /// Already shown to the session as a channel event.
    pub pushed: bool,
}

impl Entry {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"from": self.from, "from_id": self.from_id, "text": self.text,
                           "ts": self.ts, "pushed": self.pushed});
        if let Some(id) = &self.msg_id {
            v["msg_id"] = json!(id);
        }
        if !self.files.is_empty() {
            v["files"] = json!(self.files);
        }
        v
    }
}

#[derive(Default)]
pub struct Inbox {
    entries: Mutex<Vec<(Entry, bool)>>,
    arrived: Condvar,
}

impl Inbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, e: Entry) {
        self.entries.lock().unwrap().push((e, false));
        self.arrived.notify_all();
    }

    /// All unread (optionally only `from_id`), oldest first; marks them read.
    pub fn take_unread(&self, from_id: Option<&str>) -> Vec<Entry> {
        let mut all = self.entries.lock().unwrap();
        all.iter_mut()
            .filter(|(e, read)| !read && from_id.is_none_or(|f| e.from_id == f))
            .map(|(e, read)| {
                *read = true;
                e.clone()
            })
            .collect()
    }

    /// Oldest unread matching `from_id`, waiting up to `timeout`; marks it read.
    pub fn wait(&self, timeout: Duration, from_id: Option<&str>) -> Option<Entry> {
        let deadline = Instant::now() + timeout;
        let mut all = self.entries.lock().unwrap();
        loop {
            if let Some((e, read)) = all
                .iter_mut()
                .find(|(e, read)| !read && from_id.is_none_or(|f| e.from_id == f))
            {
                *read = true;
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            all = self.arrived.wait_timeout(all, left).unwrap().0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn e(id: &str, text: &str) -> Entry {
        Entry { msg_id: None, from: id.into(), from_id: id.into(), text: text.into(), ts: 0.0, files: vec![], pushed: false }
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
    fn json_shape() {
        let mut x = e("a", "hi");
        x.pushed = true;
        assert_eq!(x.to_json(), json!({"from":"a","from_id":"a","text":"hi","ts":0.0,"pushed":true}));
    }
}
