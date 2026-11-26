//! THE PROBE KINDS — independent probes, each a plain function that turns
//! what it saw into a [`Check`]: port · unit · request · disk ·
//! certificate · secret · backup · token (quorum is the adapters' — Ceph,
//! the formations). The parsers are pure (tested with recorded answers);
//! the runners only read: a connect, `systemctl show`, a GET, `statvfs`,
//! `openssl`, `stat`.
//!
//! PROBES NEVER READ SECRET CONTENTS INTO A RESULT: the secret probe stats;
//! the token probe hands the credential to curl on stdin and keeps only
//! the HTTP code.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;

use crate::check::Check;
use crate::config::{self, Thresholds};
use crate::exec;
use crate::status::{self, Status};

// ── port ─────────────────────────────────────────────────────────────

/// Something listens at `host:port` and completes the handshake.
pub fn port(component: &str, check: &str, target: &str, limit: Duration) -> Check {
    match exec::connect(target, limit) {
        Ok(d) => Check::new(component, check, Status::Pass, "port", target).value(d.as_millis() as u64, "ms").output(format!("{target} answers")),
        Err(e) => Check::new(component, check, Status::Fail, "port", target).output(format!("{target} does not answer: {e}")),
    }
}

// ── unit ─────────────────────────────────────────────────────────────

/// `systemctl show -p ActiveState,SubState,NRestarts,Result` → (active, sub, restarts, result).
pub fn parse_unit_show(text: &str) -> (String, String, u64, String) {
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").trim().to_string();
    (get("ActiveState"), get("SubState"), get("NRestarts").parse().unwrap_or(0), get("Result"))
}

/// The unit is active, not failed, not restarting in a loop.
pub fn unit(component: &str, check: &str, name: &str, t: &Thresholds) -> Check {
    let o = exec::run(&exec::argv(&["systemctl", "show", name, "-p", "ActiveState,SubState,NRestarts,Result,LoadState"]), None, Duration::from_secs(t.probe_timeout_s));
    if !o.ok() {
        return Check::new(component, check, Status::Fail, "unit", name).output(format!("systemctl show {name}: {}", o.why()));
    }
    unit_check(component, check, name, &o.stdout, t)
}

pub fn unit_check(component: &str, check: &str, name: &str, show: &str, t: &Thresholds) -> Check {
    let (active, sub, restarts, result) = parse_unit_show(show);
    let loaded = show.lines().find_map(|l| l.strip_prefix("LoadState=")).unwrap_or("loaded").trim().to_string();
    let s = if loaded == "not-found" { Status::Fail } else { status::unit(&active, &sub, restarts, t.unit_restart_warn) };
    let what = if loaded == "not-found" { format!("{name}: no such unit") } else { format!("{name}: {active} ({sub}), {restarts} restart(s){}", if result.is_empty() || result == "success" { String::new() } else { format!(", result {result}") }) };
    Check::new(component, check, s, "unit", name).value(restarts, "restarts").output(what).detail(show)
}

// ── request ──────────────────────────────────────────────────────────

/// A status word in a JSON health body: `status` (health+json, Keycloak's
/// `UP`, Spring's), or `ok: true|false`.
pub fn body_status(body: &str) -> Option<Status> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    if let Some(s) = v.get("status").and_then(Value::as_str) {
        return Status::parse(s);
    }
    match v.get("ok") {
        Some(Value::Bool(true)) => Some(Status::Pass),
        Some(Value::Bool(false)) => Some(Status::Fail),
        _ => None,
    }
}

/// A real request answers correctly within the time: the code (2xx), the
/// body's status word when it has one, and — when `expect` is given — the
/// text the body must contain.
pub fn request(component: &str, check: &str, url: &str, expect: &str, limit: Duration) -> Check {
    let h = exec::get(url, limit, None);
    request_check(component, check, url, expect, &h)
}

pub fn request_check(component: &str, check: &str, url: &str, expect: &str, h: &exec::Http) -> Check {
    if let Some(e) = &h.error {
        return Check::new(component, check, Status::Fail, "request", url).output(format!("{url}: no answer — {e}"));
    }
    let code = h.code.unwrap_or(0);
    let mut s = status::http_answer(h.code, body_status(&h.body));
    let mut out = format!("{url}: HTTP {code} in {} ms", h.millis);
    if let Some(bs) = body_status(&h.body) {
        out.push_str(&format!(", status {bs}"));
    }
    if s == Status::Pass && !expect.is_empty() && !h.body.contains(expect) {
        s = Status::Fail;
        out.push_str(&format!(" — the answer lacks `{expect}`"));
    }
    Check::new(component, check, s, "request", url).value(h.millis as u64, "ms").output(out).detail(h.body.chars().take(2000).collect::<String>())
}

// ── disk ─────────────────────────────────────────────────────────────

/// (free %, inodes free %, total bytes) of the file system holding `path`.
pub fn statvfs(path: &Path) -> Result<(f64, f64, u64), String> {
    use std::ffi::CString;
    let c = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid NUL-terminated path, s a valid out pointer
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut s) };
    if r != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let total = s.f_blocks as f64 * s.f_frsize as f64;
    let avail = s.f_bavail as f64 * s.f_frsize as f64;
    let free_pct = if total > 0.0 { avail * 100.0 / total } else { f64::NAN };
    let inode_pct = if s.f_files > 0 { s.f_favail as f64 * 100.0 / s.f_files as f64 } else { 100.0 };
    Ok((free_pct, inode_pct, total as u64))
}

/// Free space and inodes on a file system. A path that is not there is
/// itself a finding (warn: the mount is missing), never a pass.
pub fn disk(component: &str, path: &str, t: &Thresholds) -> Vec<Check> {
    match statvfs(Path::new(path)) {
        Ok((free, inodes, total)) => disk_checks(component, path, free, inodes, total, t),
        Err(e) => vec![Check::new(component, &format!("disk:{path}"), Status::Warn, "disk", path).output(format!("{path}: not measurable — {e}"))],
    }
}

pub fn disk_checks(component: &str, path: &str, free: f64, inodes: f64, total: u64, t: &Thresholds) -> Vec<Check> {
    let s = status::disk(free, t.disk_warn_pct, t.disk_fail_pct);
    let si = status::disk(inodes, t.inode_warn_pct, t.inode_fail_pct);
    vec![
        Check::new(component, &format!("disk:{path}"), s, "disk", path)
            .value(round1(free), "% free")
            .output(format!("{path}: {:.1} % free of {} (warn below {} %, fail below {} %)", free, human(total), t.disk_warn_pct, t.disk_fail_pct)),
        Check::new(component, &format!("inodes:{path}"), si, "disk", path).value(round1(inodes), "% free").output(format!("{path}: {:.1} % inodes free", inodes)),
    ]
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn human(b: u64) -> String {
    let g = b as f64 / (1u64 << 30) as f64;
    if g >= 1024.0 {
        format!("{:.1} TiB", g / 1024.0)
    } else {
        format!("{g:.1} GiB")
    }
}

// ── certificate ──────────────────────────────────────────────────────

/// `notAfter=Nov 25 12:00:00 2027 GMT` → the time.
pub fn parse_not_after(text: &str) -> Option<DateTime<Utc>> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix("notAfter="))?;
    let s = line.trim().trim_end_matches(" GMT");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    NaiveDateTime::parse_from_str(&s, "%b %d %H:%M:%S %Y").ok().map(|n| n.and_utc())
}

/// `Verify return code: 0 (ok)` → Some(0).
pub fn parse_verify(text: &str) -> Option<i64> {
    text.lines().find_map(|l| l.trim().strip_prefix("Verify return code:")).and_then(|r| r.split_whitespace().next()).and_then(|c| c.parse().ok())
}

/// Expiry (and, for an endpoint, the chain) of a certificate.
pub fn certificate(c: &config::Certificate, t: &Thresholds, now: DateTime<Utc>) -> Check {
    let limit = Duration::from_secs(t.probe_timeout_s);
    let (target, pem, verify) = if !c.file.is_empty() {
        let o = exec::run(&exec::argv(&["openssl", "x509", "-in", &c.file, "-noout", "-enddate"]), None, limit);
        if !o.ok() {
            return Check::new("certificates", &format!("cert:{}", c.file), Status::Fail, "certificate", &c.file).output(format!("{}: not readable as a certificate — {}", c.file, o.why()));
        }
        (c.file.clone(), o.stdout, None)
    } else {
        let host = c.endpoint.rsplit_once(':').map(|(h, _)| h).unwrap_or(&c.endpoint);
        let sni = if c.servername.is_empty() { host.to_string() } else { c.servername.clone() };
        let mut a = exec::argv(&["openssl", "s_client", "-connect", &c.endpoint, "-servername", &sni]);
        if !c.ca_file.is_empty() {
            a.extend(exec::argv(&["-CAfile", &c.ca_file]));
        }
        if !c.starttls.is_empty() {
            a.extend(exec::argv(&["-starttls", &c.starttls]));
        }
        let o = exec::run(&a, Some(b""), limit);
        let verify = parse_verify(&o.stdout);
        let x = exec::run(&exec::argv(&["openssl", "x509", "-noout", "-enddate"]), Some(o.stdout.as_bytes()), limit);
        if !x.ok() {
            return Check::new("certificates", &format!("cert:{}", c.endpoint), Status::Fail, "certificate", &c.endpoint).output(format!("{}: no certificate — {}", c.endpoint, if o.ok() { x.why() } else { o.why() }));
        }
        (c.endpoint.clone(), x.stdout, verify)
    };
    certificate_check(&target, &pem, verify, !c.ca_file.is_empty(), t, now)
}

pub fn certificate_check(target: &str, enddate: &str, verify: Option<i64>, strict: bool, t: &Thresholds, now: DateTime<Utc>) -> Check {
    let name = format!("cert:{target}");
    let Some(end) = parse_not_after(enddate) else {
        return Check::new("certificates", &name, Status::Fail, "certificate", target).output(format!("{target}: no expiry date read"));
    };
    let days = (end - now).num_seconds() as f64 / 86400.0;
    let mut s = status::certificate(days, t.cert_warn_days, t.cert_fail_days);
    let mut out = format!("{target}: expires {} ({:.0} days)", end.format("%Y-%m-%d"), days.floor());
    match verify {
        Some(0) | None => {}
        Some(code) => {
            // an unverified chain: invalid against a named CA (fail), not
            // proven against the system's (warn)
            s = s.max(if strict { Status::Fail } else { Status::Warn });
            out.push_str(&format!(", chain not verified (code {code})"));
        }
    }
    Check::new("certificates", &name, s, "certificate", target).value(days.floor() as i64, "days").output(out)
}

// ── secret present ───────────────────────────────────────────────────

/// One inventory entry (op/ao specs/install/node-secrets.yaml).
#[derive(Debug, Clone, PartialEq)]
pub struct SecretEntry {
    pub id: String,
    pub family: String,
    pub root: String,
    pub path: String,
    pub kind: String,
    pub mode: u32,
    pub required: bool,
    pub breaks: String,
}

pub fn parse_inventory(text: &str) -> Result<Vec<SecretEntry>, String> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let entries = v.get("entries").and_then(|e| e.as_sequence()).ok_or("no `entries`")?;
    let s = |e: &serde_yaml::Value, k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut out = Vec::new();
    for e in entries {
        let mode_s = e.get("mode").map(|m| match m {
            serde_yaml::Value::String(s) => s.clone(),
            serde_yaml::Value::Number(n) => n.to_string(),
            _ => "0600".into(),
        });
        let mode = u32::from_str_radix(mode_s.as_deref().unwrap_or("0600"), 8).map_err(|_| format!("{}: mode is not octal", s(e, "id")))?;
        let id = s(e, "id");
        if id.is_empty() || s(e, "path").is_empty() {
            return Err("an entry without an id or a path".into());
        }
        out.push(SecretEntry {
            id,
            family: s(e, "family"),
            root: if s(e, "root").is_empty() { "home".into() } else { s(e, "root") },
            path: s(e, "path"),
            kind: s(e, "kind"),
            mode,
            required: e.get("required").and_then(|r| r.as_bool()).unwrap_or(false),
            breaks: s(e, "breaks"),
        });
    }
    Ok(out)
}

/// The files of an entry's pattern (`<x>` = one path segment), found by
/// listing directories — names only.
pub fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut cur = vec![root.to_path_buf()];
    for seg in pattern.trim_matches('/').split('/') {
        let mut next = Vec::new();
        for d in &cur {
            if seg.contains('<') {
                if let Ok(rd) = std::fs::read_dir(d) {
                    let mut names: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
                    names.sort();
                    let (pre, post) = (seg.split('<').next().unwrap_or(""), seg.rsplit('>').next().unwrap_or(""));
                    next.extend(names.into_iter().filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(pre) && n.ends_with(post) && !n.starts_with('.'))));
                }
            } else {
                next.push(d.join(seg));
            }
        }
        cur = next;
    }
    cur.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect()
}

/// The inventory's entries against the estate: stat only. `before`: the
/// entries present at the last run (configured before, absent now = warn).
pub fn secrets(entries: &[SecretEntry], home: &Path, data: &Path, before: &[String]) -> Vec<Check> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    for e in entries {
        let root = if e.root == "data" { data } else { home };
        let files = expand(root, &e.path);
        let target = format!("{}/{}", if e.root == "data" { "$AO_DATA" } else { "$AO_HOME" }, e.path);
        let present = !files.is_empty();
        let loose: Vec<String> = files
            .iter()
            .filter_map(|f| std::fs::metadata(f).ok().map(|m| (f, m.permissions().mode() & 0o777)))
            .filter(|(_, m)| m & !e.mode != 0)
            .map(|(f, m)| format!("{} {:04o}", f.strip_prefix(root).unwrap_or(f).display(), m))
            .collect();
        let was = before.iter().any(|b| b == &e.id);
        let s = status::secret(present, !loose.is_empty(), e.required, was);
        let out_text = match (present, loose.is_empty()) {
            (true, true) => format!("{} present ({} file(s))", e.id, files.len()),
            (true, false) => format!("{} LOOSE: {} (allowed {:04o})", e.id, loose.join(", "), e.mode),
            (false, _) if e.required => format!("{} ABSENT (required) — {}", e.id, e.breaks),
            (false, _) if was => format!("{} ABSENT, present at the last run — {}", e.id, e.breaks),
            (false, _) => format!("{} absent (optional)", e.id),
        };
        out.push(Check::new("secrets", &format!("secret:{}", e.id), s, "secret", &target).value(files.len() as u64, "files").output(out_text));
    }
    out
}

/// Where the inventory is: the configured path, the installed ao family's
/// copy, the GUI's built-in copy.
pub fn inventory_path(configured: &str, home: &Path) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        return Some(PathBuf::from(configured.trim()));
    }
    ["ao/specs/install/node-secrets.yaml", "fgui/specs/install/node-secrets.yaml"].iter().map(|r| home.join(r)).find(|p| p.is_file())
}

// ── backup age ───────────────────────────────────────────────────────

/// The newest file's modification time under `dir` (two levels deep).
pub fn newest(dir: &Path) -> Option<SystemTime> {
    fn walk(d: &Path, depth: u32, best: &mut Option<SystemTime>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if depth > 0 {
                    walk(&e.path(), depth - 1, best);
                }
            } else if let Ok(t) = m.modified() {
                if best.is_none_or(|b| t > b) {
                    *best = Some(t);
                }
            }
        }
    }
    let mut best = None;
    walk(dir, 2, &mut best);
    best
}

pub fn backup(b: &config::Backup, t: &Thresholds, now: SystemTime) -> Check {
    let age_h = newest(Path::new(&b.path)).map(|m| now.duration_since(m).unwrap_or_default().as_secs_f64() / 3600.0);
    backup_check(b, age_h, t)
}

pub fn backup_check(b: &config::Backup, age_h: Option<f64>, t: &Thresholds) -> Check {
    let sched = b.schedule_hours.unwrap_or(24.0);
    let s = status::backup_age(age_h, sched, t.backup_grace_h, t.backup_fail_h);
    let c = Check::new("backups", &format!("backup:{}", b.store), s, "backup", &b.path);
    match age_h {
        None => c.output(format!("{}: no backup under {}", b.store, b.path)),
        Some(a) => c.value((a * 10.0).round() / 10.0, "hours").output(format!("{}: newest backup {:.1} h old (schedule {sched} h, warn after {} h, fail after {} h)", b.store, a, sched + t.backup_grace_h, t.backup_fail_h)),
    }
}

// ── token valid ──────────────────────────────────────────────────────

/// The curl config that carries the credential (on stdin, never argv).
pub fn token_header(auth: &str, token: &str, user: &str) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    match auth {
        "basic" => format!("user = \"{}:{}\"\n", esc(user), esc(token)),
        a if a.starts_with("header:") => format!("header = \"{}: {}\"\n", esc(&a["header:".len()..]), esc(token)),
        _ => format!("header = \"Authorization: Bearer {}\"\n", esc(token)),
    }
}

/// A read-only call with the credential: accepted, refused, not decided.
/// The token is read from its env file into memory for the call only; the
/// check carries the HTTP code and nothing of the token.
pub fn token(tk: &config::Token, home: &Path, t: &Thresholds, today: chrono::NaiveDate) -> Check {
    let name = format!("token:{}", tk.name);
    let env = config::read_env_file(&home.join(&tk.env_file));
    let secret = match token_secret(&env, &tk.token_var, &|r: &str| {
        command_spec::safe_ref::resolve(r, "hlth", &format!("the token probe {}", tk.name)).and_then(|v| v.text().map(str::to_string).ok_or_else(|| format!("{r}: the token is no text")))
    }) {
        Ok(s) => s,
        Err(why) => return Check::new("tokens", &name, Status::Fail, "token", &tk.url).output(format!("{}: {why} in $AO_HOME/{}", tk.name, tk.env_file)),
    };
    let user = env.get(&tk.user_var).cloned().unwrap_or_default();
    let h = exec::get(&tk.url, Duration::from_secs(t.probe_timeout_s), Some(&token_header(&tk.auth, &secret, &user)));
    token_check(tk, h.code, h.error.as_deref(), t, today)
}

/// THE TOKEN OF AN ENV FILE: `<VAR>=value`, or `<VAR>_ref=safe://…` (what
/// `aoex safe move secrets` writes) read through safe's resolver — for the
/// probe only, kept in memory. Both given, or neither: no token (the why).
pub fn token_secret(env: &std::collections::BTreeMap<String, String>, var: &str, resolver: &dyn Fn(&str) -> Result<String, String>) -> Result<String, String> {
    let plain = env.get(var).filter(|v| !v.is_empty());
    let by_ref = env.get(&format!("{var}_ref")).filter(|v| !v.trim().is_empty());
    match (plain, by_ref) {
        (Some(_), Some(_)) => Err(format!("{var} is given by value and by reference ({var}_ref) — neither is used")),
        (Some(v), None) => Ok(v.clone()),
        (None, Some(r)) if r.trim().starts_with("safe://") => resolver(r.trim()).map_err(|e| format!("{var}_ref: {e}")),
        (None, Some(_)) => Err(format!("{var}_ref is no safe:// reference")),
        (None, None) => Err(format!("{var} not set")),
    }
}

pub fn token_check(tk: &config::Token, code: Option<u16>, error: Option<&str>, t: &Thresholds, today: chrono::NaiveDate) -> Check {
    let name = format!("token:{}", tk.name);
    let mut s = status::token_answer(code);
    let mut out = match (code, error) {
        (Some(c), _) => format!("{}: HTTP {c} from {}", tk.name, tk.url),
        (None, e) => format!("{}: no answer from {} — {}", tk.name, tk.url, e.unwrap_or("")),
    };
    if s == Status::Fail {
        out.push_str(" — the token is refused");
    }
    if let Ok(exp) = chrono::NaiveDate::parse_from_str(tk.expires.trim(), "%Y-%m-%d") {
        let days = (exp - today).num_days() as f64;
        s = s.max(status::token_expiry(days, t.token_warn_days));
        out.push_str(&format!("; expires {exp} ({days:.0} days)"));
    }
    Check::new("tokens", &name, s, "token", &tk.url).value(code.unwrap_or(0) as u64, "http").output(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Thresholds {
        Thresholds::default()
    }

    #[test]
    fn unit_show_parses() {
        let show = "ActiveState=failed\nSubState=failed\nNRestarts=0\nResult=exit-code\nLoadState=loaded\n";
        let c = unit_check("ceph", "unit:mon", "ceph-mon@ao02", show, &t());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("failed (failed)") && c.output.contains("result exit-code"), "{}", c.output);
        let ok = unit_check("x", "u", "u.service", "ActiveState=active\nSubState=running\nNRestarts=0\nResult=success\n", &t());
        assert_eq!(ok.status, Status::Pass);
        let missing = unit_check("x", "u", "nope.service", "ActiveState=inactive\nSubState=dead\nLoadState=not-found\n", &t());
        assert_eq!(missing.status, Status::Fail);
        assert!(missing.output.contains("no such unit"));
    }

    #[test]
    fn request_checks() {
        let ok = exec::Http { code: Some(200), body: "{\"status\":\"UP\"}".into(), error: None, millis: 5 };
        assert_eq!(request_check("keycloak", "ready:a", "u", "", &ok).status, Status::Pass);
        let down = exec::Http { code: Some(503), body: "{\"status\":\"DOWN\"}".into(), error: None, millis: 5 };
        assert_eq!(request_check("keycloak", "ready:a", "u", "", &down).status, Status::Fail);
        let lying = exec::Http { code: Some(200), body: "<html>error</html>".into(), error: None, millis: 5 };
        let c = request_check("wikijs", "page:a", "u", "<title>", &lying);
        assert_eq!(c.status, Status::Fail, "a 200 without the page is no pass");
        assert!(c.output.contains("lacks"));
        let none = exec::Http { error: Some("refused".into()), ..Default::default() };
        assert_eq!(request_check("x", "y", "u", "", &none).status, Status::Fail);
        assert_eq!(body_status("{\"ok\":false}"), Some(Status::Fail));
        assert_eq!(body_status("not json"), None);
    }

    #[test]
    fn disk_checks_levels() {
        let c = disk_checks("node", "/home", 8.0, 50.0, 500 << 30, &t());
        assert_eq!(c[0].status, Status::Fail);
        assert_eq!(c[0].check, "disk:/home");
        assert_eq!(c[1].status, Status::Pass);
        let ok = disk_checks("node", "/", 40.0, 90.0, 200 << 30, &t());
        assert_eq!(ok[0].status, Status::Pass);
        // a real one: the root of this host is measurable
        let r = disk("node", "/", &t());
        assert_eq!(r.len(), 2);
        // negative: a missing mount is a finding
        let m = disk("node", "/nonexistent-mount-hlth", &t());
        assert_eq!(m[0].status, Status::Warn);
    }

    #[test]
    fn certificate_dates() {
        let now = DateTime::parse_from_rfc3339("2026-11-25T12:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(parse_not_after("notAfter=Dec  1 12:00:00 2026 GMT").unwrap().to_rfc3339(), "2026-12-01T12:00:00+00:00");
        let c = certificate_check("ao01:443", "notAfter=Dec  1 12:00:00 2026 GMT", Some(0), false, &t(), now);
        assert_eq!(c.status, Status::Fail, "6 days");
        let w = certificate_check("ao01:443", "notAfter=Dec 10 12:00:00 2026 GMT", Some(0), false, &t(), now);
        assert_eq!(w.status, Status::Warn);
        let p = certificate_check("ao01:443", "notAfter=Nov 25 12:00:00 2027 GMT", Some(0), false, &t(), now);
        assert_eq!(p.status, Status::Pass);
        let chain = certificate_check("ao01:443", "notAfter=Nov 25 12:00:00 2027 GMT", Some(19), false, &t(), now);
        assert_eq!(chain.status, Status::Warn);
        let strict = certificate_check("ao01:443", "notAfter=Nov 25 12:00:00 2027 GMT", Some(19), true, &t(), now);
        assert_eq!(strict.status, Status::Fail);
        assert_eq!(certificate_check("x", "garbage", None, false, &t(), now).status, Status::Fail);
        assert_eq!(parse_verify("    Verify return code: 21 (unable to verify)"), Some(21));
        assert_eq!(parse_verify("nothing"), None);
    }

    #[test]
    fn secrets_stat_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let data = d.path().join("data");
        std::fs::create_dir_all(home.join("config/ai")).unwrap();
        std::fs::create_dir_all(home.join("config/docs")).unwrap();
        std::fs::write(home.join("config/ai/keys.env"), "ANTHROPIC_API_KEY=sk-secret-value\n").unwrap();
        std::fs::set_permissions(home.join("config/ai/keys.env"), std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::create_dir_all(home.join("config/disc")).unwrap();
        std::fs::write(home.join("config/disc/a.pass"), "pw").unwrap();
        std::fs::set_permissions(home.join("config/disc/a.pass"), std::fs::Permissions::from_mode(0o600)).unwrap();
        let inv = parse_inventory(
            "entries:\n- {id: ao-env, family: ao, path: config/ao.env, kind: config, mode: '0644', required: true, breaks: 'all'}\n\
             - {id: ai-host-keys, family: fgui, path: config/ai/keys.env, kind: secret, mode: '0600', required: false, breaks: 'AI'}\n\
             - {id: docs-confluence, family: docs, path: config/docs/confluence.env, kind: secret, mode: '0600', required: false, breaks: 'wiki'}\n\
             - {id: disc-pass, family: disc, path: config/disc/<name>.pass, kind: secret, mode: '0600', required: false, breaks: 'disc'}\n\
             - {id: never, family: x, path: config/x.env, kind: secret, mode: '0600', required: false, breaks: 'x'}\n",
        )
        .unwrap();
        let c = secrets(&inv, &home, &data, &["docs-confluence".to_string()]);
        let by = |id: &str| c.iter().find(|x| x.check == format!("secret:{id}")).unwrap();
        assert_eq!(by("ao-env").status, Status::Fail, "required and absent");
        assert_eq!(by("ai-host-keys").status, Status::Warn, "loose");
        assert_eq!(by("docs-confluence").status, Status::Warn, "gone since the last run");
        assert_eq!(by("disc-pass").status, Status::Pass);
        assert_eq!(by("never").status, Status::Pass);
        // never the content
        assert!(c.iter().all(|x| !x.output.contains("sk-secret-value") && !x.detail.contains("sk-secret-value")));
        // negatives of the inventory
        assert!(parse_inventory("entries:\n- {id: a, path: p, mode: '09'}\n").is_err());
        assert!(parse_inventory("nothing: 1\n").is_err());
        assert!(parse_inventory("entries:\n- {id: '', path: p}\n").is_err());
    }

    #[test]
    fn backup_ages() {
        let b = config::Backup { store: "apps".into(), path: "/x".into(), schedule_hours: None };
        assert_eq!(backup_check(&b, Some(3.0), &t()).status, Status::Pass);
        assert_eq!(backup_check(&b, Some(27.0), &t()).status, Status::Warn, "apps dump older than 26 h");
        assert_eq!(backup_check(&b, Some(50.0), &t()).status, Status::Fail);
        assert_eq!(backup_check(&b, None, &t()).status, Status::Fail);
        let d = tempfile::tempdir().unwrap();
        assert!(newest(d.path()).is_none());
        std::fs::create_dir_all(d.path().join("2026-11-25")).unwrap();
        std::fs::write(d.path().join("2026-11-25/apps.dump"), "x").unwrap();
        assert!(newest(d.path()).is_some());
        let b2 = config::Backup { store: "apps".into(), path: d.path().display().to_string(), schedule_hours: Some(24.0) };
        assert_eq!(backup(&b2, &t(), SystemTime::now()).status, Status::Pass);
    }

    #[test]
    fn tokens_never_leak() {
        let h = token_header("basic", "s3cr\"et", "bot@x");
        assert_eq!(h, "user = \"bot@x:s3cr\\\"et\"\n");
        assert!(token_header("bearer", "abc", "").contains("Authorization: Bearer abc"));
        assert!(token_header("header:X-Api-Key", "abc", "").contains("X-Api-Key: abc"));
        let tk = config::Token { name: "confluence".into(), url: "https://x/wiki/rest/api/space".into(), auth: "basic".into(), env_file: "config/docs/confluence.env".into(), token_var: "CONFLUENCE_TOKEN".into(), user_var: "CONFLUENCE_USER".into(), expires: String::new() };
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        assert_eq!(token_check(&tk, Some(200), None, &t(), today).status, Status::Pass);
        let refused = token_check(&tk, Some(401), None, &t(), today);
        assert_eq!(refused.status, Status::Fail);
        assert!(refused.output.contains("refused"));
        assert_eq!(token_check(&tk, None, Some("timeout"), &t(), today).status, Status::Warn);
        let mut soon = tk.clone();
        soon.expires = "2026-12-01".into();
        assert_eq!(token_check(&soon, Some(200), None, &t(), today).status, Status::Warn);
        // the probe itself: no env file → fail, nothing read
        let d = tempfile::tempdir().unwrap();
        let c = token(&tk, d.path(), &t(), today);
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("CONFLUENCE_TOKEN not set"));
    }

    #[test]
    fn a_token_by_reference_is_read_through_the_resolver() {
        let store = |r: &str| if r == "safe://bao/kv/ao/docs/confluence#CONFLUENCE_TOKEN" { Ok("tok-from-store".to_string()) } else { Err(format!("{r}: not found")) };
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<std::collections::BTreeMap<_, _>>();
        let e = env(&[("CONFLUENCE_USER", "bot@x"), ("CONFLUENCE_TOKEN_ref", "safe://bao/kv/ao/docs/confluence#CONFLUENCE_TOKEN")]);
        assert_eq!(token_secret(&e, "CONFLUENCE_TOKEN", &store).unwrap(), "tok-from-store");
        assert_eq!(token_secret(&env(&[("CONFLUENCE_TOKEN", "plain")]), "CONFLUENCE_TOKEN", &store).unwrap(), "plain");
        // negative: both, a reference of another form, one the store cannot answer, none
        let both = env(&[("CONFLUENCE_TOKEN", "plain"), ("CONFLUENCE_TOKEN_ref", "safe://bao/kv/ao/docs/confluence#CONFLUENCE_TOKEN")]);
        assert!(token_secret(&both, "CONFLUENCE_TOKEN", &store).unwrap_err().contains("by value and by reference"));
        assert!(token_secret(&env(&[("CONFLUENCE_TOKEN_ref", "file:/x")]), "CONFLUENCE_TOKEN", &store).unwrap_err().contains("no safe:// reference"));
        assert!(token_secret(&env(&[("CONFLUENCE_TOKEN_ref", "safe://bao/kv/ao/gone#x")]), "CONFLUENCE_TOKEN", &store).unwrap_err().contains("not found"));
        assert!(token_secret(&env(&[]), "CONFLUENCE_TOKEN", &store).unwrap_err().contains("not set"));
    }

    #[test]
    fn port_probe() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap().to_string();
        assert_eq!(port("pg", "port", &a, Duration::from_secs(1)).status, Status::Pass);
        drop(l);
        // negative: a port nothing listens on — port 1, not the freed one
        // (a parallel test may bind that again before the probe connects)
        assert_eq!(port("pg", "port", "127.0.0.1:1", Duration::from_secs(1)).status, Status::Fail);
    }
}
