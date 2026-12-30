//! THE SERVICES THAT RUN ALL THE TIME, on one node or on several, and how their
//! nodes belong together: one that leads with standbys, all active, one with a
//! moving address, or separate copies that know nothing of each other. The clusters that vote are
//! rftm's (`aoex rftm list clusters`); here only their nodes are told.
//!
//! - THE CATALOGUE (specs/configs/service-groups.yaml) names the services.
//! - THE AGENT of every node looks which of them run on it: one `systemctl
//!   show`, the settings that change how they belong together, and what a node
//!   may see of who leads (its own processes, an open port). No right is
//!   needed, no key and no password is read. `/health/service-groups` says it.
//! - THE COMMAND asks the agent of every node of the estate and puts the
//!   answers together ([`merge`]): the same rows from every node. A node that
//!   does not answer is not known, never "down".

use crate::exec;
use fndn_prim::started::{Processes, Started};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

const CATALOGUE: &str = include_str!("../../specs/configs/service-groups.yaml");

/// How the nodes of a service belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Together {
    Standby,
    Active,
    Address,
    Copies,
    Consensus,
}

impl Together {
    /// The word of the column type.
    pub fn word(self) -> &'static str {
        match self {
            Together::Standby => "primary and standby",
            Together::Active => "all active",
            Together::Address => "one active, address moves",
            Together::Copies => "separate copies",
            Together::Consensus => "consensus",
        }
    }
    fn leads(self) -> bool {
        matches!(self, Together::Standby | Together::Address)
    }
}

/// WHAT KIND OF SERVICE IT IS: an engine runs work, a service is used,
/// a helper belongs to its node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Engine,
    Service,
    Helper,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Engine => "engine",
            Kind::Service => "service",
            Kind::Helper => "helper",
        }
    }
}

/// Does it become a cluster?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clustering {
    #[serde(rename = "planned")]
    Planned,
    #[serde(rename = "possible")]
    Possible,
    #[serde(rename = "not needed")]
    NotNeeded,
}

impl Clustering {
    pub fn word(self) -> &'static str {
        match self {
            Clustering::Planned => "planned",
            Clustering::Possible => "possible",
            Clustering::NotNeeded => "not needed",
        }
    }
}

/// WHAT MUST HOLD before it is stopped or restarted by hand on a node ([`crate::service_act`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    #[serde(rename = "free")]
    Free,
    #[serde(rename = "not last")]
    NotLast,
    #[serde(rename = "majority")]
    Majority,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    pub var: String,
    pub file: String,
    pub is: String,
    /// a file that names the nodes the way in leads to, `<node> in-step`: it must be two at least
    #[serde(default)]
    pub published: String,
    pub together: Together,
    #[serde(default)]
    pub survives: String,
    #[serde(default)]
    pub loss: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Helper {
    pub unit: String,
    pub word: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub what: String,
    /// what it does, one plain sentence
    pub is: String,
    pub kind: Kind,
    pub units: Vec<String>,
    #[serde(default)]
    pub without: Vec<String>,
    pub together: Together,
    #[serde(default)]
    pub clustering: Option<Clustering>,
    #[serde(default)]
    pub clustering_why: String,
    #[serde(default)]
    pub when: Vec<When>,
    #[serde(default)]
    pub leads: String,
    #[serde(default)]
    pub leader_unknown: String,
    #[serde(default)]
    pub survives: String,
    #[serde(default)]
    pub needs: String,
    #[serde(default)]
    pub in_step: String,
    #[serde(default)]
    pub helper: Option<Helper>,
    pub loss: String,
    pub stop: Stop,
    /// the component of hlth's checks that must be without a finding
    #[serde(default)]
    pub stop_healthy: String,
    /// what is said, and confirmed, before a stop or a restart
    #[serde(default)]
    pub stop_warning: String,
    /// it starts workflow runs that outlive it: a stop says which go on
    #[serde(default)]
    pub runs: bool,
    /// the components of hlth's checks that are about it
    #[serde(default)]
    pub health: Vec<String>,
    /// who makes it, when that is not AO
    #[serde(default)]
    pub vendor: String,
    /// the program that is the service, where its unit's first program starts it
    #[serde(default)]
    pub program: String,
    /// other units of the same kind that are no node of it
    #[serde(default)]
    pub also: Vec<String>,
}

#[derive(Deserialize)]
struct File {
    groups: Vec<Entry>,
}

/// The catalogue as it is shipped.
pub fn catalogue() -> Result<Vec<Entry>, String> {
    read_catalogue(CATALOGUE)
}

/// Every service says its kind and what it does; one of separate copies also
/// whether it becomes a cluster, with the reason, and no other one does.
fn read_catalogue(text: &str) -> Result<Vec<Entry>, String> {
    let l = serde_yaml::from_str::<File>(text).map(|f| f.groups).map_err(|e| format!("service-groups.yaml: {e}"))?;
    for e in &l {
        if e.is.trim().is_empty() {
            return Err(format!("service-groups.yaml: {}: is: what it does, a sentence", e.name));
        }
        if e.kind == Kind::Helper && e.stop_warning.trim().is_empty() {
            return Err(format!("service-groups.yaml: {}: stop_warning: a helper's node depends on it, a stop says so first", e.name));
        }
        let said = [e.clustering.is_some(), !e.clustering_why.trim().is_empty()];
        if e.together == Together::Copies && said != [true; 2] {
            return Err(format!("service-groups.yaml: {}: separate copies need clustering and clustering_why", e.name));
        }
        if e.together != Together::Copies && said != [false; 2] {
            return Err(format!("service-groups.yaml: {}: clustering and clustering_why are only for separate copies", e.name));
        }
    }
    Ok(l)
}

/// ONE ENTRY FOR SEVERAL SERVICES (`pgha-*`): one for each name its star stands for.
pub(crate) fn each(cat: &[Entry], names: impl Fn(&Entry) -> BTreeSet<String>) -> Vec<Entry> {
    cat.iter()
        .flat_map(|e| {
            if !e.name.contains('*') {
                return vec![e.clone()];
            }
            names(e).into_iter().map(|n| Entry { units: vec![e.units[0].replacen('*', &n, 1)], name: n, ..e.clone() }).collect()
        })
        .collect()
}

/// What the one `*` of a pattern stands for in a unit's name.
fn star<'a>(pattern: &str, id: &'a str) -> Option<&'a str> {
    let (a, b) = pattern.split_once('*')?;
    id.strip_prefix(a)?.strip_suffix(b).filter(|n| !n.is_empty())
}

// ── one node ─────────────────────────────────────────────────────────

/// What one node says of one service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Here {
    pub name: String,
    pub together: Together,
    /// its services on this node, and how many of them run
    pub units: usize,
    pub running: usize,
    /// "active (running)", or of the one that does not run
    pub state: String,
    /// started when the node boots
    pub enabled: bool,
    /// since when it is in this state (RFC 3339, UTC); "" = not known
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub since: String,
    /// the entry with a `*` it comes from
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub of: String,
    /// leads | follows; none: not seen here, or nobody leads
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leads: Option<bool>,
    /// the addresses that move, by their name: held here or not; none: the node does not say
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub addresses: BTreeMap<String, Option<bool>>,
    /// the helper of the takeover runs on this node
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub helper: bool,
    /// stopped by a person here, or being stopped or restarted now
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<ByHand>,
    /// who starts it here and what it is, read from its processes; none: it does not run
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<Started>,
    /// its services on this node, by their systemd names (this node's own knowledge)
    #[serde(skip)]
    pub ids: Vec<String>,
}

impl Here {
    /// It serves, and nobody is taking it down.
    pub fn serves(&self) -> bool {
        self.running > 0 && self.running == self.units && self.by_hand.is_none()
    }
}

/// WHAT A PERSON DID with it on a node, who, when and why.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ByHand {
    /// stop | restart
    pub act: String,
    pub by: String,
    /// RFC 3339, UTC
    pub at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl ByHand {
    /// "stopped by anna: a new disk"
    pub fn words(&self) -> String {
        let act = if self.act == "restart" { "being restarted by" } else { "stopped by" };
        format!("{act} {}{}", self.by, if self.reason.is_empty() { String::new() } else { format!(": {}", self.reason) })
    }
}

/// The answer of one node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeAnswer {
    pub node: String,
    pub time: String,
    /// [`FORMAT`]; 0: an agent from before it was said
    #[serde(default)]
    pub format: u32,
    /// looked at when it was asked (`?now=true`), not in the last pass
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub now: bool,
    pub groups: Vec<Here>,
}

/// WHAT AN AGENT LOOKS FOR, raised with every service that is added to the catalogue. While
/// the nodes take a new release one after the other, an agent of the older one does not name
/// the new services: its answer would read as "they do not run here", and is not taken.
pub const FORMAT: u32 = 2;

/// Where a node's facts are read (a test's own folders and programs).
pub struct Look<'a> {
    pub home: &'a Path,
    pub systemctl: &'a str,
    pub cgroup: &'a Path,
    pub proc: &'a Path,
    /// the units a person stopped ([`crate::service_act`]): one that nothing starts
    /// by itself is still a service of the node
    pub stopped: Vec<String>,
    pub limit: Duration,
}

impl Entry {
    /// What holds when its nodes belong together this way: how many may fail, what a failed one means.
    pub(crate) fn at(&self, t: Together) -> (&str, &str) {
        match self.when.iter().find(|w| t != self.together && w.together == t) {
            Some(w) => (&w.survives, &w.loss),
            None => (&self.survives, &self.loss),
        }
    }
}

impl<'a> Look<'a> {
    pub fn at(home: &'a Path, data: &Path, limit: Duration) -> Look<'a> {
        Look { home, systemctl: "systemctl", cgroup: Path::new("/sys/fs/cgroup"), proc: Path::new("/proc"), stopped: crate::service_act::marked(data), limit }
    }
}

/// `*` in a pattern: any characters.
fn matches(pattern: &str, name: &str) -> bool {
    let mut rest = name;
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(p) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(p);
        } else {
            match rest.find(p) {
                Some(at) => rest = &rest[at + p.len()..],
                None => return false,
            }
        }
    }
    true
}

/// The properties of each service of `systemctl show` (an empty line between two).
fn units_of(text: &str) -> Vec<BTreeMap<String, String>> {
    text.split("\n\n").map(|b| b.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>()).filter(|m| !m.is_empty()).collect()
}

/// The command lines of the processes of a service (a bounded look into its control group).
fn processes(look: &Look, group: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![(look.cgroup.join(group.trim_start_matches('/')), 0)];
    while let Some((d, depth)) = dirs.pop() {
        for pid in std::fs::read_to_string(d.join("cgroup.procs")).unwrap_or_default().lines().take(400 - out.len().min(400)) {
            if let Ok(c) = std::fs::read(look.proc.join(pid.trim()).join("cmdline")) {
                out.push(String::from_utf8_lossy(&c).replace('\0', " "));
            }
        }
        if depth < 3 {
            dirs.extend(std::fs::read_dir(&d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| (e.path(), depth + 1)));
        }
    }
    out
}

/// A PostgreSQL server that writes its own log leads; one that replays another's follows.
fn postgres_leads(cmds: &[String]) -> Option<bool> {
    let has = |w: &str| cmds.iter().any(|c| c.starts_with("postgres:") && c.contains(w));
    if has("startup recovering") || has("walreceiver") {
        Some(false)
    } else if has("walwriter") {
        Some(true)
    } else {
        None
    }
}

/// Does somebody listen on this port of this node?
fn listens(look: &Look, port: u16) -> bool {
    let want = format!(":{port:04X}");
    ["net/tcp", "net/tcp6"].iter().any(|f| {
        std::fs::read_to_string(look.proc.join(f)).unwrap_or_default().lines().skip(1).any(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            w.len() > 3 && w[3] == "0A" && w[1].ends_with(&want)
        })
    })
}

/// A folder on a file system that several nodes share, by the node's mounts.
fn shared(look: &Look, dir: &str) -> bool {
    const SHARED: [&str; 14] = ["ceph", "fuse.ceph", "nfs", "nfs4", "cifs", "smb3", "glusterfs", "fuse.glusterfs", "gpfs", "lustre", "beegfs", "ocfs2", "gfs2", "fuse.rclone"];
    let mounts = std::fs::read_to_string(look.proc.join("self/mountinfo")).unwrap_or_default();
    let mut best: Option<(usize, &str)> = None;
    for l in mounts.lines() {
        let Some((left, right)) = l.split_once(" - ") else { continue };
        let (Some(at), Some(kind)) = (left.split_whitespace().nth(4), right.split_whitespace().next()) else { continue };
        // (the last of two mounts at one place is the one that is seen; an automount point is none)
        if kind != "autofs" && Path::new(dir).starts_with(at) && best.is_none_or(|(n, _)| at.len() >= n) {
            best = Some((at.len(), kind));
        }
    }
    best.is_some_and(|(_, k)| SHARED.contains(&k))
}

/// One setting of a file of the installation: that one line is looked at.
fn setting(look: &Look, file: &str, var: &str) -> String {
    crate::config::read_env_file(&look.home.join("config").join(file)).remove(var).unwrap_or_default().trim().to_string()
}

/// A folder under a tree that the estate's store copies to every node (`aoex ao
/// serve store`), while this node is part of it: the rule of the session plane,
/// `<tree>/ao/session` with `<tree>/.tables/status.json` (usrl, cut_off_since).
fn replicated(dir: &str, now: u64) -> bool {
    let status = || {
        let tree = Path::new(dir).parent()?.parent()?;
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(tree.join(".tables/status.json")).ok()?).ok()
    };
    status().is_some_and(|v| v["replicated"] == true && v["majority"] == true && v["at"].as_u64().is_some_and(|at| now.saturating_sub(at) <= 30))
}

/// THE ADDRESSES THAT MOVE (keepalived's own word, a file per address: `<STATE>
/// <time> <priority>`, the file's name ends in the address's last number). An old
/// word can stay after a crash, so a held one counts only while the node has it.
fn addresses(look: &Look, pattern: &str) -> BTreeMap<String, Option<bool>> {
    let (dir, begin) = pattern.rsplit_once('/').unwrap_or((".", pattern));
    let trie = std::fs::read_to_string(look.proc.join("net/fib_trie")).unwrap_or_default();
    let lines: Vec<&str> = trie.lines().collect();
    let has = |id: &str| lines.windows(2).any(|w| w[1].contains("/32 host LOCAL") && w[0].trim_end().ends_with(&format!(".{id}")));
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_str()?.strip_prefix(begin)?.to_string();
            let word = std::fs::read_to_string(e.path()).ok().and_then(|t| t.split_whitespace().next().map(String::from));
            let held = match word.as_deref() {
                Some("MASTER") => has(&id).then_some(true),
                Some("BACKUP" | "FAULT" | "STOP" | "DELETED") => Some(false),
                _ => None,
            };
            (!id.is_empty()).then_some((id, held))
        })
        .collect()
}

fn together(look: &Look, e: &Entry) -> Together {
    for w in &e.when {
        let v = setting(look, &w.file, &w.var);
        let holds = match w.is.as_str() {
            "set" => !v.is_empty() && v != "none",
            "shared" => !v.is_empty() && (shared(look, &v) || replicated(&v, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()))),
            begin => v.starts_with(begin),
        };
        let led_to = |f: &str| std::fs::read_to_string(f).unwrap_or_default().lines().filter(|l| l.trim_end().ends_with(" in-step")).count() >= 2;
        if holds && (w.published.is_empty() || led_to(&w.published)) {
            return w.together;
        }
    }
    e.together
}

/// SINCE WHEN: systemd's own clock (microseconds since the boot) against the
/// time the node is up, to the second. Its written times are in the node's language.
fn since(entered: &str, up_for: Option<f64>, now: chrono::DateTime<chrono::Utc>) -> String {
    let (Ok(at), Some(up)) = (entered.parse::<f64>(), up_for) else { return String::new() };
    let ago = up - at / 1e6;
    if at <= 0.0 || ago < -1.0 {
        return String::new();
    }
    (now - chrono::Duration::milliseconds((ago.max(0.0) * 1000.0) as i64)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What of the catalogue this node has. One command, then files of /proc.
pub fn here(cat: &[Entry], look: &Look) -> Result<Vec<Here>, String> {
    let mut argv = vec![look.systemctl.to_string(), "show".into(), "-p".into(), "Id,LoadState,ActiveState,SubState,UnitFileState,MainPID,ControlGroup,ActiveEnterTimestampMonotonic,InactiveEnterTimestampMonotonic".into(), "--".into()];
    let all: BTreeSet<&String> = cat.iter().flat_map(|e| e.units.iter().chain(e.helper.iter().map(|h| &h.unit))).collect();
    argv.extend(all.into_iter().cloned());
    let o = exec::run(&argv, None, look.limit);
    if !o.ok() {
        return Err(format!("systemctl show: {}", o.why()));
    }
    let units: Vec<BTreeMap<String, String>> = units_of(&o.stdout).into_iter().filter(|u| u.get("LoadState").map(String::as_str) == Some("loaded")).collect();
    let get = |u: &BTreeMap<String, String>, k: &str| u.get(k).cloned().unwrap_or_default();
    let fits = |e: &Entry, id: &str| e.units.iter().any(|p| matches(p, id)) && !e.without.iter().any(|p| matches(p, id));
    let of_star = |e: &Entry, id: &str| star(&e.units[0], id).filter(|_| e.name.contains('*') && fits(e, id)).map(String::from);
    let whole = each(cat, |e| units.iter().filter_map(|u| of_star(e, &get(u, "Id"))).collect());
    let up_for = std::fs::read_to_string(look.proc.join("uptime")).ok().and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok());
    let all = std::cell::OnceCell::new();
    let started = |e: &Entry, u: &BTreeMap<String, String>| {
        let group = get(u, "ControlGroup");
        let at = if group.is_empty() { std::path::PathBuf::new() } else { look.cgroup.join(group.trim_start_matches('/')) };
        all.get_or_init(|| Processes::read(look.proc)).of_unit(&get(u, "Id"), get(u, "MainPID").parse().ok().filter(|p| *p != 0), &at, &e.program)
    };
    let mut out = Vec::new();
    for e in &whole {
        let mine: Vec<_> = units.iter().filter(|u| fits(e, &get(u, "Id"))).collect();
        if mine.is_empty() {
            continue;
        }
        // (a service whose start command ended stays "active" when all it started is gone: its processes say)
        let runs = |u: &BTreeMap<String, String>| get(u, "ActiveState") == "active" && (get(u, "SubState") != "exited" || !processes(look, &get(u, "ControlGroup")).is_empty());
        let enabled = mine.iter().any(|u| matches!(get(u, "UnitFileState").as_str(), "enabled" | "enabled-runtime" | "generated" | "static" | "alias"));
        // (set up and switched off on purpose, not running: no member)
        if !enabled && !mine.iter().any(|u| runs(u) || look.stopped.contains(&get(u, "Id"))) {
            continue;
        }
        let shown = mine.iter().find(|u| !runs(u)).unwrap_or(&mine[0]);
        let t = together(look, e);
        let up = mine.iter().any(|u| runs(u));
        let addr = match e.leads.strip_prefix("address:") {
            Some(p) if up && t.leads() => addresses(look, p),
            _ => BTreeMap::new(),
        };
        let leads = match e.leads.split_once(':') {
            _ if !up || !t.leads() => None,
            Some(("address", _)) => if addr.values().any(|h| *h == Some(true)) { Some(true) } else if addr.is_empty() || addr.values().any(|h| h.is_none()) { None } else { Some(false) },
            Some(("port", p)) => p.parse().ok().map(|p| listens(look, p)),
            _ if e.leads == "postgres" => postgres_leads(&mine.iter().flat_map(|u| processes(look, &get(u, "ControlGroup"))).collect::<Vec<_>>()),
            _ => None,
        };
        out.push(Here {
            name: e.name.clone(),
            together: t,
            units: mine.len(),
            running: mine.iter().filter(|u| runs(u)).count(),
            state: if get(shown, "ActiveState") == "active" && !runs(shown) { "no process runs".into() } else { format!("{} ({})", get(shown, "ActiveState"), get(shown, "SubState")) },
            enabled,
            since: since(&get(shown, if get(shown, "ActiveState") == "active" { "ActiveEnterTimestampMonotonic" } else { "InactiveEnterTimestampMonotonic" }), up_for, chrono::Utc::now()),
            of: cat.iter().find(|c| of_star(c, &get(shown, "Id")).as_deref() == Some(&e.name)).map(|c| c.name.clone()).unwrap_or_default(),
            leads,
            addresses: addr,
            helper: e.helper.as_ref().is_some_and(|h| units.iter().any(|u| get(u, "Id") == h.unit && runs(u))),
            by_hand: None,
            started: mine.iter().filter(|u| runs(u)).find_map(|u| started(e, u)),
            ids: mine.iter().map(|u| get(u, "Id")).collect(),
        });
    }
    Ok(out)
}

// ── every node ───────────────────────────────────────────────────────

/// A node asked: its answer, or why there is none.
pub type Asked = BTreeMap<String, Result<NodeAnswer, String>>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tolerance {
    pub kind: String,
    pub survives: Option<usize>,
    pub of: Option<usize>,
    pub text: String,
    pub means: String,
}

/// The row, in the words of rftm's (`aoex rftm list clusters`, its `summary`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    #[serde(rename = "type")]
    pub kind: String,
    pub group_count: Option<usize>,
    pub groups: String,
    pub fault_tolerance: Tolerance,
    pub nodes: Vec<String>,
    pub nodes_declared: bool,
    pub leader: String,
    pub state: String,
    pub members: usize,
    pub members_up: usize,
    pub managed: bool,
    pub no_transfer: String,
    pub no_act: String,
    pub no_restart: String,
    pub stop_means: String,
    pub elects: bool,
    /// why a column has nothing to say, by its name
    pub absent: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Member {
    pub node: String,
    /// primary | standby | active | copy; "" = not known
    pub role: String,
    pub state: String,
    /// since when it is in this state (RFC 3339, UTC); "" = not known
    pub since: String,
    /// none: its node did not answer
    pub answers: Option<bool>,
    pub note: String,
    /// stopped, or being restarted, by a person: who, when, why
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<ByHand>,
    /// the program that starts it there; "" = not known
    pub started_by: String,
    /// program | container | part of a program; "" = not known
    pub what_it_is: String,
    /// the whole way from the first that starts something, or why it is not known
    pub started_way: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub cluster: String,
    pub what: String,
    pub together: Together,
    pub units: Vec<String>,
    /// what it means when one node fails
    pub loss: String,
    /// what it cannot work without, a sentence; "" = nothing said
    pub needs: String,
    /// how its members stay in step, a sentence; "" = nothing said, or separate copies
    pub in_step: String,
    pub starts: String,
    pub summary: Summary,
    pub service_members: Vec<Member>,
    pub status: crate::Status,
}

/// The nodes of a cluster that votes: rftm tells the rest.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Votes {
    pub cluster: String,
    pub what: String,
    pub units: Vec<String>,
    pub nodes: Vec<String>,
}

/// A SERVICE THAT RUNS ALL THE TIME, on one node or on several, in a cluster or not.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Service {
    pub name: String,
    pub what: String,
    /// what it does, one plain sentence
    pub is: String,
    /// engine | service | helper
    pub kind: String,
    pub units: Vec<String>,
    pub nodes: Vec<String>,
    pub state: String,
    pub status: crate::Status,
    /// what it means when one node fails
    pub loss: String,
    /// "in a cluster" | planned | possible | not needed
    pub clustering: String,
    /// the reason; "" = it is one
    pub clustering_why: String,
    /// the cluster its nodes are; "" = none
    pub cluster: String,
    /// who makes it, when that is not AO; "" = AO
    pub vendor: String,
    /// the program that starts it, by its name; "" = not known
    pub started_by: String,
    /// program | container | part of a program; "" = not known
    pub what_it_is: String,
    /// free | not last | majority: what must hold before it is stopped by hand
    pub stop: Stop,
    /// said, and confirmed, before a stop or a restart; "" = nothing
    pub stop_warning: String,
    pub members: Vec<Member>,
}

/// The word of a service whose nodes are a cluster now.
pub const CLUSTERED: &str = "in a cluster";

/// ONE ENTRY OF THE COMMON LIST, whether or not it is set up on a node: what is an
/// engine and what is a service stands here, for every window and every command.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Known {
    pub name: String,
    /// engine | service | helper
    pub kind: String,
    pub vendor: String,
    /// its units, and the other units of the same kind
    pub units: Vec<String>,
    /// separate copies only: planned | possible | not needed, with the reason
    pub clustering: String,
    pub clustering_why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct List {
    /// the common list itself
    pub known: Vec<Known>,
    /// every service, in the catalogue's order; `groups` and `consensus` are those of several nodes
    pub services: Vec<Service>,
    pub groups: Vec<Row>,
    pub consensus: Vec<Votes>,
    /// the nodes that did not say, with the reason
    pub silent: BTreeMap<String, String>,
}

const NO_ACT: &str = "view only: each node's service is started and stopped in the window Services";
const NO_MOVE: &str = "nothing to hand over here: its own product decides who leads";

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn tolerance(survives: &str, t: Together, of: usize) -> Tolerance {
    let survives = match survives {
        _ if t == Together::Copies => None,
        "one" => Some(1.min(of.saturating_sub(1))),
        "others" => Some(of.saturating_sub(1)),
        _ => None,
    };
    let means = survives.map(|n| format!("{n} of {of} may fail, and the service goes on")).unwrap_or_default();
    Tolerance { kind: if survives.is_some() { "without a vote" } else { "–" }.into(), survives, of: survives.map(|_| of), text: survives.map_or("–".into(), |n| format!("{n} of {of}")), means }
}

/// Who holds which address: the names, each with its holders; None: a node does not say.
type Held = BTreeMap<String, Option<Vec<String>>>;

fn held(has: &[(&String, &Here)]) -> Held {
    let ids: BTreeSet<&String> = has.iter().flat_map(|(_, h)| h.addresses.keys()).collect();
    ids.into_iter()
        .map(|id| {
            let of: Vec<(&String, Option<bool>)> = has.iter().filter(|(_, h)| h.running > 0).map(|(n, h)| (*n, h.addresses.get(id).copied().flatten())).collect();
            let who: Vec<String> = of.iter().filter(|(_, h)| *h == Some(true)).map(|(n, _)| n.to_string()).collect();
            (id.clone(), (!who.is_empty() || of.iter().all(|(_, h)| h.is_some())).then_some(who))
        })
        .collect()
}

/// WHO DECIDES A TAKEOVER, where that is a service of its own: on one node only, the
/// others stand in for each other while that node is there; on none, nobody does.
/// True: nobody can take over now.
fn decided_by(ft: &mut Tolerance, word: &str, on: &[&String], silent: bool) -> bool {
    match on {
        [one] => {
            ft.text.push_str(&format!(", not {one}"));
            ft.means.push_str(&format!("; but while {one} is off, nobody takes over: {word} runs only there"));
        }
        [] if silent => {
            ft.text = "not known".into();
            ft.means = format!("it is not known on which node {word} runs");
        }
        [] => {
            (ft.survives, ft.text) = (Some(0), format!("0 of {}", ft.of.unwrap_or(0)));
            ft.means = format!("{word} runs nowhere: nobody takes over");
            return true;
        }
        _ => {}
    }
    false
}

fn row(e: &Entry, t: Together, members: Vec<Member>, differs: bool, held: &Held, helpers: &[&String]) -> Row {
    use crate::Status;
    let of = members.len();
    let up = members.iter().filter(|m| m.answers == Some(true)).count();
    let unknown = members.iter().filter(|m| m.answers.is_none()).count();
    let down = of - up - unknown;
    let (survives, loss) = e.at(t);
    let mut ft = tolerance(survives, t, of);
    let stuck = match &e.helper {
        Some(x) if t.leads() && ft.survives.is_some() => decided_by(&mut ft, &x.word, helpers, unknown > 0),
        _ => false,
    };
    // (of several addresses each has a holder of its own: `ao01 .226, ao02 .227`)
    let leaders: Vec<String> = if held.is_empty() { members.iter().filter(|m| m.role == "primary").map(|m| m.node.clone()).collect() } else { held.iter().filter_map(|(id, w)| Some((id, w.as_ref().filter(|w| !w.is_empty())?))).map(|(id, w)| format!("{} .{id}", w.join(" + "))).collect() };
    let too_many = if held.is_empty() { leaders.len() > 1 } else { held.values().flatten().any(|w| w.len() > 1) };
    let mut absent = BTreeMap::new();
    let mut put = |k: &str, v: String| absent.insert(k.to_string(), v);
    put("groups", "leader groups exist only where the members vote".into());
    if ft.survives.is_none() {
        put("fault_tolerance", if t == Together::Copies { "every node has only its own, so no other one stands in for it".into() } else { "how many may fail is not known".into() });
    }
    if leaders.is_empty() {
        put("leader", match t {
            Together::Copies => "nobody leads: the copies know nothing of each other".into(),
            Together::Active => "nobody leads: every node serves".into(),
            _ if !e.leader_unknown.is_empty() => format!("not known: {}", e.leader_unknown),
            _ if unknown > 0 => "not known: a node did not answer, and none of the others leads".into(),
            _ => "no node leads".into(),
        });
    }
    let lost_leader = unknown == 0 && if held.is_empty() { t.leads() && leaders.is_empty() && e.leader_unknown.is_empty() } else { held.values().flatten().any(|w| w.is_empty()) };
    // (down because somebody wanted it so is no failure)
    let meant = up == 0 && unknown == 0 && members.iter().all(|m| m.by_hand.is_some());
    let status = if meant {
        Status::Warn
    } else if up == 0 && unknown == 0 || lost_leader || (t != Together::Copies && ft.survives.is_some_and(|s| down > s)) {
        Status::Fail
    } else if down > 0 || unknown > 0 || too_many || differs || stuck {
        Status::Warn
    } else {
        Status::Pass
    };
    let word = match status {
        Status::Pass => "healthy",
        Status::Warn => "warning",
        Status::Fail => "not healthy",
    };
    // (separate copies have no health of a cluster: only where they run is said)
    let mut state = if t == Together::Copies { format!("runs on {up} of {of} nodes") } else { format!("{word}, {up} of {of} members") };
    // (one more word, the weightiest)
    if lost_leader && !meant {
        state.push_str(", none leads");
    } else if too_many {
        state.push_str(", more than one leads");
    } else if unknown > 0 {
        state.push_str(&format!(", {} not known", plural(unknown, "node", "nodes")));
    } else if stuck {
        state.push_str(", nobody can take over");
    } else if differs {
        state.push_str(", not set up alike on every node");
    } else if let Some(w) = by_hand(&members) {
        state.push_str(&w);
    }
    Row {
        cluster: e.name.clone(),
        what: e.what.clone(),
        together: t,
        units: e.units.clone(),
        loss: loss.into(),
        needs: if ft.survives.is_some() { e.needs.clone() } else { String::new() },
        in_step: if t == Together::Copies { String::new() } else { e.in_step.clone() },
        starts: "systemd starts it on every node, each for itself".into(),
        summary: Summary {
            kind: t.word().into(),
            group_count: None,
            groups: "–".into(),
            fault_tolerance: ft,
            nodes: members.iter().map(|m| m.node.clone()).collect(),
            nodes_declared: false,
            leader: if leaders.is_empty() { "–".into() } else { leaders.join(", ") },
            state,
            members: of,
            members_up: up,
            managed: false,
            no_transfer: NO_MOVE.into(),
            no_act: NO_ACT.into(),
            no_restart: NO_ACT.into(),
            stop_means: String::new(),
            elects: false,
            absent,
        },
        service_members: members,
        status,
    }
}

/// ", 1 stopped by hand"; none: whoever is down is down by itself.
fn by_hand(members: &[Member]) -> Option<String> {
    let n = members.iter().filter(|m| m.answers == Some(false) && m.by_hand.is_some()).count();
    (n > 0).then(|| format!(", {n} stopped by hand"))
}

fn member(e: &Entry, node: &str, h: &Here) -> Member {
    let up = h.running > 0;
    let role = match (h.together, h.leads) {
        _ if !up => "",
        (Together::Copies, _) => "copy",
        (Together::Active | Together::Consensus, _) => "active",
        (_, Some(true)) => "primary",
        (_, Some(false)) => "standby",
        (_, None) => "",
    };
    let mut note = Vec::new();
    if h.units > 1 {
        note.push(format!("{} of {} run", h.running, h.units));
    }
    if let (true, Some(x)) = (h.helper, &e.helper) {
        note.push(format!("{} runs here", x.word));
    }
    let mine: Vec<String> = h.addresses.iter().filter(|(_, v)| **v == Some(true)).map(|(id, _)| format!(".{id}")).collect();
    if !mine.is_empty() {
        note.push(format!("holds {}", mine.join(", ")));
    }
    if !h.enabled {
        note.push("not started when the node boots".into());
    }
    let state = h.by_hand.as_ref().map_or_else(|| h.state.clone(), ByHand::words);
    let (started_by, what_it_is, started_way) = match &h.started {
        Some(s) if !s.by.is_empty() => (s.by.clone(), s.what.clone(), s.way()),
        Some(s) => (String::new(), s.what.clone(), "whoever started it has ended".into()),
        None if !up => (String::new(), String::new(), "it does not run now".into()),
        None => (String::new(), String::new(), "its node does not say it".into()),
    };
    Member { node: node.into(), role: role.into(), state, since: h.since.clone(), answers: Some(h.running == h.units), note: note.join("; "), by_hand: h.by_hand.clone(), started_by, what_it_is, started_way }
}

/// A service of one node, or one whose members vote: on which nodes it runs is all the agents know.
fn runs(members: &[Member]) -> (String, crate::Status) {
    use crate::Status;
    let up = members.iter().filter(|m| m.answers == Some(true)).count();
    let unknown = members.iter().filter(|m| m.answers.is_none()).count();
    let mut state = format!("runs on {up} of {}", plural(members.len(), "node", "nodes"));
    if unknown > 0 {
        state.push_str(&format!(", {} not known", plural(unknown, "node", "nodes")));
    }
    // (down because somebody wanted it so is no failure)
    let meant = members.iter().filter(|m| m.answers == Some(false)).all(|m| m.by_hand.is_some());
    if let Some(w) = by_hand(members) {
        state.push_str(&w);
    }
    (state, if up == 0 && unknown == 0 && !meant { Status::Fail } else if up < members.len() { Status::Warn } else { Status::Pass })
}

fn service(e: &Entry, t: Together, members: Vec<Member>, row: Option<&Row>) -> Service {
    let alone = members.len() < 2;
    let (state, status) = row.map_or_else(|| runs(&members), |r| (r.summary.state.clone(), r.status));
    let (clustering, why) = match e.clustering {
        Some(c) if alone || t == Together::Copies => (c.word(), e.clustering_why.as_str()),
        _ if alone => (Clustering::Possible.word(), "it runs on one node only; set up on several, its nodes are a cluster"),
        _ => (CLUSTERED, ""),
    };
    let loss = match row {
        Some(r) => r.loss.as_str(),
        None if alone && e.kind != Kind::Helper => "nobody stands in for it: it is gone until its node is back",
        None => e.at(t).1,
    };
    // (the same word of several nodes once)
    let said = |f: fn(&Member) -> &str| members.iter().map(f).filter(|w| !w.is_empty()).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
    Service {
        cluster: if clustering == CLUSTERED { e.name.clone() } else { String::new() },
        vendor: e.vendor.clone(),
        started_by: said(|m| &m.started_by),
        what_it_is: said(|m| &m.what_it_is),
        name: e.name.clone(),
        what: e.what.clone(),
        is: e.is.clone(),
        kind: e.kind.word().into(),
        units: e.units.clone(),
        nodes: members.iter().map(|m| m.node.clone()).collect(),
        state,
        status,
        loss: loss.into(),
        clustering: clustering.into(),
        clustering_why: why.into(),
        stop: e.stop,
        stop_warning: e.stop_warning.clone(),
        members,
    }
}

/// EVERY NODE'S ANSWER PUT TOGETHER: every service is one of `services`; one of
/// two nodes or more is a row of `groups` (or named in `consensus`) as well. A node
/// that did not answer may have each of them: it is a member that is not known.
pub fn merge(cat: &[Entry], asked: &Asked) -> List {
    let silent: BTreeMap<String, String> = asked.iter().filter_map(|(n, a)| a.as_ref().err().map(|e| (n.clone(), e.clone()))).collect();
    let known = cat
        .iter()
        .map(|e| Known {
            name: e.name.clone(),
            kind: e.kind.word().into(),
            vendor: e.vendor.clone(),
            units: e.units.iter().chain(&e.also).cloned().collect(),
            clustering: e.clustering.map(Clustering::word).unwrap_or_default().into(),
            clustering_why: e.clustering_why.clone(),
        })
        .collect();
    let mut out = List { known, services: vec![], groups: vec![], consensus: vec![], silent: silent.clone() };
    let whole = each(cat, |e| asked.values().flatten().flat_map(|a| &a.groups).filter(|h| h.of == e.name).map(|h| h.name.clone()).collect());
    for e in &whole {
        let has: Vec<(&String, &Here)> = asked.iter().filter_map(|(n, a)| Some((n, a.as_ref().ok()?.groups.iter().find(|g| g.name == e.name)?))).collect();
        if has.is_empty() {
            continue;
        }
        let kinds: BTreeSet<&str> = has.iter().map(|(_, h)| h.together.word()).collect();
        // (set up differently: what holds for all of them is only that each has its own)
        let t = if kinds.len() == 1 { has[0].1.together } else { Together::Copies };
        let mut members: Vec<Member> = has.iter().map(|(n, h)| member(e, n, h)).collect();
        members.extend(silent.iter().map(|(n, why)| Member { node: n.clone(), role: String::new(), state: "not known".into(), since: String::new(), answers: None, note: why.clone(), by_hand: None, started_by: String::new(), what_it_is: String::new(), started_way: why.clone() }));
        members.sort_by(|a, b| a.node.cmp(&b.node));
        let several = members.len() > 1;
        if several && t == Together::Consensus {
            out.consensus.push(Votes { cluster: e.name.clone(), what: e.what.clone(), units: e.units.clone(), nodes: has.iter().map(|(n, _)| n.to_string()).collect() });
        }
        let row = (several && t != Together::Consensus).then(|| {
            let helpers: Vec<&String> = has.iter().filter(|(_, h)| h.helper).map(|(n, _)| *n).collect();
            row(e, t, members.clone(), kinds.len() > 1, &if t == Together::Address { held(&has) } else { Held::new() }, &helpers)
        });
        out.services.push(service(e, t, members, row.as_ref()));
        out.groups.extend(row);
    }
    out
}

/// The path of a node's answer on its agent.
pub const PATH: &str = "/health/service-groups";

fn read_answer(body: &str) -> Result<NodeAnswer, String> {
    let a: NodeAnswer = serde_json::from_str(body).map_err(|_| "its health agent's answer cannot be read".to_string())?;
    if a.format < FORMAT {
        return Err("its health agent is of an older release".into());
    }
    Ok(a)
}

/// Ask every node's agent, side by side, each at most `limit`.
pub fn ask(nodes: &BTreeMap<String, String>, limit: Duration) -> Asked {
    ask_at(nodes, limit, PATH)
}

/// The same, each looking at itself now and not at its last pass.
pub fn ask_now(nodes: &BTreeMap<String, String>, limit: Duration) -> Asked {
    ask_at(nodes, limit, &format!("{PATH}?now=true"))
}

fn ask_at(nodes: &BTreeMap<String, String>, limit: Duration, path: &str) -> Asked {
    let jobs: Vec<_> = nodes
        .iter()
        .map(|(n, a)| {
            let (n, url) = (n.clone(), format!("http://{a}{path}"));
            std::thread::spawn(move || {
                let h = exec::get(&url, limit, None);
                let said = match (h.code, &h.error) {
                    (_, Some(_)) => Err("its health agent does not answer".to_string()),
                    (Some(200), _) => read_answer(&h.body),
                    (Some(404), _) => Err("its health agent is of an older release".to_string()),
                    (Some(503), _) => Err("its health agent has not looked yet".to_string()),
                    (c, _) => Err(format!("its health agent answered {}", c.unwrap_or(0))),
                };
                (n, said)
            })
        })
        .collect();
    jobs.into_iter().filter_map(|j| j.join().ok()).collect()
}

/// The names of the estate's nodes: the files of its node list. A shared file
/// system that hangs is waited for two seconds, then it says nothing.
pub fn estate_nodes(plane: &Path) -> Vec<String> {
    let dir = plane.join("nodes");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut l: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".yaml").map(String::from)).filter(|n| !n.is_empty() && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')).collect();
        l.sort();
        let _ = tx.send(l);
    });
    rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Status;

    fn h(name: &str, t: Together, leads: Option<bool>) -> Here {
        Here { name: name.into(), together: t, units: 1, running: 1, state: "active (running)".into(), enabled: true, leads, addresses: BTreeMap::new(), helper: false, since: String::new(), of: String::new(), by_hand: None, started: None, ids: vec![] }
    }
    fn said(node: &str, groups: Vec<Here>) -> (String, Result<NodeAnswer, String>) {
        (node.into(), Ok(NodeAnswer { node: node.into(), time: String::new(), format: FORMAT, now: false, groups }))
    }
    fn of<'a>(l: &'a List, n: &str) -> &'a Row {
        l.groups.iter().find(|g| g.cluster == n).unwrap_or_else(|| panic!("no row {n}: {l:?}"))
    }
    const N: [&str; 3] = ["n1", "n2", "n3"];

    // tests: list service-groups
    #[test]
    fn the_catalogue_is_whole() {
        let c = catalogue().unwrap();
        let names: BTreeSet<&str> = c.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names.len(), c.len(), "a name twice");
        for e in &c {
            assert!(!e.units.is_empty() && !e.what.is_empty(), "{}", e.name);
            assert!(!e.loss.is_empty(), "{}: what a failed node means", e.name);
            assert!(!e.name.contains('*') || (e.units.len() == 1 && e.units[0].matches('*').count() == 1), "{}: one star, one name", e.name);
            assert!(e.is.ends_with('.') && !e.is.trim_end_matches('.').contains(". "), "{}: one sentence", e.name);
            assert!(e.name.len() <= 40 && e.name.replacen('*', "x", 1).chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{}", e.name);
            assert!(!e.together.leads() || !e.leads.is_empty() || !e.leader_unknown.is_empty(), "{}: who leads, or why it is not known", e.name);
        }
    }

    // tests: list service-groups
    #[test]
    fn a_service_says_its_kind_and_separate_copies_whether_they_become_a_cluster() {
        let c = catalogue().unwrap();
        let of_kind = |k: Kind| c.iter().filter(|e| e.kind == k).map(|e| e.name.as_str()).collect::<Vec<_>>();
        assert_eq!(of_kind(Kind::Engine), ["wfen", "wlen", "wlen-sched"]);
        assert_eq!(of_kind(Kind::Helper), ["hlth", "kc-pooler", "apps-pooler", "ceph-crash"]);
        let at = |x: Clustering| c.iter().filter(|e| e.clustering == Some(x)).map(|e| e.name.as_str()).collect::<Vec<_>>();
        assert_eq!(at(Clustering::Planned), ["guip", "wfen", "wlen", "wlen-sched", "docp"]);
        assert_eq!(at(Clustering::NotNeeded), of_kind(Kind::Helper), "every node needs its own");
        for e in &c {
            // a general reason: no release and no node of an estate
            assert!(!e.clustering_why.chars().any(|x| x.is_ascii_digit()), "{}: {}", e.name, e.clustering_why);
        }
        let one = |more: &str, t: &str| read_catalogue(&format!("groups:\n  - {{name: a, what: b, is: Does b., units: [a.service], together: {t}, loss: c, stop: free{more}}}\n"));
        assert!(one(", kind: service", "active").is_ok() && one(", kind: service, clustering: not needed, clustering_why: d", "copies").is_ok());
        for bad in ["", ", kind: service", ", kind: service, clustering: planned", ", kind: service, clustering: planned, clustering_why: ' '", ", clustering: planned, clustering_why: d", ", kind: other, clustering: planned, clustering_why: d"] {
            assert!(one(bad, "copies").is_err(), "{bad}");
        }
        assert!(one("", "active").is_err(), "every service says its kind");
        // whoever depends on a helper is told before it stops
        let helper = ", kind: helper, clustering: not needed, clustering_why: d";
        assert!(one(helper, "copies").is_err() && one(&format!("{helper}, stop_warning: E."), "copies").is_ok());
        assert!(one(", kind: service, clustering: planned, clustering_why: d", "active").unwrap_err().contains("only for separate copies"));
    }

    // tests: list service-groups
    #[test]
    fn every_kind_says_its_type_and_only_what_it_has() {
        let c = catalogue().unwrap();
        let asked: Asked = N.iter().enumerate().map(|(i, n)| said(n, vec![h("guip", Together::Copies, None), h("keycloak", Together::Active, None), Here { helper: i == 1, ..h("aopg2", Together::Standby, Some(i == 2)) }, h("openbao", Together::Consensus, None)])).collect();
        let l = merge(&c, &asked);
        let g = of(&l, "guip");
        assert_eq!((g.summary.kind.as_str(), g.summary.leader.as_str(), g.summary.fault_tolerance.text.as_str(), g.summary.state.as_str()), ("separate copies", "–", "–", "runs on 3 of 3 nodes"));
        assert!(g.summary.absent["leader"].contains("know nothing of each other") && g.summary.absent.contains_key("fault_tolerance"));
        let k = of(&l, "keycloak");
        assert_eq!((k.summary.kind.as_str(), k.summary.fault_tolerance.text.as_str(), k.status), ("all active", "1 of 3", Status::Pass));
        let p = of(&l, "aopg2");
        assert_eq!((p.summary.kind.as_str(), p.summary.leader.as_str(), p.summary.state.as_str()), ("primary and standby", "n3", "healthy, 3 of 3 members"));
        assert_eq!(p.service_members.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(), ["standby", "standby", "primary"]);
        // a cluster that votes is rftm's: only its nodes are told
        assert!(l.groups.iter().all(|g| g.cluster != "openbao"));
        assert_eq!(l.consensus[0].nodes, N);
        for g in &l.groups {
            let t = &g.summary.fault_tolerance;
            assert!(!t.text.contains("FT") && !t.means.contains("FT"), "CFT and BFT are words of clusters that vote: {t:?}");
            assert_eq!((g.summary.groups.as_str(), g.summary.group_count), ("–", None));
            assert!(!g.summary.no_act.is_empty() && !g.summary.no_transfer.is_empty());
        }
    }

    // tests: list service-groups
    #[test]
    fn an_agent_of_an_older_release_is_not_known_and_an_older_command_reads_the_new_answer() {
        // what v1.1.84's agent sends: no format, no `since`, and nothing of a service it does not look for
        let old = r#"{"node":"n1","time":"2026-12-28T20:00:00Z","groups":[{"name":"guip","together":"copies","units":1,"running":1,"state":"active (running)","enabled":true}]}"#;
        assert_eq!(read_answer(old).unwrap_err(), "its health agent is of an older release");
        assert_eq!(read_answer("{").unwrap_err(), "its health agent's answer cannot be read");
        let here = h("guip", Together::Copies, None);
        let new = NodeAnswer { node: "n2".into(), time: String::new(), format: FORMAT, now: false, groups: vec![here] };
        assert_eq!(read_answer(&serde_json::to_string(&new).unwrap()).unwrap(), new);
        let asked: Asked = [("n1".to_string(), read_answer(old)), ("n2".into(), Ok(new))].into();
        let l = merge(&catalogue().unwrap(), &asked);
        assert_eq!((l.services.len(), l.services[0].members[0].answers, l.services[0].members[0].state.as_str()), (1, None, "not known"));
        // the older command takes what it knows and leaves the rest
        #[derive(Deserialize)]
        struct Old {
            node: String,
            groups: Vec<OldHere>,
        }
        #[derive(Deserialize)]
        struct OldHere {
            name: String,
            running: usize,
        }
        let o: Old = serde_json::from_str(&serde_json::to_string(&asked["n2"].as_ref().unwrap()).unwrap()).unwrap();
        assert_eq!((o.node.as_str(), o.groups[0].name.as_str(), o.groups[0].running), ("n2", "guip", 1));
    }

    #[test]
    fn a_node_that_does_not_answer_is_not_known_and_never_down() {
        let c = catalogue().unwrap();
        let mut asked: Asked = ["n1", "n2"].iter().map(|n| said(n, vec![h("guip", Together::Copies, None), h("aopg2", Together::Standby, Some(false))])).collect();
        asked.insert("n3".into(), Err("its health agent does not answer".into()));
        let l = merge(&c, &asked);
        let p = of(&l, "aopg2");
        assert_eq!((p.status, p.summary.state.as_str()), (Status::Warn, "warning, 2 of 3 members, 1 node not known"));
        assert!(p.summary.absent["leader"].starts_with("not known"), "{:?}", p.summary.absent);
        assert_eq!((p.service_members[2].answers, p.service_members[2].note.as_str()), (None, "its health agent does not answer"));
        assert_eq!(l.silent["n3"], "its health agent does not answer");
    }

    // tests: list service-groups
    #[test]
    fn what_fails_is_said() {
        let c = catalogue().unwrap();
        let down = |mut x: Here| { x.running = 0; x.state = "failed (failed)".into(); x.leads = None; x };
        // nobody leads
        let l = merge(&c, &N.iter().map(|n| said(n, vec![h("aopg2", Together::Standby, Some(false))])).collect());
        assert_eq!((of(&l, "aopg2").status, of(&l, "aopg2").summary.state.as_str()), (Status::Fail, "not healthy, 3 of 3 members, none leads"));
        // two lead
        let l = merge(&c, &N.iter().enumerate().map(|(i, n)| said(n, vec![h("aopg2", Together::Standby, Some(i > 0))])).collect());
        assert!(of(&l, "aopg2").status == Status::Warn && of(&l, "aopg2").summary.state.ends_with("more than one leads"));
        // one, then two of three down
        let k = |i: usize, n: usize| if i < n { down(h("keycloak", Together::Active, None)) } else { h("keycloak", Together::Active, None) };
        for (n, st) in [(1, Status::Warn), (2, Status::Fail)] {
            let l = merge(&c, &N.iter().enumerate().map(|(i, x)| said(x, vec![k(i, n)])).collect());
            assert_eq!(of(&l, "keycloak").status, st, "{n} down");
        }
        // a copy down is a warning: the others are no part of it
        let l = merge(&c, &N.iter().enumerate().map(|(i, x)| said(x, vec![if i < 2 { down(h("wfen", Together::Copies, None)) } else { h("wfen", Together::Copies, None) }])).collect());
        assert_eq!((of(&l, "wfen").status, of(&l, "wfen").summary.state.as_str()), (Status::Warn, "runs on 1 of 3 nodes"));
        // set up differently on one node
        let l = merge(&c, &N.iter().enumerate().map(|(i, x)| said(x, vec![h("guip", if i == 0 { Together::Active } else { Together::Copies }, None)])).collect());
        assert_eq!((of(&l, "guip").summary.kind.as_str(), of(&l, "guip").status), ("separate copies", Status::Warn));
    }

    // tests: list service-groups
    #[test]
    fn the_node_with_the_monitor_is_said_as_the_one_that_may_not_fail() {
        let c = catalogue().unwrap();
        let at = |on: &[usize], silent: bool| {
            let mut a: Asked = N.iter().enumerate().map(|(i, n)| said(n, vec![Here { helper: on.contains(&i), ..h("aopg2", Together::Standby, Some(i == 2)) }])).collect();
            if silent {
                a.insert("n1".into(), Err("its health agent does not answer".into()));
            }
            of(&merge(&c, &a), "aopg2").clone()
        };
        let g = at(&[1], false);
        assert_eq!((g.summary.fault_tolerance.text.as_str(), g.summary.fault_tolerance.survives, g.status), ("1 of 3, not n2", Some(1), Status::Pass));
        assert!(g.summary.fault_tolerance.means.contains("while n2 is off, nobody takes over"), "{:?}", g.summary.fault_tolerance);
        // it moved: the text goes with it
        assert_eq!(at(&[0], false).summary.fault_tolerance.text, "1 of 3, not n1");
        // two of them stand in for each other
        assert_eq!(at(&[0, 1], false).summary.fault_tolerance.text, "1 of 3");
        // it runs nowhere, or nobody knows where
        let g = at(&[], false);
        assert_eq!((g.summary.fault_tolerance.text.as_str(), g.status, g.summary.state.as_str()), ("0 of 3", Status::Warn, "warning, 3 of 3 members, nobody can take over"));
        assert_eq!(at(&[], true).summary.fault_tolerance.text, "not known");
        // a service that decides by itself has no such node
        let l = merge(&c, &N.iter().enumerate().map(|(i, n)| said(n, vec![h("ceph-mgr", Together::Standby, Some(i == 1))])).collect());
        assert_eq!(of(&l, "ceph-mgr").summary.fault_tolerance.text, "1 of 3");
    }

    // tests: list service-groups
    #[test]
    fn a_cluster_says_how_its_members_stay_in_step_and_separate_copies_do_not() {
        let c = catalogue().unwrap();
        let l = merge(&c, &N.iter().map(|n| said(n, vec![h("keycloak", Together::Active, None), h("wikijs", Together::Active, None), h("arti", Together::Copies, None)])).collect());
        assert!(of(&l, "keycloak").in_step.contains("speak with each other"));
        assert!(of(&l, "wikijs").in_step.contains("only through the database"));
        assert_eq!(of(&l, "arti").in_step, "");
        // every service that is a cluster from the start says it
        for e in c.iter().filter(|e| !matches!(e.together, Together::Copies | Together::Consensus)) {
            assert!(!e.in_step.is_empty(), "{}", e.name);
        }
    }

    // tests: list service-groups
    #[test]
    fn a_service_of_one_node_is_no_cluster_and_is_listed_all_the_same() {
        let c = catalogue().unwrap();
        let l = merge(&c, &[said("n1", vec![h("rustfs", Together::Active, None), h("icsf", Together::Copies, None), h("wfen", Together::Copies, None), h("openbao", Together::Consensus, None)]), said("n2", vec![])].into_iter().collect());
        assert!(l.groups.is_empty() && l.consensus.is_empty(), "{l:?}");
        assert_eq!(l.services.iter().map(|s| (s.name.as_str(), s.kind.as_str(), s.clustering.as_str())).collect::<Vec<_>>(), [("wfen", "engine", "planned"), ("icsf", "service", "possible"), ("rustfs", "service", "possible"), ("openbao", "service", "possible")]);
        for s in &l.services {
            assert_eq!((s.state.as_str(), s.status), ("runs on 1 of 1 node", Status::Pass));
            assert!(!s.clustering_why.is_empty() && s.loss.starts_with("nobody stands in"), "{}: {}", s.name, s.loss);
        }
    }

    // tests: list service-groups
    #[test]
    fn every_row_of_the_other_lists_is_a_service_in_the_same_words() {
        let c = catalogue().unwrap();
        let on = |i: usize| -> Vec<Here> {
            let orders = Here { of: "pgha-*".into(), since: "2026-01-01T00:00:00Z".into(), ..h("orders", Together::Consensus, None) };
            let mut l: Vec<Here> = c.iter().filter(|e| !e.name.contains('*')).map(|e| h(&e.name, e.together, Some(i == 0))).chain([orders]).collect();
            l.iter_mut().filter(|x| i == 1 && x.name == "openbao").for_each(|x| x.running = 0);
            l
        };
        let mut asked: Asked = [said("n1", on(0)), said("n2", on(1))].into_iter().collect();
        asked.insert("n3".into(), Err("its health agent does not answer".into()));
        let l = merge(&c, &asked);
        assert_eq!(l.services.len(), c.len(), "every entry, the one with a star once");
        assert_eq!(l.groups.len() + l.consensus.len(), l.services.len(), "each is in one of the other lists");
        let s = |n: &str| l.services.iter().find(|s| s.name == n).unwrap();
        for g in &l.groups {
            let s = s(&g.cluster);
            assert_eq!((&s.state, &s.loss, s.status, &s.members), (&g.summary.state, &g.loss, g.status, &g.service_members), "{}", s.name);
            assert_eq!(s.clustering == CLUSTERED, g.together != Together::Copies, "{}", s.name);
        }
        let o = s("orders");
        assert_eq!((o.units[0].as_str(), o.clustering.as_str(), o.state.as_str(), o.status), ("pgha-orders.service", CLUSTERED, "runs on 2 of 3 nodes, 1 node not known", Status::Warn));
        assert_eq!((o.members[0].since.as_str(), o.members[2].since.as_str()), ("2026-01-01T00:00:00Z", ""));
        assert_eq!(s("openbao").state, "runs on 1 of 3 nodes, 1 node not known");
    }

    // tests: list service-groups
    #[test]
    fn since_when_a_service_runs() {
        let now = chrono::DateTime::from_timestamp(1_000_000, 0).unwrap();
        assert_eq!(since("400000000", Some(1000.0), now), "1970-01-12T13:36:40Z");
        // never in that state, a clock nobody can read, no answer
        for (at, up) in [("0", Some(10.0)), ("", Some(10.0)), ("5", None), ("99000000", Some(10.0))] {
            assert_eq!(since(at, up, now), "", "{at}");
        }
    }

    /// A node of stand-ins: a systemctl that prints a file, a /proc, control groups.
    fn node(d: &Path, show: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let w = |p: &str, t: &str| {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, t).unwrap();
            f
        };
        w("show", show);
        w("proc/self/mountinfo", "1 0 0:1 / / rw - xfs /dev/a rw\n2 1 0:2 / /dat/shared rw - autofs systemd-1 rw\n3 2 0:3 / /dat/shared rw - ceph x rw\n");
        w("proc/net/tcp", "  sl  local_address rem_address   st\n   0: 0100007F:223D 00000000:0000 0A 0\n   1: 0100007F:1F90 0100007F:223E 01 0\n");
        w("proc/uptime", "3600.00 1.0\n");
        w("cgroup/pg/payload/cgroup.procs", "11\n12\n");
        w("proc/11/cmdline", "postgres: walwriter \0");
        w("proc/12/cmdline", "postgres: walsender x 10.0.0.2(1) streaming\0");
        w("home/config/ao.env", "AO_SESSION_DIR=/dat/shared/session\n");
        let s = w("systemctl", &format!("#!/bin/sh\ncat {}/show\n", d.display()));
        std::fs::set_permissions(&s, std::fs::Permissions::from_mode(0o755)).unwrap();
        s
    }
    fn unit(id: &str, active: &str, file: &str, cg: &str) -> String {
        format!("Id={id}\nLoadState=loaded\nActiveState={active}\nSubState=running\nUnitFileState={file}\nControlGroup={cg}\n\n")
    }
    fn look<'a>(d: &'a Path, s: &'a str, home: &'a Path, cg: &'a Path, proc: &'a Path) -> Vec<Here> {
        let _ = d;
        here(&catalogue().unwrap(), &Look { home, systemctl: s, cgroup: cg, proc, stopped: vec![], limit: Duration::from_secs(5) }).unwrap()
    }

    // tests: list service-groups
    #[test]
    fn a_node_looks_at_itself_without_any_right() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let show = [
            unit("ao-guip-estate.service", "active", "enabled", "/x"),
            unit("ao-wfen.service", "active", "enabled", "/x"),
            unit("ao-mail.service", "inactive", "disabled", ""),
            unit("apps-pg.service", "active", "generated", "/pg"),
            unit("apps-pgaf-monitor.service", "active", "generated", "/m"),
            unit("ceph-f@mgr.n1.ab.service", "active", "enabled", "/x"),
            unit("ceph-f@osd.1.service", "active", "enabled", "/x"),
            unit("ceph-f@osd.2.service", "failed", "enabled", "/x"),
            unit("pgha-orders.service", "active", "generated", "/x").replace("\n\n", "\nActiveEnterTimestampMonotonic=60000000\n\n"),
            unit("pgha-orders-let-go.service", "active", "enabled", "/x"),
            "Id=ao-docp.service\nLoadState=not-found\nActiveState=inactive\n".into(),
        ]
        .concat();
        let s = node(d, &show);
        let l = look(d, s.to_str().unwrap(), &d.join("home"), &d.join("cgroup"), &d.join("proc"));
        let g = |n: &str| l.iter().find(|x| x.name == n);
        assert_eq!(l.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["guip", "wfen", "aopg2", "aopg2-monitor", "orders", "ceph-mgr", "ceph-osd"], "what is not there, or switched off, is no member");
        assert_eq!(g("guip").unwrap().together, Together::Copies, "the sign-ins are shared, but no way in leads to two GUIs");
        assert_eq!(g("wfen").unwrap().together, Together::Copies);
        let o = g("orders").unwrap();
        assert!(o.of == "pgha-*" && o.since.ends_with('Z') && g("wfen").unwrap().since.is_empty(), "{o:?}");
        assert_eq!((g("aopg2").unwrap().leads, g("aopg2").unwrap().helper), (Some(true), true));
        assert_eq!(g("ceph-mgr").unwrap().leads, Some(true));
        assert_eq!((g("ceph-osd").unwrap().units, g("ceph-osd").unwrap().running, g("ceph-osd").unwrap().state.as_str()), (2, 1, "failed (running)"));
        // the plane of the engines changes what they are
        std::fs::write(d.join("home/config/ao.env"), "AO_HA_PLANE=raft:10.0.0.1:7500\nAO_SESSION_DIR=/var/here\n").unwrap();
        std::fs::write(d.join("show"), show.replacen("SubState=running", "SubState=exited", 1)).unwrap();
        std::fs::write(d.join("proc/11/cmdline"), "postgres: startup recovering 01\0").unwrap();
        let l = look(d, s.to_str().unwrap(), &d.join("home"), &d.join("cgroup"), &d.join("proc"));
        let g = |n: &str| l.iter().find(|x| x.name == n).unwrap();
        assert_eq!((g("wfen").together, g("guip").together, g("aopg2").leads), (Together::Active, Together::Copies, Some(false)));
        assert_eq!((g("guip").running, g("guip").state.as_str()), (0, "no process runs"), "a start command that ended says nothing of what it started");
    }

    // tests: list service-groups
    #[test]
    fn each_moving_address_has_one_holder() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let s = node(d, "");
        let run = d.join("run");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(d.join("proc/net/fib_trie"), "  |-- 10.0.0.226\n     /32 host LOCAL\n").unwrap();
        for (f, w) in [("front_door_226", "MASTER 2026 130"), ("front_door_227", "BACKUP 2026 100"), ("front_door_228", "MASTER 2026 100")] {
            std::fs::write(run.join(f), w).unwrap();
        }
        let home = d.join("home");
        let look = Look { home: &home, systemctl: s.to_str().unwrap(), cgroup: d, proc: &d.join("proc"), stopped: vec![], limit: Duration::from_secs(5) };
        let a = addresses(&look, &format!("{}/front_door_", run.display()));
        // (an old word of an address the node no longer has: not known)
        assert_eq!(a.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(), [("226", Some(true)), ("227", Some(false)), ("228", None)]);
        let c = catalogue().unwrap();
        let k = |own: &str| { let mut x = h("keepalived", Together::Address, Some(true)); x.addresses = ["226", "227", "228"].iter().map(|i| (i.to_string(), Some(*i == own))).collect(); x };
        let l = merge(&c, &[said("n1", vec![k("226")]), said("n2", vec![k("227")]), said("n3", vec![k("228")])].into_iter().collect());
        let r = of(&l, "keepalived");
        assert_eq!((r.summary.leader.as_str(), r.status, r.service_members[0].note.as_str()), ("n1 .226, n2 .227, n3 .228", Status::Pass, "holds .226"));
        // one address without a holder, then one with two
        let l = merge(&c, &[said("n1", vec![k("226")]), said("n2", vec![k("227")]), said("n3", vec![k("")])].into_iter().collect());
        assert_eq!(of(&l, "keepalived").status, Status::Fail);
        let l = merge(&c, &[said("n1", vec![k("226")]), said("n2", vec![k("226")]), said("n3", vec![k("")])].into_iter().collect());
        assert_eq!((of(&l, "keepalived").status, of(&l, "keepalived").summary.leader.as_str()), (Status::Fail, "n1 + n2 .226"));
        // nobody says
        let l = merge(&c, &N.iter().map(|n| said(n, vec![h("keepalived", Together::Address, None)])).collect());
        assert!(of(&l, "keepalived").status == Status::Pass && of(&l, "keepalived").summary.absent["leader"].starts_with("not known"));
    }

    // tests: list service-groups
    #[test]
    fn a_folder_the_estate_store_copies_is_shared_while_it_is_fresh() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("ao/session");
        std::fs::create_dir_all(t.path().join(".tables")).unwrap();
        let w = |j: &str| { std::fs::write(t.path().join(".tables/status.json"), j).unwrap(); replicated(dir.to_str().unwrap(), 1000) };
        assert!(w(r#"{"replicated":true,"majority":true,"at":990}"#));
        assert!(!w(r#"{"replicated":true,"majority":true,"at":900}"#), "the member stopped writing");
        assert!(!w(r#"{"replicated":true,"majority":false,"at":999}"#));
        assert!(!w(r#"{"replicated":false,"majority":true,"at":999}"#));
        assert!(!replicated("/nonexistent/ao/session", 1000));
    }

    // tests: list service-groups
    #[test]
    fn a_shared_folder_is_not_enough_when_the_way_in_leads_to_one_node() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let s = node(d, "");
        let (home, proc, list) = (d.join("home"), d.join("proc"), d.join("gui-nodes"));
        let look = Look { home: &home, systemctl: s.to_str().unwrap(), cgroup: d, proc: &proc, stopped: vec![], limit: Duration::from_secs(5) };
        let mut e = catalogue().unwrap().into_iter().find(|e| e.name == "guip").unwrap();
        assert!(!e.when[0].published.is_empty());
        e.when[0].published = list.display().to_string();
        assert_eq!(together(&look, &e), Together::Copies, "no file: nothing leads there yet");
        for (text, t) in [("n1 in-step\nn2 out-of-step\n", Together::Copies), ("n1 in-step\nn2 in-step\nn3 out-of-step\n", Together::Active)] {
            std::fs::write(&list, text).unwrap();
            assert_eq!(together(&look, &e), t, "{text}");
        }
    }

    // tests: list service-groups
    #[test]
    fn a_pattern_and_a_failing_systemctl() {
        assert!(matches("ceph-*@mon.*.service", "ceph-ab@mon.n1.service") && !matches("ceph-*@mon.*.service", "ceph-ab@mgr.n1.service"));
        assert!(matches("a.service", "a.service") && !matches("a.service", "ab.service"));
        let e = here(&catalogue().unwrap(), &Look { systemctl: "/nonexistent/systemctl", ..Look::at(Path::new("/nonexistent"), Path::new("/nonexistent"), Duration::from_secs(1)) }).unwrap_err();
        assert!(e.starts_with("systemctl show:"), "{e}");
    }

    // tests: list service-groups
    #[test]
    fn every_agent_is_asked_and_a_dead_one_says_nothing() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0u8; 1024]);
            let b = format!(r#"{{"node":"n1","time":"","format":{FORMAT},"groups":[]}}"#);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
        });
        let a = ask(&[("n1".to_string(), at), ("n2".to_string(), crate::testnet::dead_port().to_string())].into_iter().collect(), Duration::from_secs(3));
        assert_eq!(a["n1"].as_ref().unwrap().node, "n1");
        assert_eq!(a["n2"].as_ref().unwrap_err(), "its health agent does not answer");
        // the node list of the estate
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("nodes")).unwrap();
        for f in ["n2.yaml", "n1.yaml", ".n3.yaml.tmp", "x.txt"] {
            std::fs::write(d.path().join("nodes").join(f), "").unwrap();
        }
        assert_eq!(estate_nodes(d.path()), ["n1", "n2"]);
        assert!(estate_nodes(Path::new("/nonexistent")).is_empty());
    }

    #[test]
    fn a_service_down_by_hand_says_so_and_is_no_failure() {
        let hand = ByHand { act: "stop".into(), by: "anna".into(), at: "x".into(), reason: "a new disk".into() };
        let down = |by: Option<ByHand>| Here { running: 0, state: "inactive (dead)".into(), by_hand: by, ..h("mail", Together::Copies, None) };
        let l = |a: Here, b: Here| merge(&catalogue().unwrap(), &[said("ao01", vec![a]), said("ao02", vec![b])].into()).services.remove(0);
        let s = l(down(Some(hand.clone())), h("mail", Together::Copies, None));
        assert_eq!((s.state.as_str(), s.members[0].state.as_str()), ("runs on 1 of 2 nodes, 1 stopped by hand", "stopped by anna: a new disk"));
        // one of separate copies alone, as the row of one node
        let one = |by| merge(&catalogue().unwrap(), &[said("ao01", vec![down(by)])].into()).services.remove(0).status;
        assert_eq!((one(Some(hand.clone())), one(None)), (Status::Warn, Status::Fail));
        // a whole cluster stopped by hand
        let all = |by: Option<ByHand>| {
            let d = || Here { running: 0, state: "inactive (dead)".into(), by_hand: by.clone(), ..h("wikijs", Together::Active, None) };
            let s = l(d(), d());
            (s.state, s.status)
        };
        assert_eq!(all(Some(hand)), ("warning, 0 of 2 members, 2 stopped by hand".into(), Status::Warn));
        assert_eq!(all(None), ("not healthy, 0 of 2 members".into(), Status::Fail));
    }

    /// A NODE SAYS WHO STARTS WHAT, from its own processes: a service of systemd, a database that pgha
    /// starts in a container, a service without a main process.
    // tests: list service-groups
    #[test]
    fn a_node_says_who_starts_a_service_and_what_it_is() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let w = |p: &str, text: &str| {
            std::fs::create_dir_all(d.join(p).parent().unwrap()).unwrap();
            std::fs::write(d.join(p), text).unwrap();
        };
        let process = |pid: u32, parent: u32, line: &str, group: &str| {
            w(&format!("proc/{pid}/stat"), &format!("{pid} (x) S {parent} 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {pid} 0 0"));
            w(&format!("proc/{pid}/cmdline"), &line.replace(' ', "\0"));
            let g = format!("cg/{group}/cgroup.procs");
            let had = std::fs::read_to_string(d.join(&g)).unwrap_or_default();
            w(&g, &format!("{had}{pid}\n"));
        };
        process(1, 0, "/usr/lib/systemd/systemd", "init.scope");
        process(11, 1, "/app/bin/aoex-wfen serve", "wfen");
        process(21, 1, "/usr/bin/conmon -n pgha-a", "pg/runtime");
        process(22, 21, "/usr/local/bin/aoex-pgha run daemon", "pg/payload");
        process(23, 22, "/usr/lib/postgresql/18/bin/postgres -D x", "pg/payload");
        process(31, 1, "/app/bin/aoex-guip estate", "gui");
        let unit = |id: &str, group: &str, main: u32, sub: &str| format!("Id={id}\nLoadState=loaded\nActiveState=active\nSubState={sub}\nUnitFileState=enabled\nMainPID={main}\nControlGroup=/{group}\n\n");
        let show = unit("ao-wfen.service", "wfen", 11, "running") + &unit("pgha-a.service", "pg", 21, "running") + &unit("ao-guip-estate.service", "gui", 0, "exited") + "Id=ao-wlen.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\nUnitFileState=enabled\nMainPID=0\nControlGroup=\n\n";
        w("show", &show);
        w("systemctl", &format!("#!/bin/sh\ncat {}/show\n", d.display()));
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d.join("systemctl"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let s = d.join("systemctl");
        let look = Look { home: d, systemctl: s.to_str().unwrap(), cgroup: &d.join("cg"), proc: &d.join("proc"), stopped: vec![], limit: Duration::from_secs(5) };
        let c = catalogue().unwrap();
        let asked: Asked = [("n1".to_string(), Ok(NodeAnswer { node: "n1".into(), time: String::new(), format: FORMAT, now: true, groups: here(&c, &look).unwrap() }))].into();
        let l = merge(&c, &asked);
        let of = |n: &str| l.services.iter().find(|s| s.name == n).map(|s| (s.what_it_is.as_str(), s.started_by.as_str(), s.members[0].started_way.as_str())).unwrap();
        assert_eq!(of("wfen"), ("program", "systemd", "systemd (ao-wfen.service) → wfen"));
        assert_eq!(of("a"), ("container", "pgha", "systemd (pgha-a.service) → podman (container pgha-a) → pgha → postgres"));
        assert_eq!(of("guip"), ("program", "systemd", "systemd (ao-guip-estate.service) → guip"));
        assert_eq!(of("wlen"), ("", "", "it does not run now"));
    }

    /// ONE LIST DECIDES: an engine or a service, of AO or of another maker; and a service that is a
    /// cluster names it, one that is none says whether it becomes one.
    // tests: list service-groups
    #[test]
    fn the_common_list_says_what_is_an_engine_and_who_makes_it() {
        let c = catalogue().unwrap();
        let l = merge(&c, &[said("n1", vec![h("wfen", Together::Copies, None), h("keycloak", Together::Active, None)]), said("n2", vec![h("wfen", Together::Copies, None), h("keycloak", Together::Active, None)])].into());
        assert_eq!(l.known.len(), c.len());
        let k = |n: &str| l.known.iter().find(|k| k.name == n).unwrap();
        assert_eq!(l.known.iter().filter(|k| k.kind == "engine").map(|k| k.name.as_str()).collect::<Vec<_>>(), ["wfen", "wlen", "wlen-sched"]);
        assert!(k("wfen").units.contains(&"ao-wfen-family@*.service".to_string()), "an own engine for one family is an engine");
        for n in ["pomerium", "keycloak", "ceph", "openbao", "rustfs", "wikijs", "pgha-*"] {
            assert!(!k(n).vendor.is_empty(), "{n} is not made by AO");
        }
        for n in ["guip", "wfen", "wlen", "docp", "hlth", "arti"] {
            assert!(k(n).vendor.is_empty(), "{n} is AO's own");
        }
        let s = |n: &str| l.services.iter().find(|s| s.name == n).unwrap();
        assert_eq!((s("wfen").cluster.as_str(), s("wfen").clustering.as_str()), ("", "planned"));
        assert_eq!((s("keycloak").cluster.as_str(), s("keycloak").vendor.as_str()), ("keycloak", "Keycloak"));
    }
}
