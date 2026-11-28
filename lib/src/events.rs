//! hlth's EVENTS: a published state change of a check (pass → warn → fail
//! and back) handed to the shared notifier, family ntfr, `aoex ntfr send`
//! ([`notifier_call`]: `AO_NOTIFY_BIN`, else `aoex-ntfr`), which routes it
//! by `$AO_HOME/config/hlth/notify.toml` over `$AO_HOME/config/ntfr/notify.toml`.
//! ntfr's shipped route `hlth-alertmanager` sends every `hlth.*` event to
//! every `alertmanager` channel of the central file (POST /api/v2/alerts);
//! the recovery to pass resolves the alert (`endsAt`). No channel
//! configured: nothing is sent and nothing is said.
//!
//! Two sets of events, one per scope (`hlth.ao.check.*`, `hlth.provider.check.*`),
//! labelled `scope`; a provider's carry `provider`, `class`, `subclass`.
//! One alert per check (dedup key `hlth.<scope>:<about>:<key>`). A
//! change between warn and fail resolves the open alert and raises the new
//! one — Alertmanager keeps an alert's severity as it opened.
//!
//! A process call, not a linked crate: raising NEVER fails or slows the
//! agent — the call is given [`DEFAULT_TIMEOUT_SECS`]
//! (`AO_HLTH_NOTIFY_TIMEOUT_SECS`); what went wrong is one line on stderr.
//! `AO_HLTH_NOTIFY=off` switches hlth's events off.

use std::io::Read;
use std::time::{Duration, Instant};

use crate::check::Check;
use crate::hold::Change;
use crate::providers::Scope;
use crate::status::Status;

pub const OFF_SWITCH: &str = "AO_HLTH_NOTIFY";
pub const TIMEOUT_ENV: &str = "AO_HLTH_NOTIFY_TIMEOUT_SECS";
pub const DEFAULT_TIMEOUT_SECS: u64 = 5;

/// THE EVENTS hlth RAISES: name, severity, what it says — one set per
/// scope, so a route sends AO health to the platform's on-call and provider
/// health to the estate's operations (`hlth.ao.*`, `hlth.provider.*`).
pub const EVENTS: &[(&str, &str, &str)] = &[
    ("hlth.ao.check.fail", "critical", "a check of AO's platform turned fail (held for its runs)"),
    ("hlth.ao.check.warn", "warning", "a check of AO's platform turned warn: degraded but serving, or one failure from a fail"),
    ("hlth.ao.check.pass", "info", "a check of AO's platform recovered to pass; resolves its hlth.ao.check.warn / hlth.ao.check.fail"),
    ("hlth.provider.check.fail", "critical", "a provider's check turned fail: unreachable, the login refused, its own health or its assets failing"),
    ("hlth.provider.check.warn", "warning", "a provider's check turned warn"),
    ("hlth.provider.check.pass", "info", "a provider's check recovered to pass; resolves its hlth.provider.check.warn / hlth.provider.check.fail"),
];

pub fn severity_of(event: &str) -> &'static str {
    EVENTS.iter().find(|(e, _, _)| *e == event).map(|(_, s, _)| *s).unwrap_or("info")
}

/// ONE EVENT: the arguments of `aoex ntfr send`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notice {
    pub event: String,
    pub severity: &'static str,
    pub title: String,
    pub text: String,
    pub labels: Vec<(String, String)>,
    pub fields: Vec<(String, String)>,
    pub resolve: bool,
    pub dedup: String,
}

impl Notice {
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = ["send", "--json", "--event", &self.event, "--severity", self.severity, "--title", &self.title].iter().map(|s| s.to_string()).collect();
        if !self.text.is_empty() {
            a.push("--text".into());
            a.push(self.text.clone());
        }
        for (k, v) in &self.labels {
            a.push("--label".into());
            a.push(format!("{k}={v}"));
        }
        for (k, v) in &self.fields {
            a.push("--field".into());
            a.push(format!("{k}={v}"));
        }
        if self.resolve {
            a.push("--action".into());
            a.push("resolve".into());
        }
        if !self.dedup.is_empty() {
            a.push("--dedup-key".into());
            a.push(self.dedup.clone());
        }
        a
    }
}

/// What a provider's notice adds: its class and subclass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderLabels {
    pub class: String,
    pub subclass: String,
}

fn notice(c: &Check, node: &str, s: Status, resolve: bool, prov: Option<&ProviderLabels>) -> Notice {
    let scope = Scope::of(c);
    let event = format!("hlth.{}.check.{}", scope.word(), s.as_str());
    let about = if c.about.is_empty() { node } else { c.about.as_str() };
    let title = if resolve { format!("hlth: {about} {}:{} recovered", c.component, c.check) } else { format!("hlth: {about} {}:{} is {s}", c.component, c.check) };
    let mut labels = vec![("scope".to_string(), scope.word().to_string())];
    match scope {
        Scope::Ao => labels.push(("node".to_string(), about.to_string())),
        Scope::Provider => {
            labels.push(("provider".to_string(), about.to_string()));
            if let Some(p) = prov {
                labels.push(("class".to_string(), p.class.clone()));
                labels.push(("subclass".to_string(), p.subclass.clone()));
            }
        }
    }
    labels.push(("component".to_string(), c.component.clone()));
    labels.push(("check".to_string(), c.check.clone()));
    labels.retain(|(_, v)| !v.is_empty());
    let mut fields = vec![("probe".to_string(), format!("{} {}", c.probe.kind, c.probe.target)), ("reporter".to_string(), node.to_string())];
    if let Some(v) = &c.value {
        fields.push(("value".into(), format!("{}{}", v, if c.unit.is_empty() { String::new() } else { format!(" {}", c.unit) })));
    }
    Notice { severity: severity_of(&event), event, title, text: c.output.clone(), labels, fields, resolve, dedup: format!("hlth.{}:{about}:{}", scope.word(), c.key()) }
}

/// THE NOTICES of one published change: to pass = the resolution; to warn
/// or fail = (the resolution of the open one, when there was one) + the
/// new alert. The first observation raises only a non-pass. `prov`: a
/// provider check's class and subclass (labels).
pub fn notices(c: &Check, node: &str, ch: Change, prov: Option<&ProviderLabels>) -> Vec<Notice> {
    let mut out = Vec::new();
    match (ch.from, ch.to) {
        (None, Status::Pass) => {}
        (Some(Status::Pass), Status::Pass) => {}
        (Some(_), Status::Pass) => out.push(notice(c, node, Status::Pass, true, prov)),
        (from, to) => {
            if let Some(f) = from.filter(|f| *f != Status::Pass) {
                out.push(notice(c, node, f, true, prov));
            }
            out.push(notice(c, node, to, false, prov));
        }
    }
    out
}

// ── sending ────────────────────────────────────────────────────────────

fn off() -> bool {
    std::env::var(OFF_SWITCH).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "no" | "false" | "0"))
}

fn timeout() -> Duration {
    Duration::from_secs(std::env::var(TIMEOUT_ENV).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(DEFAULT_TIMEOUT_SECS))
}

/// THE RAISE: send `n`, say on stderr what went wrong — never an error.
pub fn raise(n: &Notice) {
    for line in send(n) {
        eprintln!("{line}");
    }
}

pub fn send(n: &Notice) -> Vec<String> {
    if off() {
        return Vec::new();
    }
    if cfg!(test) && std::env::var_os("AO_NOTIFY_BIN").is_none() {
        return Vec::new();
    }
    let (bin, args) = notifier_call(n.args());
    send_with(&bin, &args, &n.event, &notifier_config(), timeout())
}

pub fn send_with(bin: &str, args: &[String], event: &str, config: &std::path::Path, limit: Duration) -> Vec<String> {
    let child = std::process::Command::new(bin).args(args).env("AO_FAMILY", "hlth").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return if config.is_file() { vec![format!("hlth notify {event}: not sent — {bin}: {e}")] } else { Vec::new() },
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return vec![format!("hlth notify {event}: not sent — the notifier did not answer within {} s", limit.as_secs())];
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return vec![format!("hlth notify {event}: not sent — {e}")],
        }
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_end(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_end(&mut err);
    }
    report(event, status.success(), &out, &err)
}

/// The notifier's answer (`{"delivered":[…],"ok"}`) as warning lines.
pub fn report(event: &str, success: bool, stdout: &[u8], stderr: &[u8]) -> Vec<String> {
    let said: serde_json::Value = serde_json::from_slice(stdout).unwrap_or_default();
    let delivered = said.get("delivered").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    if delivered.is_empty() {
        if !success {
            let why = String::from_utf8_lossy(stderr);
            let why = why.trim().lines().last().unwrap_or("").to_string();
            return vec![format!("hlth notify {event}: not sent — {}", if why.is_empty() { "the notifier failed".into() } else { why })];
        }
        return Vec::new();
    }
    delivered
        .iter()
        .filter(|d| d["ok"] != true)
        .map(|f| format!("hlth notify {event}: not sent to {} — {}", f["channel"].as_str().unwrap_or("?"), f["detail"].as_str().unwrap_or_default()))
        .collect()
}

pub fn notifier_call(args: Vec<String>) -> (String, Vec<String>) {
    let find = |name: &str| -> Option<String> {
        let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        if let Some(h) = std::env::var_os("AO_HOME").filter(|h| !h.is_empty()) {
            dirs.push(std::path::PathBuf::from(h).join("bin"));
        }
        dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()).map(|p| p.display().to_string())
    };
    let bin = std::env::var("AO_NOTIFY_BIN").ok().filter(|b| !b.trim().is_empty()).or_else(|| find("aoex-ntfr")).unwrap_or_else(|| "aoex-ntfr".into());
    (bin, args)
}

pub fn notifier_config() -> std::path::PathBuf {
    std::env::var("AO_NOTIFY_CONFIG")
        .ok()
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var("AO_HOME").unwrap_or_else(|_| "/usr/local".into())).join("config/ntfr/notify.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c() -> Check {
        Check::new("ceph", "quorum", Status::Warn, "quorum", "ceph quorum_status").value(2, "monitors").output("2 of 3 monitors in quorum — out: ao02")
    }
    fn arg_after(a: &[String], flag: &str) -> Vec<String> {
        a.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone()).collect()
    }

    #[test]
    fn every_event_has_its_severity() {
        assert_eq!(EVENTS.len(), 6);
        assert_eq!(severity_of("hlth.ao.check.fail"), "critical");
        assert_eq!(severity_of("hlth.ao.check.warn"), "warning");
        assert_eq!(severity_of("hlth.provider.check.fail"), "critical");
        assert_eq!(severity_of("hlth.provider.check.pass"), "info");
        assert_eq!(severity_of("hlth.other"), "info");
    }

    #[test]
    fn pass_to_warn_raises_one_alert() {
        let n = notices(&c(), "ao01", Change { from: Some(Status::Pass), to: Status::Warn }, None);
        assert_eq!(n.len(), 1);
        let a = n[0].args();
        assert_eq!(arg_after(&a, "--event"), ["hlth.ao.check.warn"]);
        assert_eq!(arg_after(&a, "--severity"), ["warning"]);
        assert_eq!(arg_after(&a, "--label"), ["scope=ao", "node=ao01", "component=ceph", "check=quorum"]);
        assert_eq!(arg_after(&a, "--dedup-key"), ["hlth.ao:ao01:ceph:quorum"]);
        assert!(arg_after(&a, "--field").contains(&"value=2 monitors".to_string()));
        assert!(!a.contains(&"--action".to_string()));
    }

    #[test]
    fn warn_to_fail_resolves_then_raises() {
        let n = notices(&c(), "ao01", Change { from: Some(Status::Warn), to: Status::Fail }, None);
        assert_eq!(n.len(), 2);
        assert!(n[0].resolve && n[0].event == "hlth.ao.check.warn");
        assert!(!n[1].resolve && n[1].event == "hlth.ao.check.fail" && n[1].severity == "critical");
        assert_eq!(n[0].dedup, n[1].dedup);
    }

    #[test]
    fn recovery_resolves_and_first_pass_is_silent() {
        let n = notices(&c(), "ao01", Change { from: Some(Status::Fail), to: Status::Pass }, None);
        assert_eq!(n.len(), 1);
        assert!(n[0].resolve);
        assert_eq!(n[0].event, "hlth.ao.check.pass");
        assert_eq!(arg_after(&n[0].args(), "--action"), ["resolve"]);
        assert!(notices(&c(), "ao01", Change { from: None, to: Status::Pass }, None).is_empty());
        assert_eq!(notices(&c(), "ao01", Change { from: None, to: Status::Fail }, None).len(), 1);
    }

    #[test]
    fn remote_checks_are_labelled_with_their_node() {
        let r = c().about("ao02");
        let n = notices(&r, "ao01", Change { from: Some(Status::Pass), to: Status::Fail }, None);
        assert_eq!(arg_after(&n[0].args(), "--label")[1], "node=ao02");
        assert!(arg_after(&n[0].args(), "--field").contains(&"reporter=ao01".to_string()));
    }

    #[test]
    fn a_provider_check_raises_the_provider_events() {
        let p = Check::new("provider", "login", Status::Fail, "token", "https://snow/api").about("servicenow/prod").output("refused");
        let lab = ProviderLabels { class: "itsm".into(), subclass: String::new() };
        let n = notices(&p, "ao01", Change { from: Some(Status::Pass), to: Status::Fail }, Some(&lab));
        let a = n[0].args();
        assert_eq!(arg_after(&a, "--event"), ["hlth.provider.check.fail"]);
        assert_eq!(arg_after(&a, "--label"), ["scope=provider", "provider=servicenow/prod", "class=itsm", "component=provider", "check=login"]);
        assert_eq!(arg_after(&a, "--dedup-key"), ["hlth.provider:servicenow/prod:servicenow/prod/provider:login"]);
        // negative: the AO events never carry a provider label, the provider's never a node
        assert!(!arg_after(&a, "--label").iter().any(|l| l.starts_with("node=")));
        let back = notices(&p, "ao01", Change { from: Some(Status::Fail), to: Status::Pass }, Some(&lab));
        assert_eq!(back[0].event, "hlth.provider.check.pass");
        assert!(back[0].resolve);
    }

    #[test]
    fn the_notifiers_answer_becomes_warnings() {
        let ok = br#"{"delivered":[{"channel":"am","kind":"alertmanager","ok":true,"detail":"http 200 firing"}],"ok":true}"#;
        assert!(report("hlth.check.fail", true, ok, b"").is_empty());
        let bad = br#"{"delivered":[{"channel":"am","kind":"alertmanager","ok":false,"detail":"connection refused"}],"ok":false}"#;
        assert_eq!(report("hlth.check.fail", false, bad, b""), vec!["hlth notify hlth.check.fail: not sent to am — connection refused".to_string()]);
        assert!(report("e", true, br#"{"delivered":[],"ok":true}"#, b"").is_empty());
        assert_eq!(report("e", false, b"", b"boom\n"), vec!["hlth notify e: not sent — boom".to_string()]);
    }

    #[test]
    fn a_missing_or_slow_notifier_never_fails() {
        let d = tempfile::tempdir().unwrap();
        let cfg = d.path().join("notify.toml");
        assert!(send_with("/nonexistent/aoex-ntfr", &[], "e", &cfg, Duration::from_secs(1)).is_empty(), "silent without a config");
        std::fs::write(&cfg, "").unwrap();
        assert_eq!(send_with("/nonexistent/aoex-ntfr", &[], "e", &cfg, Duration::from_secs(1)).len(), 1);
        let slow = send_with("sleep", &["5".into()], "e", &cfg, Duration::from_millis(300));
        assert!(slow[0].contains("did not answer"), "{slow:?}");
    }
}
