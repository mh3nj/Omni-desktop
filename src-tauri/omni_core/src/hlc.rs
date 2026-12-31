//! Hybrid Logical Clock (HLC) used for conflict-free last-writer-wins merge.
//!
//! Text form: `{millis:013}-{counter:05}-{node}`. Compare on
//! `(millis, counter, node)` so every replica picks the same winner.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

static LAST_COUNTER: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hlc {
    pub millis: u64,
    pub counter: u32,
    pub node: String,
}

fn system_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Hlc {
    /// Zero clock, lower than every real timestamp.
    pub fn zero(node: &str) -> Self {
        Hlc {
            millis: 0,
            counter: 0,
            node: node.to_string(),
        }
    }

    /// New local timestamp. The counter breaks ties inside the same millisecond.
    pub fn now(node: &str) -> Self {
        let millis = system_millis();
        let counter = LAST_COUNTER.fetch_add(1, AtomicOrdering::Relaxed) & 0xFFFF;
        Hlc {
            millis,
            counter,
            node: node.to_string(),
        }
    }

    /// Advance the local clock for a local event after seeing `remote`.
    pub fn send_after(remote: &Hlc, node: &str) -> Self {
        let now = system_millis();
        let local = system_millis();
        let millis = now.max(local).max(remote.millis);
        let counter = if millis == remote.millis {
            remote.counter.saturating_add(1)
        } else {
            0
        };
        Hlc {
            millis,
            counter,
            node: node.to_string(),
        }
    }

    /// Merge a remote clock into the local clock (receive event).
    pub fn receive(remote: &Hlc, node: &str) -> Self {
        let now = system_millis();
        let millis = now.max(remote.millis);
        let counter = if millis == remote.millis {
            remote.counter.saturating_add(1)
        } else {
            0
        };
        Hlc {
            millis,
            counter,
            node: node.to_string(),
        }
    }

    /// The winner between two clocks. Equal logical times tie-break by node id.
    pub fn merge(a: &Hlc, b: &Hlc) -> Hlc {
        if a >= b {
            a.clone()
        } else {
            b.clone()
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut parts = raw.trim().splitn(3, '-');
        let millis = parts
            .next()
            .ok_or_else(|| "missing millis".to_string())?
            .parse::<u64>()
            .map_err(|_| format!("invalid hlc millis in '{}'", raw))?;
        let counter = parts
            .next()
            .ok_or_else(|| "missing counter".to_string())?
            .parse::<u32>()
            .map_err(|_| format!("invalid hlc counter in '{}'", raw))?;
        let node = parts.next().unwrap_or("").to_string();
        Ok(Hlc {
            millis,
            counter,
            node,
        })
    }
}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:013}-{:05}-{}", self.millis, self.counter, self.node)
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.millis
            .cmp(&other.millis)
            .then(self.counter.cmp(&other.counter))
            .then(self.node.cmp(&other.node))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_order() {
        let a = Hlc {
            millis: 1700000000000,
            counter: 3,
            node: "desktop".into(),
        };
        let raw = a.to_string();
        assert_eq!(Hlc::parse(&raw).unwrap(), a);
        let b = Hlc {
            millis: 1700000000001,
            counter: 0,
            node: "android".into(),
        };
        assert!(b > a);
        assert_eq!(Hlc::merge(&a, &b), b);
        assert_eq!(Hlc::merge(&b, &a), b);
    }

    #[test]
    fn receive_moves_past_remote() {
        let remote = Hlc {
            millis: system_millis() + 5_000,
            counter: 9,
            node: "android".into(),
        };
        let next = Hlc::receive(&remote, "desktop");
        assert!(next > remote);
        assert_eq!(next.node, "desktop");
    }
}
