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

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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
        Answer::of("hlth@estate", self.tick.unwrap_or_else(Utc::now), by.into_values().collect())
    }
}

/// ONE CLASS'S PROBES (no hold, no events): what `aoex hlth check` runs and
/// what the agent feeds into its hold.
pub fn probe_class(cost: Cost, cfg: &Config, t: &Thresholds, roots: &Roots, secrets_before: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    match cost {
        Cost::Cheap => {
            out.extend(adapters::node(&cfg.node_adapter, t));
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
            for p in cfg.probes.iter().filter(|p| p.kind != "request") {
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
            for p in cfg.probes.iter().filter(|p| p.kind == "request") {
                out.push(plain(p, &p.target, t));
            }
            if cfg.journeys.login.enabled {
                out.push(crate::journey::login(&cfg.journeys.login, &roots.home));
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
        }
    }
    out
}

/// A plain probe of the configuration (port, unit, request).
pub fn plain(p: &crate::config::PlainProbe, target: &str, t: &Thresholds) -> Check {
    let name = if p.check.is_empty() { format!("{}:{}", p.kind, target) } else { p.check.clone() };
    let limit = Duration::from_secs(t.probe_timeout_s);
    match p.kind.as_str() {
        "port" => probes::port(&p.component, &name, target, limit),
        "unit" => probes::unit(&p.component, &name, target, t),
        _ => probes::request(&p.component, &name, target, "", limit),
    }
}

/// The remote plain probes against every peer (`{node}` in the target).
pub fn remote_probes(cfg: &Config, t: &Thresholds, cost: Cost) -> Vec<Check> {
    let mut out = Vec::new();
    for (peer, _) in cfg.peer_list() {
        for p in cfg.probes.iter().filter(|p| p.remote && p.kind != "unit" && ((p.kind == "request") == (cost == Cost::Request))) {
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
                seen.last_ok = Some(now);
                seen.error.clear();
                seen.answer = Some(a);
            }
            None => seen.error = h.error.unwrap_or_else(|| format!("HTTP {}", h.code.unwrap_or(0))),
        }
        out.push(peer_check(&peer, seen, started, now, t));
    }
    out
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
        if let Err(e) = crate::report::compact(&roots.ledger_file(), crate::report::KEEP_DAYS, Utc::now()) {
            eprintln!("hlth: the ledger was not compacted — {e}");
        }
        Agent { roots, cfg, t, allow, state: Arc::new(Mutex::new(st)), release: release.into(), notify: true }
    }

    /// The classes due now.
    pub fn due(&self, now: DateTime<Utc>) -> Vec<Cost> {
        let st = self.state.lock().unwrap();
        [Cost::Cheap, Cost::Request, Cost::Hourly]
            .into_iter()
            .filter(|c| st.last_run.get(c).is_none_or(|l| (now - *l).num_seconds() >= c.interval(&self.t) as i64))
            .collect()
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
            self.state.lock().unwrap().peers = peers;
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
        // a check of this class no longer reported recovers like any other
        let keys: Vec<String> = fresh.iter().map(Check::key).collect();
        let gone: Vec<Check> = st
            .checks
            .iter()
            .filter(|(k, (c0, _))| *c0 == cost && !keys.contains(k) && !k.contains("hlth:allow:"))
            .map(|(_, (_, c))| {
                let mut c = c.clone();
                c.status = Status::Pass;
                c.output = format!("no longer reported ({})", c.output);
                c.time = now;
                c
            })
            .collect();
        let mut notices = Vec::new();
        let mut keep: Vec<Check> = Vec::new();
        for mut c in fresh.into_iter().chain(gone) {
            let k = c.key();
            let measured = c.status;
            let mut h = st.held.get(&k).cloned();
            if let Some(ch) = hold::step(&mut h, measured, now, self.t.hold_fail, self.t.hold_recover) {
                let (scope, group, prov) = st.group_of(&c);
                notices.extend(events::notices(&c, &node, ch, prov.as_ref()));
                if !(ch.from.is_none() && ch.to == Status::Pass) {
                    ledger.push(crate::report::Transition { at: now, scope, key: k.clone(), group, from: ch.from, to: ch.to });
                }
            }
            let h = h.expect("the hold has a state after a step");
            c.status = h.status;
            c.since = Some(h.since);
            if measured != h.status {
                c.measured = Some(measured);
            }
            let vanished = c.output.starts_with("no longer reported") && h.status == Status::Pass;
            if vanished {
                st.held.remove(&k);
                st.checks.remove(&k);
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
        notices
    }

    /// Every class once (`serve --once`, the install's first look).
    pub fn once(&self) -> Answer {
        for c in [Cost::Cheap, Cost::Request, Cost::Hourly] {
            let n = self.pass(c);
            if self.notify {
                n.iter().for_each(events::raise);
            }
        }
        self.state.lock().unwrap().answer()
    }

    /// THE LOOP (never returns): due classes run, their events raised on a
    /// thread of their own (a slow notifier never delays a probe).
    pub fn run_forever(&self) {
        loop {
            let now = Utc::now();
            for c in self.due(now) {
                let n = self.pass(c);
                if self.notify && !n.is_empty() {
                    std::thread::spawn(move || n.iter().for_each(events::raise));
                }
            }
            self.state.lock().unwrap().tick = Some(Utc::now());
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

// ── the HTTP answers ──────────────────────────────────────────────────

/// (code, body) of a GET `path` against the state.
pub fn respond(path: &str, st: &State, t: &Thresholds, release: &str, now: DateTime<Utc>) -> (u16, serde_json::Value) {
    let full = path;
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    match path {
        "/health/live" | "/healthz" => {
            // live: the loop ticked within three cheap intervals
            let stale = st.tick.is_none_or(|k| (now - k).num_seconds() > 3 * t.interval_cheap_s as i64);
            let s = if stale && st.tick.is_some() { Status::Fail } else { Status::Pass };
            let mut v = serde_json::json!({"status": s.as_str(), "serviceId": format!("hlth@{}", st.node), "releaseId": release});
            if stale && st.tick.is_some() {
                v["output"] = serde_json::json!("the probe loop has not ticked for three intervals");
            }
            (s.http_code(), v)
        }
        "/health/ready" => {
            let ready = st.last_run.contains_key(&Cost::Cheap);
            let s = if ready { Status::Pass } else { Status::Fail };
            let mut v = serde_json::json!({"status": s.as_str(), "serviceId": format!("hlth@{}", st.node), "releaseId": release});
            if !ready {
                v["output"] = serde_json::json!("warming up: the first pass has not completed");
            }
            (s.http_code(), v)
        }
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
            (200, report_answer(&ledger, scope, now - period, now))
        }
        _ => (404, serde_json::json!({"status": "fail", "output": format!("no such path: {path} — /health, /health/live, /health/ready, /health/merged, /health/check, /health/model, /health/report")})),
    }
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
pub fn report_answer(ledger: &[crate::report::Transition], scope: Option<crate::providers::Scope>, from: DateTime<Utc>, to: DateTime<Utc>) -> serde_json::Value {
    use crate::providers::Scope;
    let scopes: Vec<Scope> = scope.map(|s| vec![s]).unwrap_or_else(|| vec![Scope::Ao, Scope::Provider]);
    let mut out = serde_json::json!({"from": from.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "to": to.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "scope": scope.map(|s| s.word()).unwrap_or("all")});
    for s in scopes {
        out[s.word()] = serde_json::to_value(crate::report::report(ledger, s, from, to)).unwrap_or_default();
    }
    out
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Bad Request",
    }
}

fn handle(mut s: TcpStream, state: &Arc<Mutex<State>>, t: &Thresholds, release: &str) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 4096];
    // an interrupted read (a signal reached this thread) is read again
    let n = loop {
        match s.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => break r.unwrap_or(0),
        }
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut first = req.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or("/"));
    let (code, body) = if method != "GET" && method != "HEAD" {
        (405, serde_json::json!({"status": "fail", "output": "GET only — the agent's answers are read-only"}))
    } else {
        let st = state.lock().unwrap();
        respond(path, &st, t, release, Utc::now())
    };
    let body = serde_json::to_string_pretty(&body).unwrap_or_default();
    let head = format!("HTTP/1.1 {code} {}\r\nContent-Type: {MEDIA_TYPE}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reason(code), body.len());
    let _ = s.write_all(head.as_bytes());
    if method != "HEAD" {
        let _ = s.write_all(body.as_bytes());
    }
}

/// Serve the answers on `listener` (a thread per connection).
pub fn serve_http(listener: TcpListener, state: Arc<Mutex<State>>, t: Thresholds, release: String) {
    for s in listener.incoming().flatten() {
        let (st, t, r) = (state.clone(), t.clone(), release.clone());
        std::thread::spawn(move || handle(s, &st, &t, &r));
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
        assert_eq!(respond("/health/ready", &st, &t, "r", now).0, 503, "warming up");
        assert_eq!(respond("/health/live", &st, &t, "r", now).0, 200);
        st.last_run.insert(Cost::Cheap, now);
        st.tick = Some(now);
        st.checks.insert("node:disk:/".into(), (Cost::Cheap, Check::new("node", "disk:/", Status::Fail, "disk", "/").output("5 % free")));
        assert_eq!(respond("/health/ready", &st, &t, "r", now).0, 200);
        let (code, body) = respond("/health", &st, &t, "r", now);
        assert_eq!((code, body["status"].as_str()), (503, Some("fail")));
        assert!(body["output"].as_str().unwrap().contains("node:disk:/"));
        assert_eq!(respond("/healthz", &st, &t, "r", now).0, 200);
        assert_eq!(respond("/nope", &st, &t, "r", now).0, 404);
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
        // negative: a loop that stopped ticking is not live
        st.tick = Some(now - chrono::Duration::seconds(1000));
        assert_eq!(respond("/health/live", &st, &t, "r", now).0, 503);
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
        // the report per scope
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
