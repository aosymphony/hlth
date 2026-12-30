//! ONE CHECK'S RESULT and THE HEALTH ANSWER (`application/health+json`).
//!
//! A check carries its component, its name, the measurement (value +
//! unit), the time, `output` (the reason in words), the probe that produced
//! it (kind and target) and the node it was measured from. The answer
//! (`/health`) holds the checks under `"<component>:<check>"` keys, the
//! worst status of the counted checks on top and — the reason travels up —
//! the key of the check that decided it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::status::Status;

/// The media type of every health answer.
pub use fndn_health::MEDIA_TYPE;

/// What produced a check: the probe kind and its target.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    /// port | unit | request | quorum | disk | certificate | secret | backup | token | command | agent
    pub kind: String,
    /// what it probed (`ao02:5433`, `ceph-mon@ao02`, `https://…/health/ready`, `/home`)
    pub target: String,
}

/// An allow-list entry that covers a check (known and accepted).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Accepted {
    pub reason: String,
    pub owner: String,
    /// YYYY-MM-DD
    pub review: String,
}

/// ONE CHECK'S RESULT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub component: String,
    /// the check's name within its component (`disk:/home`, `quorum`, `ready:ao02`)
    pub check: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "observedValue")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty", rename = "observedUnit")]
    pub unit: String,
    pub time: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    pub probe: Probe,
    /// the node whose agent measured it
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node: String,
    /// the node the check is about (the measured one; a peer's for a remote probe)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// since when the (held) status is what it is
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    /// the status the probe measured this run, before the hold (when it differs)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<Status>,
    /// covered by the allow-list: shown, not counted
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Accepted>,
    /// the probe's raw output (a command's last lines; never a secret)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// covered by a scheduled downtime (crate::downtime): shown, not counted, no alert
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downtime: Option<crate::downtime::Downtime>,
    /// the failing parent it is unreachable through (crate::deps): shown, not counted, its alert held
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreachable: Option<String>,
    /// the probe itself saw that the status stands (a unit not active for the
    /// better part of a minute): published at once, not held for a second run
    #[serde(skip)]
    pub stands: bool,
    /// the checks this one says nothing could be learned of (globs over their
    /// keys): missing in this pass, they are not over, they stay as they are
    #[serde(skip)]
    pub unseen: Vec<String>,
}

impl Check {
    pub fn new(component: &str, check: &str, status: Status, kind: &str, target: &str) -> Self {
        Check {
            component: component.into(),
            check: check.into(),
            status,
            value: None,
            unit: String::new(),
            time: Utc::now(),
            output: String::new(),
            probe: Probe { kind: kind.into(), target: target.into() },
            node: String::new(),
            about: String::new(),
            since: None,
            measured: None,
            accepted: None,
            detail: String::new(),
            downtime: None,
            unreachable: None,
            stands: false,
            unseen: Vec::new(),
        }
    }
    /// The place could not be looked at: no word about the checks `globs`.
    pub fn unseen(mut self, globs: &[&str]) -> Self {
        self.unseen = globs.iter().map(|g| g.to_string()).collect();
        self
    }
    pub fn value(mut self, v: impl Into<Value>, unit: &str) -> Self {
        self.value = Some(v.into());
        self.unit = unit.into();
        self
    }
    pub fn output(mut self, o: impl Into<String>) -> Self {
        self.output = o.into();
        self
    }
    pub fn detail(mut self, d: impl Into<String>) -> Self {
        let d: String = d.into();
        // the last lines only: a check is an answer, not a log
        let lines: Vec<&str> = d.trim().lines().collect();
        let keep = lines.len().saturating_sub(20);
        self.detail = lines[keep..].join("\n");
        self
    }
    pub fn about(mut self, node: &str) -> Self {
        self.about = node.into();
        self
    }
    /// `<about>/<component>:<check>` — the identity of a check in the
    /// estate (the hold, the alert, `explain`)
    pub fn key(&self) -> String {
        if self.about.is_empty() {
            format!("{}:{}", self.component, self.check)
        } else {
            format!("{}/{}:{}", self.about, self.component, self.check)
        }
    }
    /// The draft's `affectedEndpoints`: the URL a check probed, while the
    /// check is not pass (the draft omits it for a passing check). A target
    /// that is no http(s) URL (a port, a unit, a path) is no endpoint; a
    /// URL's user part and query are never shown.
    pub fn affected_endpoint(&self) -> Option<String> {
        if self.status == Status::Pass {
            return None;
        }
        let t = self.probe.target.trim();
        let (scheme, rest) = t.split_once("://").filter(|(s, _)| *s == "http" || *s == "https")?;
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, String::new()));
        let host = authority.rsplit('@').next().unwrap_or_default();
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return None;
        }
        Some(format!("{scheme}://{host}{path}"))
    }

    /// The draft's `notes`: why a check is shown and not counted, and a
    /// status the hold keeps against this run's measurement.
    pub fn notes(&self) -> Vec<String> {
        let mut n = Vec::new();
        if let Some(a) = &self.accepted {
            n.push(format!("accepted by the allow-list, not counted: {} (owner {}, review {})", a.reason, a.owner, a.review));
        }
        if let Some(d) = &self.downtime {
            n.push(match d.source.as_str() {
                crate::service_act::BY_HAND => format!("{}: not counted, no alert", d.comment),
                s => format!("in the scheduled downtime {} ({s}): not counted, no alert", d.id),
            });
        }
        if let Some(p) = &self.unreachable {
            n.push(format!("unreachable through {p}: not counted, its alert held"));
        }
        if let Some(m) = self.measured.filter(|m| *m != self.status) {
            n.push(format!("held at {}: this run measured {}", self.status.as_str(), m.as_str()));
        }
        n
    }

    /// Counted in the roll-up: not covered by the allow-list, not in a
    /// downtime, not unreachable through a failing parent.
    pub fn counted(&self) -> bool {
        self.accepted.is_none() && self.downtime.is_none() && self.unreachable.is_none()
    }
}

/// THE ANSWER of one agent (or the merged view): the status, the deciding
/// check, the checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub status: Status,
    /// `hlth@<node>` or `hlth@estate`
    pub service: String,
    pub time: Option<DateTime<Utc>>,
    /// the counted check that decided a warn or a fail (the reason travels up)
    pub reason: Option<String>,
    pub checks: Vec<Check>,
}

impl Answer {
    pub fn of(service: &str, time: DateTime<Utc>, mut checks: Vec<Check>) -> Self {
        checks.sort_by(|a, b| (a.about.as_str(), a.component.as_str(), a.check.as_str()).cmp(&(b.about.as_str(), b.component.as_str(), b.check.as_str())));
        let (status, reason) = rollup(&checks);
        Answer { status, service: service.into(), time: Some(time), reason, checks }
    }

    /// The draft's root `notes`: how many checks are shown and not counted.
    pub fn notes(&self) -> Vec<String> {
        let count = |f: &dyn Fn(&Check) -> bool| self.checks.iter().filter(|c| f(c)).count();
        let (acc, down, unr) = (count(&|c| c.accepted.is_some()), count(&|c| c.downtime.is_some()), count(&|c| c.unreachable.is_some()));
        let mut n = Vec::new();
        if acc > 0 {
            n.push(format!("{acc} check(s) accepted by the allow-list: shown, not counted"));
        }
        if down > 0 {
            n.push(format!("{down} check(s) in a scheduled downtime: shown, not counted"));
        }
        if unr > 0 {
            n.push(format!("{unr} check(s) unreachable through a failing parent: shown, not counted"));
        }
        n
    }

    /// The `application/health+json` document: `status`, `serviceId`,
    /// `output` (the reason), `checks` keyed `"<component>:<check>"` (a
    /// remote one `"<node>/<component>:<check>"`), each an array of one.
    pub fn to_health_json(&self, release: &str) -> Value {
        let mut checks = serde_json::Map::new();
        for c in &self.checks {
            let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
            if let Value::Object(o) = &mut v {
                o.insert("componentId".into(), json!(c.component));
                o.insert("componentType".into(), json!("component"));
                o.remove("component");
                // the draft's optional fields: the endpoint a troubled check is about, what a reader should know
                if let Some(e) = c.affected_endpoint() {
                    o.insert("affectedEndpoints".into(), json!([e]));
                }
                let notes = c.notes();
                if !notes.is_empty() {
                    o.insert("notes".into(), json!(notes));
                }
            }
            if let Some(a) = checks.entry(c.key()).or_insert_with(|| json!([])).as_array_mut() {
                a.push(v);
            }
        }
        let output = match &self.reason {
            Some(k) => self.checks.iter().find(|c| &c.key() == k).map(|c| format!("{k}: {}", c.output)).unwrap_or_else(|| k.clone()),
            None => String::new(),
        };
        let mut doc = json!({
            "status": self.status.as_str(),
            "version": "1",
            "releaseId": release,
            "serviceId": self.service,
            "description": "AO health — the checks of the platform (family hlth)",
            "checks": checks,
        });
        if let Some(t) = self.time {
            doc["time"] = json!(t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        if !output.is_empty() {
            doc["output"] = json!(output);
        }
        doc["links"] = json!({"alternate": "/metrics", "describedby": "/health/model", "related": "/health/report"});
        let notes = self.notes();
        if !notes.is_empty() {
            doc["notes"] = json!(notes);
        }
        doc
    }

    /// Read a health+json document back (an agent's `/health`, a daemon's
    /// health answer): the checks it carries with their keys restored.
    pub fn from_health_json(v: &Value) -> Option<Answer> {
        let status = Status::parse(v.get("status")?.as_str()?)?;
        let mut checks = Vec::new();
        if let Some(m) = v.get("checks").and_then(Value::as_object) {
            for (_, arr) in m {
                for c in arr.as_array().cloned().unwrap_or_default() {
                    let mut c = c;
                    if let Value::Object(o) = &mut c {
                        if let Some(id) = o.remove("componentId") {
                            o.insert("component".into(), id);
                        }
                        o.remove("componentType");
                    }
                    if let Ok(c) = serde_json::from_value::<Check>(c) {
                        checks.push(c);
                    }
                }
            }
        }
        let time = v.get("time").and_then(Value::as_str).and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&Utc));
        let service = v.get("serviceId").and_then(Value::as_str).unwrap_or_default().to_string();
        let reason = v.get("output").and_then(Value::as_str).map(|o| o.split(": ").next().unwrap_or(o).to_string()).filter(|s| !s.is_empty());
        Some(Answer { status, service, time, reason, checks })
    }
}

/// THE ROLL-UP of checks: the worst counted status, and the first counted
/// check of that status (by key) as the reason. Rules, not averages: a
/// service's member rule is a check of its own (`keycloak:ready`), so the
/// roll-up only ever takes the worst.
pub fn rollup(checks: &[Check]) -> (Status, Option<String>) {
    let status = Status::worst_of(checks.iter().filter(|c| c.counted()).map(|c| c.status));
    if status == Status::Pass {
        return (status, None);
    }
    let reason = checks.iter().filter(|c| c.counted() && c.status == status).map(Check::key).min();
    (status, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(comp: &str, name: &str, s: Status) -> Check {
        Check::new(comp, name, s, "disk", "/").output(format!("{comp} {name} {s}"))
    }

    #[test]
    fn rollup_takes_the_worst_and_names_it() {
        let checks = vec![c("node", "disk:/", Status::Pass), c("ceph", "quorum", Status::Warn), c("node", "load", Status::Pass)];
        assert_eq!(rollup(&checks), (Status::Warn, Some("ceph:quorum".into())));
        assert_eq!(rollup(&[]), (Status::Pass, None));
    }

    #[test]
    fn rollup_ignores_accepted_failures() {
        let mut f = c("node", "failed-unit:pmlogger_farm.service", Status::Fail);
        f.accepted = Some(Accepted { reason: "known".into(), owner: "ops".into(), review: "2099-01-01".into() });
        assert_eq!(rollup(&[f.clone(), c("node", "disk:/", Status::Pass)]), (Status::Pass, None));
        // negative: the same failure not accepted decides
        f.accepted = None;
        assert_eq!(rollup(&[f.clone()]).0, Status::Fail);
        // a failure in a downtime is not counted either
        f.downtime = Some(crate::downtime::Downtime { id: "patch".into(), source: "hlth".into(), until: None, comment: String::new() });
        assert_eq!(rollup(&[f]), (Status::Pass, None));
    }

    #[test]
    fn the_drafts_optional_fields() {
        let ok = Check::new("web", "up", Status::Pass, "request", "https://a.example/health");
        let bad = Check::new("web", "ready", Status::Fail, "request", "https://probe:pw@a.example:8443/health/ready?token=t#x");
        let port = Check::new("db", "port", Status::Fail, "port", "ao02:5433");
        let mut acc = c("node", "unit", Status::Fail);
        acc.accepted = Some(Accepted { reason: "known".into(), owner: "ops".into(), review: "2099-01-01".into() });
        let mut held = c("ceph", "quorum", Status::Pass);
        held.measured = Some(Status::Warn);
        let mut unr = c("svc", "x", Status::Fail);
        unr.unreachable = Some("net:uplink".into());
        // affectedEndpoints: a troubled check's URL only — no user part, no query; never for a pass, never for a target that is no URL
        assert_eq!(ok.affected_endpoint(), None);
        assert_eq!(bad.affected_endpoint().as_deref(), Some("https://a.example:8443/health/ready"));
        assert_eq!(port.affected_endpoint(), None);
        assert_eq!(held.notes(), ["held at pass: this run measured warn"]);
        assert!(unr.notes()[0].contains("unreachable through net:uplink"));
        let a = Answer::of("hlth@ao01", Utc::now(), vec![ok, bad, port, acc, held, unr]);
        let doc = a.to_health_json("v9");
        assert_eq!(doc["checks"]["web:ready"][0]["affectedEndpoints"], json!(["https://a.example:8443/health/ready"]));
        assert!(doc["checks"]["web:up"][0].get("affectedEndpoints").is_none() && doc["checks"]["web:up"][0].get("notes").is_none());
        assert!(doc["checks"]["node:unit"][0]["notes"][0].as_str().unwrap().starts_with("accepted by the allow-list, not counted: known"));
        assert_eq!(doc["links"]["alternate"], "/metrics");
        assert_eq!(doc["notes"], json!(["1 check(s) accepted by the allow-list: shown, not counted", "1 check(s) unreachable through a failing parent: shown, not counted"]));
        let shown = doc["checks"]["web:ready"][0]["affectedEndpoints"].to_string();
        assert!(!shown.contains("token=t") && !shown.contains("pw"), "{shown}");
        // read back: the optional fields change no check
        assert_eq!(Answer::from_health_json(&doc).unwrap().checks, a.checks);
        // negative: nothing to note, no root notes
        assert!(Answer::of("s", Utc::now(), vec![c("a", "b", Status::Pass)]).to_health_json("v9").get("notes").is_none());
    }

    #[test]
    fn health_json_round_trip() {
        let a = Answer::of("hlth@ao01", Utc::now(), vec![c("ceph", "quorum", Status::Warn).value(2, "monitors"), c("node", "disk:/home", Status::Pass).about("ao02")]);
        let doc = a.to_health_json("v1.1.5");
        assert_eq!(doc["status"], "warn");
        assert_eq!(doc["checks"]["ceph:quorum"][0]["componentId"], "ceph");
        assert_eq!(doc["checks"]["ceph:quorum"][0]["observedValue"], 2);
        assert_eq!(doc["checks"]["ao02/node:disk:/home"][0]["status"], "pass");
        assert!(doc["output"].as_str().unwrap().starts_with("ceph:quorum: "));
        let back = Answer::from_health_json(&doc).unwrap();
        assert_eq!(back.status, Status::Warn);
        assert_eq!(back.checks.len(), 2);
        assert_eq!(back.reason.as_deref(), Some("ceph:quorum"));
        // negative: no status, no answer
        assert!(Answer::from_health_json(&json!({"checks": {}})).is_none());
        assert!(Answer::from_health_json(&json!({"status": "whatever"})).is_none());
    }

    #[test]
    fn detail_keeps_the_last_lines() {
        let long: String = (0..50).map(|i| format!("line {i}\n")).collect();
        let k = Check::new("x", "y", Status::Pass, "command", "t").detail(long);
        assert_eq!(k.detail.lines().count(), 20);
        assert!(k.detail.ends_with("line 49"));
    }
}
