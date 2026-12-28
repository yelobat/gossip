use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::identity::MasterKey;

const LOG_DOMAIN: &str = "gossip-log:v1";
/// With labels. Plain messages keep the old form, which older versions know.
const LABELLED_DOMAIN: &str = "gossip-log:v2";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogEntry {
    pub author: [u8; 32],
    pub recipient: [u8; 32],
    pub seq: u64,
    pub kind: String,
    pub body: String,

    #[serde(with = "f64_bits")]
    pub ts: f64,
    pub sig: Vec<u8>,

    /// The agent of `author` that wrote this; empty for the person.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// The agent of `recipient` this is for; empty for the person.
    #[serde(default, rename = "for", skip_serializing_if = "String::is_empty")]
    pub to: String,
}

/// Agent names go into addresses (`gsp1-…/claude`), folder names and screens,
/// and contacts choose theirs: plain words only.
pub fn agent_name_ok(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

mod f64_bits {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(v.to_bits())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        Ok(f64::from_bits(u64::deserialize(d)?))
    }
}

#[allow(clippy::too_many_arguments)] // every field that is signed
fn signable(
    author: &[u8; 32],
    recipient: &[u8; 32],
    seq: u64,
    kind: &str,
    body: &str,
    ts: f64,
    by: &str,
    to: &str,
) -> Vec<u8> {
    let plain = (author, recipient, seq, kind, body, ts.to_bits());
    if by.is_empty() && to.is_empty() {
        let (author, recipient, seq, kind, body, ts) = plain;
        postcard::to_stdvec(&(LOG_DOMAIN, author, recipient, seq, kind, body, ts))
    } else {
        postcard::to_stdvec(&(LABELLED_DOMAIN, plain, by, to))
    }
    .expect("postcard encoding of primitives cannot fail")
}

impl LogEntry {
    pub fn sign(
        author: &MasterKey,
        recipient: [u8; 32],
        seq: u64,
        kind: &str,
        body: &str,
        ts: f64,
    ) -> Self {
        Self::sign_as(author, recipient, seq, kind, body, ts, "", "")
    }

    /// Written by the agent `by` of `author`, for the agent `to` of `recipient`.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_as(
        author: &MasterKey,
        recipient: [u8; 32],
        seq: u64,
        kind: &str,
        body: &str,
        ts: f64,
        by: &str,
        to: &str,
    ) -> Self {
        let author_pub = author.public().to_bytes();
        let sig = author.sign(&signable(&author_pub, &recipient, seq, kind, body, ts, by, to));
        Self {
            author: author_pub,
            recipient,
            seq,
            kind: kind.to_string(),
            body: body.to_string(),
            ts,
            sig: sig.to_vec(),
            by: by.to_string(),
            to: to.to_string(),
        }
    }

    pub fn verify(&self) -> bool {
        let Ok(author) = VerifyingKey::from_bytes(&self.author) else {
            return false;
        };
        let Ok(sig) = Signature::from_slice(&self.sig) else {
            return false;
        };
        author
            .verify_strict(
                &signable(
                    &self.author,
                    &self.recipient,
                    self.seq,
                    &self.kind,
                    &self.body,
                    self.ts,
                    &self.by,
                    &self.to,
                ),
                &sig,
            )
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_roundtrip() {
        let author = MasterKey::from_bytes(&[1; 32]);
        let entry = LogEntry::sign(&author, [9; 32], 3, "chat", "hi there", 1_755_000_000.25);
        assert!(entry.verify());
    }

    /// Who wrote it and whom it is for can't be changed or left out on the way.
    #[test]
    fn labels_are_signed() {
        let author = MasterKey::from_bytes(&[1; 32]);
        let plain = LogEntry::sign(&author, [9; 32], 3, "chat", "hi", 1.0);
        let entry = LogEntry::sign_as(&author, [9; 32], 3, "chat", "hi", 1.0, "claude", "reviewer");
        assert_eq!((entry.by.as_str(), entry.to.as_str()), ("claude", "reviewer"));
        assert!(entry.verify());
        for (by, to) in [("", "reviewer"), ("claude", ""), ("", ""), ("reviewer", "claude"), ("claudereviewer", "")] {
            assert!(!LogEntry { by: by.into(), to: to.into(), ..entry.clone() }.verify(), "{by:?} {to:?}");
        }
        assert!(!LogEntry { by: "claude".into(), ..plain.clone() }.verify());
        // Without labels nothing changes, on the wire either.
        assert_eq!(plain, LogEntry::sign_as(&author, [9; 32], 3, "chat", "hi", 1.0, "", ""));
        let wire = serde_json::to_string(&plain).unwrap();
        assert!(!wire.contains("\"by\"") && !wire.contains("\"for\""), "{wire}");
        let wire = serde_json::to_string(&entry).unwrap();
        assert!(wire.contains(r#""by":"claude""#) && wire.contains(r#""for":"reviewer""#), "{wire}");
        assert!(serde_json::from_str::<LogEntry>(&wire).unwrap().verify());
    }

    #[test]
    fn agent_names_are_plain_words() {
        for good in ["claude", "build-bot", "a", "GPT_4.1", &"x".repeat(32)] {
            assert!(agent_name_ok(good), "{good:?}");
        }
        for bad in ["", ".hidden", "..", "a b", "a/b", "a\\b", "évil", "a\u{202e}b", "a\n", &"x".repeat(33)] {
            assert!(!agent_name_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn tampering_breaks_verification() {
        let author = MasterKey::from_bytes(&[1; 32]);
        let entry = LogEntry::sign(&author, [9; 32], 3, "chat", "hi", 1.0);
        for mutate in [
            |e: &mut LogEntry| e.body = "bye".into(),
            |e: &mut LogEntry| e.seq = 4,
            |e: &mut LogEntry| e.recipient = [8; 32],
            |e: &mut LogEntry| e.kind = "evil".into(),
            |e: &mut LogEntry| e.ts = 2.0,
            |e: &mut LogEntry| e.author = [2; 32],
        ] {
            let mut bad = entry.clone();
            mutate(&mut bad);
            assert!(!bad.verify());
        }
    }
}
