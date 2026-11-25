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
    /// the last loop tick (live)
    pub tick: Option<DateTime<Utc>>,
    /// the roll-up model (derived at the start; not kept)
    #[serde(skip)]
    pub model: Option<crate::model::Model>,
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
            if let Some(c) = &cfg.ceph {
                out.extend(adapters::ceph(c, t));
            }
            if let Some(d) = &cfg.daos {
                out.extend(adapters::daos(d, t));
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
            for p in cfg.probes.iter().filter(|p| p.kind != "request") {
                out.push(plain(p, &p.target, t));
            }
        }
        Cost::Request => {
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
        fresh.extend(remote_probes(&self.cfg, &self.t, cost));
        if cost == Cost::Cheap {
            // polled without the lock: a slow peer never blocks the answers
            let (mut peers, started) = {
                let st = self.state.lock().unwrap();
                (st.peers.clone(), st.started.unwrap_or(now))
            };
            let checks = poll_peers(&self.cfg, &self.t, &mut peers, started, now);
            self.state.lock().unwrap().peers = peers;
            fresh.extend(checks);
        }
        let node = self.cfg.node_name();
        for c in fresh.iter_mut() {
            c.node = node.clone();
            c.time = now;
        }
        let mut st = self.state.lock().unwrap();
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
                notices.extend(events::notices(&c, &node, ch));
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
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    match path {
        "/health/live" | "/healthz" => {
            // live: the loop ticked within three cheap intervals
            let stale = st.tick.is_none_or(|k| (now - k).num_seconds() > 3 * t.interval_cheap_s as i64);
            let s = if stale && st.tick.is_some() { Status::Fail } else { Status::Pass };
            let mut v = serde_json::json!({"status": s.word(), "serviceId": format!("hlth@{}", st.node), "releaseId": release});
            if stale && st.tick.is_some() {
                v["output"] = serde_json::json!("the probe loop has not ticked for three intervals");
            }
            (s.http_code(), v)
        }
        "/health/ready" => {
            let ready = st.last_run.contains_key(&Cost::Cheap);
            let s = if ready { Status::Pass } else { Status::Fail };
            let mut v = serde_json::json!({"status": s.word(), "serviceId": format!("hlth@{}", st.node), "releaseId": release});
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
        "/health/model" => {
            let a = st.merged();
            let m = st.model.clone().unwrap_or_default();
            let r = crate::model::rollup(&m, &a.checks);
            (r.estate.status.http_code(), serde_json::json!({"status": r.estate.status.word(), "serviceId": "hlth@estate", "releaseId": release, "rollup": r, "model": m, "checks": a.to_health_json(release)["checks"]}))
        }
        _ => (404, serde_json::json!({"status": "fail", "output": format!("no such path: {path} — /health, /health/live, /health/ready, /health/merged, /health/model")})),
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Bad Request",
    }
}

fn handle(mut s: TcpStream, state: &Arc<Mutex<State>>, t: &Thresholds, release: &str) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 4096];
    let n = s.read(&mut buf).unwrap_or(0);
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
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let a = agent(d.path(), &format!("probes: [{{kind: port, component: pg, target: '{addr}', check: port}}]\n"));
        assert!(a.pass(Cost::Cheap).is_empty(), "the first pass observation raises nothing");
        assert_eq!(a.state.lock().unwrap().checks["pg:port"].1.status, Status::Pass);
        drop(l);
        // one failure is held …
        assert!(a.pass(Cost::Cheap).is_empty());
        let st = a.state.lock().unwrap().clone();
        assert_eq!(st.checks["pg:port"].1.status, Status::Pass);
        assert_eq!(st.checks["pg:port"].1.measured, Some(Status::Fail));
        // … the second publishes and raises
        let n = a.pass(Cost::Cheap);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].event, "hlth.check.fail");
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
        assert_eq!(raised.len(), 1, "the recovery after three runs");
        assert!(raised[0].resolve);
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
        assert!(st.peers["ao02"].last_ok.is_some());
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
}
