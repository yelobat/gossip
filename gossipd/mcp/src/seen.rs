//! How far the agent has read what each contact wrote, kept in its folder. On
//! start the harness gets anything newer from the history, so whatever a
//! session has not read, however it ended, is there for the next one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Seen {
    path: PathBuf,
    /// None until the first save: a brand-new agent doesn't replay history.
    map: Mutex<Option<HashMap<String, u64>>>,
    /// The newest that is in this session's inbox, or was.
    here: Mutex<HashMap<String, u64>>,
}

/// Daemon message ids are `m<seq>`, numbered per sender→recipient pair.
pub fn seq_of(msg_id: &str) -> Option<u64> {
    msg_id.strip_prefix('m')?.parse().ok()
}

impl Seen {
    pub fn load(path: PathBuf) -> Self {
        let map = read(&path);
        Self { path, map: Mutex::new(map), here: Default::default() }
    }

    /// False for an agent that has never recorded anything.
    pub fn known(&self) -> bool {
        self.map.lock().unwrap().is_some()
    }

    /// Everything that is known of it.
    pub fn all(&self) -> HashMap<String, u64> {
        self.map.lock().unwrap().clone().unwrap_or_default()
    }

    /// Whether message `seq` from `contact_id` is unread, and this session
    /// hears of it for the first time.
    pub fn is_new(&self, contact_id: &str, seq: u64) -> bool {
        let mut here = self.here.lock().unwrap();
        let slot = here.entry(contact_id.to_string()).or_insert(0);
        let new = seq > *slot && seq > self.get(contact_id);
        *slot = seq.max(*slot);
        new
    }

    fn get(&self, contact_id: &str) -> u64 {
        self.map.lock().unwrap().as_ref().and_then(|m| m.get(contact_id).copied()).unwrap_or(0)
    }

    /// The agent has read up to `seq` of what `contact_id` wrote. False if it
    /// had already.
    pub fn mark(&self, contact_id: &str, seq: u64) -> bool {
        let mut guard = self.map.lock().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        let slot = map.entry(contact_id.to_string()).or_insert(0);
        if seq <= *slot {
            return false;
        }
        *slot = seq;
        save(&self.path, map);
        true
    }

    /// Write the file even with nothing in it, so the next start knows this
    /// agent existed and catches up instead of skipping history.
    pub fn touch(&self) {
        let mut guard = self.map.lock().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        save(&self.path, map);
    }
}

fn read(path: &Path) -> Option<HashMap<String, u64>> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Another session of the same agent may have read more: keep the most.
fn save(path: &Path, map: &mut HashMap<String, u64>) {
    for (id, seq) in read(path).into_iter().flatten() {
        let slot = map.entry(id).or_insert(0);
        *slot = seq.max(*slot);
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let ok = serde_json::to_vec(map)
        .ok()
        .and_then(|b| std::fs::write(&tmp, b).ok())
        .and_then(|()| std::fs::rename(&tmp, path).ok());
    if ok.is_none() {
        crate::log(format!("cannot write {}", path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_parsing() {
        assert_eq!(seq_of("m0007"), Some(7));
        assert_eq!(seq_of("m12345"), Some(12345));
        assert_eq!(seq_of("x1"), None);
    }

    #[test]
    fn marks_persist_and_reject_duplicates() {
        let path = std::env::temp_dir().join(format!("gossip-mcp-seen-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let s = Seen::load(path.clone());
        assert!(!s.known());
        assert!(s.mark("a", 3));
        assert!(!s.mark("a", 3));
        assert!(!s.mark("a", 2));
        let again = Seen::load(path.clone());
        assert!(again.known());
        assert_eq!(again.get("a"), 3);
        assert_eq!(again.get("b"), 0);
        // Each is new once, unless it was read.
        assert!(!again.is_new("a", 3) && again.is_new("a", 4) && !again.is_new("a", 4) && again.is_new("b", 1));
        // Two sessions, and neither undoes what the other has read.
        assert!(again.mark("b", 7) && s.mark("a", 9));
        let both = Seen::load(path.clone());
        assert_eq!((both.get("a"), both.get("b")), (9, 7));
        std::fs::remove_file(&path).unwrap();
    }
}
