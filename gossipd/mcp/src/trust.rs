//! Which contacts the local user has authorised to give this agent work,
//! and until when. Written only by the `trust`/`revoke` subcommands (never
//! by an MCP tool, so no message can grant trust); read by the running
//! harness for every message.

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
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let n: u64 = num.parse().map_err(|_| bad())?;
    let mult = match unit {
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => return Err(bad()),
    };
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

    /// Missing or unreadable means nobody is trusted.
    pub fn load(&self) -> HashMap<String, Grant> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Grant or extend (an extension keeps the original `since`).
    pub fn grant(&self, id: &str, name: &str, secs: f64, now: f64) -> Result<Grant, String> {
        self.update(|all| {
            let since = all.get(id).map_or(now, |g| g.since);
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
        let lock = File::options().create(true).truncate(false).write(true).open(&self.lock).map_err(err)?;
        lock.lock().map_err(err)?;
        let mut all = self.load();
        let out = f(&mut all);
        let tmp = self.path.with_extension(format!("tmp{}", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, bytes).map_err(err)?;
        std::fs::rename(&tmp, &self.path).map_err(err)?;
        Ok(out)
    }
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
    fn garbage_file_trusts_nobody() {
        for junk in ["{\"not\": json", "[]", "{\"x\": 5}", ""] {
            let d = dir("junk");
            std::fs::write(d.join("trust.json"), junk).unwrap();
            let t = TrustFile::new(&d);
            assert!(t.load().is_empty(), "{junk:?}");
            t.grant("gsp1-a", "luke", 60.0, 1.0).unwrap();
            assert_eq!(t.load().len(), 1);
        }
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
