//! Which contacts the local user has authorised to give an agent work, and
//! until when. Written only by gossip-mcp's `trust`/`revoke` subcommands and
//! by gossipd for the user's own apps (never by an MCP tool, so no message can
//! grant trust); read by the running harness for every message.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub name: String,
    /// When trust began; messages sent earlier stay untrusted.
    pub since: f64,
    pub until: f64,
}

/// Longest grant: trust is never open-ended.
pub const MAX_SECS: f64 = 30.0 * 86400.0;

/// `30m`, `2h`, `1d` → seconds. Positive whole numbers only, at most 30d.
pub fn parse_duration(s: &str) -> Result<f64, String> {
    let bad = || format!("duration {s:?}: use e.g. 30m, 2h or 1d (at most 30d)");
    let (num, mult) = if let Some(n) = s.strip_suffix('m') {
        (n, 60.0)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600.0)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400.0)
    } else {
        return Err(bad());
    };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let n: u64 = num.parse().map_err(|_| bad())?;
    let secs = n as f64 * mult;
    if n == 0 || secs > MAX_SECS {
        return Err(bad());
    }
    Ok(secs)
}

/// Trusted = granted, the message was sent within the grant, and the grant
/// hasn't expired by *our* clock (a sender's timestamp can't extend it).
pub fn is_trusted(grants: &HashMap<String, Grant>, id: &str, msg_ts: f64, now: f64) -> bool {
    grants.get(id).is_some_and(|g| now < g.until && msg_ts >= g.since)
}

pub struct TrustFile {
    path: PathBuf,
    lock: PathBuf,
}

impl TrustFile {
    pub fn new(data_dir: &Path) -> Self {
        Self { path: data_dir.join("trust.json"), lock: data_dir.join("trust.lock") }
    }

    /// For deciding trust: missing or unreadable means nobody (fail closed).
    pub fn load(&self) -> HashMap<String, Grant> {
        self.try_load().unwrap_or_default()
    }

    /// Like `load`, but an unreadable file is an error (missing is empty).
    pub fn try_load(&self) -> Result<HashMap<String, Grant>, String> {
        match std::fs::read(&self.path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    /// Grant or extend. Extending a live grant keeps its `since`; after an
    /// expiry trust starts afresh, so messages from the gap stay untrusted.
    pub fn grant(&self, id: &str, name: &str, secs: f64, now: f64) -> Result<Grant, String> {
        self.update(|all| {
            let since = all.get(id).filter(|g| now < g.until).map_or(now, |g| g.since);
            let g = Grant { name: name.to_string(), since, until: now + secs };
            all.insert(id.to_string(), g.clone());
            g
        })
    }

    /// Remove now. `true` if there was a grant.
    pub fn revoke(&self, id: &str) -> Result<bool, String> {
        self.update(|all| all.remove(id).is_some())
    }

    /// Read-modify-write under an exclusive lock; the new file replaces the
    /// old one atomically, so readers never see half of it.
    fn update<T>(&self, f: impl FnOnce(&mut HashMap<String, Grant>) -> T) -> Result<T, String> {
        let err = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let lock_err = |e: std::io::Error| format!("{}: {e}", self.lock.display());
        let lock = File::options().create(true).truncate(false).write(true).open(&self.lock).map_err(lock_err)?;
        lock.lock().map_err(lock_err)?;
        // Never overwrite a file we can't read: that would wipe every grant.
        let mut all = self
            .try_load()
            .map_err(|e| format!("trust file is unreadable ({e}); fix or delete it"))?;
        let out = f(&mut all);
        let tmp = self.path.with_extension(format!("tmp{}", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        let written = std::fs::write(&tmp, bytes).and_then(|()| replace(&tmp, &self.path));
        if let Err(e) = written {
            std::fs::remove_file(&tmp).ok();
            return Err(err(e));
        }
        Ok(out)
    }
}

/// Windows refuses to replace a file while somebody reads it, which is short.
fn replace(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let mut left = if cfg!(windows) { 50 } else { 0 };
    loop {
        match std::fs::rename(from, to) {
            Err(_) if left > 0 => left -= 1,
            done => return done,
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Safe to print: control characters (terminal escapes, NUL) escaped. Names
/// come from `add_contact`, which the model can call.
pub fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { c.escape_debug().to_string() } else { c.to_string() })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn dir(test: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("gossip-mcp-trust-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30m"), Ok(1800.0));
        assert_eq!(parse_duration("2h"), Ok(7200.0));
        assert_eq!(parse_duration("1d"), Ok(86400.0));
        assert_eq!(parse_duration("30d"), Ok(30.0 * 86400.0));
        for bad in ["0m", "31d", "forever", "2x", "", "h", "-1h", "1.5h"] {
            assert!(parse_duration(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn grant_then_load() {
        let d = dir("load");
        let g = TrustFile::new(&d).grant("gsp1-a", "luke", 3600.0, 1000.0).unwrap();
        assert_eq!(g, Grant { name: "luke".into(), since: 1000.0, until: 4600.0 });
        assert_eq!(TrustFile::new(&d).load().get("gsp1-a"), Some(&g));
    }

    #[test]
    fn extend_keeps_since() {
        let d = dir("extend");
        let t = TrustFile::new(&d);
        t.grant("gsp1-a", "luke", 3600.0, 100.0).unwrap();
        let g = t.grant("gsp1-a", "luke", 7200.0, 200.0).unwrap();
        assert_eq!((g.since, g.until), (100.0, 7400.0));
    }

    #[test]
    fn revoke_removes() {
        let d = dir("revoke");
        let t = TrustFile::new(&d);
        t.grant("gsp1-a", "luke", 3600.0, 100.0).unwrap();
        assert_eq!(t.revoke("gsp1-a"), Ok(true));
        assert!(t.load().is_empty());
        assert_eq!(t.revoke("gsp1-a"), Ok(false));
    }

    #[test]
    fn is_trusted_rules() {
        let mut g = HashMap::new();
        g.insert("a".to_string(), Grant { name: "luke".into(), since: 100.0, until: 200.0 });
        assert!(is_trusted(&g, "a", 150.0, 150.0));
        assert!(!is_trusted(&g, "a", 150.0, 200.0), "expired");
        assert!(!is_trusted(&g, "a", 99.0, 150.0), "sent before the grant");
        assert!(!is_trusted(&g, "b", 150.0, 150.0), "unknown sender");
        assert!(!is_trusted(&g, "a", 1e12, 250.0), "a sender's clock can't extend trust");
    }

    #[test]
    fn unreadable_file_trusts_nobody_and_is_not_overwritten() {
        for junk in ["{\"not\": json", "[]", "{\"x\": 5}", "", "{\"a\": {\"name\": \"n\", \"until\": 9}}"] {
            let d = dir("junk");
            std::fs::write(d.join("trust.json"), junk).unwrap();
            let t = TrustFile::new(&d);
            assert!(t.load().is_empty(), "{junk:?} must fail closed");
            assert!(t.try_load().is_err(), "{junk:?} must be reported");
            let e = t.grant("gsp1-a", "luke", 60.0, 1.0).unwrap_err();
            assert!(e.contains("unreadable"), "{e}");
            assert_eq!(std::fs::read_to_string(d.join("trust.json")).unwrap(), junk, "left as it was");
        }
        assert!(TrustFile::new(&dir("missing")).try_load().unwrap().is_empty(), "no file = nobody, not an error");
    }

    #[test]
    fn regrant_after_expiry_starts_fresh() {
        let d = dir("regrant");
        let t = TrustFile::new(&d);
        t.grant("gsp1-a", "luke", 60.0, 100.0).unwrap(); // until 160
        let g = t.grant("gsp1-a", "luke", 3600.0, 500.0).unwrap();
        assert_eq!(g.since, 500.0, "messages from the untrusted gap must stay untrusted");
    }

    #[test]
    fn odd_durations_are_errors_not_panics() {
        for bad in ["5é", "é", "+5m", "5 m", "５m", "m"] {
            assert!(parse_duration(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn failed_write_leaves_no_temp_file() {
        let d = dir("tmpclean");
        std::fs::create_dir(d.join("trust.json")).unwrap(); // rename onto it fails
        assert!(TrustFile::new(&d).grant("gsp1-a", "luke", 60.0, 1.0).is_err());
        let stray: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("trust.tmp"))
            .collect();
        assert!(stray.is_empty(), "{stray:?}");
    }

    #[test]
    fn lock_errors_name_the_lock_file() {
        let d = dir("lockerr");
        std::fs::create_dir(d.join("trust.lock")).unwrap();
        let e = TrustFile::new(&d).grant("gsp1-a", "luke", 60.0, 1.0).unwrap_err();
        assert!(e.contains("trust.lock"), "{e}");
    }

    #[test]
    fn printable_escapes_control_characters() {
        assert_eq!(printable("luke"), "luke");
        assert_eq!(printable("a\u{1b}[31mb\0"), "a\\u{1b}[31mb\\0");
        assert_eq!(printable("héllo ✓"), "héllo ✓");
    }

    #[test]
    fn concurrent_grants_keep_every_entry() {
        let d = dir("concurrent");
        let handles: Vec<_> = (0..10)
            .map(|i| {
                let d = d.clone();
                std::thread::spawn(move || {
                    TrustFile::new(&d).grant(&format!("gsp1-{i}"), "x", 60.0, 1.0).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(TrustFile::new(&d).load().len(), 10);
    }
}
