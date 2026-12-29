//! A SERVICE STARTED, STOPPED OR RESTARTED BY A PERSON, on this node.
//!
//! - WHAT MUST HOLD is the catalogue's (`stop`, `stop_healthy`, `stop_warning` of
//!   specs/configs/service-groups.yaml), never a list here. What is not known
//!   counts as "no" ([`refusal`]).
//! - THE NODE THAT ACTS DECIDES, with its own look at itself and the other nodes'
//!   answers of this moment.
//! - TWO PERSONS AT ONCE: what is about to happen is written down first, then the
//!   others are asked again. Of two that take the same service down on two nodes
//!   at least one sees the other, and gives up.
//! - A STOP LASTS. The mark is moni's (`$AO_DATA/moni/stopped/<unit>+<host>`: who,
//!   when, and here why), so there is one record of it. A unit that does not ask
//!   for the mark by itself gets the line as an addition of its own
//!   (`<unit>.d/90-ao-stopped.conf`): then nothing starts it, no boot, no update.
//!   The start takes both away.

use crate::check::Check;
use crate::downtime::Downtime;
use crate::exec::{self, Output};
use crate::service_groups::{self as sg, Asked, ByHand, Entry, Here, NodeAnswer, Stop};
use crate::Status;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The source of a [`Downtime`] that is a person's stop.
pub const BY_HAND: &str = "by hand";
/// The addition to a unit that does not ask for the mark by itself.
const ADDITION: &str = "90-ao-stopped.conf";
/// What a unit asks: is there a mark of its stop?
const MARK: &str = "/moni/stopped/%n+%H";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Start,
    Stop,
    Restart,
}

impl Act {
    pub const ALL: [Act; 3] = [Act::Start, Act::Stop, Act::Restart];
    pub fn word(self) -> &'static str {
        match self {
            Act::Start => "start",
            Act::Stop => "stop",
            Act::Restart => "restart",
        }
    }
    /// It takes the service away, for good or for a moment.
    pub fn takes_down(self) -> bool {
        self != Act::Start
    }
}

// ── what must hold ───────────────────────────────────────────────────

/// What rftm says of the majority of the cluster behind a service.
#[derive(Debug, Clone, PartialEq)]
pub enum Votes {
    Keeps,
    Loses(String),
    NotKnown(String),
}

/// All a node knows when it decides.
pub struct Facts<'a> {
    pub entry: &'a Entry,
    pub me: &'a str,
    /// every node's answer of this moment, this one's too
    pub asked: &'a Asked,
    /// the component the catalogue names; none: nobody checks it
    pub healthy: Option<Status>,
    pub votes: Votes,
}

/// WHY IT IS NOT STOPPED OR RESTARTED HERE; none: it may be.
pub fn refusal(f: &Facts) -> Option<String> {
    let of = |n: &str| f.asked.get(n).and_then(|a| a.as_ref().ok()).filter(|a| a.now).map(|a| a.groups.iter().find(|g| g.name == f.entry.name));
    let Some(mine) = of(f.me).flatten() else { return Some("this node cannot see how it runs here".into()) };
    // (it does not run: nothing is taken from anybody)
    if mine.running == 0 {
        return None;
    }
    let (mut up, mut members, mut unknown) = (0, 1, Vec::new());
    for n in f.asked.keys().filter(|n| *n != f.me) {
        match of(n) {
            Some(Some(h)) => {
                members += 1;
                up += usize::from(h.serves());
            }
            Some(None) => {}
            None => {
                members += 1;
                unknown.push(n.as_str());
            }
        }
    }
    let silent = if unknown.is_empty() { String::new() } else { format!("; not known: {}", unknown.join(", ")) };
    match f.entry.stop {
        Stop::NotLast if up == 0 => return Some(format!("no other node runs it, so nobody would serve{silent}")),
        Stop::Majority if up * 2 <= members => return Some(format!("{up} of {members} nodes would be left, and more than half are needed{silent}")),
        _ => {}
    }
    if let (Some(true), Some(h)) = (mine.leads, &f.entry.helper) {
        if !f.asked.values().flatten().flat_map(|a| &a.groups).any(|g| g.name == f.entry.name && g.helper) {
            return Some(format!("this node leads, and nobody could take over: {} runs nowhere", h.word));
        }
    }
    if !f.entry.stop_healthy.is_empty() {
        let c = &f.entry.stop_healthy;
        match f.healthy {
            Some(Status::Pass) => {}
            Some(_) => return Some(format!("{c} is not healthy now")),
            None => return Some(format!("the health of {c} is not known: no check of it runs on these nodes")),
        }
    }
    match &f.votes {
        Votes::Keeps => None,
        Votes::Loses(why) => Some(format!("its cluster would lose the majority: {why}")),
        Votes::NotKnown(why) => Some(format!("nobody can say that its cluster goes on without it: {why}")),
    }
}

/// What it means when no other node has the service running: the catalogue's
/// sentence speaks of the others.
pub fn alone(act: Act) -> &'static str {
    if act == Act::Stop { "no other node runs it: nobody has it until somebody starts it" } else { "no other node runs it: it is gone until it runs again" }
}

/// Why it is not done on every node at once; none: it may be.
pub fn refusal_all(e: &Entry, act: Act) -> Option<&'static str> {
    match (act, e.stop) {
        (Act::Stop, Stop::NotLast | Stop::Majority) => Some("it is never stopped on every node: nobody would serve"),
        (Act::Restart, Stop::Majority) => Some("it is restarted node by node: look at its state in between"),
        _ => None,
    }
}

// ── the record ───────────────────────────────────────────────────────

/// A SERVICE A PERSON STOPPED on a node, with what of the checks is about it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stopped {
    pub service: String,
    pub node: String,
    /// its units, where this node knows them
    #[serde(default)]
    pub units: Vec<String>,
    /// the components of the checks about it
    #[serde(default)]
    pub health: Vec<String>,
    pub how: ByHand,
}

/// The services of a node that a person took down.
pub fn stopped(a: &NodeAnswer) -> Vec<Stopped> {
    if a.groups.iter().all(|g| g.by_hand.is_none()) {
        return Vec::new();
    }
    let cat = sg::catalogue().unwrap_or_default();
    let health = |g: &Here| cat.iter().find(|e| e.name == g.name || (!g.of.is_empty() && e.name == g.of)).map(|e| e.health.clone()).unwrap_or_default();
    a.groups.iter().filter_map(|g| Some(Stopped { service: g.name.clone(), node: a.node.clone(), units: g.ids.clone(), health: health(g), how: g.by_hand.clone()? })).collect()
}

/// IS THIS CHECK ABOUT A SERVICE A PERSON STOPPED? Then it is shown with who and
/// why, not counted, and alerts nobody. `node`: the measuring one.
pub fn covering(stopped: &[Stopped], c: &Check, node: &str) -> Option<Downtime> {
    let about = if c.about.is_empty() { node } else { c.about.as_str() };
    stopped
        .iter()
        .find(|s| {
            let unit = s.units.iter().any(|u| c.probe.target == *u || c.check.ends_with(u.as_str()));
            let of = s.health.contains(&c.component);
            // (a rule over all nodes says "2 of 3 ready" on every one of them; that nobody is
            // ready is more than this stop)
            let rule = of && c.about.is_empty() && c.probe.target == c.component && c.status == Status::Warn;
            (s.node == about && (unit || of)) || rule
        })
        .map(|s| Downtime { id: s.service.clone(), source: BY_HAND.into(), until: None, comment: format!("{} on {} {}, since {}", s.service, s.node, s.how.words(), s.how.at) })
}

/// The node's name as the marks have it.
fn host() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string()
}

fn mark_of(root: &Path, unit: &str, host: &str) -> PathBuf {
    root.join("moni/stopped").join(format!("{unit}+{host}"))
}

/// What a mark says; none: there is none.
fn read_mark(p: &Path) -> Option<ByHand> {
    let text = match std::fs::read_to_string(p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => String::new(),
    };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    // (one that cannot be read stops the unit all the same)
    let by = Some(s("by")).filter(|b| !b.is_empty()).unwrap_or_else(|| "somebody (its record cannot be read)".into());
    Some(ByHand { act: "stop".into(), by, at: s("at"), reason: s("reason") })
}

/// The units of this node with a mark.
pub fn marked(data: &Path) -> Vec<String> {
    let end = format!("+{}", host());
    let Ok(l) = std::fs::read_dir(data.join("moni/stopped")) else { return Vec::new() };
    l.flatten().filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(&end)?.to_string())).collect()
}

fn restart_note(data: &Path, service: &str, host: &str) -> PathBuf {
    data.join("hlth/acts").join(format!("{service}+{host}.json"))
}

/// Say of each service of this node whether a person took it down.
pub fn note(data: &Path, groups: &mut [Here], now: DateTime<Utc>) {
    let host = host();
    for g in groups {
        let restarting = || {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(restart_note(data, &g.name, &host)).ok()?).ok()?;
            // (whoever wrote it may have died)
            let until = DateTime::parse_from_rfc3339(v["until"].as_str()?).ok()?;
            let h: ByHand = serde_json::from_value(v["how"].clone()).ok()?;
            (now < until).then_some(h)
        };
        g.by_hand = g.ids.iter().find_map(|u| read_mark(&mark_of(data, u, &host))).or_else(restarting);
    }
}

// ── the act ──────────────────────────────────────────────────────────

/// Where and with what a node acts (a test's own folders and programs).
pub struct Place {
    pub data: PathBuf,
    /// the additions to units (`/etc/systemd/system`)
    pub etc: PathBuf,
    pub systemctl: String,
    /// what a right is taken with: `sudo -n`; empty = there already
    pub sudo: Vec<String>,
    pub aoex: String,
    /// where the kernel lists a unit's processes (`/sys/fs/cgroup`)
    pub groups: PathBuf,
    /// another node handed the call over, and asked for the right to it
    pub vouched: bool,
    pub pause: Duration,
}

impl Place {
    pub fn new(data: &Path) -> Place {
        // SAFETY: geteuid has no arguments and cannot fail
        let root = unsafe { libc::geteuid() } == 0;
        Place { data: data.into(), etc: "/etc/systemd/system".into(), systemctl: "systemctl".into(), sudo: if root { vec![] } else { exec::argv(&["sudo", "-n"]) }, aoex: "aoex".into(), groups: "/sys/fs/cgroup".into(), vouched: false, pause: Duration::from_millis(500) }
    }
    fn with_right(&self, words: &[&str]) -> Result<(), String> {
        let v: Vec<String> = self.sudo.iter().cloned().chain(words.iter().map(|w| w.to_string())).collect();
        let o = exec::run(&v, None, Duration::from_secs(60));
        if o.ok() { Ok(()) } else { Err(format!("{}: {}", v.join(" "), o.why())) }
    }
    fn ctl(&self, words: &[&str], units: &[String]) -> Result<(), String> {
        let mut v = vec![self.systemctl.as_str()];
        v.extend(words);
        if !units.is_empty() {
            v.push("--");
            v.extend(units.iter().map(String::as_str));
        }
        self.with_right(&v)
    }
    fn ask(&self, words: &[&str], units: &[String]) -> Output {
        let v: Vec<String> = std::iter::once(self.systemctl.clone()).chain(words.iter().map(|w| w.to_string())).chain(std::iter::once("--".into())).chain(units.iter().cloned()).collect();
        exec::run(&v, None, Duration::from_secs(20))
    }
    /// The state of each unit, and which start of it that is.
    fn states(&self, units: &[String]) -> Vec<(String, String)> {
        self.ask(&["show", "-p", "ActiveState,InvocationID"], units)
            .stdout
            .split("\n\n")
            .filter(|b| !b.trim().is_empty())
            .map(|b| {
                let get = |k: &str| b.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().to_string();
                (get("ActiveState"), get("InvocationID"))
            })
            .collect()
    }
    /// What systemd stops with it, and starts again with nobody's help: said, and started with it.
    fn along(&self, units: &[String]) -> Vec<String> {
        let o = self.ask(&["show", "-p", "RequiredBy,BoundBy,ConsistsOf", "--value"], units);
        let mut l: Vec<String> = o.stdout.split_whitespace().filter(|u| u.ends_with(".service") && !units.contains(&u.to_string())).map(String::from).collect();
        l.sort();
        l.dedup();
        if l.is_empty() {
            return l;
        }
        let up: Vec<bool> = self.states(&l).iter().map(|(s, _)| s == "active").collect();
        l.into_iter().zip(up).filter(|(_, up)| *up).map(|(u, _)| u).collect()
    }
    /// Where the unit itself looks for the mark; none: it does not.
    fn asks_at(&self, unit: &str) -> Option<PathBuf> {
        let o = self.ask(&["cat"], &[unit.to_string()]);
        o.stdout.lines().find_map(|l| l.trim().strip_prefix("ConditionPathExists=!")?.strip_suffix(MARK)).map(PathBuf::from)
    }
    fn addition(&self, unit: &str) -> PathBuf {
        self.etc.join(format!("{unit}.d")).join(ADDITION)
    }
    /// Write a file, with the right where the folder is another account's.
    fn put(&self, p: &Path, text: &str) -> Result<(), String> {
        let dir = p.parent().unwrap_or(Path::new("/"));
        let own = || {
            std::fs::create_dir_all(dir)?;
            let t = dir.join(format!(".new-{}", std::process::id()));
            std::fs::write(&t, text)?;
            std::fs::File::open(&t)?.sync_all()?;
            std::fs::rename(&t, p).inspect_err(|_| {
                let _ = std::fs::remove_file(&t);
            })?;
            std::fs::File::open(dir)?.sync_all()
        };
        let Err(e) = own() else { return Ok(()) };
        if e.kind() != std::io::ErrorKind::PermissionDenied || self.sudo.is_empty() {
            return Err(format!("{}: {e}", p.display()));
        }
        // (handed over on standard input: no file of another account in between)
        let at = p.display().to_string();
        let mut v = self.sudo.clone();
        v.extend(exec::argv(&["install", "-D", "-m", "0644", "--", "/dev/stdin", &at]));
        let o = exec::run(&v, Some(text.as_bytes()), Duration::from_secs(20));
        if o.ok() { Ok(()) } else { Err(format!("{at}: {}", o.why())) }
    }
    fn away(&self, p: &Path) -> Result<(), String> {
        match std::fs::remove_file(p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !self.sudo.is_empty() => self.with_right(&["rm", "-f", "--", &p.display().to_string()]),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    }
    /// Its door is open again: no mark, no addition.
    fn open(&self, units: &[String], marks: &[PathBuf]) -> Result<(), String> {
        for m in marks {
            self.away(m)?;
        }
        let ours: Vec<PathBuf> = units.iter().map(|u| self.addition(u)).filter(|p| p.exists()).collect();
        for p in &ours {
            self.away(p)?;
        }
        if ours.is_empty() { Ok(()) } else { self.ctl(&["daemon-reload"], &[]) }
    }
    /// rftm's word on the cluster behind a unit.
    fn votes(&self, unit: &str) -> Votes {
        let o = exec::run(&exec::argv(&[&self.aoex, "rftm", "check", "majority", "--unit", unit, "--timeout", "10", "--output", "json"]), None, Duration::from_secs(40));
        let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap_or_default();
        let why = v["reason"].as_str().unwrap_or_default().to_string();
        match v["answer"].as_str() {
            Some("yes") => Votes::Keeps,
            Some("no") => Votes::Loses(why),
            Some(_) => Votes::NotKnown(why),
            // (a node without rftm knows no cluster: the nodes are counted all the same)
            None if o.stderr.contains("plugin not found: aoex-rftm") => Votes::Keeps,
            None => Votes::NotKnown(o.why()),
        }
    }
    fn until(&self, units: &[String], wait: Duration, there: &dyn Fn(&[(String, String)]) -> bool) -> (bool, f64, String) {
        let t0 = Instant::now();
        let mut failed = 0;
        loop {
            let now = self.states(units);
            let words = || { let mut w: Vec<&str> = now.iter().map(|(s, _)| s.as_str()).collect(); w.dedup(); w.join(", ") };
            let secs = t0.elapsed().as_secs_f64();
            if there(&now) {
                return (true, secs, words());
            }
            // (it gave up, and does not try again by itself)
            failed = if now.iter().any(|(s, _)| s == "failed") { failed + 1 } else { 0 };
            if failed > 3 || t0.elapsed() >= wait {
                return (false, secs, words());
            }
            std::thread::sleep(self.pause);
        }
    }
}

/// WHAT BECOMES OF THE WORKFLOW RUNS of a service that starts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Runs {
    #[default]
    Keep,
    /// they go on, and whoever asked waits for the last one
    Wait,
    End,
}

impl Runs {
    pub fn word(self) -> &'static str {
        match self {
            Runs::Keep => "keep",
            Runs::Wait => "wait",
            Runs::End => "end",
        }
    }
}

/// A workflow run that goes on this node.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Run {
    pub run_id: String,
    #[serde(default)]
    pub workflow: String,
    #[serde(default)]
    pub since: String,
}

/// THE SENTENCE ABOUT THE RUNS, the same in the dry run, the command and the GUI.
pub fn runs_text(node: &str, l: &[Run], ended: bool) -> String {
    const NAMED: usize = 10;
    if l.is_empty() {
        return format!("No workflow run goes on on node {node}.");
    }
    let mut names = l.iter().take(NAMED).map(|r| format!("{} ({}, since {})", r.run_id, r.workflow, r.since)).collect::<Vec<_>>().join(", ");
    if l.len() > NAMED {
        names += &format!(", and {} more: aoex wfen list history", l.len() - NAMED);
    }
    let n = l.len();
    if ended {
        format!("{n} workflow run(s) on node {node} are ended by this: {names}. A step that was running is run again from its start when its run is resumed.")
    } else {
        format!("{n} workflow run(s) go on on node {node} and are not ended by this: {names}. Nothing new starts until the service is started again.")
    }
}

impl Place {
    fn wfen(&self, words: &[&str], secs: u64) -> exec::Output {
        let v: Vec<String> = [self.aoex.as_str(), "wfen"].iter().chain(words).map(|w| w.to_string()).collect();
        let limit = Duration::from_secs(secs);
        if self.vouched { exec::run_vouched(&v, limit) } else { exec::run(&v, None, limit) }
    }
    /// The runs that go on this node, as the engine says them.
    fn runs(&self) -> Result<Vec<Run>, String> {
        let o = self.wfen(&["list", "history", "--on-node", "true", "--format", "json"], 40);
        if !o.ok() {
            return Err(o.why());
        }
        serde_json::from_str(&o.stdout).map_err(|e| format!("aoex wfen list history: {e}"))
    }
    /// Do its runs outlive it? systemd ends what a unit started unless the unit says otherwise.
    fn outlived(&self, units: &[String]) -> bool {
        let o = self.ask(&["show", "-p", "KillMode", "--value"], units);
        o.ok() && o.stdout.split_whitespace().all(|m| m == "process") && !o.stdout.trim().is_empty()
    }
    /// Every run of this node ended in order; the ones that could not be, with the reason.
    fn end_runs(&self, why: &str) -> Vec<String> {
        match self.runs() {
            Err(why) => vec![format!("the runs cannot be read ({why})")],
            Ok(l) => l
                .iter()
                .filter_map(|r| {
                    // (wfen asks for the right to stop runs itself: of the session, or of the
                    // person another node named)
                    let o = self.wfen(&["stop", "run", "--run-id", &r.run_id, "--reason", why], 120);
                    (!o.ok()).then(|| format!("{}: {}", r.run_id, o.why()))
                })
                .collect(),
        }
    }
    /// The runs that are still there after `end` ([`RUNS_END`]): a step that ignores its signal is
    /// ended by its engine only after a while.
    fn runs_over(&self) -> Vec<String> {
        let end = Instant::now() + RUNS_END;
        loop {
            match self.runs() {
                Ok(l) if l.is_empty() => return vec![],
                Ok(l) if Instant::now() >= end => return l.iter().map(|r| format!("{} goes on", r.run_id)).collect(),
                Err(why) if Instant::now() >= end => return vec![format!("the runs cannot be read ({why})")],
                _ => std::thread::sleep(self.pause),
            }
        }
    }
    /// The processes in the units' own groups, also of those that are stopped; none where the kernel
    /// lists none.
    fn left(&self, units: &[String]) -> Vec<u32> {
        fn under(d: &Path, out: &mut Vec<u32>) {
            out.extend(std::fs::read_to_string(d.join("cgroup.procs")).unwrap_or_default().lines().filter_map(|l| l.trim().parse::<u32>().ok()));
            for e in std::fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
                under(&e.path(), out);
            }
        }
        let mut l = vec![];
        for u in units {
            let said = self.ask(&["show", "-p", "ControlGroup", "--value"], std::slice::from_ref(u)).stdout.trim().trim_start_matches('/').to_string();
            // (never the root of all groups)
            let at = if said.is_empty() { format!("system.slice/{u}") } else { said };
            under(&self.groups.join(at), &mut l);
        }
        l
    }
    /// NOTHING IS LEFT BEHIND: what a stopped unit that leaves its processes alone still has is ended,
    /// also what left its run. → what could not be.
    fn sweep(&self, units: &[String]) -> Vec<String> {
        if self.left(units).contains(&std::process::id()) {
            return vec!["its last processes: this command runs under the service itself".into()];
        }
        let mut why = String::new();
        for sig in ["TERM", "KILL"] {
            if self.left(units).is_empty() {
                return vec![];
            }
            if let Err(e) = self.ctl(&["kill", "--kill-whom=all", "-s", sig], units) {
                why = format!(" ({e})");
            }
            let end = Instant::now() + self.pause * 10; // (5 s)
            while !self.left(units).is_empty() && Instant::now() < end {
                std::thread::sleep(self.pause);
            }
        }
        match self.left(units).len() {
            0 => vec![],
            n => vec![format!("{n} process(es) of {}{why}", units.join(", "))],
        }
    }
}

/// how long the runs that were told to end may take
const RUNS_END: Duration = Duration::from_secs(40);

/// What is asked for.
#[derive(Debug, Clone)]
pub struct Ask {
    pub act: Act,
    pub service: String,
    pub by: String,
    /// the account a session proved: the node that ends runs for it asks for its right there
    pub person: Option<String>,
    pub reason: String,
    /// the warning was read
    pub warned: bool,
    /// say what would be done, do nothing
    pub dry: bool,
    pub runs: Runs,
    pub wait: Duration,
}

/// WHAT CAME OF IT on one node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub node: String,
    /// done | would | refused | failed | late | unreached
    pub result: String,
    pub detail: String,
    /// what stops with it: the catalogue's sentence for a node that fails
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub means: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub warning: String,
    /// the units systemd stops with it
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub along: Vec<String>,
    /// what becomes of the workflow runs ([`runs_text`])
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runs: String,
    /// how many go on; none: it starts none, or nobody knows
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_on: Option<usize>,
    /// the service that starts them runs now
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starting: bool,
}

impl Done {
    pub fn of(node: &str, result: &str, detail: impl Into<String>) -> Done {
        Done { node: node.into(), result: result.into(), detail: detail.into(), ..Done::default() }
    }
    pub fn well(&self) -> bool {
        matches!(self.result.as_str(), "done" | "would")
    }
}

/// What a node is told by the world around it.
pub struct World<'a> {
    pub me: &'a str,
    /// this node, looked at now
    pub here: &'a dyn Fn() -> Result<Vec<Here>, String>,
    /// the other nodes, each looking at itself now
    pub others: &'a dyn Fn() -> Asked,
    /// the state of a component of the checks, as this node's agent knows it
    pub health: &'a dyn Fn(&str) -> Option<Status>,
}

/// The entry of a service by its name; one of `pgha-*` by what is there.
pub fn entry(cat: &[Entry], groups: &[Here], service: &str) -> Option<Entry> {
    sg::each(cat, |e| groups.iter().filter(|h| h.of == e.name).map(|h| h.name.clone()).collect()).into_iter().find(|e| e.name == service)
}

/// DO IT ON THIS NODE.
pub fn run(cat: &[Entry], p: &Place, w: &World, a: &Ask) -> Done {
    let no = |why: String| Done::of(w.me, "refused", why);
    let groups = match (w.here)() {
        Ok(g) => g,
        Err(e) => return Done::of(w.me, "failed", e),
    };
    let (Some(mine), Some(e)) = (groups.iter().find(|g| g.name == a.service).cloned(), entry(cat, &groups, &a.service)) else {
        return no(format!("this node has no service {}", a.service));
    };
    let units = mine.ids.clone();
    let mut out = Done { means: if a.act.takes_down() { e.at(mine.together).1.to_string() } else { String::new() }, ..Done::of(w.me, "would", "") };
    let left = std::cell::Cell::new(true);
    let facts = |groups: &[Here]| {
        let mut asked = (w.others)();
        left.set(asked.values().flatten().any(|n| n.groups.iter().any(|g| g.name == a.service && g.serves())));
        asked.insert(w.me.into(), Ok(NodeAnswer { node: w.me.into(), time: String::new(), format: crate::service_groups::FORMAT, now: true, groups: groups.to_vec() }));
        let votes = if e.stop == Stop::Majority { units.first().map_or(Votes::Keeps, |u| p.votes(u)) } else { Votes::Keeps };
        let healthy = if e.stop_healthy.is_empty() { None } else { (w.health)(&e.stop_healthy) };
        refusal(&Facts { entry: &e, me: w.me, asked: &asked, healthy, votes })
    };
    if a.act.takes_down() {
        out.along = p.along(&units);
        if !e.runs && a.runs != Runs::Keep {
            return no(format!("--runs is for a service that starts workflow runs; {} starts none", a.service));
        }
        if e.runs {
            out.starting = mine.running > 0;
            match p.runs() {
                Ok(l) => {
                    out.runs = runs_text(w.me, &l, a.runs == Runs::End || (mine.running > 0 && !p.outlived(&units)));
                    out.runs_on = Some(l.len());
                }
                Err(why) if a.runs != Runs::Keep => return no(format!("which workflow runs go on cannot be read: {why}")),
                Err(why) => out.runs = format!("Which workflow runs go on on node {} cannot be read: {why}", w.me),
            }
        }
        out.warning = e.stop_warning.clone();
        if a.act == Act::Restart && mine.by_hand.as_ref().is_some_and(|h| h.act == "restart") {
            return no(format!("it is {} now", mine.by_hand.unwrap_or_default().words()));
        }
        if let Some(why) = facts(&groups) {
            return Done { result: "refused".into(), detail: why, ..out };
        }
        if !left.get() {
            out.means = alone(a.act).into();
        }
        if !a.dry && a.reason.trim().is_empty() {
            return Done { result: "refused".into(), detail: "say why: --reason".into(), ..out };
        }
        if !a.dry && !out.warning.is_empty() && !a.warned {
            return Done { result: "refused".into(), detail: format!("read this first, and confirm it with --confirm-warning true: {}", out.warning), ..out };
        }
    }
    if a.dry {
        return Done { detail: format!("would {} {}", a.act.word(), units.join(", ")), ..out };
    }
    if !p.sudo.is_empty() {
        if let Err(why) = p.with_right(&["true"]) {
            return Done { result: "refused".into(), detail: format!("this account may not control the services of the node ({why})"), ..out };
        }
    }
    let host = host();
    let (at, asks): (String, Vec<Option<PathBuf>>) = (Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), units.iter().map(|u| p.asks_at(u)).collect());
    let marks: Vec<PathBuf> = units.iter().zip(&asks).map(|(u, r)| mark_of(r.as_deref().unwrap_or(&p.data), u, &host)).collect();
    let how = ByHand { act: a.act.word().into(), by: a.by.clone(), at, reason: a.reason.trim().into() };
    let r = match a.act {
        Act::Stop => stop(p, &units, &asks, &marks, &how, a, &out.along, &|| facts(&groups)),
        Act::Restart => restart(p, &units, &marks, &how, a, &host, &out.along, &|| facts(&groups)),
        Act::Start => start(p, &units, &marks, a),
    };
    let mut r = (r.0, r.1);
    // (after the stop: nothing new starts in between)
    if r.0 == "done" && a.act == Act::Stop && a.runs == Runs::End {
        let mut left = p.end_runs(&how.reason);
        if left.is_empty() {
            left = p.runs_over();
        }
        if left.is_empty() && p.outlived(&units) {
            left = p.sweep(&units);
        }
        if !left.is_empty() {
            r = ("late", format!("{}; not ended: {}", r.1, left.join("; ")));
        }
    }
    Done { result: r.0.into(), detail: r.1, ..out }
}

type Came = (&'static str, String);

#[allow(clippy::too_many_arguments)]
fn stop(p: &Place, units: &[String], asks: &[Option<PathBuf>], marks: &[PathBuf], how: &ByHand, a: &Ask, along: &[String], again: &dyn Fn() -> Option<String>) -> Came {
    let fresh: Vec<PathBuf> = marks.iter().filter(|m| !m.exists()).cloned().collect();
    let undo = |why: Came| {
        let left: Vec<String> = fresh.iter().filter_map(|m| p.away(m).err()).collect();
        let mine: Vec<&String> = units.iter().zip(marks).filter(|(_, m)| fresh.contains(m)).map(|(u, _)| u).collect();
        let more = mine.iter().map(|u| p.addition(u)).filter(|f| f.exists()).map(|f| p.away(&f)).filter_map(Result::err).chain(left).collect::<Vec<_>>();
        if more.is_empty() { why } else { (why.0, format!("{}; its record could not be taken back: {}", why.1, more.join("; "))) }
    };
    for (u, m) in units.iter().zip(marks) {
        let text = json!({ "unit": u, "by": how.by, "at": how.at, "reason": how.reason, "service": a.service, "along": along });
        if let Err(why) = p.put(m, &format!("{text}\n")) {
            return undo(("failed", format!("nothing was stopped: the stop cannot be recorded, so it would not last ({why})")));
        }
    }
    // (another person may have begun on another node since)
    if let Some(why) = again() {
        return undo(("refused", why));
    }
    let bare: Vec<&String> = units.iter().zip(asks).filter(|(_, r)| r.is_none()).map(|(u, _)| u).collect();
    for u in &bare {
        let text = format!("# A person stopped this service (aoex hlth stop service). `aoex hlth start service` starts it and takes this file away.\n[Unit]\nConditionPathExists=!{}{MARK}\n", p.data.display());
        if let Err(why) = p.put(&p.addition(u), &text) {
            return undo(("failed", format!("nothing was stopped: the stop would not last ({why})")));
        }
    }
    if !bare.is_empty() {
        if let Err(why) = p.ctl(&["daemon-reload"], &[]) {
            return undo(("failed", format!("nothing was stopped: {why}")));
        }
    }
    // (not waited for by systemctl: the service may be the one this command runs under)
    if let Err(why) = p.ctl(&["stop", "--no-block"], units) {
        return undo(("failed", why));
    }
    match p.until(units, a.wait, &|s| s.iter().all(|(s, _)| matches!(s.as_str(), "inactive" | "failed"))) {
        (true, secs, _) => ("done", format!("stopped after {secs:.0} s; it stays stopped, also after an update and a reboot, until somebody starts it")),
        (false, secs, now) => ("late", format!("still {now} after {secs:.0} s; it was told to stop, and stays stopped then")),
    }
}

fn start(p: &Place, units: &[String], marks: &[PathBuf], a: &Ask) -> Came {
    let along: Vec<String> = marks.iter().filter_map(|m| serde_json::from_slice::<serde_json::Value>(&std::fs::read(m).ok()?).ok()?["along"].as_array().cloned()).flatten().filter_map(|u| u.as_str().map(String::from)).collect();
    if let Err(why) = p.open(units, marks) {
        return ("failed", format!("the record of its stop cannot be removed, so it would not start ({why})"));
    }
    up(p, units, &along, "start", a, &|s| s.iter().all(|(s, _)| s == "active"))
}

fn up(p: &Place, units: &[String], along: &[String], word: &str, a: &Ask, there: &dyn Fn(&[(String, String)]) -> bool) -> Came {
    // (starts it was refused before are forgotten: this one is wanted)
    let _ = p.ctl(&["reset-failed"], units);
    if let Err(why) = p.ctl(&[word, "--no-block"], units) {
        return ("failed", why);
    }
    let came = p.until(units, a.wait, there);
    if came.0 && !along.is_empty() {
        if let Err(why) = p.ctl(&["start", "--no-block"], along) {
            return ("late", format!("it runs, but what was stopped with it does not start: {why}"));
        }
    }
    match came {
        (true, secs, _) => ("done", format!("runs after {secs:.0} s")),
        (false, secs, now) => ("late", format!("still {now} after {secs:.0} s")),
    }
}

#[allow(clippy::too_many_arguments)]
fn restart(p: &Place, units: &[String], marks: &[PathBuf], how: &ByHand, a: &Ask, host: &str, along: &[String], again: &dyn Fn() -> Option<String>) -> Came {
    let note = restart_note(&p.data, &a.service, host);
    let until = Utc::now() + chrono::Duration::from_std(a.wait).unwrap_or_default() + chrono::Duration::seconds(60);
    if let Err(why) = p.put(&note, &format!("{}\n", json!({ "how": how, "until": until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true) }))) {
        return ("failed", format!("nothing was restarted: it cannot be recorded, so another node would not know ({why})"));
    }
    let came = match again() {
        Some(why) => ("refused", why),
        None => {
            let before = p.states(units);
            match p.open(units, marks) {
                Err(why) => ("failed", format!("the record of its stop cannot be removed, so it would not start ({why})")),
                Ok(()) => up(p, units, along, "restart", a, &|s| s.len() == before.len() && s.iter().zip(&before).all(|((s, id), (_, old))| s == "active" && (id != old || id.is_empty()))),
            }
        }
    };
    let _ = p.away(&note);
    came
}

// ── another node ─────────────────────────────────────────────────────

pub const RUN_PATH: &str = "/api/v1/node/hlth/run";
/// The node a call was handed over from (its GUI daemon sets it).
pub const FORWARDED_ENV: &str = "AO_HLTH_FORWARDED";
pub const BY_ENV: &str = "AO_HLTH_BY";

/// The command handed to a node, for that node alone.
pub fn argv(a: &Ask, node: &str) -> Vec<String> {
    let yes = |b: bool| if b { "true" } else { "false" };
    let mut v = exec::argv(&[a.act.word(), "service", "--service", &a.service, "--node", node, "--reason", &a.reason, "--confirm-warning", yes(a.warned), "--dry-run", yes(a.dry), "--timeout", &a.wait.as_secs().to_string(), "--output", "json"]);
    if a.runs != Runs::Keep {
        v.extend(exec::argv(&["--runs", a.runs.word()]));
    }
    v
}

/// DO IT ON ANOTHER NODE: its GUI daemon runs the same command there (the estate's
/// node API, signed with the node key, as a cluster's acts go). `estate`: the
/// folder with the nodes and the key.
pub fn hand_over(estate: &Path, me: &str, node: &str, a: &Ask) -> Done {
    let to = || -> Result<Done, String> {
        let text = std::fs::read_to_string(estate.join("nodes").join(format!("{node}.yaml"))).map_err(|_| format!("the estate's node list has no {node}"))?;
        let v: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|e| format!("the estate's entry of {node}: {e}"))?;
        let api = v["api"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("{node} names no address the other nodes reach it at"))?;
        let mut body = json!({ "argv": argv(a, node), "by": a.by });
        if let Some(p) = a.person.as_ref().filter(|_| a.runs == Runs::End) {
            body["person"] = json!(p);
        }
        let body = body.to_string();
        let req = fndn_http::Request::post(&format!("{}{RUN_PATH}", api.trim_end_matches('/')))
            .map_err(|e| e.to_string())?
            .json_text(body)
            // (it asks the other nodes twice, and waits for the service)
            .timeout(a.wait + Duration::from_secs(120) + if a.runs == Runs::End { RUNS_END } else { Duration::ZERO })
            .schemes(fndn_http::Schemes::Any)
            .auth(fndn_http::Auth::node_api(node_key(estate)?, me));
        let r = fndn_http::Http::blocking().send(req).map_err(|e| format!("{node} does not answer ({e})"))?;
        let v: serde_json::Value = serde_json::from_str(&r.text()).unwrap_or_default();
        match r.status.to_string().as_str() {
            "200" => {}
            "404" | "405" => return Err(format!("{node} is of an older release and cannot do it")),
            s => return Err(format!("{node} refused the call (HTTP {s}): {}", v["error"].as_str().unwrap_or("no reason given"))),
        }
        let said: serde_json::Value = serde_json::from_str(v["stdout"].as_str().unwrap_or_default()).unwrap_or_default();
        serde_json::from_value(said["nodes"][0].clone()).map_err(|_| {
            let e = v["stderr"].as_str().unwrap_or_default();
            format!("{node}: {}", e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no answer").trim())
        })
    };
    to().unwrap_or_else(|why| Done::of(node, "unreached", why))
}

/// The estate's node key: read, never made here.
fn node_key(estate: &Path) -> Result<Vec<u8>, String> {
    let p = estate.join("node.key");
    match command_spec::safe_ref::load_with(&p, "hlth", &|r, what| command_spec::safe_ref::resolve(r, "hlth", what)) {
        Some(Ok(l)) => return Ok(l.current.clone()),
        Some(Err(r)) if !r.fallback_file => return Err(format!("the estate's node key: {}", r.why)),
        Some(Err(r)) => command_spec::safe_ref::say_once(&p, "the estate's node key", &r),
        None => {}
    }
    let k = fndn_prim::secret::secret_text(&p).map_err(|e| format!("the estate's node key {e}"))?.trim().to_string();
    if k.len() < 32 { Err(format!("the estate's node key {} is too short", p.display())) } else { Ok(k.into_bytes()) }
}

/// The worst state of a component's checks; none: nobody checks it.
pub fn health_of(checks: &[Check], component: &str) -> Option<Status> {
    checks.iter().filter(|c| c.component == component).map(|c| c.status).max()
}

/// The nodes a service is on, by their answers.
pub fn nodes_of(asked: &BTreeMap<String, Result<NodeAnswer, String>>, service: &str) -> Vec<String> {
    asked.iter().filter(|(_, a)| a.as_ref().is_ok_and(|a| a.groups.iter().any(|g| g.name == service))).map(|(n, _)| n.clone()).collect()
}

#[cfg(test)]
#[path = "service_act_tests.rs"]
mod tests;
