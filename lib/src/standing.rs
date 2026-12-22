//! THE STANDING RUNS — the daemons without a server (ao-ao
//! specs/deploy/health-contract.yaml: `ao-wfen@`, `moni-watch`): a standing
//! workflow has no endpoint to ask, so the health family answers for it
//! from what its owner records.
//!
//! - `ao-wfen@<name>` — one unit instance per workflow file in
//!   `$AO_HOME/config/wfen/standing/<name>.yaml` (`aoex-wfen --file …`,
//!   restarted by systemd on failure). Its health is its run's state in the
//!   engine's journal: the newest run record that names the file
//!   (`fndn_prim::run_record::RunRecord`, the engine's one record and its
//!   one liveness rule), and whether the unit is enabled. One check
//!   `standing:wfen:<name>` per workflow file; no file, no check.
//! - `moni-watch` — moni's standing watch, started by the workflow engine
//!   (no unit). Its health is what its owner says: `aoex moni status
//!   standing` (a family call, `fndn_prim::call`) — running, starting,
//!   stopping, stopped, not started, per scope. One check
//!   `standing:moni:<scope>` per watch; moni not installed, or no watch
//!   ever kept a state on this node (`$AO_DATA/moni/watch*`), no check.
//!
//! Class request (every 5 min). Switched on by default (`standing:` of
//! hlth.yaml), silent on a node that has neither.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fndn_prim::run_record::RunRecord;
use serde_json::Value;

use crate::check::Check;
use crate::config::{Roots, Standing, Thresholds};
use crate::exec;
use crate::status::Status;

const COMPONENT: &str = "standing";

fn limit(t: &Thresholds) -> Duration {
    Duration::from_secs(t.probe_timeout_s.max(1))
}

// ── ao-wfen@<name> ────────────────────────────────────────────────────

/// The standing workflows configured on this node: (name, file), sorted.
pub fn workflows(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml") && p.is_file())
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(|s| (s.to_string(), p.clone())))
        .collect();
    out.sort();
    out
}

/// Does a run record's workflow file name this standing workflow? The unit
/// runs `<prefix>/config/wfen/standing/<name>.yaml` (the install renders
/// the prefix), so the tail decides — and the same file by another path.
fn names(record_file: &str, name: &str, file: &Path) -> bool {
    if record_file.is_empty() {
        return false;
    }
    let p = Path::new(record_file);
    p == file || p.ends_with(Path::new("config/wfen/standing").join(format!("{name}.yaml"))) || (p.is_absolute() && std::fs::canonicalize(p).ok().zip(std::fs::canonicalize(file).ok()).is_some_and(|(a, b)| a == b))
}

/// The newest run record (by its start) of each standing workflow, read
/// from the engine's journal once for all of them.
pub fn newest_runs(journal: &Path, wanted: &[(String, PathBuf)]) -> Vec<Option<RunRecord>> {
    let mut out: Vec<Option<RunRecord>> = vec![None; wanted.len()];
    for e in std::fs::read_dir(journal).into_iter().flatten().flatten() {
        let Some(r) = RunRecord::read(&e.path()) else { continue };
        let file = r.str("file").to_string();
        for (i, (name, path)) in wanted.iter().enumerate() {
            if names(&file, name, path) && out[i].as_ref().is_none_or(|old| old.started_at < r.started_at) {
                out[i] = Some(r.clone());
            }
        }
    }
    out
}

/// `systemctl is-enabled` of the instance: `Some(true)` enabled, `Some(false)`
/// not, `None` when systemd does not say (no systemctl, another answer).
pub fn unit_enabled(name: &str, t: &Thresholds) -> Option<bool> {
    let o = exec::run(&exec::argv(&["systemctl", "is-enabled", &format!("ao-wfen@{name}.service")]), None, limit(t));
    match o.stdout.trim() {
        "enabled" | "enabled-runtime" => Some(true),
        "disabled" | "masked" | "static" | "indirect" => Some(false),
        _ => None,
    }
}

/// ONE STANDING WORKFLOW'S CHECK from its newest run record, whether the
/// record's engine lives (`RunRecord::live`, asked by the caller) and
/// whether its unit is enabled.
pub fn workflow_check(name: &str, file: &Path, run: Option<&RunRecord>, live: bool, enabled: Option<bool>) -> Check {
    let unit = format!("ao-wfen@{name}");
    let c = |s: Status| Check::new(COMPONENT, &format!("wfen:{name}"), s, "file", &file.display().to_string());
    let on = enabled == Some(true);
    match run {
        Some(r) if live => c(Status::Pass).output(format!("{unit}: run {} is {} since {} (pid {})", r.run_id, r.status, r.started_at, r.pid)),
        Some(r) if matches!(r.status.as_str(), "running" | "held") => {
            c(Status::Fail).output(format!("{unit}: run {} is recorded {} but its engine (pid {}) is gone — the workflow does not run (systemctl status {unit}; systemd restarts it on failure)", r.run_id, r.status, r.pid))
        }
        Some(r) if r.ok() && on => c(Status::Warn).output(format!("{unit}: run {} ended {} at {} and nothing runs now though the unit is enabled — a standing workflow that ends is started again by hand (systemctl restart {unit})", r.run_id, r.status, r.ended_at)),
        Some(r) if r.ok() => c(Status::Pass).output(format!("{unit}: run {} ended {} at {}; the unit is not enabled", r.run_id, r.status, r.ended_at)),
        Some(r) => {
            let mut why = format!("{unit}: run {} ended {} at {}", r.run_id, if r.status.is_empty() { "without a status" } else { &r.status }, r.ended_at);
            if !r.failed_step.is_empty() {
                why.push_str(&format!(", step {}", r.failed_step));
            }
            if !r.detail.is_empty() {
                why.push_str(&format!(": {}", r.detail));
            }
            c(Status::Fail).output(format!("{why} (aoex wfen show run --run-id {}; systemctl status {unit})", r.run_id))
        }
        None if on => c(Status::Warn).output(format!("{unit}: enabled, but the engine's journal holds no run of {} (systemctl status {unit})", file.display())),
        None => c(Status::Pass).output(format!("{unit}: not started — a standing workflow runs once an operator enables it (systemctl enable --now {unit})")),
    }
}

/// The checks of the standing workflows of this node.
pub fn wfen(dir: &Path, journal: &Path, t: &Thresholds) -> Vec<Check> {
    let wanted = workflows(dir);
    if wanted.is_empty() {
        return Vec::new();
    }
    let runs = newest_runs(journal, &wanted);
    wanted.iter().zip(&runs).map(|((name, file), run)| workflow_check(name, file, run.as_ref(), run.as_ref().is_some_and(RunRecord::live), unit_enabled(name, t))).collect()
}

// ── moni-watch ────────────────────────────────────────────────────────

/// ONE WATCH'S CHECK from its entry of `aoex moni status standing` (the
/// owner's answer: `scope`, `state`, `since`, `pid`, `why`, `setting`,
/// `engine_present`, `unusable`).
pub fn watch_check(w: &Value) -> Check {
    let s = |k: &str| w.get(k).and_then(Value::as_str).unwrap_or_default();
    let scope = if s("scope").is_empty() { "general" } else { s("scope") };
    let auto = w.pointer("/setting/value").and_then(Value::as_str).unwrap_or("auto") == "auto";
    let why = match w.get("why") {
        Some(Value::String(t)) if !t.is_empty() => format!(" — {t}"),
        _ => String::new(),
    };
    let engine = w.get("engine_present").and_then(Value::as_bool).unwrap_or(true);
    let c = |st: Status| Check::new(COMPONENT, &format!("moni:{scope}"), st, "command", "aoex moni status standing");
    match s("state") {
        "running" => c(Status::Pass).output(format!("the standing watch ({scope}) runs since {} (pid {})", s("since"), w.get("pid").map(|p| p.as_str().map(str::to_string).unwrap_or_else(|| p.to_string())).unwrap_or_default())),
        "stopping" => c(Status::Pass).output(format!("the standing watch ({scope}) was asked to stop and ends at its next tick")),
        "starting" if !why.is_empty() || !engine => c(Status::Warn).output(format!("the standing watch ({scope}) waits for a workflow engine{}{why}", if engine { "" } else { " — no workflow daemon beats on moni's queue (aoex wfen serve)" })),
        "starting" => c(Status::Pass).output(format!("the standing watch ({scope}) is starting (queued for the workflow engine since {})", s("since"))),
        "not-started" if auto => c(Status::Warn).output(format!("the standing watch ({scope}) was not started{why} — nothing watches (aoex moni status standing; aoex moni start standing)")),
        "not-started" => c(Status::Pass).output(format!("the standing watch ({scope}) is not started: moni.watch.start is manual{why}")),
        "stopped" if auto && scope == "general" => c(Status::Warn).output(format!("the standing watch ({scope}) is stopped{} though moni.watch.start is auto — nothing watches (aoex moni start standing)", if s("since").is_empty() { String::new() } else { format!(" since {}", s("since")) })),
        "stopped" => c(Status::Pass).output(format!("the standing watch ({scope}) is stopped — started by hand (aoex moni start standing --scope …)")),
        other => c(Status::Warn).output(format!("the standing watch ({scope}) is in a state the health agent does not know: `{other}`")),
    }
}

/// The checks of `aoex moni status standing`'s answer: every watch it lists
/// (`watches`, one per scope), else the one it describes.
pub fn watch_checks(answer: &Value) -> Vec<Check> {
    match answer.get("watches").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        Some(all) => all.iter().map(watch_check).collect(),
        None => vec![watch_check(answer)],
    }
}

/// What became of the call of moni's status, as checks: none when moni is
/// not installed on this node; a warn when it does not answer.
pub fn watch_outcome(o: &fndn_prim::call::Outcome) -> Vec<Check> {
    use fndn_prim::call::Outcome;
    let unknown = |why: String| vec![Check::new(COMPONENT, "moni:general", Status::Warn, "command", "aoex moni status standing").output(format!("the standing watch's state is not known: {why}"))];
    match o {
        Outcome::Absent(_) => Vec::new(),
        Outcome::Exited(e) if e.success() => match serde_json::from_str::<Value>(e.stdout_text().trim()) {
            Ok(v) if v.is_object() => watch_checks(&v),
            _ => unknown("`aoex moni status standing` answered no JSON object".into()),
        },
        Outcome::Exited(e) => unknown(format!("`aoex moni status standing` ended with exit {} — {}", e.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into()), e.stderr_text().trim().lines().last().unwrap_or_default())),
        Outcome::Failed(why) => unknown(why.clone()),
        Outcome::TimedOut { after, .. } => unknown(format!("`aoex moni status standing` did not answer within {} s", after.as_secs())),
    }
}

/// Has a standing watch ever kept a state under this data root (moni's
/// state directories `moni/watch`, `moni/watch-<scope>`)? Only their
/// presence is looked at; what they hold is moni's to read.
pub fn watch_state_present(data: &Path) -> bool {
    std::fs::read_dir(data.join("moni")).into_iter().flatten().flatten().any(|e| e.file_name().to_str().is_some_and(|n| n == "watch" || n.starts_with("watch-")) && e.path().is_dir())
}

/// The checks of moni's standing watches on this node (none where no watch
/// ever kept a state).
pub fn moni(data: &Path, t: &Thresholds) -> Vec<Check> {
    if !watch_state_present(data) {
        return Vec::new();
    }
    let call = fndn_prim::call::Call::family_named("moni").args(["status", "standing"]).optional().as_service().timeout(limit(t));
    watch_outcome(&call.run())
}

/// THE ADAPTER: every standing run of this node.
pub fn standing(s: &Standing, roots: &Roots, t: &Thresholds) -> Vec<Check> {
    let mut out = Vec::new();
    if s.wfen {
        let dir = if s.wfen_dir.is_empty() { roots.home.join("config/wfen/standing") } else { PathBuf::from(&s.wfen_dir) };
        let journal = if s.journal.is_empty() { roots.data.join("wfen").join("journal") } else { PathBuf::from(&s.journal) };
        out.extend(wfen(&dir, &journal, t));
    }
    if s.moni {
        out.extend(moni(&roots.data, t));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(v: Value) -> RunRecord {
        RunRecord::parse(&v.to_string()).unwrap()
    }

    fn put(journal: &Path, run: &str, v: Value) {
        let d = journal.join(run);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(RunRecord::path(&d), v.to_string()).unwrap();
    }

    #[test]
    fn a_live_run_passes_and_a_run_whose_engine_is_gone_fails() {
        let f = Path::new("/usr/local/config/wfen/standing/nightly.yaml");
        let r = record(json!({"run_id": "r1", "status": "running", "pid": "4242", "started_at": "2026-12-22T01:00:00Z", "file": f}));
        let c = workflow_check("nightly", f, Some(&r), true, Some(true));
        assert_eq!((c.key().as_str(), c.status), ("standing:wfen:nightly", Status::Pass));
        assert!(c.output.contains("ao-wfen@nightly") && c.output.contains("pid 4242"), "{}", c.output);
        // negative: recorded running, the engine's pid gone
        let c = workflow_check("nightly", f, Some(&r), false, Some(true));
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("is gone"), "{}", c.output);
    }

    #[test]
    fn a_failed_run_fails_with_its_step_and_an_ended_one_warns_only_when_enabled() {
        let f = Path::new("/h/config/wfen/standing/x.yaml");
        let failed = record(json!({"run_id": "r2", "status": "failed", "ended_at": "2026-12-22T02:00:00Z", "failed_step": "copy", "detail": "exit 3"}));
        let c = workflow_check("x", f, Some(&failed), false, Some(true));
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("ended failed") && c.output.contains("step copy: exit 3"), "{}", c.output);
        assert_eq!(workflow_check("x", f, Some(&record(json!({"run_id": "r3", "status": "cancelled"}))), false, None).status, Status::Fail);
        let ok = record(json!({"run_id": "r4", "status": "ok", "ended_at": "2026-12-22T02:00:00Z"}));
        assert_eq!(workflow_check("x", f, Some(&ok), false, Some(true)).status, Status::Warn, "enabled and nothing runs");
        assert_eq!(workflow_check("x", f, Some(&ok), false, Some(false)).status, Status::Pass);
        assert_eq!(workflow_check("x", f, Some(&ok), false, None).status, Status::Pass);
    }

    #[test]
    fn no_run_is_a_warn_when_enabled_and_a_pass_when_not_started() {
        let f = Path::new("/h/config/wfen/standing/x.yaml");
        let c = workflow_check("x", f, None, false, Some(true));
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("no run"), "{}", c.output);
        let c = workflow_check("x", f, None, false, Some(false));
        assert_eq!(c.status, Status::Pass);
        assert!(c.output.contains("systemctl enable --now ao-wfen@x"), "{}", c.output);
    }

    #[test]
    fn the_newest_run_that_names_the_file_is_the_workflow_s() {
        let t = tempfile::tempdir().unwrap();
        let (dir, journal) = (t.path().join("home/config/wfen/standing"), t.path().join("data/wfen/journal"));
        std::fs::create_dir_all(&dir).unwrap();
        // nothing configured: nothing read, no check
        assert!(wfen(&dir, &journal, &Thresholds::default()).is_empty());
        std::fs::write(dir.join("nightly.yaml"), "name: nightly\n").unwrap();
        std::fs::write(dir.join("feed.yaml"), "name: feed\n").unwrap();
        std::fs::write(dir.join("README.md"), "no workflow\n").unwrap();
        let wanted = workflows(&dir);
        assert_eq!(wanted.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["feed", "nightly"]);
        // the unit's path (another prefix, the same tail), an older and a newer run, and a run of another file
        put(&journal, "a", json!({"run_id": "a", "status": "failed", "started_at": "2026-12-20T01:00:00Z", "file": "/usr/local/config/wfen/standing/nightly.yaml"}));
        put(&journal, "b", json!({"run_id": "b", "status": "ok", "started_at": "2026-12-21T01:00:00Z", "file": "/usr/local/config/wfen/standing/nightly.yaml"}));
        put(&journal, "c", json!({"run_id": "c", "status": "failed", "started_at": "2026-12-22T01:00:00Z", "file": "/usr/local/prot/specs/run/wf/base/nightly.yaml"}));
        std::fs::create_dir_all(journal.join("empty")).unwrap();
        let runs = newest_runs(&journal, &wanted);
        assert!(runs[0].is_none(), "feed has no run");
        assert_eq!(runs[1].as_ref().map(|r| r.run_id.as_str()), Some("b"));
        // the same file by its own path
        put(&journal, "d", json!({"run_id": "d", "status": "failed", "started_at": "2026-12-22T03:00:00Z", "file": dir.join("feed.yaml")}));
        assert_eq!(newest_runs(&journal, &wanted)[0].as_ref().map(|r| r.run_id.as_str()), Some("d"));
        // a record that says running with a pid nobody has is not live
        put(&journal, "e", json!({"run_id": "e", "status": "running", "pid": "0", "started_at": "2026-12-22T04:00:00Z", "file": dir.join("feed.yaml")}));
        let r = newest_runs(&journal, &wanted)[0].clone().unwrap();
        assert!(!r.live());
        assert_eq!(workflow_check("feed", &dir.join("feed.yaml"), Some(&r), r.live(), None).status, Status::Fail);
    }

    #[test]
    fn the_watch_s_states() {
        let w = |state: &str, start: &str| json!({"scope": "general", "state": state, "since": "2026-12-22T01:00:00Z", "pid": "77", "why": null, "engine_present": true, "setting": {"key": "moni.watch.start", "value": start}});
        let c = watch_check(&w("running", "auto"));
        assert_eq!((c.key().as_str(), c.status), ("standing:moni:general", Status::Pass));
        assert!(c.output.contains("pid 77"), "{}", c.output);
        assert_eq!(watch_check(&w("stopping", "auto")).status, Status::Pass);
        assert_eq!(watch_check(&w("starting", "auto")).status, Status::Pass);
        // negative: nothing watches though the estate starts it by default
        let c = watch_check(&w("stopped", "auto"));
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("nothing watches"), "{}", c.output);
        let mut n = w("not-started", "auto");
        n["why"] = json!("MONI0103W the rules file does not parse");
        let c = watch_check(&n);
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("MONI0103W"), "{}", c.output);
        // by hand: stopped or not started is the operator's choice
        assert_eq!(watch_check(&w("stopped", "manual")).status, Status::Pass);
        assert_eq!(watch_check(&w("not-started", "manual")).status, Status::Pass);
        // a request no engine takes
        let mut o = w("starting", "auto");
        o["engine_present"] = json!(false);
        assert_eq!(watch_check(&o).status, Status::Warn);
        o["engine_present"] = json!(true);
        o["why"] = json!("request q1 was taken by a workflow engine that is gone");
        assert_eq!(watch_check(&o).status, Status::Warn);
        assert_eq!(watch_check(&w("dancing", "auto")).status, Status::Warn);
        // another scope's watch is started by hand: stopped is no finding
        let mut f = w("stopped", "auto");
        f["scope"] = json!("family:pkmg");
        let c = watch_check(&f);
        assert_eq!((c.key().as_str(), c.status), ("standing:moni:family:pkmg", Status::Pass));
    }

    #[test]
    fn every_watch_of_the_answer_is_a_check_and_a_silent_owner_is_a_warn() {
        use fndn_prim::call::Outcome;
        let one = json!({"scope": "general", "state": "running", "pid": "1"});
        assert_eq!(watch_checks(&one).len(), 1);
        let both = json!({"scope": "general", "state": "running", "watches": [{"scope": "general", "state": "running"}, {"scope": "family:pkmg", "state": "stopped", "setting": {"value": "auto"}}]});
        let c = watch_checks(&both);
        assert_eq!(c.iter().map(|c| c.check.as_str()).collect::<Vec<_>>(), ["moni:general", "moni:family:pkmg"]);
        // no watch ever kept a state here: moni is not asked, no check
        let t = tempfile::tempdir().unwrap();
        assert!(!watch_state_present(t.path()));
        assert!(moni(t.path(), &Thresholds::default()).is_empty());
        std::fs::create_dir_all(t.path().join("moni/queue")).unwrap();
        assert!(!watch_state_present(t.path()));
        std::fs::create_dir_all(t.path().join("moni/watch-family-pkmg")).unwrap();
        assert!(watch_state_present(t.path()));
        // moni is not installed here: no check
        assert!(watch_outcome(&Outcome::Absent("aoex-moni".into())).is_empty());
        // negative: the owner does not answer
        let c = watch_outcome(&Outcome::Failed("aoex-moni: permission denied".into()));
        assert_eq!((c.len(), c[0].status), (1, Status::Warn));
        assert!(c[0].output.contains("not known") && c[0].output.contains("permission denied"), "{}", c[0].output);
        let c = watch_outcome(&Outcome::TimedOut { after: Duration::from_secs(5), stderr_tail: Vec::new() });
        assert_eq!(c[0].status, Status::Warn);
    }
}
