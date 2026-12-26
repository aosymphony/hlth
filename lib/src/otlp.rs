//! THE CHECK STATES PUSHED OVER OTLP — the same series `/metrics` answers
//! ([`crate::metrics`]), sent by the agent itself to an OTLP/HTTP metrics
//! receiver (obsv's intake, an OpenTelemetry collector) after every cheap
//! pass: for an estate where nothing may scrape the agent's port.
//!
//! OFF BY DEFAULT: the setting `hlth.otlp.endpoint` names the receiver's
//! metrics URL (`https://…/v1/metrics`; `http` to a loopback address only);
//! empty = no push. `hlth.otlp.token` is a secret reference (`env:`,
//! `file:`, `safe://…`) sent as a bearer token, resolved for each push and
//! never kept in a file of hlth's.
//!
//! The document is OTLP's JSON encoding of an ExportMetricsServiceRequest:
//! one resource (`service.name` = hlth, `service.instance.id` = the
//! answer's service, `service.version` = the release), one scope, one gauge
//! per metric family, one data point per check — the names, labels and
//! values of the OpenMetrics answer, so a dashboard reads either path. No
//! output text, no detail and never a secret.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use fndn_http::{Auth, Request, Transport};
use serde_json::{json, Value};

use crate::check::{Answer, Check};
use crate::metrics::number;
use crate::providers::Scope;
use crate::status::Status;

/// The instrumentation scope's name.
pub const SCOPE: &str = "hlth";
/// How the push names itself to the receiver.
pub const USER_AGENT: &str = "aoex-hlth otlp";
/// The longest a push may take: a slow receiver never delays a probe (the
/// push runs on its own thread) and never piles pushes up.
pub const LIMIT: Duration = Duration::from_secs(10);

fn attr(k: &str, v: &str) -> Value {
    json!({"key": k, "value": {"stringValue": v}})
}

fn attrs(c: &Check, more: &[(&str, &str)]) -> Vec<Value> {
    let scope = Scope::of(c).word();
    let key = c.key();
    let mut a: Vec<Value> = [("key", key.as_str()), ("component", c.component.as_str()), ("check", c.check.as_str()), ("node", c.node.as_str()), ("about", c.about.as_str()), ("scope", scope), ("probe", c.probe.kind.as_str())].iter().map(|(k, v)| attr(k, v)).collect();
    a.extend(more.iter().map(|(k, v)| attr(k, v)));
    a
}

/// One data point: OTLP JSON writes a 64-bit integer as a string.
fn point(attributes: Vec<Value>, nanos: &str, v: Result<i64, f64>) -> Value {
    let mut p = json!({"attributes": attributes, "timeUnixNano": nanos});
    match v {
        Ok(i) => p["asInt"] = json!(i.to_string()),
        Err(d) => p["asDouble"] = json!(d),
    }
    p
}

fn gauge(name: &str, description: &str, points: Vec<Value>) -> Value {
    json!({"name": name, "description": description, "gauge": {"dataPoints": points}})
}

/// THE DOCUMENT of one answer, as of its own time (`now` when it has none).
pub fn document(a: &Answer, release: &str, now: DateTime<Utc>) -> Value {
    let at = a.time.unwrap_or(now);
    let nanos = (at.timestamp_nanos_opt().unwrap_or(0).max(0) as u64).to_string();
    let service = [attr("service", &a.service)];
    let mut metrics = vec![gauge("hlth_status", "The answer's status: 0 pass, 1 warn, 2 fail.", vec![point(service.to_vec(), &nanos, Ok(i64::from(number(a.status))))])];
    let per_status = [Status::Pass, Status::Warn, Status::Fail]
        .iter()
        .map(|s| {
            let n = a.checks.iter().filter(|c| c.status == *s).count() as i64;
            point(vec![attr("service", &a.service), attr("status", s.as_str())], &nanos, Ok(n))
        })
        .collect();
    metrics.push(gauge("hlth_checks", "The number of checks per held status.", per_status));
    metrics.push(gauge("hlth_check_status", "The held status of a check: 0 pass, 1 warn, 2 fail.", a.checks.iter().map(|c| point(attrs(c, &[]), &nanos, Ok(i64::from(number(c.status))))).collect()));
    let observed: Vec<Value> = a
        .checks
        .iter()
        .filter_map(|c| c.value.as_ref().and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| point(attrs(c, &[("unit", c.unit.as_str())]), &nanos, Err(v))))
        .collect();
    if !observed.is_empty() {
        metrics.push(gauge("hlth_check_observed", "The observed value of a check, when it is a number (its unit a label).", observed));
    }
    metrics.push(gauge("hlth_check_held", "1 while the hold keeps another status than the probe measured this run.", a.checks.iter().map(|c| point(attrs(c, &[]), &nanos, Ok(i64::from(c.measured.is_some_and(|m| m != c.status))))).collect()));
    metrics.push(gauge("hlth_check_accepted", "1 when the allow-list covers the check: shown, not counted.", a.checks.iter().map(|c| point(attrs(c, &[]), &nanos, Ok(i64::from(c.accepted.is_some())))).collect()));
    let suppressed = a
        .checks
        .iter()
        .map(|c| {
            let why = if c.downtime.is_some() { "downtime" } else if c.unreachable.is_some() { "unreachable" } else { "" };
            point(attrs(c, &[("why", why)]), &nanos, Ok(i64::from(!why.is_empty())))
        })
        .collect();
    metrics.push(gauge("hlth_check_suppressed", "1 while a check is not counted and its alert held: in a scheduled downtime, or unreachable through a failing parent.", suppressed));
    json!({
        "resourceMetrics": [{
            "resource": {"attributes": [attr("service.name", "hlth"), attr("service.instance.id", &a.service), attr("service.version", release)]},
            "scopeMetrics": [{"scope": {"name": SCOPE, "version": release}, "metrics": metrics}],
        }]
    })
}

/// Where the push goes and how it signs in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// the receiver's metrics URL; empty = no push
    pub endpoint: String,
    /// a secret reference for the bearer token; empty = none
    pub token: String,
}

impl Target {
    pub fn is_on(&self) -> bool {
        !self.endpoint.trim().is_empty()
    }
}

/// A setting's endpoint, checked where it is read: an absolute `https` URL,
/// or `http` (a loopback receiver — the transport refuses `http` elsewhere).
pub fn check_endpoint(raw: &str) -> Result<(), String> {
    let r = raw.trim();
    let rest = r.strip_prefix("https://").or_else(|| r.strip_prefix("http://")).ok_or_else(|| "must be an http(s) URL of an OTLP metrics receiver (https://host:4318/v1/metrics)".to_string())?;
    if rest.is_empty() || rest.starts_with('/') || r.chars().any(char::is_whitespace) {
        return Err("names no host".into());
    }
    if rest.split('/').next().is_some_and(|authority| authority.contains('@')) {
        return Err("carries credentials — the token is the setting hlth.otlp.token, a secret reference".into());
    }
    Ok(())
}

/// A setting's token, checked where it is read: a reference, never the value.
pub fn check_token(raw: &str) -> Result<(), String> {
    fndn_prim::secret::SecretRef::parse(raw.trim()).map(|_| ()).map_err(|e| format!("is no secret reference (env:NAME, file:/path, safe://…): {e}"))
}

/// PUSH one answer over a transport. Ok = the receiver took it (2xx).
pub fn push_over(transport: &dyn Transport, target: &Target, a: &Answer, release: &str, now: DateTime<Utc>) -> Result<(), String> {
    let body = serde_json::to_string(&document(a, release, now)).map_err(|e| e.to_string())?;
    let mut req = Request::post(target.endpoint.trim()).map_err(|e| e.to_string())?.header("User-Agent", USER_AGENT).json_text(body).timeout(LIMIT).max_response(64 * 1024);
    if !target.token.trim().is_empty() {
        let r = fndn_prim::secret::SecretRef::parse(target.token.trim()).map_err(|e| format!("hlth.otlp.token: {e}"))?;
        let s = r.resolve("hlth", "the OTLP push of the check states").map_err(|e| format!("hlth.otlp.token ({}): {e}", r.shown()))?;
        req = req.auth(Auth::Bearer(Arc::new(s)));
    }
    let shown = req.shown_url();
    match transport.send(req) {
        Ok(r) if r.is_success() => Ok(()),
        Ok(r) => Err(format!("{shown} answered HTTP {}", r.status)),
        Err(e) => Err(format!("{shown}: {e}")),
    }
}

/// PUSH one answer (the process's HTTP client).
pub fn push(target: &Target, a: &Answer, release: &str) -> Result<(), String> {
    push_over(fndn_http::Http::blocking(), target, a, release, Utc::now())
}

/// What the agent says about its pushes: a failure once (not every
/// interval), the recovery once.
#[derive(Debug, Default)]
pub struct Said {
    failing: Option<String>,
}

impl Said {
    /// The line to write for this push's outcome, if any.
    pub fn line(&mut self, outcome: &Result<(), String>) -> Option<String> {
        match outcome {
            Err(e) if self.failing.as_deref() != Some(e.as_str()) => {
                self.failing = Some(e.clone());
                Some(format!("hlth: the OTLP push failed — {e} (said once; the checks go on, /metrics answers as before)"))
            }
            Err(_) => None,
            Ok(()) => self.failing.take().map(|_| "hlth: the OTLP push works again".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Accepted;

    fn answer() -> Answer {
        let mut held = Check::new("ceph", "quorum", Status::Pass, "quorum", "q").value(2, "monitors");
        held.measured = Some(Status::Warn);
        held.node = "ao01".into();
        let mut acc = Check::new("node", "failed-unit:x.service", Status::Fail, "unit", "x");
        acc.accepted = Some(Accepted { reason: "known".into(), owner: "ops".into(), review: "2099-01-01".into() });
        let remote = Check::new("svc", "up", Status::Fail, "port", "h:1").about("ao02").value(1.5, "ms").output("secret-free text");
        let text = Check::new("x", "y", Status::Pass, "command", "t").value("words", "");
        Answer::of("hlth@ao01", DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").unwrap().with_timezone(&Utc), vec![held, acc, remote, text])
    }

    fn metric<'a>(d: &'a Value, name: &str) -> &'a Value {
        d["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].as_array().unwrap().iter().find(|m| m["name"] == name).unwrap_or_else(|| panic!("no metric {name}"))
    }

    fn has_attr(p: &Value, k: &str, v: &str) -> bool {
        p["attributes"].as_array().unwrap().iter().any(|a| a["key"] == k && a["value"]["stringValue"] == v)
    }

    #[test]
    fn the_document_carries_the_metrics_answer() {
        let d = document(&answer(), "v9", Utc::now());
        let res = &d["resourceMetrics"][0]["resource"]["attributes"];
        assert!(res.as_array().unwrap().iter().any(|a| a["key"] == "service.instance.id" && a["value"]["stringValue"] == "hlth@ao01"), "{res}");
        assert_eq!(d["resourceMetrics"][0]["scopeMetrics"][0]["scope"]["name"], "hlth");
        // the answer's status, as an integer written as a string, at the answer's time
        let s = &metric(&d, "hlth_status")["gauge"]["dataPoints"][0];
        assert_eq!(s["asInt"], "2");
        assert_eq!(s["timeUnixNano"], "1767323045000000000");
        // one point per check, labelled as /metrics labels it
        let st = metric(&d, "hlth_check_status")["gauge"]["dataPoints"].as_array().unwrap();
        assert_eq!(st.len(), 4);
        let q = st.iter().find(|p| has_attr(p, "key", "ceph:quorum")).unwrap();
        assert!(has_attr(q, "node", "ao01") && has_attr(q, "probe", "quorum") && has_attr(q, "scope", "ao"), "{q}");
        assert_eq!(q["asInt"], "0");
        // observed: numbers only, as doubles, with their unit
        let ob = metric(&d, "hlth_check_observed")["gauge"]["dataPoints"].as_array().unwrap();
        assert_eq!(ob.len(), 2, "a value that is no number gives no point");
        let ms = ob.iter().find(|p| has_attr(p, "unit", "ms")).unwrap();
        assert_eq!(ms["asDouble"], 1.5);
        assert!(has_attr(ms, "key", "ao02/svc:up"));
        // held, accepted, the per-status counts
        let held = metric(&d, "hlth_check_held")["gauge"]["dataPoints"].as_array().unwrap();
        assert_eq!(held.iter().find(|p| has_attr(p, "key", "ceph:quorum")).unwrap()["asInt"], "1");
        let acc = metric(&d, "hlth_check_accepted")["gauge"]["dataPoints"].as_array().unwrap();
        assert_eq!(acc.iter().find(|p| has_attr(p, "key", "node:failed-unit:x.service")).unwrap()["asInt"], "1");
        let n = metric(&d, "hlth_checks")["gauge"]["dataPoints"].as_array().unwrap();
        assert_eq!(n.iter().find(|p| has_attr(p, "status", "fail")).unwrap()["asInt"], "2");
        // no output text travels
        assert!(!d.to_string().contains("secret-free text"));
    }

    #[test]
    fn no_number_no_observed_family() {
        let c = Check::new("x", "y", Status::Pass, "command", "t");
        let d = document(&Answer::of("s", Utc::now(), vec![c]), "v9", Utc::now());
        assert!(d["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].as_array().unwrap().iter().all(|m| m["name"] != "hlth_check_observed"));
    }

    #[test]
    fn a_push_posts_json_and_reads_the_answer() {
        let m = fndn_http::Mock::new();
        m.answer(200, "{}");
        let t = Target { endpoint: "http://127.0.0.1:4318/v1/metrics".into(), token: String::new() };
        push_over(&m, &t, &answer(), "v9", Utc::now()).unwrap();
        let seen = m.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, fndn_http::Method::Post);
        assert_eq!(seen[0].header("content-type"), Some("application/json"));
        assert_eq!(seen[0].header("authorization"), None);
        let sent: Value = serde_json::from_slice(&seen[0].body).unwrap();
        assert_eq!(metric(&sent, "hlth_status")["gauge"]["dataPoints"][0]["asInt"], "2");
        // negative: a receiver that refuses is an error naming the code, never a silent pass
        m.answer(503, "busy");
        let e = push_over(&m, &t, &answer(), "v9", Utc::now()).unwrap_err();
        assert!(e.contains("HTTP 503"), "{e}");
        // negative: a transport error is said with the place
        m.fail(fndn_http::Error::Timeout { method: fndn_http::Method::Post, url: "http://127.0.0.1:4318/v1/metrics".into(), after: LIMIT });
        let e = push_over(&m, &t, &answer(), "v9", Utc::now()).unwrap_err();
        assert!(e.contains("127.0.0.1:4318"), "{e}");
    }

    #[test]
    fn the_token_is_a_reference_sent_as_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tok");
        std::fs::write(&f, "t0ken\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let m = fndn_http::Mock::new();
        let t = Target { endpoint: "https://obsv.example:4318/v1/metrics".into(), token: format!("file:{}", f.display()) };
        push_over(&m, &t, &answer(), "v9", Utc::now()).unwrap();
        assert_eq!(m.seen()[0].header("authorization"), Some("Bearer t0ken"));
        // negative: a reference that does not resolve stops the push before anything is sent
        let bad = Target { endpoint: t.endpoint.clone(), token: format!("file:{}", dir.path().join("absent").display()) };
        let e = push_over(&m, &bad, &answer(), "v9", Utc::now()).unwrap_err();
        assert!(e.contains("hlth.otlp.token"), "{e}");
        assert_eq!(m.seen().len(), 1, "nothing was sent");
    }

    #[test]
    fn the_settings_are_checked_where_they_are_read() {
        assert!(check_endpoint("https://obsv.example:4318/v1/metrics").is_ok());
        assert!(check_endpoint("http://127.0.0.1:4318/v1/metrics").is_ok());
        assert!(check_endpoint("obsv.example:4318").is_err());
        assert!(check_endpoint("https://").is_err());
        assert!(check_endpoint("https://user:pw@obsv.example/v1/metrics").unwrap_err().contains("hlth.otlp.token"));
        assert!(check_token("env:OBSV_TOKEN").is_ok());
        assert!(check_token("plain-value").is_err(), "a token by value is refused");
        assert!(!Target::default().is_on());
    }

    #[test]
    fn a_failure_is_said_once_and_the_recovery_once() {
        let mut s = Said::default();
        assert!(s.line(&Ok(())).is_none());
        assert!(s.line(&Err("x answered HTTP 503".into())).unwrap().contains("HTTP 503"));
        assert!(s.line(&Err("x answered HTTP 503".into())).is_none());
        assert!(s.line(&Err("x: timeout".into())).is_some(), "another failure is said");
        assert_eq!(s.line(&Ok(())).as_deref(), Some("hlth: the OTLP push works again"));
        assert!(s.line(&Ok(())).is_none());
    }
}
