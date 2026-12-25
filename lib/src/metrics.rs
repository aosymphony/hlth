//! THE CHECK STATES AS METRICS — the agent's `/metrics` answer in the
//! OpenMetrics text format (`application/openmetrics-text; version=1.0.0`),
//! what a Prometheus server, an OpenTelemetry collector's Prometheus
//! receiver or obsv's scrape reads.
//!
//! One series per check and metric, labelled by the check's identity:
//!
//! - `hlth_check_status` — the held status: 0 pass, 1 warn, 2 fail;
//! - `hlth_check_observed` — the observed value, when it is a number (its unit a label);
//! - `hlth_check_held` — 1 while the hold keeps another status than the probe measured this run;
//! - `hlth_check_accepted` — 1 when the allow-list covers the check (shown, not counted);
//! - `hlth_status` — the answer's own status (the node's, or the estate as this node sees it);
//! - `hlth_checks` — the number of checks per status.
//!
//! Labels: `key` (the check's identity `<about>/<component>:<check>`),
//! `component`, `check`, `node` (who measured), `about` (what it is about),
//! `scope` (`ao`, `provider`), `probe` (the probe kind). No output text, no
//! detail and never a secret: the series carry what the health answer
//! carries in its status and observedValue fields, nothing more.

use std::fmt::Write;

use crate::check::{Answer, Check};
use crate::providers::Scope;
use crate::status::Status;

/// The media type of the `/metrics` answer.
pub const CONTENT_TYPE: &str = "application/openmetrics-text; version=1.0.0; charset=utf-8";

/// A status as a number: 0 pass, 1 warn, 2 fail.
pub fn number(s: Status) -> u8 {
    match s {
        Status::Pass => 0,
        Status::Warn => 1,
        Status::Fail => 2,
    }
}

/// A label value escaped as OpenMetrics wants it (backslash, quote, newline).
pub fn escape(v: &str) -> String {
    let mut o = String::with_capacity(v.len());
    for ch in v.chars() {
        match ch {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o
}

fn labels(c: &Check) -> String {
    let scope = Scope::of(c).word();
    let pairs = [("key", c.key()), ("component", c.component.clone()), ("check", c.check.clone()), ("node", c.node.clone()), ("about", c.about.clone()), ("scope", scope.to_string()), ("probe", c.probe.kind.clone())];
    pairs.iter().map(|(k, v)| format!("{k}=\"{}\"", escape(v))).collect::<Vec<_>>().join(",")
}

/// A number as OpenMetrics writes it (integers without a fraction).
fn num(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 { "+Inf".into() } else { "-Inf".into() }
    } else {
        format!("{v}")
    }
}

/// THE METRICS of one answer (`service` labels the answer's own series).
pub fn render(a: &Answer) -> String {
    let mut o = String::new();
    let family = |o: &mut String, name: &str, help: &str| {
        let _ = writeln!(o, "# TYPE {name} gauge");
        let _ = writeln!(o, "# HELP {name} {help}");
    };
    family(&mut o, "hlth_status", "The answer's status: 0 pass, 1 warn, 2 fail.");
    let _ = writeln!(o, "hlth_status{{service=\"{}\"}} {}", escape(&a.service), number(a.status));
    family(&mut o, "hlth_checks", "The number of checks per held status.");
    for s in [Status::Pass, Status::Warn, Status::Fail] {
        let n = a.checks.iter().filter(|c| c.status == s).count();
        let _ = writeln!(o, "hlth_checks{{service=\"{}\",status=\"{}\"}} {n}", escape(&a.service), s.as_str());
    }
    family(&mut o, "hlth_check_status", "The held status of a check: 0 pass, 1 warn, 2 fail.");
    for c in &a.checks {
        let _ = writeln!(o, "hlth_check_status{{{}}} {}", labels(c), number(c.status));
    }
    family(&mut o, "hlth_check_observed", "The observed value of a check, when it is a number (its unit a label).");
    for c in &a.checks {
        if let Some(v) = c.value.as_ref().and_then(serde_json::Value::as_f64) {
            let _ = writeln!(o, "hlth_check_observed{{{},unit=\"{}\"}} {}", labels(c), escape(&c.unit), num(v));
        }
    }
    family(&mut o, "hlth_check_held", "1 while the hold keeps another status than the probe measured this run.");
    for c in &a.checks {
        let _ = writeln!(o, "hlth_check_held{{{}}} {}", labels(c), u8::from(c.measured.is_some_and(|m| m != c.status)));
    }
    family(&mut o, "hlth_check_accepted", "1 when the allow-list covers the check: shown, not counted.");
    for c in &a.checks {
        let _ = writeln!(o, "hlth_check_accepted{{{}}} {}", labels(c), u8::from(c.accepted.is_some()));
    }
    family(&mut o, "hlth_check_suppressed", "1 while a check is not counted and its alert held: in a scheduled downtime, or unreachable through a failing parent.");
    for c in &a.checks {
        let why = if c.downtime.is_some() { "downtime" } else if c.unreachable.is_some() { "unreachable" } else { "" };
        let _ = writeln!(o, "hlth_check_suppressed{{{},why=\"{why}\"}} {}", labels(c), u8::from(!why.is_empty()));
    }
    o.push_str("# EOF\n");
    o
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
        let remote = Check::new("svc", "up \"a\"", Status::Fail, "port", "h:1").about("ao02").value(1.5, "ms");
        let prov = Check::new(crate::providers::COMPONENT, "reach", Status::Warn, "port", "p:1").about("sap/PRD").output("secret-free text");
        Answer::of("hlth@ao01", chrono::Utc::now(), vec![held, acc, remote, prov])
    }

    #[test]
    fn every_check_is_a_series() {
        let t = render(&answer());
        assert!(t.ends_with("# EOF\n"), "OpenMetrics ends with EOF");
        assert!(t.contains("hlth_status{service=\"hlth@ao01\"} 2"), "{t}");
        assert!(t.contains("hlth_checks{service=\"hlth@ao01\",status=\"fail\"} 2"), "{t}");
        assert!(t.contains("hlth_check_status{key=\"ceph:quorum\",component=\"ceph\",check=\"quorum\",node=\"ao01\",about=\"\",scope=\"ao\",probe=\"quorum\"} 0"), "{t}");
        assert!(t.contains("hlth_check_observed{key=\"ceph:quorum\",component=\"ceph\",check=\"quorum\",node=\"ao01\",about=\"\",scope=\"ao\",probe=\"quorum\",unit=\"monitors\"} 2"), "{t}");
        assert!(t.contains("hlth_check_held{key=\"ceph:quorum\"") && t.contains("probe=\"quorum\"} 1"), "{t}");
        assert!(t.contains("hlth_check_accepted{key=\"node:failed-unit:x.service\"") && t.contains("probe=\"unit\"} 1"), "{t}");
        assert!(t.contains("scope=\"provider\""), "a provider's check carries its scope");
        assert!(t.contains("unit=\"ms\"} 1.5"), "{t}");
        // a label value is escaped; no output text is in the metrics
        assert!(t.contains("check=\"up \\\"a\\\"\""), "{t}");
        assert!(!t.contains("secret-free text"));
        // each family declared once, before its samples
        assert!(t.contains("hlth_check_suppressed{key=\"ao02/svc:up \\\"a\\\"\"") , "{t}");
        for f in ["hlth_status", "hlth_checks", "hlth_check_status", "hlth_check_observed", "hlth_check_held", "hlth_check_accepted", "hlth_check_suppressed"] {
            assert_eq!(t.matches(&format!("# TYPE {f} gauge\n")).count(), 1, "{f}");
        }
    }

    #[test]
    fn numbers_and_escapes() {
        assert_eq!((number(Status::Pass), number(Status::Warn), number(Status::Fail)), (0, 1, 2));
        assert_eq!(escape("a\\b\"c\nd"), "a\\\\b\\\"c\\nd");
        assert_eq!(num(3.0), "3");
        assert_eq!(num(0.25), "0.25");
        assert_eq!(num(f64::NAN), "NaN");
        // negative: a value that is no number gives no observed series
        let c = Check::new("x", "y", Status::Pass, "command", "t").value("text", "");
        let t = render(&Answer::of("s", chrono::Utc::now(), vec![c]));
        assert!(!t.contains("hlth_check_observed{"), "{t}");
    }
}
