//! hlth's EVENTS: a published state change of a check (pass → warn → fail
//! and back) handed to the shared notifier, family ntfr, `aoex ntfr send`
//! (`fndn_prim::call::ntfr`: `AO_NOTIFY_BIN`, else ntfr's binary by the
//! fleet's one search order), which routes it
//! by `$AO_HOME/config/hlth/notify.toml` over `$AO_HOME/config/ntfr/notify.toml`.
//! ntfr's shipped route `hlth-alertmanager` sends every `hlth.*` event to
//! every `alertmanager` channel of the central file (POST /api/v2/alerts);
//! the recovery to pass resolves the alert (`endsAt`). An event that goes to
//! no channel is one line on stderr, and the hourly check `hlth:alert-path`
//! ([`alert_path`]) warns while the node's worst news would reach nobody.
//!
//! The admission events (`hlth.admission.*`, [`crate::admission`]) say that the
//! node takes no new work; ntfr's shipped route `hlth-admission` sends them
//! to every channel of every kind, by mail only what is critical and one mail
//! per cause and hour; what waits for that hour is sent by [`deliver_rest`].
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

use std::time::Duration;

use fndn_prim::call::ntfr;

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
    ("hlth.admission.fail", "critical", "the node takes no new work: the workload engine holds every new step on it; raised again every hlth.admission.remind-hours while it lasts"),
    ("hlth.admission.warn", "warning", "the free space or the inodes of a judged file system are near the level at which the node takes no new work, for hlth.admission.warn-after-minutes"),
    ("hlth.admission.pass", "info", "the node takes new work again, or the file system is clear of the limit; resolves its hlth.admission.fail / hlth.admission.warn"),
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
    /// The notifier's notice (`fndn_prim::call::ntfr`, ntfr's contract).
    pub fn to_ntfr(&self) -> ntfr::Notice {
        let mut n = ntfr::Notice::new(&self.event, self.severity, &self.title).text(&self.text);
        n.labels = self.labels.clone();
        n.fields = self.fields.clone();
        n.action = self.resolve.then(|| "resolve".to_string());
        n.dedup = Some(self.dedup.clone()).filter(|d| !d.is_empty());
        n
    }
    pub fn args(&self) -> Vec<String> {
        self.to_ntfr().args()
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

/// How hlth words what went wrong: the failures only, `hlth notify …`.
pub const STYLE: ntfr::Style<'static> = ntfr::Style { prefix: "hlth notify", sent: false, last_line: Some("the notifier failed") };

pub fn send(n: &Notice) -> Vec<String> {
    if off() {
        return Vec::new();
    }
    let nn = n.to_ntfr();
    let sent = ntfr::send_within(&nn, timeout());
    let mut out = sent.lines(&nn, STYLE);
    if !n.resolve && matches!(&sent, ntfr::Sent::Answered(r) if r.success && r.delivered.is_empty()) {
        out.push(format!("hlth notify {}: went to no channel — `aoex ntfr routes --family hlth` says why", n.event));
    }
    out
}

/// SEND WHAT WAITS: the notifier gathers the further mails of a cause for an
/// hour and sends them when it is asked to (`aoex ntfr deliver digests`).
pub fn deliver_rest() {
    use fndn_prim::call::Outcome;
    if off() {
        return;
    }
    let env = |k: &str| std::env::var(k).ok();
    let Ok(call) = ntfr::notifier_with(&env, &fndn_prim::place::Roots::now()) else { return };
    match call.args(["deliver", "digests"]).timeout(Duration::from_secs(60)).run() {
        Outcome::Exited(e) if e.success() => {}
        Outcome::Exited(e) => eprintln!("hlth notify: the waiting messages were not all sent — {}", String::from_utf8_lossy(&e.stderr_tail).trim().lines().last().unwrap_or("no reason given")),
        Outcome::Absent(why) | Outcome::Failed(why) => eprintln!("hlth notify: the waiting messages were not sent — {why}"),
        Outcome::TimedOut { after, .. } => eprintln!("hlth notify: the waiting messages were not sent within {} s", after.as_secs()),
    }
}

/// THE ALERT PATH, checked before it is needed: the notifier is asked — a
/// dry run, nothing is sent — where this node's `hlth.admission.fail` would
/// go. No channel, or no notifier: the check `hlth:alert-path` is warn. A
/// silent notifier is otherwise found the day its news was missed. `None`:
/// hlth's events are switched off, or a cargo test names no notifier.
pub fn alert_path(node: &str) -> Option<Check> {
    if off() {
        return None;
    }
    let env = |k: &str| std::env::var(k).ok();
    let call = ntfr::notifier_with(&env, &fndn_prim::place::Roots::now()).ok()?;
    let mut args = Notice { event: "hlth.admission.fail".into(), severity: "critical", title: format!("hlth: {node} takes no new work"), ..Default::default() }.args();
    args.extend(["--dry-run".to_string(), "true".to_string()]);
    let (ok, said) = path_of(&call.args(args).timeout(timeout()).run());
    Some(Check::new("hlth", "alert-path", if ok { Status::Pass } else { Status::Warn }, "notifier", "aoex ntfr send --dry-run true").output(said))
}

/// What the dry run's answer says: whether somebody would be told, and who.
fn path_of(o: &fndn_prim::call::Outcome) -> (bool, String) {
    use fndn_prim::call::Outcome;
    let nobody = "a node that takes no new work would be told to nobody";
    match o {
        Outcome::Exited(e) => {
            let v: serde_json::Value = serde_json::from_slice(&e.stdout).unwrap_or_default();
            let to: Vec<&str> = v["channels"].as_array().map(|a| a.iter().filter_map(|c| c.as_str()).collect()).unwrap_or_default();
            if !to.is_empty() {
                (true, format!("alerts of this node go to {}", to.join(", ")))
            } else if e.success() {
                (false, format!("{nobody}: the notifier has no channel for it (`aoex ntfr channels`)"))
            } else {
                let err = String::from_utf8_lossy(&e.stderr_tail).trim().lines().last().unwrap_or("it gave no answer").to_string();
                (false, format!("{nobody}: the notifier failed — {err}"))
            }
        }
        Outcome::Absent(why) | Outcome::Failed(why) => (false, format!("{nobody}: no notifier — {why}")),
        Outcome::TimedOut { after, .. } => (false, format!("{nobody}: the notifier did not answer within {} s", after.as_secs())),
    }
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
        assert_eq!(EVENTS.len(), 9);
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
        let r = |e: &str, ok: bool, out: &[u8], err: &[u8]| ntfr::Sent::Answered(ntfr::Reply::read(ok, out, err)).lines(&ntfr::Notice::new(e, "info", "t"), STYLE);
        let ok = br#"{"delivered":[{"channel":"am","kind":"alertmanager","ok":true,"detail":"http 200 firing"}],"ok":true}"#;
        assert!(r("hlth.check.fail", true, ok, b"").is_empty());
        let bad = br#"{"delivered":[{"channel":"am","kind":"alertmanager","ok":false,"detail":"connection refused"}],"ok":false}"#;
        assert_eq!(r("hlth.check.fail", false, bad, b""), vec!["hlth notify hlth.check.fail: not sent to am — connection refused".to_string()]);
        assert!(r("e", true, br#"{"delivered":[],"ok":true}"#, b"").is_empty());
        assert_eq!(r("e", false, b"", b"boom\n"), vec!["hlth notify e: not sent — boom".to_string()]);
    }

    #[test]
    fn a_missing_or_slow_notifier_never_fails() {
        use fndn_prim::call::Call;
        let missing = ntfr::send_by(Call::program("/nonexistent/aoex-ntfr"), Duration::from_secs(1));
        assert!(matches!(&missing, ntfr::Sent::NotRun(w) if w.starts_with("/nonexistent/aoex-ntfr: ")), "{missing:?}");
        let slow = ntfr::send_by(Call::program("sleep").arg("5"), Duration::from_millis(300)).lines(&ntfr::Notice::new("e", "info", "t"), STYLE);
        assert_eq!(slow, ["hlth notify e: not sent — the notifier did not answer within 0.3 s"]);
    }

    /// THE DIFFERENTIAL CHECK of the migration onto `call::ntfr`: the old
    /// shim's argv and warning lines against the new ones, on generated
    /// notices and notifier answers — no difference.
    mod differential {
        use super::super::*;
        use fndn_prim::call::ntfr::{Reply, Sent};
        use fndn_prim::fixtures::{assert_divergences, ntfr_payload, seeds, Gen};

        fn old_args(n: &Notice) -> Vec<String> {
            let mut a: Vec<String> = ["send", "--output", "json", "--event", &n.event, "--severity", n.severity, "--title", &n.title].iter().map(|s| s.to_string()).collect();
            if !n.text.is_empty() {
                a.push("--text".into());
                a.push(n.text.clone());
            }
            for (k, v) in &n.labels {
                a.push("--label".into());
                a.push(format!("{k}={v}"));
            }
            for (k, v) in &n.fields {
                a.push("--field".into());
                a.push(format!("{k}={v}"));
            }
            if n.resolve {
                a.push("--action".into());
                a.push("resolve".into());
            }
            if !n.dedup.is_empty() {
                a.push("--dedup-key".into());
                a.push(n.dedup.clone());
            }
            a
        }

        fn old_report(event: &str, success: bool, stdout: &[u8], stderr: &[u8]) -> Vec<String> {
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

        fn notice(seed: &str) -> Notice {
            let mut g = Gen::new(seed);
            let event = ["hlth.ao.check.fail", "hlth.ao.check.warn", "hlth.provider.check.pass"][g.below(3)].to_string();
            let mut n = Notice { severity: severity_of(&event), event, title: g.word(), text: g.word(), resolve: g.coin(), dedup: g.word(), ..Default::default() };
            for _ in 0..g.below(4) {
                n.labels.push((g.name(), g.word()));
            }
            for _ in 0..g.below(4) {
                n.fields.push((g.name(), g.word()));
            }
            n
        }

        #[test]
        fn the_argv_is_the_old_one() {
            assert_divergences("family-call", "op/hlth events.rs", &seeds(600), |s| old_args(&notice(s)), |s| notice(s).args(), &[]);
            assert_divergences("family-call", "op/hlth events.rs", &seeds(600), |s| ntfr_payload(&old_args(&notice(s))), |s| ntfr_payload(&notice(s).args()), &[]);
        }

        #[test]
        fn the_warning_lines_are_the_old_ones() {
            let n = ntfr::Notice::new("hlth.ao.check.fail", "critical", "t");
            assert_divergences(
                "family-call",
                "op/hlth events.rs",
                &seeds(600),
                |s| {
                    let (ok, out, err) = Gen::new(s).ntfr_answer();
                    old_report("hlth.ao.check.fail", ok, &out, &err)
                },
                |s| {
                    let (ok, out, err) = Gen::new(s).ntfr_answer();
                    Sent::Answered(Reply::read(ok, &out, &err)).lines(&n, STYLE)
                },
                &[],
            );
        }
    }

}
