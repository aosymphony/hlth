//! THE TRANSITION LEDGER AND THE REPORTING PER SCOPE.
//!
//! The agent appends every published change of a check (after the hold) to
//! `$AO_DATA/hlth/ledger.jsonl`: one line `{at, scope, key, group, from, to}`
//! — compact, no output, no value. `group` is the AO service the check
//! belongs to (`ceph`, `family:moni`) or the provider class (`database`,
//! `itsm`). The ledger keeps [`KEEP_DAYS`] days; older lines go at the
//! agent's start.
//!
//! The report over a period, per scope and per group:
//!
//! - availability — the share of the period in which no check of the
//!   group was fail (warn is degraded but serving: it counts as available);
//!   Only the time an agent watched counts ([`watch`]: `watched.json` beside the
//!   ledger); the report says how much of the period that is;
//! - failures — the changes to fail within the period;
//! - MTTR — the mean time from a fail to its recovery (to warn or pass),
//!   over the failures that recovered within the period;
//! - the failures themselves: key, group, from, to, how long.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::providers::Scope;
use crate::status::Status;

/// How long the ledger keeps a line.
pub const KEEP_DAYS: i64 = 400;

/// ONE LEDGER LINE: a published change of a check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub at: DateTime<Utc>,
    pub scope: Scope,
    pub key: String,
    pub group: String,
    /// absent: the first observation
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Status>,
    pub to: Status,
    /// from here the check is not counted — it entered a downtime, or its
    /// parent failed (`to` is pass): a failure it ends is no recovery
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppressed: bool,
}

/// Append lines (one write per call; the directory made).
pub fn append(path: &Path, lines: &[Transition]) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let mut buf = String::new();
    for l in lines {
        buf.push_str(&serde_json::to_string(l).map_err(|e| e.to_string())?);
        buf.push('\n');
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(buf.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// Every line that reads (a broken line is skipped).
pub fn read(path: &Path) -> Vec<Transition> {
    std::fs::read_to_string(path).map(|t| parse(&t)).unwrap_or_default()
}

pub fn parse(text: &str) -> Vec<Transition> {
    let mut v: Vec<Transition> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    v.sort_by_key(|t| t.at);
    v
}

/// Drop the lines older than `keep_days` (rewritten whole when any goes).
pub fn compact(path: &Path, keep_days: i64, now: DateTime<Utc>) -> Result<usize, String> {
    let all = read(path);
    let cut = now - Duration::days(keep_days);
    let keep: Vec<Transition> = all.iter().filter(|t| t.at >= cut).cloned().collect();
    let gone = all.len() - keep.len();
    if gone > 0 {
        let tmp = path.with_extension("jsonl.tmp");
        let _ = std::fs::remove_file(&tmp);
        append(&tmp, &keep)?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(gone)
}

/// `30d`, `24h`, `2w`, `90m`, `600s` → a duration (a bare number = seconds,
/// the fleet's one reading of a duration).
pub fn parse_period(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = n.parse().map_err(|_| format!("period `{s}`: a number and a unit (600s, 90m, 24h, 7d, 2w)"))?;
    if n <= 0 {
        return Err(format!("period `{s}`: more than nothing"));
    }
    Ok(match unit {
        "s" | "" => Duration::seconds(n),
        "m" => Duration::minutes(n),
        "h" => Duration::hours(n),
        "d" => Duration::days(n),
        "w" => Duration::weeks(n),
        u => return Err(format!("period `{s}`: unit `{u}` is none of s, m, h, d, w")),
    })
}

// ── the time watched ─────────────────────────────────────────────────

/// From when to when an agent looked at the checks without a gap.
pub type Span = (DateTime<Utc>, DateTime<Utc>);

fn watched_file(ledger: &Path) -> std::path::PathBuf {
    ledger.with_file_name("watched.json")
}

/// The spans an agent watched; none: not known (an older agent kept none).
pub fn watched(ledger: &Path) -> Option<Vec<Span>> {
    serde_json::from_slice(&std::fs::read(watched_file(ledger)).ok()?).ok()
}

/// AN AGENT LOOKED NOW: the running span goes on, after more than `gap`
/// without a look a new one begins. The first one starts with the ledger's
/// first line: before it was kept, the ledger alone says that somebody looked.
pub fn watch(ledger: &Path, now: DateTime<Utc>, gap: Duration) -> Result<(), String> {
    let p = watched_file(ledger);
    let mut v = watched(ledger).unwrap_or_else(|| read(ledger).first().map(|t| vec![(t.at.min(now), now)]).unwrap_or_default());
    match v.last_mut() {
        // (a clock set back does not shorten what was watched)
        Some(s) if now - s.1 <= gap => s.1 = s.1.max(now),
        _ => v.push((now, now)),
    }
    let cut = now - Duration::days(KEEP_DAYS);
    v.retain(|s| s.1 >= cut);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let t = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
    let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, t).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))
}

/// The parts of `spans` that lie in `within` (both sorted or not).
fn common(spans: &[Span], within: &[Span]) -> Vec<Span> {
    spans.iter().flat_map(|(a, b)| within.iter().map(move |(x, y)| (*a.max(x), *b.min(y)))).filter(|(a, b)| a < b).collect()
}

/// One failure within the period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub key: String,
    pub group: String,
    pub at: DateTime<Utc>,
    /// absent: still failing at the period's end
    pub recovered: Option<DateTime<Utc>>,
    /// seconds (to the recovery, else to the period's end)
    pub seconds: i64,
    /// ended by a downtime or a failing parent, not by a recovery (no MTTR)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppressed: bool,
}

/// One group's (or the scope's) figures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Figures {
    pub name: String,
    /// percent of the period without a fail
    pub availability_pct: f64,
    /// seconds with a fail
    pub down_s: i64,
    pub failures: usize,
    /// mean seconds to recover, over the recovered failures
    pub mttr_s: Option<f64>,
}

/// THE REPORT of one scope over a period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub scope: Scope,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub total: Figures,
    pub groups: Vec<Figures>,
    pub failures: Vec<Failure>,
    /// percent of the period in which an agent looked (absent: not known);
    /// the availability is that of this time
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_pct: Option<f64>,
}

/// The union length of intervals (seconds).
fn union(mut v: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> i64 {
    v.sort();
    let mut total = 0;
    let mut cur: Option<(DateTime<Utc>, DateTime<Utc>)> = None;
    for (a, b) in v {
        match cur {
            Some((ca, cb)) if a <= cb => cur = Some((ca, cb.max(b))),
            Some((ca, cb)) => {
                total += (cb - ca).num_seconds();
                cur = Some((a, b));
            }
            None => cur = Some((a, b)),
        }
    }
    if let Some((a, b)) = cur {
        total += (b - a).num_seconds();
    }
    total
}

fn figures(name: &str, period: i64, spans: Vec<(DateTime<Utc>, DateTime<Utc>)>, fails: &[&Failure]) -> Figures {
    let down = union(spans);
    let rec: Vec<i64> = fails.iter().filter(|f| f.recovered.is_some()).map(|f| f.seconds).collect();
    Figures {
        name: name.to_string(),
        availability_pct: if period > 0 { ((period - down).max(0) as f64 * 10000.0 / period as f64).round() / 100.0 } else { 100.0 },
        down_s: down,
        failures: fails.len(),
        mttr_s: if rec.is_empty() { None } else { Some(rec.iter().sum::<i64>() as f64 / rec.len() as f64) },
    }
}

/// THE REPORT of `scope` over `[from, to)` from the ledger, all of it watched.
pub fn report(ledger: &[Transition], scope: Scope, from: DateTime<Utc>, to: DateTime<Utc>) -> Report {
    report_watched(ledger, None, scope, from, to)
}

/// THE REPORT of the time an agent `watched` in `[from, to)` (none: not
/// known, the period counts whole).
pub fn report_watched(ledger: &[Transition], watched: Option<&[Span]>, scope: Scope, from: DateTime<Utc>, to: DateTime<Utc>) -> Report {
    let mut by_key: BTreeMap<&str, Vec<&Transition>> = BTreeMap::new();
    for t in ledger.iter().filter(|t| t.scope == scope && t.at < to) {
        by_key.entry(t.key.as_str()).or_default().push(t);
    }
    let mut spans: BTreeMap<String, Vec<(DateTime<Utc>, DateTime<Utc>)>> = BTreeMap::new();
    let mut failures: Vec<Failure> = Vec::new();
    for (key, ts) in by_key {
        // the status at the period's start
        let before = ts.iter().rev().find(|t| t.at <= from);
        let mut status = before.map(|t| t.to).or_else(|| ts.iter().find(|t| t.at > from).and_then(|t| t.from)).unwrap_or(Status::Pass);
        let mut group = before.map(|t| t.group.clone()).unwrap_or_else(|| ts[0].group.clone());
        let mut down_since: Option<DateTime<Utc>> = (status == Status::Fail).then_some(from);
        let mut open: Option<usize> = None;
        for t in ts.iter().filter(|t| t.at > from) {
            group = t.group.clone();
            if t.to == Status::Fail && status != Status::Fail {
                down_since = Some(t.at);
                failures.push(Failure { key: key.to_string(), group: group.clone(), at: t.at, recovered: None, seconds: 0, suppressed: false });
                open = Some(failures.len() - 1);
            } else if t.to != Status::Fail && status == Status::Fail {
                if let Some(s) = down_since.take() {
                    spans.entry(group.clone()).or_default().push((s, t.at));
                }
                if let Some(i) = open.take() {
                    failures[i].seconds = (t.at - failures[i].at).num_seconds();
                    if t.suppressed {
                        failures[i].suppressed = true;
                    } else {
                        failures[i].recovered = Some(t.at);
                    }
                }
            }
            status = t.to;
        }
        if let Some(s) = down_since {
            spans.entry(group.clone()).or_default().push((s, to));
        }
        if let Some(i) = open {
            failures[i].seconds = (to - failures[i].at).num_seconds();
        }
    }
    let whole = (to - from).num_seconds();
    let looked: Vec<Span> = watched.map_or_else(|| vec![(from, to)], |w| common(w, &[(from, to)]));
    let period = union(looked.clone());
    for v in spans.values_mut() {
        *v = common(v, &looked);
    }
    let measured_pct = watched.map(|_| if whole > 0 { (period as f64 * 10000.0 / whole as f64).round() / 100.0 } else { 100.0 });
    let mut groups: Vec<Figures> = Vec::new();
    let mut names: Vec<String> = spans.keys().cloned().collect();
    names.extend(failures.iter().map(|f| f.group.clone()));
    names.sort();
    names.dedup();
    for g in &names {
        let fs: Vec<&Failure> = failures.iter().filter(|f| &f.group == g).collect();
        groups.push(figures(g, period, spans.get(g).cloned().unwrap_or_default(), &fs));
    }
    let all: Vec<&Failure> = failures.iter().collect();
    let total = figures(scope.word(), period, spans.values().flatten().cloned().collect(), &all);
    failures.sort_by(|a, b| b.at.cmp(&a.at));
    Report { scope, from, to, total, groups, failures, measured_pct }
}

/// `1h 5m`, `3d 2h`, `42 s`.
pub fn human(s: i64) -> String {
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s} s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// The report as lines.
pub fn text(r: &Report) -> String {
    let mttr = |f: &Figures| f.mttr_s.map(|m| human(m as i64)).unwrap_or_else(|| "—".into());
    let mut out = format!(
        "{} {} → {}\n  availability {:.2} %  failures {}  MTTR {}  down {}",
        r.scope.word(),
        r.from.format("%Y-%m-%d %H:%M"),
        r.to.format("%Y-%m-%d %H:%M"),
        r.total.availability_pct,
        r.total.failures,
        mttr(&r.total),
        human(r.total.down_s)
    );
    if let Some(m) = r.measured_pct.filter(|m| *m < 100.0) {
        out.push_str(&format!("\n  measured {m:.2} % of the period: the rest had no agent that looked, and is in no figure"));
    }
    let what = if r.scope == Scope::Ao { "service" } else { "class" };
    for g in &r.groups {
        out.push_str(&format!("\n  {what} {:<24} {:>7.2} %  failures {:<3} MTTR {}", g.name, g.availability_pct, g.failures, mttr(g)));
    }
    if r.failures.is_empty() {
        out.push_str("\n  no failure in the period");
    }
    for f in r.failures.iter().take(50) {
        out.push_str(&format!("\n    fail {} {} [{}] {}", f.at.format("%Y-%m-%d %H:%M"), f.key, f.group, f.recovered.map(|_| format!("recovered after {}", human(f.seconds))).unwrap_or_else(|| format!("still failing ({})", human(f.seconds)))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z").unwrap().with_timezone(&Utc) + Duration::hours(h)
    }
    fn tr(h: i64, scope: Scope, key: &str, group: &str, from: Option<Status>, to: Status) -> Transition {
        Transition { at: at(h), scope, key: key.into(), group: group.into(), from, to, suppressed: false }
    }

    #[test]
    fn availability_failures_and_mttr_per_scope() {
        use Status::*;
        let l = vec![
            tr(1, Scope::Ao, "ao01/ceph:quorum", "ceph", None, Pass),
            tr(10, Scope::Ao, "ao01/ceph:quorum", "ceph", Some(Pass), Fail),
            tr(12, Scope::Ao, "ao01/ceph:quorum", "ceph", Some(Fail), Warn),
            tr(14, Scope::Ao, "ao01/ceph:quorum", "ceph", Some(Warn), Pass),
            tr(20, Scope::Provider, "servicenow/prod/provider:login", "itsm", Some(Pass), Fail),
            tr(20, Scope::Provider, "veeam/vbr1/provider:assets", "backup", Some(Pass), Warn),
        ];
        let ao = report(&l, Scope::Ao, at(0), at(24));
        assert_eq!(ao.total.failures, 1);
        assert_eq!(ao.total.down_s, 7200, "fail from 10 to 12 — warn counts as serving");
        assert_eq!(ao.total.mttr_s, Some(7200.0));
        assert!((ao.total.availability_pct - 91.67).abs() < 0.01, "{}", ao.total.availability_pct);
        assert_eq!(ao.groups[0].name, "ceph");
        let pr = report(&l, Scope::Provider, at(0), at(24));
        assert_eq!(pr.total.failures, 1);
        assert_eq!(pr.failures[0].recovered, None, "still failing at the period's end");
        assert_eq!(pr.total.mttr_s, None, "no recovered failure, no MTTR");
        assert_eq!(pr.total.down_s, 4 * 3600);
        assert_eq!(pr.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["itsm"], "a warn is no downtime");
        // a check failing before the period counts its downtime, not a new failure
        let later = report(&l, Scope::Provider, at(22), at(24));
        assert_eq!((later.total.failures, later.total.down_s), (0, 7200));
        // negative: nothing in the ledger, the other scope only
        let none = report(&[], Scope::Ao, at(0), at(24));
        assert_eq!((none.total.availability_pct, none.total.failures), (100.0, 0));
        assert!(text(&none).contains("no failure in the period"));
    }

    #[test]
    fn the_time_nobody_looked_is_not_available() {
        use Status::*;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("hlth/ledger.jsonl");
        append(&p, &[tr(0, Scope::Ao, "a", "g", Some(Pass), Fail), tr(1, Scope::Ao, "a", "g", Some(Fail), Pass)]).unwrap();
        let gap = Duration::hours(1);
        // from the ledger's first line on, then two hours of silence, then again
        for h in [1, 2, 5, 6] {
            watch(&p, at(h), gap).unwrap();
        }
        assert_eq!(watched(&p).unwrap(), vec![(at(0), at(2)), (at(5), at(6))]);
        let r = report_watched(&read(&p), watched(&p).as_deref(), Scope::Ao, at(-4), at(6));
        // 3 of the 10 hours were watched, one of them failed
        assert_eq!((r.measured_pct, r.total.down_s, r.total.availability_pct), (Some(30.0), 3600, 66.67));
        assert!(text(&r).contains("measured 30.00 % of the period"), "{}", text(&r));
        // nobody watched at all, and not known
        assert_eq!(report_watched(&[], Some(&[]), Scope::Ao, at(0), at(6)).measured_pct, Some(0.0));
        assert_eq!(report(&read(&p), Scope::Ao, at(0), at(10)).measured_pct, None);
    }

    #[test]
    fn a_downtime_ends_the_down_time_but_is_no_recovery() {
        use Status::*;
        let mut into = tr(3, Scope::Ao, "a", "g", Some(Fail), Pass);
        into.suppressed = true;
        let l = vec![tr(1, Scope::Ao, "a", "g", Some(Pass), Fail), into, tr(6, Scope::Ao, "a", "g", Some(Pass), Fail), tr(7, Scope::Ao, "a", "g", Some(Fail), Pass)];
        let r = report(&l, Scope::Ao, at(0), at(10));
        assert_eq!(r.total.down_s, 3 * 3600, "1→3 and 6→7: the downtime 3→6 is not counted");
        assert_eq!(r.total.failures, 2);
        assert_eq!(r.total.mttr_s, Some(3600.0), "the failure the downtime ended is no recovery");
        let ended = r.failures.iter().find(|f| f.at == at(1)).unwrap();
        assert!(ended.suppressed && ended.recovered.is_none() && ended.seconds == 7200, "{ended:?}");
        // the ledger line reads back with its flag, an old line without it reads as unflagged
        let line = serde_json::to_string(&l[1]).unwrap();
        assert!(line.contains("\"suppressed\":true"));
        assert!(!serde_json::to_string(&l[0]).unwrap().contains("suppressed"));
    }

    #[test]
    fn overlapping_failures_count_once_in_the_availability() {
        use Status::*;
        let l = vec![tr(1, Scope::Ao, "a", "g", Some(Pass), Fail), tr(3, Scope::Ao, "b", "g", Some(Pass), Fail), tr(4, Scope::Ao, "a", "g", Some(Fail), Pass), tr(5, Scope::Ao, "b", "g", Some(Fail), Pass)];
        let r = report(&l, Scope::Ao, at(0), at(10));
        assert_eq!(r.total.down_s, 4 * 3600, "1→5, not 3 h + 2 h");
        assert_eq!(r.total.failures, 2);
        assert_eq!(r.total.mttr_s, Some(2.5 * 3600.0));
    }

    #[test]
    fn the_ledger_appends_reads_and_compacts() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("hlth/ledger.jsonl");
        append(&p, &[tr(0, Scope::Ao, "a", "g", None, Status::Fail)]).unwrap();
        append(&p, &[tr(5000, Scope::Provider, "b", "itsm", Some(Status::Pass), Status::Fail)]).unwrap();
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"not json\n").unwrap();
        assert_eq!(read(&p).len(), 2, "a broken line is skipped");
        assert_eq!(compact(&p, 30, at(5000)).unwrap(), 1);
        assert_eq!(read(&p)[0].key, "b");
        // negative: no ledger
        assert!(read(&d.path().join("none")).is_empty());
    }

    #[test]
    fn periods_parse() {
        assert_eq!(parse_period("7d").unwrap(), Duration::days(7));
        assert_eq!(parse_period("24h").unwrap(), Duration::hours(24));
        assert_eq!(parse_period("2w").unwrap(), Duration::weeks(2));
        assert_eq!(parse_period("30").unwrap(), Duration::seconds(30), "a bare number = seconds");
        assert_eq!(parse_period("90s").unwrap(), Duration::seconds(90));
        // negative
        assert!(parse_period("0d").is_err());
        assert!(parse_period("7y").unwrap_err().contains("unit"));
        assert!(parse_period("week").is_err());
        assert_eq!(human(42), "42 s");
        assert_eq!(human(3900), "1h 5m");
    }
}
