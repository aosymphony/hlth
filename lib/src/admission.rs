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
//!   judged file system have been within `hlth.admission.headroom-points` of
//!   the fail level for `hlth.admission.warn-after-minutes`. Told once per
//!   file system, however many judged paths are on it, and not beside a fail
//!   that says the same; over when one point more than the headroom is free
//!   again (no flapping at the edge).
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
    /// the file systems near their limit and not told yet, since when
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub waiting: BTreeMap<String, DateTime<Utc>>,
    /// the first news the notifier has not been asked to round off
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest_since: Option<DateTime<Utc>>,
}

/// The hour in which the notifier's shipped route sends one mail per cause,
/// and a minute so that it is over.
const REST_AFTER_MIN: i64 = 61;

impl Told {
    /// Is it time to ask the notifier for what it gathered? Once per hour of news.
    pub fn rest_due(&mut self, now: DateTime<Utc>) -> bool {
        let due = self.rest_since.is_some_and(|t| (now - t).num_minutes() >= REST_AFTER_MIN);
        if due {
            self.rest_since = None;
        }
        due
    }
}

/// The file system a path is on; `None` for one that cannot be read.
fn file_system(path: &str) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

/// THE LIMITS of the judged file systems: the checks `disk:<path>` and
/// `inodes:<path>` of the component `node` with a reading, each with the
/// level below which the node takes no new work. An accepted check does not
/// count in the document and has no limit here. Two paths on ONE file system
/// are one limit: the first path's, the others' checks in `same`.
pub fn limits(node: &str, checks: &[Check], t: &Thresholds) -> Vec<Limit> {
    limits_on(node, checks, t, &file_system)
}

fn limits_on(node: &str, checks: &[Check], t: &Thresholds, fs: &dyn Fn(&str) -> Option<u64>) -> Vec<Limit> {
    let mut out: Vec<Limit> = Vec::new();
    let mut place: BTreeMap<(String, u64), usize> = BTreeMap::new();
    for l in every_limit(node, checks, t) {
        // `node:disk:/dat` → what is measured, and where
        let key = l.check.splitn(3, ':').nth(2).and_then(fs).map(|dev| (l.check.split(':').nth(1).unwrap_or_default().to_string(), dev));
        match key.as_ref().and_then(|k| place.get(k)) {
            Some(&i) => out[i].same.push(l.check),
            None => {
                if let Some(k) = key {
                    place.insert(k, out.len());
                }
                out.push(l);
            }
        }
    }
    out
}

fn every_limit(node: &str, checks: &[Check], t: &Thresholds) -> Vec<Limit> {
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
            Some(Limit { check: format!("{}:{}", c.component, c.check), value, unit: c.unit.clone(), fail_below, near: value - fail_below <= t.admission_headroom, reading: c.output.clone(), same: Vec::new() })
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
        let clear = l.value - l.fail_below > t.admission_headroom + 1.0;
        if clear {
            told.waiting.remove(&l.check);
        }
        let since = if l.near && !known { Some(*told.waiting.entry(l.check.clone()).or_insert(now)) } else { None };
        // below the limit the node's own fail says it
        if since.is_some_and(|s| l.value >= l.fail_below && (now - s).num_seconds() as f64 >= t.admission_warn_after_min * 60.0) {
            told.waiting.remove(&l.check);
            told.near.insert(l.check.clone(), now);
            let mut n = base("hlth.admission.warn", node, &l.check);
            n.title = format!("hlth: {node} is near its admission limit: {} at {} {}", l.check, l.value, l.unit);
            let also = l.same.iter().filter_map(|c| c.splitn(3, ':').nth(2)).collect::<Vec<_>>().join(", ");
            let also = if also.is_empty() { also } else { format!(" The same file system holds {also}.") };
            n.text = format!("{}. Below {} {} the node takes no new work: free space now.{also}", l.reading, l.fail_below, l.unit);
            n.fields = vec![("value".into(), format!("{} {}", l.value, l.unit)), ("limit".into(), format!("{} {}", l.fail_below, l.unit))];
            out.push(n);
        } else if known && clear {
            told.near.remove(&l.check);
            let mut n = base("hlth.admission.pass", node, &l.check);
            n.title = format!("hlth: {node} is clear of its admission limit: {} at {} {}", l.check, l.value, l.unit);
            n.text = l.reading.clone();
            n.resolve = true;
            out.push(n);
        }
    }
    // a file system no longer judged is no longer near
    told.waiting.retain(|k, _| doc.limits.iter().any(|l| l.check == *k));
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
            let why: Vec<&str> = doc.findings.iter().filter(|f| f.status == Status::Fail.as_str() && !doc.limits.iter().any(|l| l.same.contains(&f.check))).map(|f| if f.reading.is_empty() { f.check.as_str() } else { f.reading.as_str() }).collect();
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
    if !out.is_empty() {
        told.rest_since.get_or_insert(now);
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
        // 14.2 %: near, told when it has lasted 15 minutes, once
        assert!(step(&mut told, &doc(14.2, &t), &t, at(1 - 15)).is_empty());
        assert!(step(&mut told, &doc(14.2, &t), &t, at(0)).is_empty());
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
        assert!(told.near.is_empty() && told.waiting.is_empty() && told.fail_since.is_none());
        // the notifier is asked for the rest once, an hour after the first news
        assert!(!told.clone().rest_due(at(61)));
        assert!(told.rest_due(at(62)) && !told.rest_due(at(63)));
        assert_eq!(told, Told::default());
    }

    /// A SHORT DIP IS NO NEWS: a build that fills the disk for some minutes
    /// and cleans up after itself is told to nobody.
    #[test]
    fn a_warning_that_does_not_last_is_not_told() {
        let t = Thresholds::default();
        let mut told = Told::default();
        for (min, free) in [(0, 14.0), (10, 14.0), (12, 30.0), (13, 14.0), (27, 14.9), (27, 17.0)] {
            assert!(step(&mut told, &doc(free, &t), &t, at(min)).is_empty(), "{min} min: {free} %");
        }
        assert_eq!(told, Told::default(), "and nothing is kept of it");
        // moving about the edge is no recovery: it has lasted
        assert!(step(&mut told, &doc(14.9, &t), &t, at(30)).is_empty());
        assert!(step(&mut told, &doc(15.4, &t), &t, at(40)).is_empty());
        assert_eq!(events_of(&step(&mut told, &doc(14.9, &t), &t, at(45))), [("hlth.admission.warn", false)]);
        // the node's stop never waits, and says it alone
        let mut told = Told::default();
        assert_eq!(events_of(&step(&mut told, &doc(9.0, &t), &t, at(0))), [("hlth.admission.fail", false)]);
        assert!(step(&mut told, &doc(9.0, &t), &t, at(20)).is_empty());
    }

    /// TWO PATHS ON ONE FILE SYSTEM are one message, in a warning and in a stop.
    #[test]
    fn one_file_system_is_told_once() {
        let t = Thresholds { admission_warn_after_min: 0.0, ..Thresholds::default() };
        let of = |free: f64| {
            let checks: Vec<Check> = ["/", "/dat", "/srv"].iter().flat_map(|p| crate::probes::disk_checks("node", p, free, 90.0, 200 << 30, &t)).collect();
            let mut d = admission("ao01", &checks, &[], 1);
            d.limits = limits_on("ao01", &checks, &t, &|p| Some(if p == "/srv" { 2 } else { 1 }));
            d
        };
        let mut told = Told::default();
        let n = step(&mut told, &of(14.0), &t, at(0));
        assert_eq!(n.iter().map(|n| n.dedup.as_str()).collect::<Vec<_>>(), ["hlth.admission:ao01:node:disk:/", "hlth.admission:ao01:node:disk:/srv"]);
        assert!(n[0].text.ends_with("The same file system holds /dat."), "{}", n[0].text);
        let n = step(&mut told, &of(5.0), &t, at(1));
        assert_eq!(n.len(), 1);
        assert!(n[0].text.contains("/srv: 5.0 %") && !n[0].text.contains("/dat"), "{}", n[0].text);
        // a path that cannot be read stands for itself
        let c: Vec<Check> = ["/a", "/b"].iter().flat_map(|p| crate::probes::disk_checks("node", p, 14.0, 90.0, 1 << 30, &t)).collect();
        assert_eq!(limits_on("ao01", &c, &t, &|_| None).len(), 4);
        // the root and a folder on it, read from this host
        let c: Vec<Check> = ["/proc", "/proc/self"].iter().flat_map(|p| crate::probes::disk_checks("node", p, 14.0, 90.0, 1 << 30, &t)).collect();
        assert_eq!(limits("ao01", &c, &t).len(), 2);
    }

    #[test]
    fn the_settings_move_the_limit_and_the_reminder() {
        let t = Thresholds { admission_headroom: 0.0, admission_remind_h: 0.0, ..Thresholds::default() };
        let mut told = Told::default();
        assert!(step(&mut told, &doc(10.4, &t), &t, at(0)).is_empty(), "no headroom asked for: nothing before the limit");
        assert_eq!(step(&mut told, &doc(9.0, &t), &t, at(1)).len(), 1);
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
