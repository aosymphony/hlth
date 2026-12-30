//! THE HEALTH AGENT — one per node (`aoex hlth serve`, unit ao-hlth).
//!
//! It runs its probes by cost (cheap every 60 s, requests every 5 min,
//! tokens / certificates / backups every hour), holds every check against
//! flapping, applies the allow-list, raises a published change as an
//! event, keeps THE STATE NOW locally (`$AO_DATA/hlth/state.json` — a node
//! cut off still knows its own), and probes the other nodes: their agents'
//! `/health` (an agent silent for 3 intervals is a fail the others report)
//! and the plain probes marked `remote`. No central checker.
//!
//! It answers `application/health+json`: `/health/live`, `/health/ready`,
//! `/health` (this node), `/health/merged` (the estate as this node sees
//! it: its own checks and the last answer of every peer); `/healthz` is
//! `/health/live`.
//!
//! THE AGENT'S OWN HEALTH CONTRACT (ao-fndn docs/health-contract.md) is
//! declared with fndn_health ([`contract`]): live = the probe loop ticked
//! within three cheap intervals, ready = the first pass completed. It is
//! served by fndn_health::listener ([`serve_http`]); the agent's further
//! paths — `/health` in the health family's model (the peers read it),
//! `/health/merged`, `/health/check`, `/health/model`, `/health/report` —
//! are the listener's extra paths ([`respond`]); `/metrics` answers the
//! check states in the OpenMetrics text format ([`crate::metrics`]);
//! `/status` and `/status.json` the status page when it is switched on
//! ([`crate::statuspage`]).

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::adapters;
use crate::allow::AllowList;
use crate::check::{Answer, Check, MEDIA_TYPE};
use crate::config::{Config, Cost, Roots, Thresholds};
use crate::events;
use crate::exec;
use crate::hold::{self, Held};
use crate::probes;
use crate::status::Status;

/// What a peer said last.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PeerSeen {
    pub address: String,
    pub last_ok: Option<DateTime<Utc>>,
    pub last_try: Option<DateTime<Utc>>,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub answer: Option<Answer>,
    /// the services a person stopped there
    #[serde(default)]
    pub stopped: Vec<crate::service_act::Stopped>,
}

/// THE STATE NOW — persisted after every pass.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub node: String,
    pub started: Option<DateTime<Utc>>,
    /// the last pass of each cost class
    #[serde(default)]
    pub last_run: BTreeMap<Cost, DateTime<Utc>>,
    /// every check by key, with the class that produced it (held status)
    #[serde(default)]
    pub checks: BTreeMap<String, (Cost, Check)>,
    #[serde(default)]
    pub held: BTreeMap<String, Held>,
    /// the secrets inventory entries present at the last pass
    #[serde(default)]
    pub secrets_present: Vec<String>,
    #[serde(default)]
    pub peers: BTreeMap<String, PeerSeen>,
    /// what was told of the node's admission (no new work, a limit near)
    #[serde(default)]
    pub admission: crate::admission::Told,
    /// the checks not counted now and why (a downtime, a failing parent):
    /// their events held back, raised when they come out still failing
    #[serde(default)]
    pub suppressed: BTreeMap<String, String>,
    /// what of the services over several nodes runs here (crate::service_groups;
    /// looked at in every cheap pass, not kept)
    #[serde(skip)]
    pub service_groups: Option<crate::service_groups::NodeAnswer>,
    /// where that is looked at when it is asked for as it is now (not kept)
    #[serde(skip)]
    pub look: Option<(Config, Roots)>,
    /// the last loop tick (live)
    pub tick: Option<DateTime<Utc>>,
    /// the roll-up model (derived at the start; not kept)
    #[serde(skip)]
    pub model: Option<crate::model::Model>,
    /// the providers registered (read at every provider pass; not kept)
    #[serde(skip)]
    pub registry: Option<crate::providers::Registry>,
    /// the transition ledger's file (the reports; not kept)
    #[serde(skip)]
    pub ledger: Option<PathBuf>,
    /// the status page's configuration (hlth.yaml; not kept)
    #[serde(skip)]
    pub status_page: crate::statuspage::StatusPageCfg,
}

impl State {
    pub fn path(roots: &Roots) -> PathBuf {
        roots.state_dir().join("state.json")
    }

    pub fn load(p: &Path) -> Option<State> {
        serde_json::from_slice(&std::fs::read(p).ok()?).ok()
    }

    /// Write whole (tmp + rename), 0640.
    pub fn save(&self, p: &Path) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o640));
        std::fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// A check's scope, its group (the AO service, the provider class) and
    /// a provider's labels.
    pub fn group_of(&self, c: &Check) -> (crate::providers::Scope, String, Option<events::ProviderLabels>) {
        use crate::providers::{self as pv, Scope};
        match Scope::of(c) {
            Scope::Ao => (Scope::Ao, self.model.as_ref().map(|m| crate::model::service_of(m, c).to_string()).unwrap_or_else(|| "other".into()), None),
            Scope::Provider if c.component == pv::SOURCES => (Scope::Provider, "sources".into(), None),
            Scope::Provider => {
                let (class, subclass) = self.registry.as_ref().map(|r| pv::class_of(r, &c.about)).unwrap_or_else(|| (pv::OTHER.into(), String::new()));
                (Scope::Provider, class.clone(), Some(events::ProviderLabels { class, subclass }))
            }
        }
    }

    /// THIS NODE'S ANSWER: its own checks and its reports about the peers.
    pub fn answer(&self) -> Answer {
        Answer::of(&format!("hlth@{}", self.node), self.tick.unwrap_or_else(Utc::now), self.checks.values().map(|(_, c)| c.clone()).collect())
    }

    /// THE MERGED VIEW: this node's checks (about itself unless they say
    /// otherwise) and every peer's last answer; a check reported by several
    /// agents (a silent peer) counts once, the worst report.
    pub fn merged(&self) -> Answer {
        let mut by: BTreeMap<String, Check> = BTreeMap::new();
        let mut add = |mut c: Check, reporter: &str| {
            if c.about.is_empty() {
                c.about = reporter.to_string();
            }
            if c.node.is_empty() {
                c.node = reporter.to_string();
            }
            let k = c.key();
            match by.get(&k) {
                Some(old) if (old.counted(), old.status) >= (c.counted(), c.status) => {}
                _ => {
                    by.insert(k, c);
                }
            }
        };
        for (_, c) in self.checks.values() {
            add(c.clone(), &self.node);
        }
        for (name, p) in &self.peers {
            if let Some(a) = &p.answer {
                for c in &a.checks {
                    add(c.clone(), name);
                }
            }
        }
        // a peer's check behind its silent agent is unreachable through it
        let mut checks: Vec<Check> = by.into_values().collect();
        crate::deps::mark(&mut checks, &self.node, &[]);
        Answer::of("hlth@estate", self.tick.unwrap_or_else(Utc::now), checks)
    }
}

/// ONE CLASS'S PROBES (no hold, no events): what `aoex hlth check` runs and
/// what the agent feeds into its hold.
pub fn probe_class(cost: Cost, cfg: &Config, t: &Thresholds, roots: &Roots, secrets_before: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    match cost {
        Cost::Cheap => {
            out.extend(adapters::node(&cfg.node_adapter, t));
            if cfg.node_adapter.enabled {
                out.extend(adapters::engine_units(&cfg.node_adapter.engine_units, t));
            }
            // THE NODE'S FITNESS FOR NEW WORK (the workload engine's admission input)
            if cfg.node_adapter.enabled && cfg.node_adapter.fitness {
                let log = crate::fitness::kernel_log(&mut crate::fitness::KMSG_SEQ.lock().unwrap_or_else(|e| e.into_inner()));
                let (checks, _unknown) = crate::fitness::checks(&crate::fitness::root(), &roots.data, &fndn_hostread::gpu::HostTools, log, &t.net_ignore_ports);
                out.extend(checks);
            }
            if let Some(c) = &cfg.ceph {
                out.extend(adapters::ceph(c, t));
            }
            for f in &cfg.formations {
                out.extend(adapters::formation(f, t));
            }
            if let Some(h) = &cfg.haproxy {
                out.extend(adapters::haproxy(h, t, std::time::SystemTime::now()));
            }
            if cfg.secrets.enabled {
                match probes::inventory_path(&cfg.secrets.inventory, &roots.home) {
                    Some(p) => match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|s| probes::parse_inventory(&s)) {
                        Ok(inv) => out.extend(probes::secrets(&inv, &roots.home, &roots.data, secrets_before)),
                        Err(e) => out.push(Check::new("secrets", "inventory", Status::Warn, "secret", &p.display().to_string()).output(format!("the secrets inventory does not read: {e}"))),
                    },
                    None => out.push(Check::new("secrets", "inventory", Status::Warn, "secret", "node-secrets.yaml").output("no secrets inventory installed (ao/specs/install/node-secrets.yaml) — the secrets go unchecked")),
                }
            }
            if cfg.estate.enabled {
                // no declaration installed: nothing to compare, no finding (a single node)
                if let Some(p) = crate::estate::inventory_path(&cfg.estate.inventory, &roots.home) {
                    match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|s| crate::estate::parse(&s)) {
                        Ok(inv) => {
                            // the estate store: the configured one, else the node's own tree (`aoex ao serve store` keeps it), else a shared file system's
                            let plane = if cfg.estate.plane.trim().is_empty() { [roots.data.join("estate"), roots.data.join("cephfs/estate")].into_iter().find(|d| d.is_dir()).unwrap_or_else(|| roots.data.join("estate")) } else { PathBuf::from(cfg.estate.plane.trim()) };
                            out.extend(crate::estate::digests(&inv, &roots.home, &roots.data, &plane));
                        }
                        Err(e) => out.push(Check::new(crate::estate::COMPONENT, "declaration", Status::Warn, "digest", &p.display().to_string()).output(format!("the estate-wide files' declaration does not read: {e}"))),
                    }
                }
            }
            for p in cfg.probes.iter().filter(|p| p.cost() == Cost::Cheap) {
                out.push(plain(p, &p.target, t));
            }
        }
        Cost::Request => {
            if cfg.node_adapter.enabled && cfg.node_adapter.disk_health {
                out.extend(crate::blk::disk_health(&cfg.node_adapter.disk_health_helper, std::path::Path::new(&cfg.node_adapter.readings), &roots.state_dir(), t));
            }
            if cfg.node_adapter.enabled && cfg.node_adapter.ib_sm {
                out.extend(crate::ibsm::ib_sm(&cfg.node_adapter.ib_sm_helper, std::path::Path::new(&cfg.node_adapter.readings), std::path::Path::new(&cfg.node_adapter.ib_sm_sysfs), t));
            }
            if let Some(h) = &cfg.hsm {
                out.push(crate::hsm::hsm(h, std::path::Path::new(&cfg.node_adapter.readings), t));
            }
            if let Some(k) = &cfg.keycloak {
                out.extend(adapters::keycloak(k, t));
            }
            if let Some(i) = &cfg.idra {
                out.push(adapters::idra(i, t));
            }
            if let Some(p) = &cfg.pomerium {
                out.extend(adapters::pomerium(p, t));
            }
            if let Some(w) = &cfg.wikijs {
                out.extend(adapters::wikijs(w, t));
            }
            if let Some(g) = &cfg.gui {
                out.extend(adapters::gui(g, &roots.data, t));
            }
            if let Some(e) = &cfg.engines {
                out.extend(adapters::engines(e, t));
            }
            out.extend(crate::standing::standing(&cfg.standing, roots, t));
            for p in cfg.probes.iter().filter(|p| p.cost() == Cost::Request) {
                out.push(plain(p, &p.target, t));
            }
            if cfg.journeys.login.enabled {
                out.push(crate::journey::login(&cfg.journeys.login, &roots.home));
            }
            for j in cfg.journeys.list.iter().filter(|j| j.enabled) {
                out.push(crate::journeys::walk(j, &roots.home));
            }
            if cfg.providers.here(&cfg.node_name()) {
                out.extend(crate::providers::probe_all(&cfg.providers, &roots.home, t, Utc::now()));
            }
        }
        Cost::Hourly => {
            let now = Utc::now();
            for c in &cfg.certificates {
                out.push(probes::certificate(c, t, now));
            }
            for b in &cfg.backups {
                out.push(probes::backup(b, t, std::time::SystemTime::now()));
            }
            for tk in &cfg.tokens {
                out.push(probes::token(tk, &roots.home, t, now.date_naive()));
            }
            // the global accounts in step on every node (USER 12-22): where the GUI is checked
            if cfg.gui.is_some() {
                out.extend(adapters::accounts_in_step(&roots.data, t));
            }
        }
    }
    out
}

/// This node's part of the services over several nodes; none: it could not be looked at.
pub fn service_groups_here(cfg: &Config, t: &Thresholds, roots: &Roots, now: DateTime<Utc>) -> Option<crate::service_groups::NodeAnswer> {
    use crate::service_groups as sg;
    let mut groups = sg::catalogue().and_then(|c| sg::here(&c, &sg::Look::at(&roots.home, &roots.data, Duration::from_secs(t.probe_timeout_s)))).map_err(|e| eprintln!("hlth: {e}")).ok()?;
    crate::service_act::note(&roots.data, &mut groups, now);
    Some(sg::NodeAnswer { node: cfg.node_name(), time: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), format: sg::FORMAT, now: false, groups })
}

/// A plain probe of the configuration (port, unit, request, icmp, dns, grpc, plugin).
pub fn plain(p: &crate::config::PlainProbe, target: &str, t: &Thresholds) -> Check {
    use crate::netprobes;
    let name = if p.check.is_empty() { format!("{}:{}", p.kind, target) } else { p.check.clone() };
    let limit = Duration::from_secs(t.probe_timeout_s);
    match p.kind.as_str() {
        "port" => probes::port(&p.component, &name, target, limit),
        "unit" => probes::unit(&p.component, &name, target, t),
        "icmp" => netprobes::icmp(&p.component, &name, target, limit),
        "dns" => netprobes::dns(&p.component, &name, target, &p.server, &p.record, &p.expect, p.dnssec, limit),
        "grpc" => netprobes::grpc(&p.component, &name, target, &p.service, p.tls, &p.helper, limit),
        "plugin" => crate::plugins::plugin(&p.component, &name, target, &p.args, t),
        _ => probes::request(&p.component, &name, target, &p.expect, limit),
    }
}

/// The remote plain probes against every peer (`{node}` in the target).
pub fn remote_probes(cfg: &Config, t: &Thresholds, cost: Cost) -> Vec<Check> {
    let mut out = Vec::new();
    for (peer, _) in cfg.peer_list() {
        for p in cfg.probes.iter().filter(|p| p.remote && p.kind != "unit" && p.cost() == cost) {
            out.push(plain(p, &p.target.replace("{node}", &peer), t).about(&peer));
        }
    }
    out
}

/// THE PEER CHECK: an agent not heard for `silent_intervals` cheap
/// intervals is a fail, reported by every other agent.
pub fn peer_check(peer: &str, seen: &PeerSeen, started: DateTime<Utc>, now: DateTime<Utc>, t: &Thresholds) -> Check {
    let limit = (t.silent_intervals as i64) * (t.interval_cheap_s as i64);
    let since = seen.last_ok.unwrap_or(started);
    let silent = (now - since).num_seconds();
    let s = if silent > limit { Status::Fail } else { Status::Pass };
    let o = match seen.last_ok {
        Some(l) if s == Status::Pass => format!("the agent on {peer} answered at {}", l.format("%H:%M:%S")),
        Some(l) => format!("the agent on {peer} is silent since {} ({silent} s, more than {} intervals) — {}", l.format("%Y-%m-%d %H:%M:%S"), t.silent_intervals, seen.error),
        None if s == Status::Pass => format!("the agent on {peer} not heard yet ({silent} s)"),
        None => format!("the agent on {peer} never answered ({silent} s) — {}", seen.error),
    };
    Check::new("hlth", &format!("agent:{peer}"), s, "agent", &format!("http://{}/health", seen.address)).value(silent, "s silent").output(o).about(peer)
}

/// Ask every peer's agent for its own answer.
pub fn poll_peers(cfg: &Config, t: &Thresholds, peers: &mut BTreeMap<String, PeerSeen>, started: DateTime<Utc>, now: DateTime<Utc>) -> Vec<Check> {
    let mut out = Vec::new();
    for (peer, addr) in cfg.peer_list() {
        let h = exec::get(&format!("http://{addr}/health"), Duration::from_secs(t.probe_timeout_s), None);
        let seen = peers.entry(peer.clone()).or_default();
        seen.address = addr.clone();
        seen.last_try = Some(now);
        let parsed = if h.error.is_none() && matches!(h.code, Some(200) | Some(503)) { serde_json::from_str(&h.body).ok().and_then(|v| Answer::from_health_json(&v)) } else { None };
        match parsed {
            Some(a) => {
                // THE ANSWER ALONE IS NO LIFE: an agent whose checks hang goes on
                // answering what it knew. Its own time must have moved since the
                // last answer (compared with itself: the clocks may differ).
                let moved = a.time.is_none() || seen.answer.as_ref().is_none_or(|b| b.time != a.time);
                if moved {
                    seen.last_ok = Some(now);
                    seen.error.clear();
                } else {
                    seen.error = format!("it answers, but its checks have not run since {}", a.time.map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default());
                }
                seen.answer = Some(a);
            }
            None => seen.error = h.error.unwrap_or_else(|| format!("HTTP {}", h.code.unwrap_or(0))),
        }
        // (asked only where the node answers: what it said last stays with it)
        if seen.error.is_empty() && seen.last_ok == Some(now) {
            let h = exec::get(&format!("http://{addr}{}", crate::service_groups::PATH), Duration::from_secs(t.probe_timeout_s), None);
            if let Some(a) = (h.code == Some(200)).then(|| serde_json::from_str::<crate::service_groups::NodeAnswer>(&h.body).ok()).flatten() {
                seen.stopped = crate::service_act::stopped(&a);
            }
        }
        out.push(peer_check(&peer, seen, started, now, t));
    }
    out
}

/// Between what is said of a check that could not be looked at and what it said last.
const NOT_LOOKED_AT: &str = " — last: ";
/// The checks of the software RAID arrays, and what is said of one that is
/// not there any more (taken apart on purpose: accept it in allow.yaml).
const ARRAY: &str = "node:md:";
const ARRAY_GONE: &str = "the array is gone since";

/// The loop is looked at this often …
const LOOK: Duration = Duration::from_secs(30);
/// … and has stopped for good after so many looks without a step (15 minutes;
/// looks are counted, not the clock: a node that slept is no loop that hangs).
const STOPPED: u32 = 30;

/// One of the new names is this one's: yes once per new name.
fn renamed(new: &mut usize) -> bool {
    let is = *new > 0;
    *new = new.saturating_sub(1);
    is
}

/// Has the counter stood still for `most` looks in a row?
fn stands_still(seen: &mut (u64, u32), steps: u64, most: u32) -> bool {
    *seen = if seen.0 == steps { (steps, seen.1 + 1) } else { (steps, 0) };
    seen.1 >= most
}

/// THE AGENT.
pub struct Agent {
    pub roots: Roots,
    pub cfg: Config,
    pub t: Thresholds,
    pub allow: AllowList,
    pub state: Arc<Mutex<State>>,
    pub release: String,
    /// raise events (off for `--once` runs in tests that say so)
    pub notify: bool,
}

impl Agent {
    pub fn new(roots: Roots, cfg: Config, t: Thresholds, allow: AllowList, release: &str) -> Agent {
        let mut st = State::load(&State::path(&roots)).unwrap_or_default();
        st.node = cfg.node_name();
        st.started = Some(Utc::now());
        st.model = Some(crate::model::derive_installed(&cfg, &roots.home));
        st.registry = Some(crate::providers::registry(&cfg.providers, &roots.home));
        st.ledger = Some(roots.ledger_file());
        st.status_page = cfg.status_page.clone();
        st.look = Some((cfg.clone(), roots.clone()));
        if let Err(e) = crate::report::compact(&roots.ledger_file(), crate::report::KEEP_DAYS, Utc::now()) {
            eprintln!("hlth: the ledger was not compacted — {e}");
        }
        Agent { roots, cfg, t, allow, state: Arc::new(Mutex::new(st)), release: release.into(), notify: true }
    }

    /// THE DOWNTIMES IN FORCE: hlth.yaml's and, unless switched off, moni's
    /// maintenance windows (read at every pass: moni's file changes without
    /// a restart of the agent; one that does not read is said on stderr).
    pub fn downtimes(&self) -> crate::downtime::Windows {
        crate::downtime::in_force(&self.cfg, &self.roots.home)
    }

    /// The classes due now.
    pub fn due(&self, now: DateTime<Utc>) -> Vec<Cost> {
        let st = self.state.lock().unwrap();
        [Cost::Cheap, Cost::Request, Cost::Hourly]
            .into_iter()
            .filter(|c| st.last_run.get(c).is_none_or(|l| (now - *l).num_seconds() >= c.interval(&self.t) as i64))
            .collect()
    }

    /// How many runs in a row a worse status needs before it is published.
    fn hold_fail_of(&self, c: &Check) -> u32 {
        if c.stands { 1 } else { self.t.hold_fail }
    }

    /// ONE PASS of a class: probe, hold, allow, raise, keep.
    pub fn pass(&self, cost: Cost) -> Vec<events::Notice> {
        let now = Utc::now();
        let before = self.state.lock().unwrap().secrets_present.clone();
        let mut fresh = probe_class(cost, &self.cfg, &self.t, &self.roots, &before);
        if cost == Cost::Hourly && self.notify {
            // would the worst of this node's news reach anybody?
            fresh.extend(events::alert_path(&self.cfg.node_name()));
        }
        fresh.extend(remote_probes(&self.cfg, &self.t, cost));
        if cost == Cost::Cheap {
            // polled without the lock: a slow peer never blocks the answers
            let (mut peers, started) = {
                let st = self.state.lock().unwrap();
                (st.peers.clone(), st.started.unwrap_or(now))
            };
            let checks = poll_peers(&self.cfg, &self.t, &mut peers, started, now);
            let drift = crate::estate::drift(&fresh, &peers);
            let own = service_groups_here(&self.cfg, &self.t, &self.roots, now);
            let mut st = self.state.lock().unwrap();
            st.peers = peers;
            // (one look that failed keeps the last one, with its time)
            if own.is_some() {
                st.service_groups = own;
            }
            drop(st);
            fresh.extend(checks);
            fresh.extend(drift);
        }
        let node = self.cfg.node_name();
        for c in fresh.iter_mut() {
            c.node = node.clone();
            c.time = now;
        }
        let mut st = self.state.lock().unwrap();
        if cost == Cost::Request && self.cfg.providers.here(&node) {
            st.registry = Some(crate::providers::registry(&self.cfg.providers, &self.roots.home));
        }
        let mut ledger: Vec<crate::report::Transition> = Vec::new();
        if cost == Cost::Cheap {
            st.secrets_present = fresh.iter().filter(|c| c.component == "secrets" && c.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0) > 0).map(|c| c.check.trim_start_matches("secret:").to_string()).collect();
        }
        // a check of this class no longer reported recovers like any other,
        // unless its place could not be looked at: then it stays as it is
        let keys: Vec<String> = fresh.iter().map(Check::key).collect();
        let unseen: Vec<(String, String)> = fresh.iter().flat_map(|c| c.unseen.iter().map(|g| (g.clone(), c.key()))).collect();
        // an array under a new name (the kernel numbers them anew at a start) is not one lost
        let mut new_arrays = keys.iter().filter(|k| k.starts_with(ARRAY) && !st.checks.contains_key(*k)).count();
        let gone: Vec<Check> = st
            .checks
            .iter()
            .filter(|(k, (c0, _))| *c0 == cost && !keys.contains(k) && !k.contains("hlth:allow:"))
            .map(|(_, (_, c))| {
                let mut c = c.clone();
                let k = c.key();
                match unseen.iter().find(|(g, _)| crate::allow::glob(g, &k)) {
                    Some((_, by)) => {
                        // (its time stays: that is when it was seen last)
                        let was = c.output.split_once(NOT_LOOKED_AT).map_or(c.output.as_str(), |(_, w)| w).to_string();
                        c.output = format!("as of {}, not looked at since: {by}{NOT_LOOKED_AT}{was}", c.time.format("%Y-%m-%d %H:%M"));
                    }
                    None if k.starts_with(ARRAY) && self.cfg.node_adapter.enabled && self.cfg.node_adapter.md && !renamed(&mut new_arrays) => {
                        // an array of disks does not go by itself: what was well is a warning, what was not stays it
                        c.status = c.measured.take().unwrap_or(c.status).max(Status::Warn);
                        if !c.output.starts_with(ARRAY_GONE) {
                            c.output = format!("{ARRAY_GONE} {}{NOT_LOOKED_AT}{}", now.format("%Y-%m-%d %H:%M"), c.output);
                        }
                        c.time = now;
                    }
                    None => {
                        c.status = Status::Pass;
                        c.output = format!("no longer reported ({})", c.output);
                        c.time = now;
                    }
                }
                c
            })
            .collect();
        let mut notices = Vec::new();
        let mut keep: Vec<Check> = Vec::new();
        let windows = self.downtimes();
        // STOPPED BY A PERSON, here or on another node: shown, not counted, no alert
        let stopped: Vec<crate::service_act::Stopped> = st.service_groups.iter().flat_map(crate::service_act::stopped).chain(st.peers.values().flat_map(|p| p.stopped.clone())).collect();
        // THE PARENTS' STATUS after this pass: the held status of every check
        // known, this pass's own stepped forward through their hold
        let mut parent_status: BTreeMap<String, Status> = st.checks.iter().map(|(k, (_, c))| (k.clone(), c.status)).collect();
        for c in fresh.iter().chain(gone.iter()) {
            let mut h = st.held.get(&c.key()).cloned();
            hold::step(&mut h, c.status, now, self.hold_fail_of(c), self.t.hold_recover);
            if let Some(h) = h {
                parent_status.insert(c.key(), h.status);
            }
        }
        for mut c in fresh.into_iter().chain(gone) {
            let k = c.key();
            let measured = c.status;
            // NOT COUNTED NOW: a scheduled downtime covers it, or a parent fails (judged on the held status)
            c.downtime = crate::service_act::covering(&stopped, &c, &node).or_else(|| windows.covering(&c, &node, now));
            c.unreachable = {
                let mut probe = c.clone();
                probe.status = parent_status.get(&k).copied().unwrap_or(measured);
                crate::deps::failing_parent(&probe, &node, &self.cfg.dependencies, &parent_status)
            };
            let quiet = c.downtime.as_ref().map(crate::downtime::words).or_else(|| c.unreachable.as_deref().map(crate::deps::words));
            let was_quiet = st.suppressed.contains_key(&k);
            let mut h = st.held.get(&k).cloned();
            let before = h.as_ref().map(|x| x.status);
            let change = hold::step(&mut h, measured, now, self.hold_fail_of(&c), self.t.hold_recover);
            let held_now = h.as_ref().map(|x| x.status).unwrap_or(measured);
            let (scope, group, prov) = st.group_of(&c);
            let tr = |from: Option<Status>, to: Status, suppressed: bool| crate::report::Transition { at: now, scope, key: k.clone(), group: group.clone(), from, to, suppressed };
            match (&quiet, was_quiet) {
                (Some(why), false) => {
                    // it goes quiet: an open alert is resolved, its failure leaves the availability
                    if let Some(b) = before.filter(|b| *b != Status::Pass) {
                        let said = c.clone().output(format!("{why} — {}", c.output));
                        notices.extend(events::notices(&said, &node, hold::Change { from: Some(b), to: Status::Pass }, prov.as_ref()));
                        ledger.push(tr(Some(b), Status::Pass, true));
                    }
                    st.suppressed.insert(k.clone(), why.clone());
                }
                (Some(why), true) => {
                    st.suppressed.insert(k.clone(), why.clone());
                }
                (None, true) => {
                    // it comes out: still failing (or warn) = raised now, as a first observation
                    st.suppressed.remove(&k);
                    if held_now != Status::Pass {
                        notices.extend(events::notices(&c, &node, hold::Change { from: None, to: held_now }, prov.as_ref()));
                        ledger.push(tr(Some(Status::Pass), held_now, false));
                    }
                }
                (None, false) => {
                    if let Some(ch) = change {
                        notices.extend(events::notices(&c, &node, ch, prov.as_ref()));
                        if !(ch.from.is_none() && ch.to == Status::Pass) {
                            ledger.push(tr(ch.from, ch.to, false));
                        }
                    }
                }
            }
            let h = h.expect("the hold has a state after a step");
            c.status = h.status;
            c.since = Some(h.since);
            if measured != h.status {
                c.measured = Some(measured);
            }
            let vanished = c.output.starts_with("no longer reported") && h.status == Status::Pass;
            if let Some(why) = &quiet {
                c.output = format!("{why} — {}", c.output);
            }
            if vanished {
                st.held.remove(&k);
                st.checks.remove(&k);
                st.suppressed.remove(&k);
            } else {
                st.held.insert(k, h);
                keep.push(c);
            }
        }
        // the allow-list over the held result; expired entries are findings
        let today = now.date_naive();
        let mut findings = self.allow.apply(&mut keep, &node, today);
        for f in findings.iter_mut() {
            f.node = node.clone();
        }
        st.checks.retain(|k, (c0, _)| !(k.starts_with("hlth:allow:") && cost == Cost::Cheap) && (*c0 != cost || keep.iter().any(|c| &c.key() == k)));
        for c in keep {
            st.checks.insert(c.key(), (cost, c));
        }
        if cost == Cost::Cheap {
            for f in findings {
                st.checks.insert(f.key(), (Cost::Cheap, f));
            }
        }
        st.last_run.insert(cost, now);
        st.tick = Some(now);
        let _ = st.save(&State::path(&self.roots));
        // THE ADMISSION DOCUMENT after every cheap pass: the held checks of
        // the node's fitness, what could not be read
        if cost == Cost::Cheap {
            let held: Vec<Check> = st.checks.values().map(|(_, c)| c.clone()).collect();
            let unknown = if self.cfg.node_adapter.enabled && self.cfg.node_adapter.fitness { crate::fitness::unknown() } else { vec!["the node's fitness checks are off (hlth.node.fitness)".to_string()] };
            let mut doc = crate::fitness::admission(&node, &held, &unknown, now.timestamp_millis().max(0) as u64);
            doc.limits = crate::admission::limits(&node, &held, &self.t);
            if let Err(e) = crate::fitness::write_admission(&crate::fitness::admission_path(&self.roots.state_dir()), &doc) {
                eprintln!("hlth: the admission document was not written — {e}");
            }
            // no new work on this node, or a file system near that: told, and told again
            notices.extend(crate::admission::step(&mut st.admission, &doc, &self.t, now));
            let _ = st.save(&State::path(&self.roots));
        }
        if let Err(e) = crate::report::append(&self.roots.ledger_file(), &ledger) {
            eprintln!("hlth: the ledger was not written — {e}");
        }
        // that it watched, for the availability: the time without an agent is not measured
        if cost == Cost::Cheap {
            let gap = chrono::Duration::seconds(self.t.silent_intervals as i64 * self.t.interval_cheap_s as i64);
            if let Err(e) = crate::report::watch(&self.roots.ledger_file(), now, gap) {
                eprintln!("hlth: the time watched was not written — {e}");
            }
        }
        notices
    }

    /// The notices on their way to the notifier.
    pub fn outbox(&self) -> events::Outbox {
        events::Outbox::at(&self.roots.state_dir())
    }

    /// Where the check states are pushed over OTLP (off without an endpoint).
    pub fn otlp_target(&self) -> crate::otlp::Target {
        crate::otlp::Target { endpoint: self.t.otlp_endpoint.clone(), token: self.t.otlp_token.clone() }
    }

    /// Every class once (`serve --once`, the install's first look).
    pub fn once(&self) -> Answer {
        for c in [Cost::Cheap, Cost::Request, Cost::Hourly] {
            let n = self.pass(c);
            if self.notify {
                self.outbox().raise(&n);
            }
        }
        self.state.lock().unwrap().answer()
    }

    /// THE LOOP (never returns): due classes run, their events raised on a
    /// thread of their own (a slow notifier never delays a probe).
    pub fn run_forever(&self) {
        let target = self.otlp_target();
        // one push at a time: a receiver slower than the interval skips a push, it never piles them up
        let pushing = Arc::new(Mutex::new(crate::otlp::Said::default()));
        // THE WATCHDOG: a call that never comes back would end all looking
        // while the answers go on; the agent ends and its unit starts it again
        let steps = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let watched = steps.clone();
        std::thread::spawn(move || {
            let mut seen = (0, 0);
            while !stands_still(&mut seen, watched.load(std::sync::atomic::Ordering::Relaxed), STOPPED) {
                std::thread::sleep(LOOK);
            }
            eprintln!("hlth: the probe loop has not moved for {} minutes: this agent ends, its unit starts it again", LOOK.as_secs() * u64::from(STOPPED) / 60);
            std::process::exit(1);
        });
        let step = || steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        loop {
            let now = Utc::now();
            let mut cheap = false;
            for c in self.due(now) {
                step();
                cheap |= c == Cost::Cheap;
                let n = self.pass(c);
                let actions = crate::actions::Actions::at(&self.roots.state_dir(), &self.cfg.actions);
                if actions.any() && !n.is_empty() {
                    let n = n.clone();
                    std::thread::spawn(move || actions.act(&n));
                }
                // (also with no news: what could not be sent is tried again)
                if self.notify && (!n.is_empty() || (c == Cost::Cheap && self.outbox().waits())) {
                    let to = self.outbox();
                    std::thread::spawn(move || to.raise(&n));
                }
            }
            // what the notifier gathered of the admission's news
            if cheap && self.notify && self.state.lock().unwrap().admission.rest_due(now) {
                std::thread::spawn(events::deliver_rest);
            }
            // THE OTLP PUSH after every cheap pass, on a thread of its own
            if cheap && target.is_on() {
                let (a, t, r, p) = (self.state.lock().unwrap().answer(), target.clone(), self.release.clone(), pushing.clone());
                std::thread::spawn(move || {
                    let Ok(mut said) = p.try_lock() else { return };
                    let outcome = crate::otlp::push(&t, &a, &r);
                    if let Some(line) = said.line(&outcome) {
                        eprintln!("{line}");
                    }
                });
            }
            self.state.lock().unwrap().tick = Some(Utc::now());
            step();
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

// ── the HTTP answers ──────────────────────────────────────────────────

/// The probe loop's liveness: it ticked within three cheap intervals (a
/// loop that has not ticked yet is starting, not stopped).
pub fn tick_observation(tick: Option<DateTime<Utc>>, now: DateTime<Utc>, t: &Thresholds) -> fndn_health::Observation {
    match tick {
        None => fndn_health::Observation::pass().output("starting: the probe loop has not ticked yet"),
        Some(k) => {
            let age = (now - k).num_seconds();
            if age > 3 * t.interval_cheap_s as i64 {
                fndn_health::Observation::fail("the probe loop has not ticked for three intervals").value(age, "s")
            } else {
                fndn_health::Observation::pass().value(age.max(0), "s")
            }
        }
    }
}

/// The agent's readiness: the first pass of the cheap probes completed
/// (before it the node's answer is empty, not good).
pub fn first_pass_observation(first_pass: Option<DateTime<Utc>>) -> fndn_health::Observation {
    match first_pass {
        Some(_) => fndn_health::Observation::pass(),
        None => fndn_health::Observation::fail("warming up: the first pass has not completed"),
    }
}

/// THE AGENT'S OWN CONTRACT: what `/health/live` (and `/healthz`) and
/// `/health/ready` answer, read from the state at every request.
pub fn contract(state: &Arc<Mutex<State>>, t: &Thresholds, release: &str) -> fndn_health::Registry {
    use fndn_health::{Check as Declared, Probe, Scope};
    let node = state.lock().unwrap().node.clone();
    let (live, tl) = (state.clone(), t.clone());
    let ready = state.clone();
    fndn_health::Registry::new(format!("hlth@{node}"))
        .description("the node's health agent")
        .release(release)
        .with(Declared::new("probe-loop:tick", "probe-loop", Probe::Process, Scope::Live, move || {
            let tick = live.lock().unwrap().tick;
            tick_observation(tick, Utc::now(), &tl)
        }))
        .with(Declared::new("probe-loop:firstPass", "probe-loop", Probe::Process, Scope::Ready, move || {
            let first = ready.lock().unwrap().last_run.get(&Cost::Cheap).copied();
            first_pass_observation(first)
        }))
}

/// (code, body) of a GET `path` of the agent's own (not `/health/live`,
/// `/healthz`, `/health/ready`: those are the contract's, see [`contract`])
/// against the state.
pub fn respond(path: &str, st: &State, _t: &Thresholds, release: &str, now: DateTime<Utc>) -> (u16, serde_json::Value) {
    let full = path;
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    match path {
        "/health" => {
            let a = st.answer();
            (a.status.http_code(), a.to_health_json(release))
        }
        "/health/merged" => {
            let a = st.merged();
            (a.status.http_code(), a.to_health_json(release))
        }
        // ONE CHECK of this node by its key (`?key=node:hsm`): its held
        // status, 200 pass and warn, 503 fail — what a moni rule probes
        // (contains `"status": "pass"`: warn and fail alert alike)
        "/health/check" => {
            let Some(key) = query(full, "key").filter(|k| !k.is_empty()) else {
                return (400, serde_json::json!({"status": "fail", "output": "?key=<component>:<check> (node:hsm, ceph:quorum, …)"}));
            };
            match st.checks.get(&key) {
                Some((_, c)) => {
                    let mut v = serde_json::json!({"key": key, "status": c.status.as_str(), "output": c.output, "serviceId": format!("hlth@{}", st.node)});
                    if let Some(since) = c.since {
                        v["since"] = serde_json::json!(since.to_rfc3339());
                    }
                    if let Some(a) = &c.accepted {
                        v["accepted"] = serde_json::json!(a.reason);
                    }
                    (c.status.http_code(), v)
                }
                None => (404, serde_json::json!({"key": key, "status": "fail", "output": format!("no check {key} on this node (not configured, or the agent has not run it yet)")})),
            }
        }
        // WHAT RUNS HERE of the services over several nodes: names, states, who
        // leads as far as a node sees it — no secret, no address
        crate::service_groups::PATH => match &st.service_groups {
            Some(a) => (200, serde_json::json!(a)),
            None => (503, serde_json::json!({"status": "fail", "output": "the services of this node were not looked at yet"})),
        },
        "/health/model" => {
            let scope = match crate::providers::Scope::parse(query(full, "scope").as_deref().unwrap_or("all")) {
                Ok(s) => s,
                Err(e) => return (400, serde_json::json!({"status": "fail", "output": e})),
            };
            let a = st.merged();
            let m = st.model.clone().unwrap_or_default();
            let reg = st.registry.clone().unwrap_or_default();
            model_answer(&a, &m, &reg, scope, release)
        }
        "/health/report" => {
            let scope = match crate::providers::Scope::parse(query(full, "scope").as_deref().unwrap_or("all")) {
                Ok(s) => s,
                Err(e) => return (400, serde_json::json!({"status": "fail", "output": e})),
            };
            let period = match crate::report::parse_period(query(full, "period").as_deref().unwrap_or("30d")) {
                Ok(p) => p,
                Err(e) => return (400, serde_json::json!({"status": "fail", "output": e})),
            };
            let ledger = st.ledger.as_deref().map(crate::report::read).unwrap_or_default();
            let watched = st.ledger.as_deref().and_then(crate::report::watched);
            (200, report_answer(&ledger, watched.as_deref(), scope, now - period, now))
        }
        _ => (404, serde_json::json!({"status": "fail", "output": format!("no such path: {path} — /health, /health/live, /health/ready, /health/merged, /health/check, /health/model, /health/report, /health/service-groups, /metrics")})),
    }
}

/// THE STATUS PAGE of the state: the roll-up of AO health in the merged view.
pub fn status_page(st: &State, now: DateTime<Utc>) -> crate::statuspage::Page {
    let a = st.merged();
    let ao = crate::providers::of_scope(&a.checks, crate::providers::Scope::Ao);
    let r = crate::model::rollup(&st.model.clone().unwrap_or_default(), &ao);
    crate::statuspage::page(&st.status_page, &r, &ao, now)
}

/// A query parameter's value (`?scope=ao&period=7d`), percent-decoding left out (the words are plain).
pub fn query(path: &str, name: &str) -> Option<String> {
    let q = path.split_once('?')?.1;
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v.to_string()))
}

/// THE MODEL ANSWER per scope: `ao` — the roll-up of AO's platform
/// (estate → offer → service), `provider` — the provider tree (class ›
/// subclass › provider), all — both, the status the worse of the two.
pub fn model_answer(a: &Answer, m: &crate::model::Model, reg: &crate::providers::Registry, scope: Option<crate::providers::Scope>, release: &str) -> (u16, serde_json::Value) {
    use crate::providers::{self as pv, Scope};
    let ao_checks = pv::of_scope(&a.checks, Scope::Ao);
    let pr_checks = pv::of_scope(&a.checks, Scope::Provider);
    let r = crate::model::rollup(m, &ao_checks);
    let tree = pv::rollup(reg, &pr_checks);
    let shown: Vec<Check> = match scope {
        Some(Scope::Ao) => ao_checks,
        Some(Scope::Provider) => pr_checks,
        None => a.checks.clone(),
    };
    let checks = Answer::of(&a.service, a.time.unwrap_or_else(Utc::now), shown).to_health_json(release)["checks"].clone();
    let (status, mut v) = match scope {
        Some(Scope::Ao) => (r.estate.status, serde_json::json!({"rollup": r, "model": m})),
        Some(Scope::Provider) => (tree.status, serde_json::json!({"provider": tree, "providers": reg.instances, "problems": reg.problems})),
        None => (r.estate.status.max(tree.status), serde_json::json!({"rollup": r, "model": m, "provider": tree, "providers": reg.instances, "problems": reg.problems})),
    };
    v["status"] = serde_json::json!(status.as_str());
    v["scope"] = serde_json::json!(scope.map(|s| s.word()).unwrap_or("all"));
    v["scopes"] = serde_json::json!({"ao": r.estate.status.as_str(), "provider": tree.status.as_str()});
    v["serviceId"] = serde_json::json!("hlth@estate");
    v["releaseId"] = serde_json::json!(release);
    v["checks"] = checks;
    (status.http_code(), v)
}

/// THE REPORT ANSWER: per scope asked, the figures over the period.
/// `watched`: when an agent looked (none: not known, the period counts whole).
pub fn report_answer(ledger: &[crate::report::Transition], watched: Option<&[crate::report::Span]>, scope: Option<crate::providers::Scope>, from: DateTime<Utc>, to: DateTime<Utc>) -> serde_json::Value {
    use crate::providers::Scope;
    let scopes: Vec<Scope> = scope.map(|s| vec![s]).unwrap_or_else(|| vec![Scope::Ao, Scope::Provider]);
    let mut out = serde_json::json!({"from": from.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "to": to.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "scope": scope.map(|s| s.word()).unwrap_or("all")});
    for s in scopes {
        out[s.word()] = serde_json::to_value(crate::report::report_watched(ledger, watched, s, from, to)).unwrap_or_default();
    }
    out
}

/// THE AGENT'S FURTHER PATHS on the health listener: everything but the
/// contract's live and ready answers (`/healthz` is `/health/live`), which
/// are left to the registry; another method than GET or HEAD is refused.
fn extra(state: Arc<Mutex<State>>, registry: Arc<fndn_health::Registry>, t: Thresholds, release: String) -> fndn_health::listener::Extra {
    use fndn_health::listener::Answer as Own;
    let own = |code: u16, body: &serde_json::Value| Some(Own { code, content_type: MEDIA_TYPE.into(), body: serde_json::to_string_pretty(body).unwrap_or_default() });
    Arc::new(move |method: &str, path: &str| {
        if method != "GET" && method != "HEAD" {
            return own(405, &serde_json::json!({"status": "fail", "output": "GET only — the agent's answers are read-only"}));
        }
        match path.split('?').next().unwrap_or(path).trim_end_matches('/') {
            "/health/live" | "/health/ready" => None,
            // THE CHECK STATES AS METRICS (OpenMetrics): this node's, or `?view=merged` the estate as it sees it
            "/metrics" | "/health/metrics" => {
                let st = state.lock().unwrap();
                let a = if query(path, "view").as_deref() == Some("merged") { st.merged() } else { st.answer() };
                Some(Own { code: 200, content_type: crate::metrics::CONTENT_TYPE.into(), body: crate::metrics::render(&a) })
            }
            // THE STATUS PAGE (off by default): AO health's offers, no internal names
            "/status" | "/status.json" => {
                let st = state.lock().unwrap();
                if !st.status_page.enabled {
                    return Some(Own { code: 404, content_type: "text/plain; charset=utf-8".into(), body: "the status page is off (status_page.enabled in hlth.yaml)\n".into() });
                }
                let p = status_page(&st, Utc::now());
                Some(if path.starts_with("/status.json") {
                    Own { code: 200, content_type: "application/json".into(), body: serde_json::to_string_pretty(&p).unwrap_or_default() }
                } else {
                    Own { code: 200, content_type: "text/html; charset=utf-8".into(), body: crate::statuspage::html(&p) }
                })
            }
            // WHAT RUNS HERE NOW: who takes a service down on another node asks this first
            // (one look at a time: whoever asks often waits for himself)
            crate::service_groups::PATH if query(path, "now").as_deref() == Some("true") => {
                static ONE: Mutex<()> = Mutex::new(());
                let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
                let at = state.lock().unwrap().look.clone();
                match at.and_then(|(cfg, roots)| service_groups_here(&cfg, &t, &roots, Utc::now())) {
                    Some(a) => {
                        state.lock().unwrap().service_groups = Some(a.clone());
                        own(200, &serde_json::json!(crate::service_groups::NodeAnswer { now: true, ..a }))
                    }
                    None => own(503, &serde_json::json!({"status": "fail", "output": "the services of this node cannot be looked at"})),
                }
            }
            "/healthz" => {
                let r = registry.render(fndn_health::Level::Live);
                Some(Own { code: r.code, content_type: r.content_type.into(), body: r.body })
            }
            _ => {
                let st = state.lock().unwrap();
                let (code, body) = respond(path, &st, &t, &release, Utc::now());
                own(code, &body)
            }
        }
    })
}

/// Serve the answers on `listener` (fndn_health::listener: a thread per
/// connection) — the contract's from [`contract`], the agent's own paths
/// beside them. Returns when the listener ends.
pub fn serve_http(listener: TcpListener, state: Arc<Mutex<State>>, t: Thresholds, release: String) {
    let registry = Arc::new(contract(&state, &t, &release));
    match fndn_health::listener::spawn_on_with(listener, registry.clone(), extra(state, registry, t, release)) {
        Ok(h) => {
            let _ = h.thread.join();
        }
        Err(e) => eprintln!("hlth: the health listener did not start — {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(d: &Path) -> Roots {
        Roots { home: d.join("home"), data: d.join("data") }
    }

    /// An estate with only plain probes the test controls.
    fn agent(d: &Path, probes_yaml: &str) -> Agent {
        let cfg = Config::parse(&format!("node: ao01\nnode_adapter: {{enabled: false}}\nsecrets: {{enabled: false}}\n{probes_yaml}")).unwrap();
        let mut a = Agent::new(roots(d), cfg, Thresholds::default(), AllowList::default(), "test");
        a.notify = false;
        a
    }

    #[test]
    fn a_pass_holds_raises_and_keeps() {
        let d = tempfile::tempdir().unwrap();
        let (l, _port) = crate::testnet::listener_on_a_held_port();
        let addr = l.local_addr().unwrap().to_string();
        let a = agent(d.path(), &format!("probes: [{{kind: port, component: pg, target: '{addr}', check: port}}]\n"));
        assert!(a.pass(Cost::Cheap).is_empty(), "the first pass observation raises nothing");
        assert_eq!(a.state.lock().unwrap().checks["pg:port"].1.status, Status::Pass);
        // the port stops answering and stays this test's (`_port` holds it: a
        // dropped listener's port alone is free for a test beside this one —
        // and would pass again)
        crate::testnet::stop_listening(l);
        // one failure is held …
        assert!(a.pass(Cost::Cheap).is_empty());
        let st = a.state.lock().unwrap().clone();
        assert_eq!(st.checks["pg:port"].1.status, Status::Pass);
        assert_eq!(st.checks["pg:port"].1.measured, Some(Status::Fail));
        // … the second publishes and raises
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].event, "hlth.ao.check.fail");
        assert_eq!(a.state.lock().unwrap().answer().status, Status::Fail);
        // the state is on disk
        let back = State::load(&State::path(&a.roots)).unwrap();
        assert_eq!(back.checks["pg:port"].1.status, Status::Fail);
    }

    #[test]
    fn a_vanished_check_recovers_and_goes() {
        let d = tempfile::tempdir().unwrap();
        let a = agent(d.path(), "");
        {
            let mut st = a.state.lock().unwrap();
            let c = Check::new("node", "failed-unit:x.service", Status::Fail, "unit", "x");
            st.held.insert(c.key(), Held { status: Status::Fail, since: Utc::now(), candidate: None, count: 0 });
            st.checks.insert(c.key(), (Cost::Cheap, c));
        }
        let mut raised = Vec::new();
        for _ in 0..3 {
            raised.extend(a.pass(Cost::Cheap));
        }
        // a failed check of the node stops its admission: told at once, over with the check
        let of: Vec<(&str, bool)> = raised.iter().map(|n| (n.event.as_str(), n.resolve)).collect();
        assert_eq!(of, [("hlth.admission.fail", false), ("hlth.ao.check.pass", true), ("hlth.admission.pass", true)], "the recovery after three runs");
        assert!(!a.state.lock().unwrap().checks.contains_key("node:failed-unit:x.service"));
    }

    #[test]
    fn an_array_that_is_gone_is_a_warning_and_a_renamed_one_is_not() {
        let d = tempfile::tempdir().unwrap();
        let md = d.path().join("mdstat");
        let one = |name: &str| format!("Personalities : [raid1]\n{name} : active raid1 sda1[0] sdb1[1]\n      1000 blocks [2/2] [UU]\n\nunused devices: <none>\n");
        let mut a = agent(d.path(), "");
        a.cfg.node_adapter.enabled = true;
        a.cfg.node_adapter.md = true;
        a.cfg.node_adapter.fitness = false;
        a.cfg.node_adapter.mdstat = md.display().to_string();
        std::fs::write(&md, one("md127")).unwrap();
        a.pass(Cost::Cheap);
        let of = |a: &Agent, k: &str| a.state.lock().unwrap().checks.get(k).map(|(_, c)| (c.status, c.output.clone()));
        assert_eq!(of(&a, "node:md:md127").unwrap().0, Status::Pass);
        // another number after a start: the same disks
        std::fs::write(&md, one("md126")).unwrap();
        a.pass(Cost::Cheap);
        assert_eq!((of(&a, "node:md:md127"), of(&a, "node:md:md126").unwrap().0), (None, Status::Pass));
        // gone, the file well readable
        std::fs::write(&md, "Personalities : [raid1]\nunused devices: <none>\n").unwrap();
        for _ in 0..3 {
            a.pass(Cost::Cheap);
        }
        let (s, o) = of(&a, "node:md:md126").expect("it does not go with the array");
        assert_eq!(s, Status::Warn, "{o}");
        assert_eq!(o.matches(ARRAY_GONE).count(), 1, "{o}");
        // back again
        std::fs::write(&md, one("md126")).unwrap();
        for _ in 0..4 {
            a.pass(Cost::Cheap);
        }
        assert_eq!(of(&a, "node:md:md126").unwrap().0, Status::Pass);
    }

    #[test]
    fn a_loop_that_stands_still_is_seen_and_a_slow_one_is_not() {
        let mut seen = (0, 0);
        assert!((0..100u64).all(|n| !stands_still(&mut seen, n / 2 + 1, 3)), "every second look a step");
        let looks = (0..10).position(|_| stands_still(&mut seen, 50, 3));
        assert_eq!(looks, Some(1), "it stood at 50 for one look already");
    }

    #[test]
    fn a_failure_stays_while_its_place_cannot_be_looked_at() {
        let d = tempfile::tempdir().unwrap();
        // the monitor names no primary, then it does not answer at all
        let a = agent(d.path(), &format!("formations: [{{name: apps, command: ['cat', '{}']}}]\n", d.path().join("state").display()));
        std::fs::write(d.path().join("state"), r#"[{"nodename":"n1","current_group_state":"secondary","assigned_group_state":"secondary","health":1}]"#).unwrap();
        a.pass(Cost::Cheap);
        assert_eq!(a.state.lock().unwrap().checks["pg-apps:primary"].1.status, Status::Fail);
        std::fs::remove_file(d.path().join("state")).unwrap();
        let mut raised = Vec::new();
        for _ in 0..5 {
            raised.extend(a.pass(Cost::Cheap));
        }
        let st = a.state.lock().unwrap().clone();
        let c = &st.checks["pg-apps:primary"].1;
        assert_eq!((c.status, c.output.matches("not looked at since").count()), (Status::Fail, 1), "{}", c.output);
        assert!(c.output.ends_with("no primary — n1 secondary→secondary"), "{}", c.output);
        assert!(raised.iter().all(|n| !n.dedup.contains("primary")), "no recovery is told: {raised:?}");
        assert_eq!(st.checks["pg-apps:monitor"].1.status, Status::Warn);
    }

    #[test]
    fn a_peer_whose_checks_hang_is_silent_although_it_answers() {
        let ps = Arc::new(Mutex::new(State { node: "ao02".into(), tick: Some(Utc::now()), last_run: [(Cost::Cheap, Utc::now())].into_iter().collect(), ..Default::default() }));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let shown = ps.clone();
        std::thread::spawn(move || serve_http(l, shown, Thresholds::default(), "test".into()));
        let cfg = Config::parse(&format!("node: ao01\npeers: ['ao02={addr}']\n")).unwrap();
        let (t, start) = (Thresholds::default(), Utc::now());
        let mut peers = BTreeMap::new();
        let at = |s: i64| start + chrono::Duration::seconds(s);
        assert_eq!(poll_peers(&cfg, &t, &mut peers, start, at(0))[0].status, Status::Pass);
        assert_eq!(poll_peers(&cfg, &t, &mut peers, start, at(60))[0].status, Status::Pass, "one answer of the same time is no silence");
        let c = &poll_peers(&cfg, &t, &mut peers, start, at(240))[0];
        assert_eq!(c.status, Status::Fail, "{}", c.output);
        assert!(c.output.contains("it answers, but its checks have not run since"), "{}", c.output);
        ps.lock().unwrap().tick = Some(at(250));
        assert_eq!(poll_peers(&cfg, &t, &mut peers, start, at(300))[0].status, Status::Pass);
    }

    #[test]
    fn a_silent_peer_fails_after_three_intervals() {
        let t = Thresholds::default();
        let now = Utc::now();
        let seen = PeerSeen { address: "ao02:7899".into(), last_ok: Some(now - chrono::Duration::seconds(100)), ..Default::default() };
        assert_eq!(peer_check("ao02", &seen, now, now, &t).status, Status::Pass);
        let silent = PeerSeen { last_ok: Some(now - chrono::Duration::seconds(200)), error: "connection refused".into(), ..seen.clone() };
        let c = peer_check("ao02", &silent, now, now, &t);
        assert_eq!(c.status, Status::Fail);
        assert_eq!(c.about, "ao02");
        assert!(c.output.contains("silent") && c.output.contains("connection refused"));
        let never = PeerSeen { last_ok: None, error: "refused".into(), ..seen };
        assert_eq!(peer_check("ao02", &never, now - chrono::Duration::seconds(500), now, &t).status, Status::Fail);
        assert_eq!(peer_check("ao02", &never, now - chrono::Duration::seconds(10), now, &t).status, Status::Pass, "a starting agent gives its peers time");
    }

    #[test]
    fn peers_are_polled_and_merged() {
        let d = tempfile::tempdir().unwrap();
        // a peer agent answering with one warn
        let peer_state = State {
            node: "ao02".into(),
            tick: Some(Utc::now()),
            checks: [("ceph:quorum".to_string(), (Cost::Cheap, Check::new("ceph", "quorum", Status::Warn, "quorum", "q").output("2 of 3")))].into_iter().collect(),
            last_run: [(Cost::Cheap, Utc::now())].into_iter().collect(),
            ..Default::default()
        };
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let ps = Arc::new(Mutex::new(peer_state));
        std::thread::spawn(move || serve_http(l, ps, Thresholds::default(), "test".into()));
        let a = agent(d.path(), &format!("peers: ['ao02={addr}', 'ao03=127.0.0.1:9']\n"));
        a.pass(Cost::Cheap);
        let st = a.state.lock().unwrap().clone();
        assert!(st.peers["ao02"].last_ok.is_some(), "the peer did not answer: {}", st.peers["ao02"].error);
        assert!(st.peers["ao03"].last_ok.is_none());
        let m = st.merged();
        let q = m.checks.iter().find(|c| c.component == "ceph").unwrap();
        assert_eq!((q.about.as_str(), q.status), ("ao02", Status::Warn));
        assert_eq!(m.status, Status::Warn);
        assert!(m.checks.iter().any(|c| c.check == "agent:ao02" && c.status == Status::Pass));
    }

    #[test]
    fn the_http_answers() {
        let t = Thresholds::default();
        let now = Utc::now();
        let mut st = State { node: "ao01".into(), ..Default::default() };
        st.last_run.insert(Cost::Cheap, now);
        st.tick = Some(now);
        st.checks.insert("node:disk:/".into(), (Cost::Cheap, Check::new("node", "disk:/", Status::Fail, "disk", "/").output("5 % free")));
        let (code, body) = respond("/health", &st, &t, "r", now);
        assert_eq!((code, body["status"].as_str()), (503, Some("fail")));
        assert!(body["output"].as_str().unwrap().contains("node:disk:/"));
        assert_eq!(respond("/nope", &st, &t, "r", now).0, 404);
        // the services over several nodes: not looked at yet, then this node's part
        assert_eq!(respond("/health/service-groups", &st, &t, "r", now).0, 503);
        st.service_groups = Some(crate::service_groups::NodeAnswer { node: "ao01".into(), ..Default::default() });
        let (sc, sb) = respond("/health/service-groups", &st, &t, "r", now);
        assert_eq!((sc, sb["node"].as_str(), sb["groups"].as_array().map(Vec::len)), (200, Some("ao01"), Some(0)));
        // one check by its key: the status, 503 on fail, 404 unknown, 400 no key
        let (cc, cb) = respond("/health/check?key=node:disk:/", &st, &t, "r", now);
        assert_eq!((cc, cb["status"].as_str(), cb["output"].as_str()), (503, Some("fail"), Some("5 % free")));
        st.checks.insert("node:hsm".into(), (Cost::Request, Check::new("node", "hsm", Status::Pass, "command", "x").output("token there")));
        let (cc, cb) = respond("/health/check?key=node:hsm", &st, &t, "r", now);
        assert_eq!(cc, 200);
        assert!(serde_json::to_string_pretty(&cb).unwrap().contains("\"status\": \"pass\""), "the moni rule hsm looks for this text: {cb}");
        assert_eq!(respond("/health/check?key=node:none", &st, &t, "r", now).0, 404);
        assert_eq!(respond("/health/check", &st, &t, "r", now).0, 400);
        st.checks.remove("node:hsm");
        st.model = Some(crate::model::derive(&Config::default(), &[], None, None, &[]));
        let (mc, mb) = respond("/health/model", &st, &t, "r", now);
        assert_eq!((mc, mb["rollup"]["estate"]["reason"].as_str()), (503, Some("ao01/node:disk:/")));
    }

    #[test]
    fn a_downtime_holds_the_alert_and_raises_what_still_fails_after_it() {
        let d = tempfile::tempdir().unwrap();
        let dead = crate::testnet::dead_port();
        let from = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        let to = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let mut a = agent(d.path(), &format!("maintenance: {{moni: false}}\ndowntimes: [{{id: patch, checks: 'pg:*', from: '{from}', to: '{to}', comment: kernel}}]\nprobes: [{{kind: port, component: pg, target: '{dead}', check: port}}]\n"));
        // the first observation fails inside the downtime: shown, not counted, nothing raised, no ledger line
        assert!(a.pass(Cost::Cheap).is_empty());
        {
            let st = a.state.lock().unwrap();
            let c = &st.checks["pg:port"].1;
            assert_eq!(c.status, Status::Fail);
            assert!(c.downtime.is_some() && c.output.starts_with("in downtime patch (hlth)"), "{}", c.output);
            assert_eq!(st.answer().status, Status::Pass, "a check in downtime is not counted");
            assert!(st.suppressed.contains_key("pg:port"));
        }
        assert!(crate::report::read(&a.roots.ledger_file()).is_empty(), "no failure in the availability");
        // the downtime is over and the port still fails: raised now
        a.cfg.downtimes.clear();
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.iter().map(|x| x.event.as_str()).collect::<Vec<_>>(), ["hlth.ao.check.fail"]);
        assert_eq!(a.state.lock().unwrap().answer().status, Status::Fail);
        assert!(!a.state.lock().unwrap().suppressed.contains_key("pg:port"));
        // a downtime that starts while it fails resolves the open alert, and the failure leaves the availability
        a.cfg.downtimes = Config::parse(&format!("downtimes: [{{id: patch2, from: '{from}', to: '{to}'}}]\n")).unwrap().downtimes;
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.iter().map(|x| (x.event.as_str(), x.resolve)).collect::<Vec<_>>(), [("hlth.ao.check.pass", true)], "a recovery that resolves the open alert");
        assert!(n[0].text.starts_with("in downtime patch2"), "{}", n[0].text);
        let ledger = crate::report::read(&a.roots.ledger_file());
        assert!(ledger.last().is_some_and(|t| t.suppressed && t.to == Status::Pass), "{ledger:?}");
    }

    #[test]
    fn a_failing_parent_holds_its_childrens_alerts() {
        let d = tempfile::tempdir().unwrap();
        let (p, c) = (crate::testnet::dead_port(), crate::testnet::dead_port());
        let mut a = agent(d.path(), &format!("maintenance: {{moni: false}}\ndependencies: [{{child: 'app:*', parent: 'pg:port'}}]\nprobes: [{{kind: port, component: pg, target: '{p}', check: port}}, {{kind: port, component: app, target: '{c}', check: port}}]\n"));
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["hlth: ao01 pg:port is fail"], "one cause pages once");
        {
            let st = a.state.lock().unwrap();
            let child = &st.checks["app:port"].1;
            assert_eq!(child.unreachable.as_deref(), Some("pg:port"));
            assert!(child.output.starts_with("unreachable through pg:port — "), "{}", child.output);
            assert_eq!(st.answer().reason.as_deref(), Some("pg:port"), "the parent is the reason");
        }
        // the parent no longer decides (the dependency gone): the child, still failing, is raised
        a.cfg.dependencies.clear();
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["hlth: ao01 app:port is fail"]);
        assert!(a.state.lock().unwrap().checks["app:port"].1.unreachable.is_none());
    }

    #[test]
    fn the_status_page_is_off_until_switched_on() {
        let now = Utc::now();
        let mut st = State { node: "ao01".into(), tick: Some(now), ..Default::default() };
        st.model = Some(crate::model::derive(&Config::default(), &[], None, None, &[]));
        st.checks.insert("node:disk:/".into(), (Cost::Cheap, Check::new("node", "disk:/", Status::Fail, "disk", "/").output("5 % free on ao01")));
        let ps = Arc::new(Mutex::new(st));
        let serve = |ps: Arc<Mutex<State>>| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap().to_string();
            std::thread::spawn(move || serve_http(l, ps, Thresholds::default(), "test".into()));
            addr
        };
        let addr = serve(ps.clone());
        assert_eq!(exec::get(&format!("http://{addr}/status"), Duration::from_secs(5), None).code, Some(404), "off by default");
        ps.lock().unwrap().status_page = crate::statuspage::StatusPageCfg { enabled: true, title: "AO status".into() };
        let h = exec::get(&format!("http://{addr}/status"), Duration::from_secs(5), None);
        assert_eq!(h.code, Some(200));
        assert!(h.body.contains("<title>AO status</title>") && h.body.contains("outage"), "{}", h.body);
        assert!(!h.body.contains("ao01") && !h.body.contains("disk:/"), "no internal names: {}", h.body);
        let j = exec::get(&format!("http://{addr}/status.json"), Duration::from_secs(5), None);
        let v: serde_json::Value = serde_json::from_str(&j.body).unwrap();
        assert_eq!(v["state"], "outage");
    }

    #[test]
    fn the_agent_answers_metrics() {
        let now = Utc::now();
        let mut st = State { node: "ao01".into(), tick: Some(now), ..Default::default() };
        st.last_run.insert(Cost::Cheap, now);
        st.checks.insert("node:disk:/".into(), (Cost::Cheap, Check::new("node", "disk:/", Status::Warn, "disk", "/").value(15.5, "% free")));
        st.peers.insert("ao02".into(), PeerSeen { answer: Some(Answer::of("hlth@ao02", now, vec![Check::new("ceph", "quorum", Status::Fail, "quorum", "q")])), ..Default::default() });
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let ps = Arc::new(Mutex::new(st));
        std::thread::spawn(move || serve_http(l, ps, Thresholds::default(), "test".into()));
        let h = exec::get(&format!("http://{addr}/metrics"), Duration::from_secs(5), None);
        assert_eq!(h.code, Some(200), "{:?}", h.error);
        assert!(h.body.contains("hlth_status{service=\"hlth@ao01\"} 1") && h.body.contains("unit=\"% free\"} 15.5") && h.body.ends_with("# EOF\n"), "{}", h.body);
        assert!(!h.body.contains("ceph"), "this node's own checks only");
        let m = exec::get(&format!("http://{addr}/metrics?view=merged"), Duration::from_secs(5), None);
        assert!(m.body.contains("hlth_status{service=\"hlth@estate\"} 2") && m.body.contains("about=\"ao02\""), "{}", m.body);
    }

    #[test]
    fn the_status_functions_of_the_contract() {
        let t = Thresholds::default();
        let now = Utc::now();
        assert_eq!(tick_observation(Some(now), now, &t).status, fndn_health::Status::Pass);
        assert_eq!(tick_observation(None, now, &t).status, fndn_health::Status::Pass, "a starting agent is live");
        // negative: a loop that stopped ticking is not live
        let stopped = tick_observation(Some(now - chrono::Duration::seconds(1000)), now, &t);
        assert_eq!(stopped.status, fndn_health::Status::Fail);
        assert!(stopped.output.unwrap().contains("has not ticked"));
        assert_eq!(first_pass_observation(Some(now)).status, fndn_health::Status::Pass);
        // negative: no pass yet is not ready
        let warming = first_pass_observation(None);
        assert_eq!(warming.status, fndn_health::Status::Fail);
        assert!(warming.output.unwrap().contains("warming up"));
    }

    #[test]
    fn the_contract_answers_from_the_state() {
        use fndn_health::Level;
        let t = Thresholds::default();
        let st = Arc::new(Mutex::new(State { node: "ao01".into(), ..Default::default() }));
        let reg = contract(&st, &t, "1.2.3");
        assert_eq!(reg.service_id(), "hlth@ao01");
        // warming up: live, not ready (503), the reason in the answer
        assert_eq!(reg.render(Level::Live).code, 200);
        let warming = reg.render(Level::Ready);
        assert_eq!(warming.code, 503);
        assert!(warming.body.contains("probe-loop:firstPass") && warming.body.contains("warming up"), "{}", warming.body);
        assert!(fndn_health::validate(&warming.body).is_empty(), "{:?}", fndn_health::validate(&warming.body));
        {
            let mut s = st.lock().unwrap();
            s.tick = Some(Utc::now());
            s.last_run.insert(Cost::Cheap, Utc::now());
        }
        assert_eq!(reg.render(Level::Ready).code, 200);
        let live = reg.render(Level::Live);
        assert!(live.body.contains("\"status\": \"pass\"") && live.body.contains("\"serviceId\": \"hlth@ao01\"") && live.body.contains("\"releaseId\": \"1.2.3\""), "{}", live.body);
        // negative: the loop stopped ticking — not live, 503
        st.lock().unwrap().tick = Some(Utc::now() - chrono::Duration::seconds(1000));
        let dead = reg.render(Level::Live);
        assert_eq!(dead.code, 503);
        assert!(dead.body.contains("probe-loop:tick") && dead.body.contains("has not ticked"), "{}", dead.body);
    }

    #[test]
    fn expired_allow_entries_become_findings() {
        let d = tempfile::tempdir().unwrap();
        let mut a = agent(d.path(), "");
        a.allow = AllowList::parse("accepted:\n- {component: node, check: x, reason: r, owner: o, review: '2020-01-01'}\n").unwrap();
        a.pass(Cost::Cheap);
        let st = a.state.lock().unwrap();
        assert!(st.checks.keys().any(|k| k.starts_with("hlth:allow:")), "{:?}", st.checks.keys());
        assert_eq!(st.answer().status, Status::Warn);
    }

    #[test]
    fn providers_are_probed_held_kept_in_the_ledger_and_answered_per_scope() {
        let d = tempfile::tempdir().unwrap();
        let dead = crate::testnet::dead_port();
        let a = agent(d.path(), &format!("providers: {{catalogue: /nonexistent/c.yaml, moni: {{off: true}}, list: [{{id: sap/PRD, class: erp, url: 'http://{dead}'}}]}}\nprobes: [{{kind: port, component: pg, target: '{dead}', check: port}}]\n"));
        let n = a.pass(Cost::Request);
        assert!(n.iter().any(|x| x.event == "hlth.provider.check.fail"), "the first observation of a fail raises: {n:?}");
        a.pass(Cost::Cheap);
        let st = a.state.lock().unwrap().clone();
        assert_eq!(st.checks["sap/PRD/provider:reach"].1.status, Status::Fail);
        let ledger = crate::report::read(&a.roots.ledger_file());
        let reach = ledger.iter().find(|t| t.key == "sap/PRD/provider:reach").unwrap();
        assert_eq!((reach.scope, reach.group.as_str(), reach.to), (crate::providers::Scope::Provider, "erp", Status::Fail));
        let pg = ledger.iter().find(|t| t.key == "pg:port").unwrap();
        assert_eq!((pg.scope, pg.group.as_str()), (crate::providers::Scope::Ao, "other"));
        // the model per scope
        let t = Thresholds::default();
        let (code, ao) = respond("/health/model?scope=ao", &st, &t, "r", Utc::now());
        assert_eq!((code, ao["scope"].as_str()), (503, Some("ao")));
        assert!(ao["checks"].as_object().unwrap().keys().all(|k| !k.contains("provider:")), "{}", ao["checks"]);
        assert!(ao.get("provider").is_none());
        let (_, pr) = respond("/health/model?scope=provider", &st, &t, "r", Utc::now());
        assert_eq!(pr["provider"]["children"][0]["name"], "erp");
        assert_eq!(pr["provider"]["reason"], "sap/PRD/provider:reach");
        assert!(pr.get("rollup").is_none());
        let (_, all) = respond("/health/model", &st, &t, "r", Utc::now());
        assert_eq!((all["scope"].as_str(), all["scopes"]["provider"].as_str(), all["scopes"]["ao"].as_str()), (Some("all"), Some("fail"), Some("fail")));
        // the report per scope; it counts the hour as down only when an agent looked in it
        let unseen = respond("/health/report?scope=provider&period=1d", &st, &t, "r", Utc::now() + chrono::Duration::hours(1)).1;
        assert!(unseen["provider"]["total"]["down_s"].as_i64().unwrap() < 60, "{unseen}");
        crate::report::watch(&a.roots.ledger_file(), Utc::now() + chrono::Duration::hours(1), chrono::Duration::hours(2)).unwrap();
        let (rc, rep) = respond("/health/report?scope=provider&period=1d", &st, &t, "r", Utc::now() + chrono::Duration::hours(1));
        assert_eq!(rc, 200);
        assert_eq!(rep["provider"]["total"]["failures"], 1, "a first observation that fails is a failure");
        assert!(rep["provider"]["total"]["down_s"].as_i64().unwrap() > 3000);
        assert!(rep.get("ao").is_none());
        // negative: a scope or a period nobody knows
        assert_eq!(respond("/health/model?scope=estate", &st, &t, "r", Utc::now()).0, 400);
        assert_eq!(respond("/health/report?period=7y", &st, &t, "r", Utc::now()).0, 400);
    }

    #[test]
    fn a_node_not_named_leaves_the_providers_to_the_named_one() {
        let d = tempfile::tempdir().unwrap();
        let a = agent(d.path(), "providers: {node: ao02, moni: {off: true}, list: [{id: x/y, url: '127.0.0.1:9'}]}\n");
        a.pass(Cost::Request);
        assert!(a.state.lock().unwrap().checks.keys().all(|k| !k.contains("provider")));
        assert_eq!(query("/health/model?scope=ao&x=1", "scope").as_deref(), Some("ao"));
        assert_eq!(query("/health/model", "scope"), None);
    }
}
