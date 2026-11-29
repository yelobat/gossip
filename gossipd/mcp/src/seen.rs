//! The newest message surfaced from each contact, kept in the agent's
//! data-dir. On start the harness catches up on anything newer from history,
//! so a message the daemon accepted while no session was attached (idle
//! grace, crash) still reaches the next session, exactly once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct Seen {
    path: PathBuf,
    /// None until the first save: a brand-new agent doesn't replay history.
    map: Mutex<Option<HashMap<String, u64>>>,
}

/// Daemon message ids are `m<seq>`, numbered per sender→recipient pair.
pub fn seq_of(msg_id: &str) -> Option<u64> {
    msg_id.strip_prefix('m')?.parse().ok()
}

impl Seen {
    pub fn load(path: PathBuf) -> Self {
        let map = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        Self { path, map: Mutex::new(map) }
    }

    /// False for an agent that has never recorded anything.
    pub fn known(&self) -> bool {
        self.map.lock().unwrap().is_some()
    }

    #[cfg(test)]
    pub fn get(&self, contact_id: &str) -> u64 {
        self.map.lock().unwrap().as_ref().and_then(|m| m.get(contact_id).copied()).unwrap_or(0)
    }

    /// Record `seq` from `contact_id` if newer. Returns false if it was
    /// already seen (so the caller skips a duplicate).
    pub fn mark(&self, contact_id: &str, seq: u64) -> bool {
        let mut guard = self.map.lock().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        let slot = map.entry(contact_id.to_string()).or_insert(0);
        if seq <= *slot {
            return false;
        }
        *slot = seq;
        self.save(map);
        true
    }

    /// Write the file even with nothing in it, so the next start knows this
    /// agent existed and catches up instead of skipping history.
    pub fn touch(&self) {
        let mut guard = self.map.lock().unwrap();
        let map = guard.get_or_insert_with(HashMap::new);
        self.save(map);
    }

    fn save(&self, map: &HashMap<String, u64>) {
        let tmp = self.path.with_extension("tmp");
        let ok = serde_json::to_vec(map)
            .ok()
            .and_then(|b| std::fs::write(&tmp, b).ok())
            .and_then(|()| std::fs::rename(&tmp, &self.path).ok());
        if ok.is_none() {
            eprintln!("gossip-mcp: cannot write {}", self.path.display());
        }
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
        std::fs::remove_file(&path).unwrap();
    }
}
