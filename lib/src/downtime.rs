//! SCHEDULED DOWNTIMES — planned work during which a check is shown "in
//! downtime": not counted in the roll-up, no alert raised, its time left
//! out of the availability (the scheduled downtime of Icinga, Checkmk and
//! Zabbix; Alertmanager's silences).
//!
//! Two sources, the same shape:
//!
//! - hlth's own: `downtimes:` in `hlth.yaml` — `{id, checks, node, from, to,
//!   every, until, comment}`; `checks` a glob over `<component>:<check>`
//!   (default `*`), `node` the node the check is about (empty: every node);
//! - moni's maintenance windows (`$AO_HOME/config/moni/maintenance.yaml`,
//!   setting `moni.watch.maintenance`, kept by `aoex moni create|delete
//!   maintenance-window`): a window whose `asset_prefix` is `hlth:<glob>`
//!   (the checks, `<node>/` in front for one node) or `node:<name>` (every
//!   check about that node) covers hlth's checks too; any other prefix is
//!   moni's assets and is left to moni.
//!
//! A window is once (`from`–`to`, `to` exclusive) or recurring (`every:
//! daily | weekly`, the same span again from `from` on, `until` its end).
//! The agent marks a covered check, holds back its events and its ledger
//! lines; a check that leaves its downtime still failing is raised then.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::allow::glob;
use crate::check::Check;

/// How often a window comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Every {
    #[default]
    Once,
    Daily,
    Weekly,
}

impl Every {
    fn period(self) -> Option<Duration> {
        match self {
            Every::Once => None,
            Every::Daily => Some(Duration::days(1)),
            Every::Weekly => Some(Duration::weeks(1)),
        }
    }
}

/// ONE WINDOW of hlth.yaml's `downtimes:`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub id: String,
    /// a glob over `<component>:<check>` (default `*`: every check)
    #[serde(default)]
    pub checks: String,
    /// the node the checks are about (empty: every node)
    #[serde(default)]
    pub node: String,
    /// the (first) occurrence's start, inclusive (RFC 3339)
    pub from: DateTime<Utc>,
    /// the (first) occurrence's end, exclusive
    pub to: DateTime<Utc>,
    #[serde(default)]
    pub every: Every,
    /// a recurring window's end: no occurrence starts at or after it
    #[serde(default)]
    pub until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub comment: String,
}

/// A downtime covering a check: shown on it, the reason it is not counted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Downtime {
    /// the window's id
    pub id: String,
    /// `hlth` (hlth.yaml), `moni` (moni's maintenance windows) or `by hand` (a service a person stopped: crate::service_act)
    pub source: String,
    /// the occurrence's end
    pub until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

impl Window {
    /// The occurrence covering `now`: its end.
    pub fn current(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let span = self.to - self.from;
        if span <= Duration::zero() || now < self.from {
            return None;
        }
        match self.every.period() {
            None => (now < self.to).then_some(self.to),
            Some(period) => {
                let k = (now - self.from).num_seconds() / period.num_seconds();
                let start = self.from + period * k as i32;
                if self.until.is_some_and(|u| start >= u) {
                    return None;
                }
                (now < start + span).then_some(start + span)
            }
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("a downtime without an id".into());
        }
        if self.to <= self.from {
            return Err(format!("downtime {}: `to` is not after `from`", self.id));
        }
        if self.every == Every::Daily && self.to - self.from >= Duration::days(1) || self.every == Every::Weekly && self.to - self.from >= Duration::weeks(1) {
            return Err(format!("downtime {}: a recurring window longer than its period", self.id));
        }
        Ok(())
    }

    fn covers(&self, c: &Check, about: &str) -> bool {
        let pat = if self.checks.trim().is_empty() { "*" } else { self.checks.trim() };
        glob(pat, &format!("{}:{}", c.component, c.check)) && (self.node.is_empty() || self.node == about)
    }
}

/// One of moni's maintenance windows, as its file keeps it (the fields hlth reads).
#[derive(Debug, Clone, Deserialize)]
pub struct MoniWindow {
    pub id: String,
    pub asset_prefix: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    #[serde(default)]
    pub every: Every,
    #[serde(default)]
    pub until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// A moni window as hlth's, when its prefix names hlth's checks or a node.
pub fn from_moni(w: &MoniWindow) -> Option<Window> {
    let p = w.asset_prefix.trim();
    let (node, checks) = if let Some(n) = p.strip_prefix("node:") {
        (n.trim().to_string(), "*".to_string())
    } else if let Some(g) = p.strip_prefix("hlth:") {
        match g.split_once('/') {
            Some((n, g)) => (n.to_string(), g.to_string()),
            None => (String::new(), g.to_string()),
        }
    } else {
        return None;
    };
    Some(Window { id: w.id.clone(), checks, node, from: w.from, to: w.to, every: w.every, until: w.until, comment: w.comment.clone().unwrap_or_default() })
}

/// moni's maintenance file: the setting `moni.watch.maintenance`
/// (`AO_MONI_WATCH_MAINTENANCE`), else `$AO_HOME/config/moni/maintenance.yaml`.
pub fn moni_file(home: &Path) -> PathBuf {
    match std::env::var("AO_MONI_WATCH_MAINTENANCE").ok().filter(|v| !v.trim().is_empty() && v.trim() != "none") {
        Some(v) => PathBuf::from(v),
        None => home.join("config/moni/maintenance.yaml"),
    }
}

/// moni's windows that cover hlth's checks; an absent file has none, one
/// that does not read is said (the why).
pub fn load_moni(p: &Path) -> Result<Vec<Window>, String> {
    match std::fs::read_to_string(p) {
        Ok(t) if t.trim().is_empty() => Ok(Vec::new()),
        Ok(t) => serde_yaml::from_str::<Vec<MoniWindow>>(&t).map(|v| v.iter().filter_map(from_moni).collect()).map_err(|e| format!("{}: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// THE WINDOWS IN FORCE: hlth's own and moni's (each with its source).
#[derive(Debug, Clone, Default)]
pub struct Windows {
    pub own: Vec<Window>,
    pub moni: Vec<Window>,
}

impl Windows {
    /// The downtime covering `c` at `now` (`node`: the measuring node, the
    /// check's `about` when it names none); the one ending last wins.
    pub fn covering(&self, c: &Check, node: &str, now: DateTime<Utc>) -> Option<Downtime> {
        let about = if c.about.is_empty() { node } else { c.about.as_str() };
        let own = self.own.iter().map(|w| (w, "hlth"));
        let moni = self.moni.iter().map(|w| (w, "moni"));
        own.chain(moni)
            .filter(|(w, _)| w.covers(c, about))
            .filter_map(|(w, src)| w.current(now).map(|end| Downtime { id: w.id.clone(), source: src.into(), until: Some(end), comment: w.comment.clone() }))
            .max_by_key(|d| d.until)
    }
}

/// THE WINDOWS IN FORCE on an estate: hlth.yaml's and, unless switched
/// off (`maintenance.moni: false`), moni's — read anew at every call (moni's
/// file changes without a restart of the agent); one that does not read is
/// said on stderr and covers nothing.
pub fn in_force(cfg: &crate::config::Config, home: &Path) -> Windows {
    let mut w = Windows { own: cfg.downtimes.clone(), moni: Vec::new() };
    if cfg.maintenance.moni {
        let f = if cfg.maintenance.file.trim().is_empty() { moni_file(home) } else { PathBuf::from(cfg.maintenance.file.trim()) };
        match load_moni(&f) {
            Ok(m) => w.moni = m,
            Err(e) => eprintln!("hlth: moni's maintenance windows were not read — {e}"),
        }
    }
    w
}

/// Mark the checks a window covers now (`aoex hlth check`: no hold, no events).
pub fn mark(checks: &mut [Check], w: &Windows, node: &str, now: DateTime<Utc>) {
    for c in checks.iter_mut() {
        c.downtime = w.covering(c, node, now);
        if let Some(d) = &c.downtime {
            c.output = format!("{} — {}", words(d), c.output);
        }
    }
}

/// The words a covered check shows.
pub fn words(d: &Downtime) -> String {
    // (a person stopped the service: the words are complete)
    if d.source == crate::service_act::BY_HAND {
        return d.comment.clone();
    }
    let until = d.until.map(|u| format!(" until {}", u.format("%Y-%m-%d %H:%M UTC"))).unwrap_or_default();
    let why = if d.comment.is_empty() { String::new() } else { format!(": {}", d.comment) };
    format!("in downtime {} ({}){until}{why}", d.id, d.source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Status;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }
    fn w(checks: &str, node: &str, every: Every) -> Window {
        Window { id: "patch".into(), checks: checks.into(), node: node.into(), from: at("2026-12-20T22:00:00Z"), to: at("2026-12-21T00:00:00Z"), every, until: None, comment: "kernel".into() }
    }

    #[test]
    fn once_and_recurring() {
        let once = w("", "", Every::Once);
        assert_eq!(once.current(at("2026-12-20T23:00:00Z")), Some(at("2026-12-21T00:00:00Z")));
        assert_eq!(once.current(at("2026-12-21T00:00:00Z")), None, "to is exclusive");
        assert_eq!(once.current(at("2026-12-20T21:59:59Z")), None);
        let daily = w("", "", Every::Daily);
        assert_eq!(daily.current(at("2026-12-23T23:30:00Z")), Some(at("2026-12-24T00:00:00Z")));
        assert_eq!(daily.current(at("2026-12-23T12:00:00Z")), None);
        let mut weekly = w("", "", Every::Weekly);
        assert_eq!(weekly.current(at("2026-12-27T22:30:00Z")), Some(at("2026-12-28T00:00:00Z")));
        assert_eq!(weekly.current(at("2026-12-23T22:30:00Z")), None, "not that weekday");
        weekly.until = Some(at("2026-12-25T00:00:00Z"));
        assert_eq!(weekly.current(at("2026-12-27T22:30:00Z")), None, "past until");
        // negatives of the declaration
        assert!(w("", "", Every::Once).check().is_ok());
        let mut bad = w("", "", Every::Once);
        bad.to = bad.from;
        assert!(bad.check().unwrap_err().contains("not after"));
        let mut long = w("", "", Every::Daily);
        long.to = long.from + Duration::days(2);
        assert!(long.check().unwrap_err().contains("longer than its period"));
    }

    #[test]
    fn a_window_covers_by_glob_and_node() {
        let now = at("2026-12-20T23:00:00Z");
        let disk = Check::new("node", "disk:/home", Status::Fail, "disk", "/home");
        let ceph = Check::new("ceph", "quorum", Status::Warn, "quorum", "q").about("ao02");
        let ws = Windows { own: vec![w("node:disk:*", "ao01", Every::Once)], moni: vec![] };
        let d = ws.covering(&disk, "ao01", now).unwrap();
        assert_eq!((d.id.as_str(), d.source.as_str()), ("patch", "hlth"));
        assert!(words(&d).contains("in downtime patch (hlth) until 2026-12-21 00:00 UTC: kernel"));
        // negatives: another node, another check, outside the window
        assert!(ws.covering(&disk, "ao02", now).is_none());
        assert!(ws.covering(&ceph, "ao01", now).is_none());
        assert!(ws.covering(&disk, "ao01", at("2026-12-21T01:00:00Z")).is_none());
    }

    #[test]
    fn moni_windows_for_hlth() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("maintenance.yaml");
        std::fs::write(&f, "- {id: mw-1, asset_prefix: 'node:ao02', from: '2026-12-20T22:00:00Z', to: '2026-12-21T00:00:00Z', comment: reboot}\n- {id: mw-2, asset_prefix: 'hlth:ao03/ceph:*', from: '2026-12-20T22:00:00Z', to: '2026-12-21T00:00:00Z', every: daily}\n- {id: mw-3, asset_prefix: 'stor#fas1', from: '2026-12-20T22:00:00Z', to: '2026-12-21T00:00:00Z'}\n").unwrap();
        let ws = Windows { own: vec![], moni: load_moni(&f).unwrap() };
        assert_eq!(ws.moni.len(), 2, "moni's own assets are left to moni");
        let now = at("2026-12-20T23:00:00Z");
        let q2 = Check::new("ceph", "quorum", Status::Warn, "quorum", "q").about("ao02");
        assert_eq!(ws.covering(&q2, "ao01", now).unwrap().id, "mw-1");
        let q3 = Check::new("ceph", "quorum", Status::Warn, "quorum", "q").about("ao03");
        assert_eq!(ws.covering(&q3, "ao01", at("2026-12-22T23:00:00Z")).unwrap().source, "moni");
        assert!(ws.covering(&Check::new("node", "load", Status::Warn, "x", "y").about("ao03"), "ao01", now).is_none());
        // an absent file has none; a broken one is said
        assert!(load_moni(&d.path().join("none.yaml")).unwrap().is_empty());
        std::fs::write(&f, "{not: a list}").unwrap();
        assert!(load_moni(&f).is_err());
    }
}
