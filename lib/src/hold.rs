//! HOLD AGAINST FLAPPING: a check's published status changes only after the
//! new status held for N runs in a row — 2 to get worse (warn, fail), 3 to
//! get better (the recovery) by default — so one slow answer pages nobody.
//! The first observation of a check is published at once.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::status::Status;

/// One check's hold state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// the published status
    pub status: Status,
    pub since: DateTime<Utc>,
    /// the status waiting to be published, and how often it was seen in a row
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<Status>,
    #[serde(default)]
    pub count: u32,
}

/// A published change: from → to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub from: Option<Status>,
    pub to: Status,
}

/// Feed one measured status; returns the change when the published status
/// changed (the first observation is a change from `None`).
pub fn step(h: &mut Option<Held>, measured: Status, now: DateTime<Utc>, hold_fail: u32, hold_recover: u32) -> Option<Change> {
    let Some(cur) = h.as_mut() else {
        *h = Some(Held { status: measured, since: now, candidate: None, count: 0 });
        return Some(Change { from: None, to: measured });
    };
    if measured == cur.status {
        cur.candidate = None;
        cur.count = 0;
        return None;
    }
    if cur.candidate == Some(measured) {
        cur.count += 1;
    } else {
        cur.candidate = Some(measured);
        cur.count = 1;
    }
    let need = if measured > cur.status { hold_fail } else { hold_recover }.max(1);
    if cur.count >= need {
        let from = cur.status;
        *cur = Held { status: measured, since: now, candidate: None, count: 0 };
        return Some(Change { from: Some(from), to: measured });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    fn feed(seq: &[Status]) -> (Vec<Status>, Vec<Change>) {
        let mut h = None;
        let mut published = Vec::new();
        let mut changes = Vec::new();
        for s in seq {
            if let Some(c) = step(&mut h, *s, Utc::now(), 2, 3) {
                changes.push(c);
            }
            published.push(h.as_ref().unwrap().status);
        }
        (published, changes)
    }

    #[test]
    fn a_failure_needs_two_runs() {
        let (p, c) = feed(&[Pass, Fail, Fail]);
        assert_eq!(p, vec![Pass, Pass, Fail]);
        assert_eq!(c.last().unwrap(), &Change { from: Some(Pass), to: Fail });
    }

    #[test]
    fn one_slow_answer_pages_nobody() {
        let (p, c) = feed(&[Pass, Fail, Pass, Fail, Pass]);
        assert!(p.iter().all(|s| *s == Pass));
        assert_eq!(c.len(), 1, "only the first observation");
    }

    #[test]
    fn a_recovery_needs_three_runs() {
        let (p, _) = feed(&[Fail, Pass, Pass, Pass]);
        assert_eq!(p, vec![Fail, Fail, Fail, Pass]);
        // negative: two passes and a fail again keep the fail
        let (p, c) = feed(&[Fail, Pass, Pass, Fail, Pass]);
        assert!(p.iter().all(|s| *s == Fail));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn a_mixed_candidate_restarts_the_count() {
        let (p, _) = feed(&[Pass, Warn, Fail, Fail]);
        assert_eq!(p, vec![Pass, Pass, Pass, Fail]);
    }

    #[test]
    fn hold_of_one_publishes_at_once() {
        let mut h = None;
        step(&mut h, Pass, Utc::now(), 1, 1);
        assert_eq!(step(&mut h, Fail, Utc::now(), 1, 1), Some(Change { from: Some(Pass), to: Fail }));
        // zero is taken as one, never as "never"
        assert_eq!(step(&mut h, Pass, Utc::now(), 0, 0), Some(Change { from: Some(Fail), to: Pass }));
    }
}
