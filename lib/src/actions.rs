//! AN ACTION WHEN A CHECK CHANGES — `actions:` of hlth.yaml; none by
//! default. A program of the estate's own, for example `aoex hlth restart
//! service --service <name>`, run when a check is published as failed.
//!
//! IT SEES WHAT A PERSON WOULD BE TOLD, nothing earlier: a published change
//! ([`crate::events::Notice`]), so after the hold against flapping, and
//! never for a check that a downtime covers, that a person stopped or whose
//! parent failed.
//!
//! IT CANNOT RUN AWAY: at most `most` times in 24 hours for one check
//! (default 3), ended at its limit with all it started, and one at a time.
//! Every run, and every one that was held back, is a line of
//! `actions.jsonl` in the agent's state directory and of the journal.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::events::Notice;

/// `actions:` of hlth.yaml.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionCfg {
    pub name: String,
    /// the checks it is for: a glob over `<component>:<check>`
    pub check: String,
    /// fail (default) · warn · pass
    #[serde(default = "fail")]
    pub on: String,
    /// the program and its parameters, one word each; no shell
    pub run: Vec<String>,
    /// seconds until it is ended (default 60)
    #[serde(default = "limit")]
    pub limit: u64,
    /// at most so often in 24 hours for one check (default 3)
    #[serde(default = "most")]
    pub most: u32,
}

fn fail() -> String {
    "fail".into()
}
fn limit() -> u64 {
    60
}
fn most() -> u32 {
    3
}

/// One run, or one that was held back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ran {
    pub at: DateTime<Utc>,
    pub action: String,
    pub check: String,
    pub on: String,
    /// done · failed · held back
    pub outcome: String,
    pub detail: String,
}

/// What is wrong with the list; the agent does not start with such a one.
pub fn wrong(all: &[ActionCfg]) -> Option<String> {
    all.iter().enumerate().find_map(|(i, a)| {
        let bad = if a.name.trim().is_empty() || all[..i].iter().any(|b| b.name == a.name) {
            "a name of its own"
        } else if a.check.trim().is_empty() {
            "the checks it is for (check)"
        } else if !["fail", "warn", "pass"].contains(&a.on.as_str()) {
            "fail, warn or pass (on)"
        } else if a.run.first().is_none_or(|p| p.trim().is_empty()) {
            "a program (run)"
        } else if a.limit == 0 || a.most == 0 {
            "a limit and a number of runs over 0"
        } else {
            return None;
        };
        Some(format!("actions[{i}] {}: it needs {bad}", a.name))
    })
}

/// The check and the change a notice tells; none for other news.
fn told(n: &Notice) -> Option<(String, &str)> {
    let (_, s) = n.event.rsplit_once(".check.")?;
    // (the end of a warning that became a failure is no recovery)
    if n.resolve != (s == "pass") {
        return None;
    }
    let l = |k: &str| n.labels.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str());
    Some((format!("{}:{}", l("component")?, l("check")?), s))
}

pub struct Actions {
    file: PathBuf,
    all: Vec<ActionCfg>,
}

impl Actions {
    pub fn at(state: &Path, all: &[ActionCfg]) -> Actions {
        Actions { file: state.join("actions.jsonl"), all: all.to_vec() }
    }

    pub fn any(&self) -> bool {
        !self.all.is_empty()
    }

    /// The runs of the last 24 hours; a file that cannot be read is an error, not "none".
    fn lately(&self, now: DateTime<Utc>) -> std::io::Result<Vec<Ran>> {
        let t = match std::fs::read_to_string(&self.file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(t.lines().filter_map(|l| serde_json::from_str::<Ran>(l).ok()).filter(|r| now - r.at < chrono::Duration::hours(24)).collect())
    }

    fn note(&self, r: &Ran) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::OpenOptions::new().create(true).append(true).open(&self.file)?.write_all(format!("{}\n", serde_json::to_string(r).unwrap_or_default()).as_bytes())
    }

    /// THE ACTIONS OF THESE NEWS, one after the other; each answer is said.
    pub fn act(&self, news: &[Notice]) -> Vec<Ran> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for n in news {
            let Some((check, on)) = told(n) else { continue };
            for a in self.all.iter().filter(|a| a.on == on && crate::allow::glob(&a.check, &check)) {
                let now = Utc::now();
                let mut r = Ran { at: now, action: a.name.clone(), check: check.clone(), on: on.into(), outcome: "held back".into(), detail: String::new() };
                match self.lately(now) {
                    Err(e) => r.detail = format!("how often it ran is not known ({}: {e})", self.file.display()),
                    Ok(l) => {
                        let ran = l.iter().filter(|x| x.action == a.name && x.check == check && x.outcome != "held back").count();
                        if ran >= a.most as usize {
                            r.detail = format!("it ran {ran} times in 24 hours, the most is {}: a person has to look", a.most);
                        } else {
                            r.outcome = "started".into();
                        }
                    }
                }
                if r.outcome == "started" {
                    // the run counts before it begins: one that takes the agent with it is not run for ever
                    match self.note(&r) {
                        Err(e) => (r.outcome, r.detail) = ("held back".into(), format!("its run could not be noted ({}: {e})", self.file.display())),
                        Ok(()) => {
                            let mut argv: Vec<String> = vec!["env".into(), format!("AO_HLTH_CHECK={check}"), format!("AO_HLTH_STATUS={on}"), format!("AO_HLTH_TITLE={}", n.title), format!("AO_HLTH_OUTPUT={}", n.text)];
                            argv.extend(a.run.iter().cloned());
                            let o = crate::exec::run(&argv, None, Duration::from_secs(a.limit));
                            (r.outcome, r.detail) = if o.ok() { ("done".into(), String::new()) } else { ("failed".into(), o.why()) };
                        }
                    }
                }
                eprintln!("hlth action {} for {check} ({on}): {}{}{}", a.name, r.outcome, if r.detail.is_empty() { "" } else { " — " }, r.detail);
                if let Err(e) = self.note(&r) {
                    eprintln!("hlth action {}: its answer could not be noted: {}: {e}", a.name, self.file.display());
                }
                out.push(r);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, on: &str, run: &[&str]) -> ActionCfg {
        ActionCfg { name: name.into(), check: "svc:*".into(), on: on.into(), run: run.iter().map(|s| s.to_string()).collect(), limit: 5, most: 2 }
    }

    fn n(check: &str, s: &str, resolve: bool) -> Notice {
        Notice { event: format!("hlth.ao.check.{s}"), severity: "critical", title: "t".into(), text: "why it failed".into(), labels: vec![("component".into(), "svc".into()), ("check".into(), check.into())], fields: vec![], resolve, dedup: String::new() }
    }

    // tests: serve
    #[test]
    fn it_runs_for_its_checks_only_and_not_for_ever() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("log");
        let sh = format!("echo \"$AO_HLTH_CHECK $AO_HLTH_STATUS $AO_HLTH_OUTPUT\" >> {}", log.display());
        let x = Actions::at(&d.path().join("state"), &[a("again", "fail", &["sh", "-c", &sh])]);
        let got = |v: Vec<Ran>| v.into_iter().map(|r| r.outcome).collect::<Vec<_>>();
        // another component, a recovery, the end of a failure that became a warning, other news
        let mut other = n("down", "fail", false);
        other.labels[0].1 = "ceph".into();
        let mut admission = n("down", "fail", false);
        admission.event = "hlth.admission.fail".into();
        assert!(x.act(&[other, n("down", "pass", true), n("down", "fail", true), admission]).is_empty() && !log.exists());
        assert_eq!(got(x.act(&[n("down", "fail", false)])), ["done"]);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "svc:down fail why it failed\n");
        // twice in a day for one check, a third time is held back; another check has its own count
        assert_eq!(got(x.act(&[n("down", "fail", false), n("down", "fail", false), n("up", "fail", false)])), ["done", "held back", "done"]);
        // the count outlives the agent
        let again = Actions::at(&d.path().join("state"), &[a("again", "fail", &["sh", "-c", &sh])]);
        assert_eq!(got(again.act(&[n("down", "fail", false)])), ["held back"]);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 3);
    }

    #[test]
    fn a_failure_is_said_and_a_count_nobody_knows_holds_it_back() {
        let d = tempfile::tempdir().unwrap();
        let x = Actions::at(d.path(), &[a("no", "warn", &["sh", "-c", "echo broken >&2; exit 4"])]);
        let r = x.act(&[n("down", "warn", false)]);
        assert_eq!(r[0].outcome, "failed");
        assert!(r[0].detail.contains("broken"), "{}", r[0].detail);
        std::fs::remove_file(d.path().join("actions.jsonl")).unwrap();
        std::fs::create_dir(d.path().join("actions.jsonl")).unwrap();
        assert_eq!(x.act(&[n("down", "warn", false)])[0].outcome, "held back");
    }

    #[test]
    fn a_list_that_says_too_little_is_refused() {
        assert_eq!(wrong(&[a("x", "fail", &["true"])]), None);
        for (b, said) in [(a("", "fail", &["true"]), "a name"), (a("x", "down", &["true"]), "fail, warn or pass"), (a("x", "fail", &[]), "a program")] {
            assert!(wrong(&[b]).unwrap().contains(said));
        }
        assert!(wrong(&[a("x", "fail", &["true"]), a("x", "warn", &["true"])]).is_some());
    }
}
