//! Local time bounds apply only to live proposals. Certified history must
//! replay identically even if the machine doing the replay has a bad clock.
use qubit_core::state::upgrades::V5;
use std::time::{SystemTime, UNIX_EPOCH};
const MAX_AHEAD_MS: u64 = 30_000;

fn now_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

fn next(parent: u64, now: u64) -> Option<u64> {
    let candidate = now.max(parent.checked_add(1)?);
    (candidate <= now.saturating_add(MAX_AHEAD_MS)).then_some(candidate)
}

pub(super) fn propose(version: u32, height: u64, parent: u64) -> Option<u64> {
    if version < V5 {
        return Some(height);
    }
    next(parent, now_ms()?)
}

pub(super) fn accepts(version: u32, timestamp: u64) -> bool {
    version < V5 || now_ms().is_some_and(|now| timestamp <= now.saturating_add(MAX_AHEAD_MS))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_slow_clock_can_follow_a_parent_but_cannot_push_the_bound() {
        assert_eq!(propose(4, 123, 999), Some(123));
        assert_eq!(next(1, 5), Some(5));
        assert_eq!(next(5, 5), Some(6));
        assert_eq!(next(30_004, 5), Some(30_005));
        assert_eq!(next(30_005, 5), None);
        assert_eq!(next(u64::MAX, 5), None);
        assert!(accepts(4, u64::MAX));
        assert!(!accepts(5, u64::MAX));
    }
}
