//! What happened to the messages this session sent.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Sent {
    /// They have everything up to here.
    delivered: u64,
    /// Messages reported to the agent as queued, and the newest of them.
    late: usize,
    late_upto: u64,
}

#[derive(Default)]
pub struct Outbox {
    contacts: Mutex<HashMap<String, Sent>>,
    changed: Condvar,
}

impl Outbox {
    /// Whether message `seq` to contact `to` arrives within `wait`. If not,
    /// it counts as late, and `delivered` will say when it got there.
    pub fn confirm(&self, to: &str, seq: u64, wait: Duration) -> bool {
        let missing = |cs: &mut HashMap<String, Sent>| cs.get(to).is_none_or(|c| c.delivered < seq);
        let contacts = self.contacts.lock().unwrap();
        let (mut contacts, _) = self.changed.wait_timeout_while(contacts, wait, missing).unwrap();
        let c = contacts.entry(to.into()).or_default();
        if c.delivered >= seq {
            return true;
        }
        c.late += 1;
        c.late_upto = c.late_upto.max(seq);
        false
    }

    /// The contact has message `seq`. Returns how many late ones that makes,
    /// once the last of them is there.
    pub fn delivered(&self, to: &str, seq: u64) -> Option<usize> {
        let mut contacts = self.contacts.lock().unwrap();
        let c = contacts.entry(to.into()).or_default();
        c.delivered = c.delivered.max(seq);
        self.changed.notify_all();
        (c.late > 0 && c.delivered >= c.late_upto).then(|| std::mem::take(&mut c.late))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_WAIT: Duration = Duration::ZERO;

    #[test]
    fn late_messages_are_reported_once_when_all_arrived() {
        let o = Outbox::default();
        assert!(!o.confirm("b", 1, NO_WAIT) && !o.confirm("b", 2, NO_WAIT));
        assert_eq!(o.delivered("c", 9), None, "someone else");
        assert_eq!(o.delivered("b", 1), None, "one still missing");
        assert_eq!(o.delivered("b", 2), Some(2));
        assert_eq!(o.delivered("b", 3), None, "nobody was told 3 was late");
    }

    #[test]
    fn confirmation_may_come_before_or_during_the_wait() {
        let o = std::sync::Arc::new(Outbox::default());
        assert_eq!(o.delivered("b", 1), None);
        assert!(o.confirm("b", 1, NO_WAIT));
        let waiting = { let o = o.clone(); std::thread::spawn(move || o.confirm("b", 2, Duration::from_secs(20))) };
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(o.delivered("b", 2), None);
        assert!(waiting.join().unwrap());
    }
}
