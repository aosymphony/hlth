//! FOREMAN / KATELLO PROVIDER HEALTH — ATIX orcharhino, Red Hat Satellite
//! and Foreman with Katello answer one API, so one adapter reads them; the
//! product is the connection's `flavour`, data, not code.
//!
//! A provider of connection type `katello` (prvd; `foreman`, `orcharhino`
//! and `satellite` are taken as the same) gets, besides provider health's
//! `reach`, `tls` and `login`, the product's own health — read-only, with a
//! read-only account, every answer read once per round:
//!
//! | check | request | what is read (the field's source: [`SOURCES`]) |
//! |---|---|---|
//! | `status` | `GET /api/status` | `result`, `version` |
//! | `ping:<service>` | `GET /api/ping` | `foreman.database.active`, `foreman.cache.servers[].status`, `katello.services.<name>.status` (`ok` · `FAIL`), `message` |
//! | `pulp:workers` · `pulp:content-apps` · `pulp:database` · `pulp:redis` · `pulp:storage` | `GET /pulp/api/v3/status/` | `online_workers`, `online_content_apps`, `database_connection.connected`, `redis_connection.connected`, `storage.{total,free}` |
//! | `candlepin` | `GET /rhsm/status` (Katello's RHSM proxy of Candlepin's `GET /candlepin/status`) | `result`, `mode`, `modeReason`, `version` |
//! | `tasks:paused` · `tasks:long-running` · `tasks:errors` · `tasks:content-errors` | `GET /foreman_tasks/api/tasks?search=…` | `state`, `result`, `label`, `started_at`, `ended_at` |
//! | `manifest:<org>` | `GET /katello/api/organizations`, `…/:id/subscriptions` | `end_date` of the manifest's subscriptions (`upstream_pool_id`) |
//! | `proxies` | `GET /api/smart_proxies` | `name`, `url`, `features[].name` |
//! | `proxy:<name>:reach` · `:tls` · `:features` | the proxy's URL (TCP and TLS handshake) | the certificate's `notAfter` |
//! | `proxy:<name>:sync` | `GET /katello/api/capsules/:id/content/sync` | `last_sync_time`, `active_sync_tasks`, `last_failed_sync_tasks` |
//!
//! The roll-up below the provider: the server's checks and, under it, one
//! node per smart proxy (capsule) — a proxy's worst check carries its
//! reason up to the server and from there to "orcharhino <name>"
//! ([`parts`]). Nothing here writes: every call is a GET.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;

use super::{ck, decide, login_call, rank, read_secret, Instance, Node, COMPONENT};
use crate::check::Check;
use crate::config::Thresholds;
use crate::exec;
use crate::probes;
use crate::status::{self, Status};

/// The connection type prvd defines for these products, and the types taken as it.
pub const TYPE: &str = "katello";
pub const ALSO: &[&str] = &["foreman", "orcharhino", "satellite"];

/// Where each field read comes from: LIVE = seen in a Foreman 5.0.1 +
/// Katello 5.0.1 lab's answers (fixtures `live/`), else the published
/// contract or the product's source.
pub const SOURCES: &[(&str, &str)] = &[
    ("/api/status", "LIVE Foreman 5.0.1: result, status, version, api_version (Foreman HomeController#status)"),
    ("/api/ping", "LIVE Foreman 5.0.1 + Katello 5.0.1: everything under `results` — foreman.database.{active,duration_ms}, foreman.cache.servers[].status, katello.services.<name>.{status,duration_ms,message} (Katello 4.14 apidoc ping.html; unauthenticated); the FAIL word from Katello app/services/katello/ping.rb (not seen live: the lab was well)"),
    ("/pulp/api/v3/status/", "LIVE pulpcore 3.105: online_workers, online_content_apps, database_connection.connected, redis_connection.connected, storage.{total,used,free} (pulpcore StatusSerializer)"),
    ("/rhsm/status", "LIVE Katello 5.0.1's RHSM proxy of Candlepin's GET /status: result, mode, modeReason, version, release (Candlepin StatusDTO)"),
    ("/foreman_tasks/api/tasks", "LIVE foreman-tasks (Foreman 5.0.1): search `state = …`, `result = …`; subtotal; results[].id, label, state, result, started_at, ended_at (`… UTC`), humanized.errors"),
    ("/katello/api/organizations", "LIVE Katello 5.0.1: results[].id, name, label"),
    ("/katello/api/organizations/:id/subscriptions", "LIVE Katello 5.0.1: results[].end_date, upstream_pool_id (null for a custom product), upstream, name; manifest_history `[]` without a manifest — the manifest's own expiry is the earliest end_date of the upstream subscriptions (a manifest-expiry field is not in the API)"),
    ("/api/smart_proxies", "LIVE Foreman 5.0.1: results[].id, name, url, features[].name (Pulpcore, Logs …), download_policy, lifecycle_environments"),
    ("/katello/api/capsules/:id/content/sync", "Katello 4.14 apidoc capsule_content.html: last_sync_time, active_sync_tasks, last_failed_sync_tasks; LIVE Katello 5.0.1: a proxy that does not mirror answers 500 `…Pulpcore feature with mirror=true.` (not applicable); a mirroring capsule's answer not seen live"),
];

/// The labels of the content tasks (`tasks:content-errors`).
pub const CONTENT_TASKS: &[&str] = &[
    "Actions::Katello::Repository::Sync",
    "Actions::Katello::ContentView::Publish",
    "Actions::Katello::ContentView::Promote",
    "Actions::Katello::ContentViewVersion::IncrementalUpdate",
    "Actions::Katello::CapsuleContent::Sync",
];

pub fn is_type(ctype: &str) -> bool {
    ctype == TYPE || ALSO.contains(&ctype)
}

/// An instance this adapter answers for.
pub fn applies(i: &Instance) -> bool {
    is_type(i.id.split('/').next().unwrap_or("")) || i.provider == TYPE
}

/// The product's name for a flavour (the connection's `flavour`; empty =
/// the connection type).
pub fn product_title(flavour: &str) -> &'static str {
    match flavour.trim().to_ascii_lowercase().as_str() {
        "orcharhino" => "orcharhino",
        "satellite" => "Red Hat Satellite",
        _ => "Foreman",
    }
}

// ── the reading of answers ───────────────────────────────────────────

/// What a request answered: the JSON, or why not (no answer, an HTTP
/// error, no JSON).
pub fn json_of(h: &exec::Http) -> Result<Value, String> {
    match (h.code, &h.error) {
        (None, e) => Err(e.clone().unwrap_or_else(|| "no answer".into())),
        (Some(c), _) if !(200..300).contains(&c) => Err(format!("HTTP {c}")),
        _ => serde_json::from_str(&h.body).map_err(|e| format!("not JSON: {e}")),
    }
}

/// Foreman's times: `2026-11-25 10:00:00 UTC`, RFC 3339.
pub fn time_of(v: &Value) -> Option<DateTime<Utc>> {
    let s = v.as_str()?.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    let s2 = s.trim_end_matches(" UTC");
    for f in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s2, f) {
            return Some(n.and_utc());
        }
    }
    DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S %z").ok().map(|t| t.with_timezone(&Utc))
}

fn records(v: &Value) -> Vec<Value> {
    v.get("results").and_then(Value::as_array).cloned().or_else(|| v.as_array().cloned()).unwrap_or_default()
}

/// The count of a Foreman collection: `subtotal` (the search's), else the rows.
fn count_of(v: &Value) -> u64 {
    v.get("subtotal").and_then(Value::as_u64).unwrap_or_else(|| records(v).len() as u64)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn unread(i: &Instance, check: &str, target: &str, why: &str) -> Check {
    // an answer AO cannot read is no pass; the product may still be well
    ck(i, check, Status::Warn, "request", target).output(format!("{}: {target} does not answer — {why}", i.id))
}

// ── the status functions (each with its negative tests) ──────────────

/// STATUS: `/api/status` says `result: ok`.
pub fn status_check(i: &Instance, h: &exec::Http) -> Check {
    match json_of(h) {
        Ok(v) if s(&v, "result") == "ok" => {
            let ver = s(&v, "version");
            ck(i, "status", Status::Pass, "request", "/api/status").output(format!("{}: Foreman {ver} answers ok", i.id)).detail(format!("version {ver}"))
        }
        Ok(v) => ck(i, "status", Status::Fail, "request", "/api/status").output(format!("{}: /api/status says `{}`", i.id, s(&v, "result"))),
        Err(e) => ck(i, "status", Status::Fail, "request", "/api/status").output(format!("{}: /api/status does not answer — {e}", i.id)),
    }
}

/// One ping word → a status: `ok` pass, `FAIL` fail, anything else warn.
pub fn ping_word(w: &str) -> Status {
    match w.trim().to_ascii_lowercase().as_str() {
        "ok" => Status::Pass,
        "fail" | "failed" | "error" => Status::Fail,
        _ => Status::Warn,
    }
}

/// PING: Foreman's database and cache, every Katello service the answer
/// names (candlepin, candlepin_auth, candlepin_events, foreman_tasks,
/// katello_events, katello_agent where present, pulp3, pulp3_content) —
/// one check each; an answer without them is one check that says so.
pub fn ping_checks(i: &Instance, h: &exec::Http) -> Vec<Check> {
    let v = match json_of(h) {
        // Foreman's /api/ping answers under `results` (live: Foreman 5.0.1)
        Ok(v) => v.get("results").cloned().filter(Value::is_object).unwrap_or(v),
        Err(e) => return vec![unread(i, "ping", "/api/ping", &e)],
    };
    let mut out = Vec::new();
    if let Some(db) = v.pointer("/foreman/database") {
        let ok = db.get("active").and_then(Value::as_bool) == Some(true);
        out.push(ck(i, "ping:database", if ok { Status::Pass } else { Status::Fail }, "request", "/api/ping").output(format!("{}: Foreman's database {}", i.id, if ok { "is active" } else { "is not active" })));
    }
    if let Some(servers) = v.pointer("/foreman/cache/servers").and_then(Value::as_array) {
        let bad: Vec<String> = servers.iter().filter(|x| ping_word(s(x, "status")) != Status::Pass).map(|x| s(x, "status").to_string()).collect();
        let st = if bad.is_empty() { Status::Pass } else { Status::Warn };
        out.push(ck(i, "ping:cache", st, "request", "/api/ping").output(format!("{}: Foreman's cache — {} of {} servers ok", i.id, servers.len() - bad.len(), servers.len())));
    }
    let services = v.pointer("/katello/services").or_else(|| v.get("services")).and_then(Value::as_object);
    if let Some(sv) = services {
        for (name, x) in sv {
            let word = s(x, "status");
            // an empty object: the service is named, its state not given (Katello
            // leaves the event daemons so when it has nothing to say) = warn
            let st = if word.is_empty() { Status::Warn } else { ping_word(word) };
            let msg = s(x, "message");
            let mut c = ck(i, &format!("ping:{name}"), st, "request", "/api/ping").output(format!(
                "{}: {name} {}{}",
                i.id,
                if word.is_empty() { "states nothing" } else { word },
                if msg.is_empty() { String::new() } else { format!(" — {msg}") }
            ));
            if let Some(ms) = x.get("duration_ms").and_then(|d| d.as_str().and_then(|t| t.parse::<u64>().ok()).or(d.as_u64())) {
                c = c.value(ms, "ms");
            }
            out.push(c);
        }
    }
    if out.is_empty() {
        out.push(ck(i, "ping", Status::Warn, "request", "/api/ping").output(format!("{}: /api/ping names neither Foreman's database nor a Katello service", i.id)));
    }
    out
}

/// PULP: the workers and content apps online, its database and Redis
/// connected, the storage free (the disk thresholds).
pub fn pulp_checks(i: &Instance, prefix: &str, h: &exec::Http, t: &Thresholds) -> Vec<Check> {
    let target = "/pulp/api/v3/status/";
    let v = match json_of(h) {
        Ok(v) => v,
        Err(e) => return vec![unread(i, &format!("{prefix}pulp"), target, &e)],
    };
    let mut out = Vec::new();
    let n = |k: &str| v.get(k).and_then(Value::as_array).map(|a| a.len());
    for (key, field, what) in [("workers", "online_workers", "workers"), ("content-apps", "online_content_apps", "content apps")] {
        match n(field) {
            Some(0) => out.push(ck(i, &format!("{prefix}pulp:{key}"), Status::Fail, "request", target).value(0u64, what).output(format!("{}: Pulp has no {what} online", i.id))),
            Some(k) => out.push(ck(i, &format!("{prefix}pulp:{key}"), Status::Pass, "request", target).value(k as u64, what).output(format!("{}: Pulp has {k} {what} online", i.id))),
            None => out.push(ck(i, &format!("{prefix}pulp:{key}"), Status::Warn, "request", target).output(format!("{}: Pulp's status names no {field}", i.id))),
        }
    }
    for (key, field, required) in [("database", "database_connection", true), ("redis", "redis_connection", false)] {
        match v.get(field).and_then(|c| c.get("connected")).and_then(Value::as_bool) {
            Some(true) => out.push(ck(i, &format!("{prefix}pulp:{key}"), Status::Pass, "request", target).output(format!("{}: Pulp's {key} is connected", i.id))),
            Some(false) => out.push(ck(i, &format!("{prefix}pulp:{key}"), if required { Status::Fail } else { Status::Warn }, "request", target).output(format!("{}: Pulp's {key} is not connected", i.id))),
            None if required => out.push(ck(i, &format!("{prefix}pulp:{key}"), Status::Warn, "request", target).output(format!("{}: Pulp's status names no {field}", i.id))),
            None => {}
        }
    }
    if let (Some(total), Some(free)) = (v.pointer("/storage/total").and_then(Value::as_f64), v.pointer("/storage/free").and_then(Value::as_f64)) {
        if total > 0.0 {
            let pct = free / total * 100.0;
            let st = status::disk(pct, t.disk_warn_pct, t.disk_fail_pct);
            out.push(ck(i, &format!("{prefix}pulp:storage"), st, "request", target).value((pct * 10.0).round() / 10.0, "% free").output(format!("{}: Pulp's storage {:.1}% free ({:.0} GiB)", i.id, pct, free / 1073741824.0)));
        }
    }
    out
}

/// CANDLEPIN: `result: true` and the mode `NORMAL` (SUSPEND = fail).
pub fn candlepin_check(i: &Instance, target: &str, h: &exec::Http) -> Check {
    match json_of(h) {
        Ok(v) => {
            let result = v.get("result").and_then(Value::as_bool);
            let mode = s(&v, "mode");
            let reason = s(&v, "modeReason");
            let (st, o) = match (result, mode) {
                (Some(true), "NORMAL" | "") => (Status::Pass, format!("Candlepin {} answers, mode NORMAL", s(&v, "version"))),
                (Some(true), m) => (Status::Fail, format!("Candlepin is in mode {m}{}", if reason.is_empty() { String::new() } else { format!(" — {reason}") })),
                (_, m) => (Status::Fail, format!("Candlepin's status result is not true (mode {m})")),
            };
            ck(i, "candlepin", st, "request", target).output(format!("{}: {o}", i.id))
        }
        Err(e) => ck(i, "candlepin", Status::Fail, "request", target).output(format!("{}: Candlepin does not answer at {target} — {e}", i.id)),
    }
}

/// TASKS PAUSED: none pass, one warn, `fm_task_paused_fail` fail.
pub fn tasks_paused_check(i: &Instance, h: &exec::Http, t: &Thresholds) -> Check {
    let target = "/foreman_tasks/api/tasks?search=state = paused";
    match json_of(h) {
        Ok(v) => {
            let n = count_of(&v);
            let st = if n == 0 { Status::Pass } else if n >= t.fm_task_paused_fail { Status::Fail } else { Status::Warn };
            let names: Vec<String> = records(&v).iter().take(3).map(|r| format!("{} ({})", s(r, "label"), s(r, "id"))).collect();
            ck(i, "tasks:paused", st, "request", target).value(n, "tasks").output(format!("{}: {n} paused tasks{}", i.id, if names.is_empty() { String::new() } else { format!(" — {}", names.join(", ")) }))
        }
        Err(e) => unread(i, "tasks:paused", target, &e),
    }
}

/// TASKS LONG RUNNING: a running task started more than
/// `fm_task_running_warn_h` hours ago = warn.
pub fn tasks_running_check(i: &Instance, h: &exec::Http, t: &Thresholds, now: DateTime<Utc>) -> Check {
    let target = "/foreman_tasks/api/tasks?search=state = running";
    match json_of(h) {
        Ok(v) => {
            let rows = records(&v);
            let limit = t.fm_task_running_warn_h * 3600.0;
            let long: Vec<(f64, String)> = rows
                .iter()
                .filter_map(|r| time_of(r.get("started_at")?).map(|st| ((now - st).num_seconds() as f64, format!("{} ({})", s(r, "label"), s(r, "id")))))
                .filter(|(age, _)| *age > limit)
                .collect();
            let st = if long.is_empty() { Status::Pass } else { Status::Warn };
            let oldest = long.iter().map(|(a, _)| *a).fold(0.0, f64::max) / 3600.0;
            let o = if long.is_empty() {
                format!("{}: {} running tasks, none longer than {} h", i.id, rows.len(), t.fm_task_running_warn_h)
            } else {
                format!("{}: {} tasks running longer than {} h (the oldest {:.1} h) — {}", i.id, long.len(), t.fm_task_running_warn_h, oldest, long.iter().take(3).map(|(_, n)| n.clone()).collect::<Vec<_>>().join(", "))
            };
            ck(i, "tasks:long-running", st, "request", target).value(long.len() as u64, "tasks").output(o)
        }
        Err(e) => unread(i, "tasks:long-running", target, &e),
    }
}

/// TASKS ENDED IN ERROR within 24 h: every label (`tasks:errors`, warn from
/// one — the operators look) and the content tasks, sync · publish ·
/// promote (`tasks:content-errors`, warn/fail by the thresholds).
pub fn tasks_error_checks(i: &Instance, h: &exec::Http, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let target = "/foreman_tasks/api/tasks?search=result = error";
    let v = match json_of(h) {
        Ok(v) => v,
        Err(e) => return vec![unread(i, "tasks:errors", target, &e)],
    };
    let day = records(&v)
        .into_iter()
        .filter(|r| r.get("ended_at").and_then(time_of).or_else(|| r.get("started_at").and_then(time_of)).is_some_and(|e| (now - e).num_seconds() <= 86400))
        .collect::<Vec<_>>();
    let content: Vec<&Value> = day.iter().filter(|r| CONTENT_TASKS.contains(&s(r, "label"))).collect();
    let n = day.len() as u64;
    let c = content.len() as u64;
    let st_all = if n == 0 { Status::Pass } else { Status::Warn };
    let st_c = if c >= t.fm_task_errors_fail { Status::Fail } else if c >= t.fm_task_errors_warn { Status::Warn } else { Status::Pass };
    let list = |rows: &[&Value]| rows.iter().take(3).map(|r| format!("{} ({})", s(r, "label"), s(r, "id"))).collect::<Vec<_>>().join(", ");
    let all: Vec<&Value> = day.iter().collect();
    vec![
        ck(i, "tasks:errors", st_all, "request", target).value(n, "tasks").output(format!("{}: {n} tasks ended in error in 24 h{}", i.id, if n == 0 { String::new() } else { format!(" — {}", list(&all)) })),
        ck(i, "tasks:content-errors", st_c, "request", target).value(c, "tasks").output(format!("{}: {c} sync/publish/promote tasks ended in error in 24 h{}", i.id, if c == 0 { String::new() } else { format!(" — {}", list(&content)) })),
    ]
}

/// MANIFEST of one organization: the earliest `end_date` of its manifest's
/// subscriptions (those with an `upstream_pool_id`) against the manifest
/// thresholds; none = no manifest imported (pass, said).
pub fn manifest_check(i: &Instance, org: &str, org_id: &str, h: &exec::Http, t: &Thresholds, now: DateTime<Utc>) -> Check {
    let name = format!("manifest:{org}");
    let target = format!("/katello/api/organizations/{org_id}/subscriptions");
    let v = match json_of(h) {
        Ok(v) => v,
        Err(e) => return unread(i, &name, &target, &e),
    };
    let rows = records(&v);
    let upstream: Vec<&Value> = rows.iter().filter(|r| r.get("upstream_pool_id").is_some_and(|u| !u.is_null() && u.as_str() != Some(""))).collect();
    let earliest = upstream.iter().filter_map(|r| r.get("end_date").and_then(time_of).map(|e| (e, s(r, "name").to_string()))).min_by_key(|(e, _)| *e);
    match earliest {
        // no manifest imported: nothing to expire, but nothing watched either —
        // warn, so an estate that relies on one sees it (the allow-list takes it)
        None => ck(i, &name, Status::Warn, "request", &target).output(format!("{}: organization {org} has no manifest imported (no subscription from upstream) — nothing to watch", i.id)),
        Some((end, sub)) => {
            let days = (end - now).num_seconds() as f64 / 86400.0;
            let st = status::certificate(days, t.fm_manifest_warn_days, t.fm_manifest_fail_days);
            ck(i, &name, st, "request", &target).value(days.floor() as i64, "days").output(format!("{}: organization {org}'s manifest — {sub} ends {} ({:.0} days)", i.id, end.format("%Y-%m-%d"), days.floor()))
        }
    }
}

/// One smart proxy of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Proxy {
    pub id: String,
    pub name: String,
    pub url: String,
    pub features: Vec<String>,
}

impl Proxy {
    /// A content proxy (a capsule): it serves Pulp content.
    pub fn content(&self) -> bool {
        self.features.iter().any(|f| matches!(f.to_ascii_lowercase().as_str(), "pulpcore" | "pulp" | "pulp3" | "container_gateway"))
    }
}

pub fn parse_proxies(v: &Value) -> Vec<Proxy> {
    records(v)
        .iter()
        .map(|r| Proxy {
            id: r.get("id").map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).unwrap_or_default(),
            name: s(r, "name").to_string(),
            url: s(r, "url").to_string(),
            features: r.get("features").and_then(Value::as_array).map(|a| a.iter().map(|f| f.as_str().map(String::from).unwrap_or_else(|| s(f, "name").to_string())).filter(|f| !f.is_empty()).collect()).unwrap_or_default(),
        })
        .collect()
}

/// PROXIES: the list read (fail: AO cannot see the proxies).
pub fn proxies_check(i: &Instance, h: &exec::Http) -> (Check, Vec<Proxy>) {
    match json_of(h) {
        Ok(v) => {
            let p = parse_proxies(&v);
            let c = ck(i, "proxies", Status::Pass, "request", "/api/smart_proxies").value(p.len() as u64, "proxies").output(format!("{}: {} smart proxies — {}", i.id, p.len(), p.iter().map(|x| x.name.clone()).collect::<Vec<_>>().join(", ")));
            (c, p)
        }
        Err(e) => (unread(i, "proxies", "/api/smart_proxies", &e), Vec::new()),
    }
}

/// The check name of a proxy's check: `proxy:<name>:<what>`.
pub fn proxy_check_name(p: &str, what: &str) -> String {
    format!("proxy:{p}:{what}")
}

/// PROXY FEATURES: a proxy without features serves nothing (warn).
pub fn proxy_features_check(i: &Instance, p: &Proxy) -> Check {
    let st = if p.features.is_empty() { Status::Warn } else { Status::Pass };
    ck(i, &proxy_check_name(&p.name, "features"), st, "request", "/api/smart_proxies").value(p.features.len() as u64, "features").output(format!("{}: proxy {} — {}", i.id, p.name, if p.features.is_empty() { "no features (refresh it in Foreman)".to_string() } else { p.features.join(", ") }))
}

/// Katello's refusal of the capsule sync call on a proxy that does not mirror.
pub fn not_a_mirror(body: &str) -> bool {
    body.contains("mirror=true")
}

/// PROXY SYNC (a capsule): a failed last sync = fail; the last sync older
/// than `fm_capsule_sync_warn_h` or never = warn; a sync running = pass.
pub fn proxy_sync_check(i: &Instance, p: &Proxy, h: &exec::Http, t: &Thresholds, now: DateTime<Utc>) -> Check {
    let name = proxy_check_name(&p.name, "sync");
    let target = format!("/katello/api/capsules/{}/content/sync", p.id);
    let v = match json_of(h) {
        Ok(v) => v,
        // the server's own proxy (and any proxy not mirroring content) refuses
        // the call: Katello answers 500 "…Pulpcore feature with mirror=true."
        // (live: Katello 5.0.1) — not applicable, not a failure
        Err(_) if not_a_mirror(&h.body) => {
            return ck(i, &name, Status::Pass, "request", &target).output(format!("{}: proxy {} does not mirror content (Pulpcore without mirror) — no capsule sync to check", i.id, p.name));
        }
        Err(e) => return unread(i, &name, &target, &e),
    };
    let failed = v.get("last_failed_sync_tasks").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    let active = v.get("active_sync_tasks").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    let last = v.get("last_sync_time").and_then(time_of);
    let age_h = last.map(|l| (now - l).num_seconds() as f64 / 3600.0);
    let (st, o) = if failed > 0 {
        (Status::Fail, format!("{failed} failed sync tasks since the last good one"))
    } else if active > 0 {
        (Status::Pass, format!("{active} sync tasks running"))
    } else {
        match age_h {
            None => (Status::Warn, "never synced".into()),
            Some(h) if h > t.fm_capsule_sync_warn_h => (Status::Warn, format!("last synced {:.0} h ago (more than {} h)", h, t.fm_capsule_sync_warn_h)),
            Some(h) => (Status::Pass, format!("last synced {:.1} h ago", h)),
        }
    };
    let mut c = ck(i, &name, st, "request", &target).output(format!("{}: capsule {} — {o}", i.id, p.name));
    if let Some(h) = age_h {
        c = c.value((h * 10.0).round() / 10.0, "h");
    }
    c
}

// ── the transport: live, or recorded answers ─────────────────────────

/// What the adapter asks: a GET of a path on the server, a GET of a full
/// URL (a proxy's), a TCP handshake, a certificate's end date.
pub trait Api {
    fn get(&self, path: &str) -> exec::Http;
    fn reach(&self, hostport: &str) -> Result<Duration, String>;
    /// (`notAfter=…` text, verify code) of the endpoint's certificate, or why not
    fn cert(&self, hostport: &str) -> Result<(String, Option<i64>), String>;
}

/// THE LIVE API: curl with the read-only credential and the connection's
/// CA on stdin (never on argv, never logged).
pub struct Live {
    pub base: String,
    pub curl_config: String,
    pub ca_file: String,
    pub limit: Duration,
}

impl Api for Live {
    fn get(&self, path: &str) -> exec::Http {
        let url = if path.starts_with("https://") || path.starts_with("http://") { path.to_string() } else { format!("{}{path}", self.base) };
        exec::get(&url, self.limit, Some(&self.curl_config))
    }
    fn reach(&self, hostport: &str) -> Result<Duration, String> {
        exec::connect(hostport, self.limit)
    }
    fn cert(&self, hostport: &str) -> Result<(String, Option<i64>), String> {
        let host = hostport.rsplit_once(':').map(|(h, _)| h).unwrap_or(hostport);
        let mut a = exec::argv(&["openssl", "s_client", "-connect", hostport, "-servername", host]);
        if !self.ca_file.is_empty() {
            a.extend(exec::argv(&["-CAfile", &self.ca_file]));
        }
        let o = exec::run(&a, Some(b""), self.limit);
        let verify = probes::parse_verify(&o.stdout);
        let x = exec::run(&exec::argv(&["openssl", "x509", "-noout", "-enddate"]), Some(o.stdout.as_bytes()), self.limit);
        if x.ok() {
            Ok((x.stdout, verify))
        } else {
            Err(if o.ok() { x.why() } else { o.why() })
        }
    }
}

/// THE RECORDED API: answers by request key ([`key_of`]) — the fixtures.
pub struct Recorded {
    pub answers: BTreeMap<String, String>,
    /// hostports that answer the handshake
    pub reachable: Vec<String>,
    /// hostport → `notAfter=…`
    pub certs: BTreeMap<String, String>,
}

/// The key of a request among the recorded answers: the path without the
/// query, `/` → `-`, trimmed (`/api/status` → `api-status`); a proxy's
/// URL → `<host>-<path key>`; a search names its state or result
/// (`tasks-paused`, `tasks-running`, `tasks-error`).
pub fn key_of(path: &str) -> String {
    let (host, rest) = match path.split_once("://") {
        Some((_, r)) => {
            let (h, p) = r.split_once('/').unwrap_or((r, ""));
            (Some(h.split(':').next().unwrap_or(h).to_string()), format!("/{p}"))
        }
        None => (None, path.to_string()),
    };
    let (p, q) = rest.split_once('?').unwrap_or((&rest, ""));
    let mut k = p.trim_matches('/').replace('/', "-");
    if p.starts_with("/foreman_tasks/api/tasks") {
        let q = q.replace("%20", " ").replace('+', " ").replace("%3D", "=");
        for w in ["paused", "running", "error"] {
            if q.contains(&format!("= {w}")) {
                k = format!("tasks-{w}");
            }
        }
    }
    match host {
        Some(h) => format!("{h}-{k}"),
        None => k,
    }
}

impl Api for Recorded {
    fn get(&self, path: &str) -> exec::Http {
        match self.answers.get(&key_of(path)) {
            Some(b) => {
                // a recorded refusal: `HTTP <code>` on the first line, its body after it
                if let Some(rest) = b.strip_prefix("HTTP ") {
                    let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
                    if let Ok(c) = line.trim().parse() {
                        return exec::Http { code: Some(c), body: body.to_string(), ..Default::default() };
                    }
                }
                exec::Http { code: Some(200), body: b.clone(), ..Default::default() }
            }
            None => exec::Http { error: Some(format!("no recorded answer {}", key_of(path))), ..Default::default() },
        }
    }
    fn reach(&self, hostport: &str) -> Result<Duration, String> {
        if self.reachable.iter().any(|h| h == hostport) {
            Ok(Duration::from_millis(1))
        } else {
            Err(format!("{hostport}: connection refused"))
        }
    }
    fn cert(&self, hostport: &str) -> Result<(String, Option<i64>), String> {
        self.certs.get(hostport).map(|c| (c.clone(), Some(0))).ok_or_else(|| format!("{hostport}: no certificate"))
    }
}

// ── the round ────────────────────────────────────────────────────────

/// The task searches (newest first, one page).
pub const TASKS_PAUSED: &str = "/foreman_tasks/api/tasks?search=state%20%3D%20paused&per_page=100";
pub const TASKS_RUNNING: &str = "/foreman_tasks/api/tasks?search=state%20%3D%20running&per_page=100";
pub const TASKS_ERROR: &str = "/foreman_tasks/api/tasks?search=result%20%3D%20error&order=ended_at%20DESC&per_page=100";

/// EVERY CHECK OF ONE SERVER and its proxies through `api`.
pub fn checks(i: &Instance, api: &dyn Api, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let mut out = vec![status_check(i, &api.get("/api/status"))];
    out.extend(ping_checks(i, &api.get("/api/ping")));
    out.extend(pulp_checks(i, "", &api.get("/pulp/api/v3/status/"), t));
    out.push(candlepin_check(i, "/rhsm/status", &api.get("/rhsm/status")));
    out.push(tasks_paused_check(i, &api.get(TASKS_PAUSED), t));
    out.push(tasks_running_check(i, &api.get(TASKS_RUNNING), t, now));
    out.extend(tasks_error_checks(i, &api.get(TASKS_ERROR), t, now));
    // the manifests: the organizations the connection names, else every one
    match json_of(&api.get("/katello/api/organizations?per_page=1000")) {
        Ok(v) => {
            for o in records(&v) {
                let (id, name, label) = (o.get("id").map(|x| x.to_string()).unwrap_or_default(), s(&o, "name"), s(&o, "label"));
                if !i.organizations.is_empty() && !i.organizations.iter().any(|w| w == name || w == label || *w == id) {
                    continue;
                }
                let org = if label.is_empty() { id.as_str() } else { label };
                out.push(manifest_check(i, org, &id, &api.get(&format!("/katello/api/organizations/{id}/subscriptions?per_page=1000")), t, now));
            }
        }
        Err(e) => out.push(unread(i, "manifest", "/katello/api/organizations", &e)),
    }
    let (pc, proxies) = proxies_check(i, &api.get("/api/smart_proxies?per_page=1000"));
    out.push(pc);
    for p in &proxies {
        out.extend(proxy_checks(i, p, api, t, now));
    }
    out
}

/// A proxy's checks: reach, its certificate, its features, its content sync.
pub fn proxy_checks(i: &Instance, p: &Proxy, api: &dyn Api, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let mut out = Vec::new();
    let ep = super::endpoint_of(&p.url);
    let reach = ep.as_ref().map(|(hp, _)| api.reach(hp));
    match (&ep, &reach) {
        (Some((hp, _)), Some(Ok(d))) => out.push(ck(i, &proxy_check_name(&p.name, "reach"), Status::Pass, "port", hp).value(d.as_millis() as u64, "ms").output(format!("{}: proxy {} answers at {hp}", i.id, p.name))),
        (Some((hp, _)), Some(Err(e))) => out.push(ck(i, &proxy_check_name(&p.name, "reach"), Status::Fail, "port", hp).output(format!("{}: proxy {} cannot be reached — {e}", i.id, p.name))),
        _ => out.push(ck(i, &proxy_check_name(&p.name, "reach"), Status::Warn, "port", "").output(format!("{}: proxy {} names no URL", i.id, p.name))),
    }
    if let (Some((hp, true)), Some(Ok(_))) = (&ep, &reach) {
        let mut c = match api.cert(hp) {
            Ok((end, verify)) => probes::certificate_check(hp, &end, verify, !i.ca_file.is_empty(), t, now),
            Err(e) => Check::new(COMPONENT, "tls", Status::Fail, "certificate", hp).output(format!("{hp}: no certificate — {e}")),
        };
        c.component = COMPONENT.into();
        c.check = proxy_check_name(&p.name, "tls");
        c.about = i.id.clone();
        c.output = format!("{}: proxy {} — {}", i.id, p.name, c.output);
        out.push(c);
    }
    out.push(proxy_features_check(i, p));
    if p.content() {
        out.push(proxy_sync_check(i, p, &api.get(&format!("/katello/api/capsules/{}/content/sync", p.id)), t, now));
    }
    out
}

/// The live round of an instance (its login call's credential, its CA).
pub fn probe(i: &Instance, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let limit = Duration::from_secs(t.probe_timeout_s);
    let Some((url, auth, user, secret)) = login_call(i) else {
        return vec![ck(i, "status", Status::Fail, "secret", "").output(format!("{}: no read-only credential configured (user + password_file|_env|_ref)", i.id))];
    };
    let base = url.trim_end_matches("/api/status").to_string();
    let secret = match read_secret(&secret, limit) {
        Ok(s) => s,
        Err(e) => return vec![ck(i, "status", Status::Fail, "secret", "").output(format!("{}: the credential does not resolve — {e}", i.id))],
    };
    let mut cfg = probes::token_header(&auth, &secret, &user);
    cfg.push_str(&super::curl_cacert(&i.ca_file));
    let api = Live { base, curl_config: cfg, ca_file: i.ca_file.clone(), limit };
    checks(i, &api, t, now)
}

// ── the roll-up below the provider ───────────────────────────────────

/// The part a check of this adapter belongs to: `Some(proxy)` or the server.
pub fn proxy_of(check: &str) -> Option<&str> {
    let rest = check.strip_prefix("proxy:")?;
    rest.rsplit_once(':').map(|(p, _)| p)
}

fn part_node(name: String, title: String, level: &str, cs: &[&Check], children: Vec<Node>) -> Node {
    let counted: Vec<&&Check> = cs.iter().filter(|c| c.counted()).collect();
    let own = Status::worst(counted.iter().map(|c| c.status));
    let d = counted.iter().filter(|c| c.status == own && own != Status::Pass).min_by_key(|c| (rank(&c.check), c.key()));
    let (kid_s, kid_r, kid_o) = decide(&children);
    // the own check decides among equals: the server before its proxies
    let (status, reason, output) = if own >= kid_s {
        (own, d.map(|c| c.key()), d.map(|c| c.output.clone()).unwrap_or_default())
    } else {
        (kid_s, kid_r, kid_o)
    };
    Node { name, title, level: level.into(), status, reason, output, children, checks: cs.iter().map(|c| c.key()).collect(), provider: String::new(), endpoint: String::new() }
}

/// THE PARTS of a Foreman/Katello provider: the server (its own checks)
/// and, under it, one node per smart proxy — proxy → server → "orcharhino
/// <name>", the deciding check's key and words carried up unchanged.
pub fn parts(mut provider: Node, cs: &[&Check]) -> Node {
    let mut by: BTreeMap<String, Vec<&Check>> = BTreeMap::new();
    let mut server: Vec<&Check> = Vec::new();
    for c in cs {
        match proxy_of(&c.check) {
            Some(p) => by.entry(p.to_string()).or_default().push(c),
            None => server.push(c),
        }
    }
    let proxies: Vec<Node> = by.into_iter().map(|(p, v)| part_node(format!("{}#proxy:{p}", provider.name), format!("smart proxy {p}"), "proxy", &v, Vec::new())).collect();
    let host = provider.endpoint.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_else(|| provider.endpoint.clone());
    let srv = part_node(format!("{}#server", provider.name), format!("server {host}"), "server", &server, proxies);
    // the provider's verdict is the server's (which carries its proxies')
    provider.status = srv.status;
    provider.reason = srv.reason.clone();
    if srv.status != Status::Pass {
        provider.output = srv.output.clone();
    }
    provider.children = vec![srv];
    provider
}

#[cfg(test)]
mod tests;
