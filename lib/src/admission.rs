//! THE ADMISSION ALERT: a node that takes no new work, and a file system
//! that is about to make it so, are told — not only shown.
//!
//! The admission document ([`crate::fitness::admission`]) is what the
//! workload engine reads before a step starts: `fail` holds every new step
//! of the node. A held step is no failed run, so no run says it; this
//! module raises it through the notifier ([`crate::events`]), from the
//! agent — a system unit, not a job the workload engine could hold as well.
//!
//! - `hlth.admission.fail` (critical): the document turned `fail`. Told
//!   again every `hlth.admission.remind-hours` while it lasts, with how
//!   long it has lasted.
//! - `hlth.admission.warn` (warning): the free space or the inodes of a
//!   judged file system are within `hlth.admission.headroom-points` of the
//!   fail level. Told once per file system; over when one point more than
//!   the headroom is free again (no flapping at the edge).
//! - `hlth.admission.pass` (a resolution): either is over.
//!
//! What was told is kept in the agent's state: a restart tells nothing twice.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::check::Check;
use crate::config::Thresholds;
use crate::events::{self, Notice};
use crate::fitness::{AdmissionDoc, Limit};
use crate::status::Status;

/// What has been told of this node's admission.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Told {
    /// the node takes no new work since …
    #[serde(default)]
    pub fail_since: Option<DateTime<Utc>>,
    /// … and that was last told at
    #[serde(default)]
    pub fail_told: Option<DateTime<Utc>>,
    /// the file systems told as near their limit, since when
    #[serde(default)]
    pub near: BTreeMap<String, DateTime<Utc>>,
}

/// THE LIMITS of the judged file systems: the checks `disk:<path>` and
/// `inodes:<path>` of the component `node` with a reading, each with the
/// level below which the node takes no new work. An accepted check does not
/// count in the document and has no limit here.
pub fn limits(node: &str, checks: &[Check], t: &Thresholds) -> Vec<Limit> {
    checks
        .iter()
        .filter(|c| c.component == "node" && (c.about.is_empty() || c.about == node) && c.accepted.is_none())
        .filter_map(|c| {
            let fail_below = if c.check.starts_with("disk:") {
                t.disk_fail_pct
            } else if c.check.starts_with("inodes:") {
                t.inode_fail_pct
            } else {
                return None;
            };
            let value = c.value.as_ref()?.as_f64()?;
            Some(Limit { check: format!("{}:{}", c.component, c.check), value, unit: c.unit.clone(), fail_below, near: value - fail_below <= t.admission_headroom, reading: c.output.clone() })
        })
        .collect()
}

fn lasted(d: chrono::Duration) -> String {
    let m = d.num_minutes().max(0);
    match m {
        0..=119 => format!("{m} min"),
        _ => format!("{} h", m / 60),
    }
}

fn base(event: &str, node: &str, check: &str) -> Notice {
    let mut labels = vec![("scope".to_string(), "ao".to_string()), ("node".to_string(), node.to_string()), ("component".to_string(), "admission".to_string())];
    if !check.is_empty() {
        labels.push(("check".to_string(), check.to_string()));
    }
    Notice { event: event.to_string(), severity: events::severity_of(event), labels, dedup: format!("hlth.admission:{node}:{}", if check.is_empty() { "admission" } else { check }), ..Default::default() }
}

/// ONE PASS: what is to be told of the document, given what was told before.
pub fn step(told: &mut Told, doc: &AdmissionDoc, t: &Thresholds, now: DateTime<Utc>) -> Vec<Notice> {
    let mut out = Vec::new();
    let node = doc.node.as_str();
    // 1. the file systems near their limit: before the node stops
    for l in &doc.limits {
        let known = told.near.contains_key(&l.check);
        if l.near && !known {
            told.near.insert(l.check.clone(), now);
            let mut n = base("hlth.admission.warn", node, &l.check);
            n.title = format!("hlth: {node} is near its admission limit: {} at {} {}", l.check, l.value, l.unit);
            n.text = format!("{}. Below {} {} the node takes no new work: free space now.", l.reading, l.fail_below, l.unit);
            n.fields = vec![("value".into(), format!("{} {}", l.value, l.unit)), ("limit".into(), format!("{} {}", l.fail_below, l.unit))];
            out.push(n);
        } else if known && l.value - l.fail_below > t.admission_headroom + 1.0 {
            told.near.remove(&l.check);
            let mut n = base("hlth.admission.pass", node, &l.check);
            n.title = format!("hlth: {node} is clear of its admission limit: {} at {} {}", l.check, l.value, l.unit);
            n.text = l.reading.clone();
            n.resolve = true;
            out.push(n);
        }
    }
    // a file system no longer judged is no longer near
    let gone: Vec<String> = told.near.keys().filter(|k| !doc.limits.iter().any(|l| l.check == **k)).cloned().collect();
    for k in gone {
        told.near.remove(&k);
        let mut n = base("hlth.admission.pass", node, &k);
        n.title = format!("hlth: {node}: {k} is no longer judged for admission");
        n.resolve = true;
        out.push(n);
    }
    // 2. the node takes no new work
    if doc.status == Status::Fail.as_str() {
        let since = *told.fail_since.get_or_insert(now);
        let due = match told.fail_told {
            None => true,
            Some(last) => t.admission_remind_h > 0.0 && (now - last).num_seconds() as f64 >= t.admission_remind_h * 3600.0,
        };
        if due {
            let why: Vec<&str> = doc.findings.iter().filter(|f| f.status == Status::Fail.as_str()).map(|f| if f.reading.is_empty() { f.check.as_str() } else { f.reading.as_str() }).collect();
            let mut n = base("hlth.admission.fail", node, "");
            n.title = if told.fail_told.is_none() { format!("hlth: {node} takes no new work") } else { format!("hlth: {node} still takes no new work after {}", lasted(now - since)) };
            n.text = format!("The workload engine holds every new step on {node}; the running ones finish. {}", why.join("; "));
            n.fields = vec![("since".into(), since.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))];
            out.push(n);
            told.fail_told = Some(now);
        }
    } else if let Some(since) = told.fail_since.take() {
        told.fail_told = None;
        let mut n = base("hlth.admission.pass", node, "");
        n.title = format!("hlth: {node} takes new work again after {}", lasted(now - since));
        n.resolve = true;
        out.push(n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fitness::admission;

    fn at(min: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-13T12:57:00Z").unwrap().with_timezone(&Utc) + chrono::Duration::minutes(min)
    }
    fn doc(free: f64, t: &Thresholds) -> AdmissionDoc {
        let checks = crate::probes::disk_checks("node", "/", free, 90.0, 200 << 30, t);
        let mut d = admission("ao01", &checks, &[], 1);
        d.limits = limits("ao01", &checks, t);
        d
    }
    fn events_of(n: &[Notice]) -> Vec<(&str, bool)> {
        n.iter().map(|n| (n.event.as_str(), n.resolve)).collect()
    }

    /// A FILE SYSTEM THAT FILLS UP: told before the node stops, told when
    /// it stops, told again while it lasts, and closed when it is over.
    #[test]
    fn a_node_that_stops_taking_work_is_told_and_told_again() {
        let t = Thresholds::default();
        let mut told = Told::default();
        // 18 %: hlth's own check warns, the limit is 8 points away
        assert!(step(&mut told, &doc(18.0, &t), &t, at(0)).is_empty());
        // 14.2 %: near, once
        let n = step(&mut told, &doc(14.2, &t), &t, at(1));
        assert_eq!(events_of(&n), [("hlth.admission.warn", false)]);
        assert_eq!((n[0].severity, n[0].dedup.as_str()), ("warning", "hlth.admission:ao01:node:disk:/"));
        assert!(n[0].text.contains("Below 10 % free the node takes no new work"), "{}", n[0].text);
        assert!(step(&mut told, &doc(13.9, &t), &t, at(2)).is_empty());
        // 5.4 %: no new work
        let n = step(&mut told, &doc(5.4, &t), &t, at(3));
        assert_eq!(events_of(&n), [("hlth.admission.fail", false)]);
        assert_eq!(n[0].severity, "critical");
        assert!(n[0].text.contains("5.4 % free"), "{}", n[0].text);
        // quiet until the reminder, then told with how long
        assert!(step(&mut told, &doc(5.4, &t), &t, at(3 + 239)).is_empty());
        let n = step(&mut told, &doc(5.4, &t), &t, at(3 + 240));
        assert_eq!(events_of(&n), [("hlth.admission.fail", false)]);
        assert!(n[0].title.ends_with("after 4 h"), "{}", n[0].title);
        // the state survives a restart of the agent: nothing is told twice
        let mut back: Told = serde_json::from_str(&serde_json::to_string(&told).unwrap()).unwrap();
        assert_eq!(back, told);
        assert!(step(&mut back, &doc(5.4, &t), &t, at(3 + 241)).is_empty());
        // 15.5 %: work again, still inside the hysteresis of `near`
        let n = step(&mut told, &doc(15.5, &t), &t, at(43 * 60 + 3));
        assert_eq!(events_of(&n), [("hlth.admission.pass", true)]);
        assert!(n[0].title.ends_with("after 43 h"), "{}", n[0].title);
        assert_eq!(n[0].dedup, "hlth.admission:ao01:admission");
        // 17 %: clear
        let n = step(&mut told, &doc(17.0, &t), &t, at(43 * 60 + 4));
        assert_eq!(events_of(&n), [("hlth.admission.pass", true)]);
        assert_eq!(n[0].dedup, "hlth.admission:ao01:node:disk:/");
        assert_eq!(told, Told::default());
    }

    #[test]
    fn the_settings_move_the_limit_and_the_reminder() {
        let t = Thresholds { admission_headroom: 0.0, admission_remind_h: 0.0, ..Thresholds::default() };
        let mut told = Told::default();
        assert!(step(&mut told, &doc(10.4, &t), &t, at(0)).is_empty(), "no headroom asked for: nothing before the limit");
        assert_eq!(step(&mut told, &doc(9.0, &t), &t, at(1)).len(), 2);
        assert!(step(&mut told, &doc(9.0, &t), &t, at(100_000)).is_empty(), "0 hours: told once");
    }

    #[test]
    fn an_accepted_check_and_other_checks_have_no_limit() {
        let t = Thresholds::default();
        let mut c = crate::probes::disk_checks("node", "/", 5.0, 50.0, 1 << 30, &t);
        assert_eq!(limits("ao01", &c, &t).iter().map(|l| (l.check.as_str(), l.near)).collect::<Vec<_>>(), [("node:disk:/", true), ("node:inodes:/", false)]);
        c[0].accepted = Some(Default::default());
        c.push(Check::new("node", "memory", Status::Fail, "memory", "").value(1, "% available"));
        c.push(Check::new("ceph", "disk:/x", Status::Fail, "disk", "/x").value(1, "% free"));
        assert_eq!(limits("ao01", &c, &t).len(), 1);
    }
}
