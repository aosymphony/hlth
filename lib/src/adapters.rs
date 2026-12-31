//! THE ADAPTERS — services AO does not write, their native signals
//! translated into checks of the same contract: the node itself, Ceph,
//! PostgreSQL / pg_auto_failover formations, Keycloak, Pomerium +
//! HAProxy, Wiki.js, the AO GUI daemons. Each adapter is a parser of the
//! native answer (pure, tested with recorded answers) and a runner that
//! fetches it (a status command, a GET).

use std::time::Duration;

use serde_json::Value;

use crate::check::Check;
use crate::config::{self, Thresholds};
use crate::exec;
use crate::probes;
use crate::status::{self, Status};

fn limit(t: &Thresholds) -> Duration {
    Duration::from_secs(t.probe_timeout_s)
}

// ── the node ─────────────────────────────────────────────────────────

/// `/proc/meminfo` → available % of total.
pub fn parse_meminfo(text: &str) -> Option<f64> {
    let kb = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).and_then(|r| r.split_whitespace().next()).and_then(|n| n.parse::<f64>().ok());
    let total = kb("MemTotal:")?;
    let avail = kb("MemAvailable:")?;
    (total > 0.0).then(|| avail * 100.0 / total)
}

/// `/proc/loadavg` → the 5-minute load.
pub fn parse_loadavg(text: &str) -> Option<f64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

/// `systemctl --failed --plain --no-legend` → the failed units.
pub fn parse_failed_units(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().trim_start_matches('●').trim())
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next().map(String::from))
        .filter(|u| u.contains('.'))
        .collect()
}

/// `chronyc tracking` → (offset in ms, synchronised).
pub fn parse_chrony(text: &str) -> Option<(f64, bool)> {
    let line = text.lines().find(|l| l.trim_start().starts_with("System time"))?;
    let rest = line.split_once(':')?.1.trim();
    let mut w = rest.split_whitespace();
    let secs: f64 = w.next()?.parse().ok()?;
    let sign = if rest.contains("slow") { -1.0 } else { 1.0 };
    let leap = text.lines().find_map(|l| l.trim().strip_prefix("Leap status")).map(|r| r.trim_start_matches([' ', ':']).trim().to_string()).unwrap_or_default();
    Some((sign * secs * 1000.0, leap == "Normal"))
}

/// `timedatectl show -p NTPSynchronized` (no chrony) → synchronised.
pub fn parse_timedatectl(text: &str) -> Option<bool> {
    text.lines().find_map(|l| l.trim().strip_prefix("NTPSynchronized=")).map(|v| v.trim() == "yes")
}

/// ONE SOFTWARE RAID ARRAY of `/proc/mdstat`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MdArray {
    /// the kernel name (`md127`)
    pub name: String,
    /// `active`, `inactive` (`active (read-only)` = active)
    pub state: String,
    /// `raid1`, `raid5` … (empty for an inactive array)
    pub level: String,
    /// the members with their flags: `nvme1n1[1]`, `sdb[2](F)`
    pub members: Vec<String>,
    /// `[n/m]`: the devices the array has, the ones working (None: no redundancy shown — raid0, linear)
    pub devices: Option<(u32, u32)>,
    /// `[UU]`, `[U_]`
    pub map: String,
    /// a sync running or waiting: (`resync` | `recovery` | `reshape` | `check` | `repair`, its progress — `12.6%`, `DELAYED`, `PENDING`)
    pub sync: Option<(String, String)>,
}

impl MdArray {
    /// The members marked faulty (`(F)`).
    pub fn faulty(&self) -> Vec<String> {
        self.members.iter().filter(|m| m.ends_with("(F)")).map(|m| m.split('[').next().unwrap_or(m).to_string()).collect()
    }
    /// Fewer members working than the array has (`[2/1]`, `[U_]`), or a faulty one.
    pub fn degraded(&self) -> bool {
        self.devices.is_some_and(|(n, m)| m < n) || self.map.contains('_') || !self.faulty().is_empty()
    }
}

/// `/proc/mdstat` → its arrays.
pub fn parse_mdstat(text: &str) -> Vec<MdArray> {
    let mut out: Vec<MdArray> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some((name, rest)) = l.split_once(" : ").filter(|(n, _)| n.starts_with("md") && !n.contains(' ')) {
            let mut w = rest.split_whitespace().peekable();
            let state = w.next().unwrap_or("").to_string();
            // `active (read-only)`, `active (auto-read-only)`
            while w.peek().is_some_and(|x| x.starts_with('(')) {
                w.next();
            }
            let mut a = MdArray { name: name.trim().to_string(), state, ..Default::default() };
            for x in w {
                if a.level.is_empty() && a.state == "active" && !x.contains('[') {
                    a.level = x.to_string();
                } else {
                    a.members.push(x.to_string());
                }
            }
            out.push(a);
            continue;
        }
        let Some(a) = out.last_mut() else { continue };
        if !line.starts_with(char::is_whitespace) {
            continue;
        }
        if l.contains(" blocks") {
            for tok in l.split_whitespace() {
                if let Some(inner) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                    if let Some((n, m)) = inner.split_once('/') {
                        if let (Ok(n), Ok(m)) = (n.parse(), m.parse()) {
                            a.devices = Some((n, m));
                        }
                    } else if !inner.is_empty() && inner.chars().all(|c| c == 'U' || c == '_') {
                        a.map = tok.to_string();
                    }
                }
            }
        }
        for kind in ["resync", "recovery", "reshape", "check", "repair"] {
            // `[==>....]  recovery = 12.6% (…)` · `resync=DELAYED` · `resync=PENDING`
            if let Some(pos) = l.find(kind) {
                let after = l[pos + kind.len()..].trim_start();
                if let Some(v) = after.strip_prefix('=') {
                    let v = v.split_whitespace().next().unwrap_or("").to_string();
                    a.sync = Some((kind.to_string(), v));
                    break;
                }
            }
        }
    }
    out
}

/// `mdadm --detail <dev>` (root only; read when the agent may) → (State, Failed Devices).
pub fn parse_mdadm_detail(text: &str) -> Option<(String, u32)> {
    let get = |k: &str| text.lines().find_map(|l| l.trim().strip_prefix(k).map(|r| r.trim_start_matches([' ', ':']).trim().to_string()));
    let state = get("State")?;
    let failed = get("Failed Devices").and_then(|v| v.parse().ok()).unwrap_or(0);
    Some((state, failed))
}

/// One check per array (`md:<name>`): degraded (a member missing or faulty)
/// or inactive = fail; a resync, a reshape or a rebuild waiting = warn; the
/// weekly scrub (`check`, `repair`) = pass, said; else pass. `detail`: what
/// `mdadm --detail` said, when it was readable.
pub fn md_check(a: &MdArray, detail: Option<&(String, u32)>) -> Check {
    let mut s = Status::Pass;
    let mut o = format!("{}: {} {}", a.name, a.state, if a.level.is_empty() { "-" } else { &a.level });
    if let Some((n, m)) = a.devices {
        o.push_str(&format!(", {m} of {n} members working"));
    }
    if !a.map.is_empty() {
        o.push_str(&format!(" {}", a.map));
    }
    if a.state != "active" {
        s = Status::Fail;
        o.push_str(" — the array is not active");
    }
    let faulty = a.faulty();
    if !faulty.is_empty() {
        o.push_str(&format!(" — faulty: {}", faulty.join(", ")));
    }
    if a.degraded() {
        s = Status::Fail;
        o.push_str(" — DEGRADED: one more disk failure loses data (docs: local-mirror.md §5)");
    }
    match &a.sync {
        Some((k, p)) if k == "check" || k == "repair" => o.push_str(&format!(" — scrub ({k}) {p}")),
        Some((k, p)) => {
            s = s.max(Status::Warn);
            o.push_str(&format!(" — {k} {p}"));
        }
        None => {}
    }
    if let Some((state, failed)) = detail {
        o.push_str(&format!("; mdadm: state {state}, {failed} failed device(s)"));
        if *failed > 0 || state.contains("degraded") || state.contains("FAILED") {
            s = Status::Fail;
        } else if state.contains("resyncing") || state.contains("recovering") || state.contains("reshaping") {
            s = s.max(Status::Warn);
        }
    }
    let v = a.devices.map(|(_, m)| m as u64).unwrap_or(a.members.len() as u64);
    Check::new("node", &format!("md:{}", a.name), s, "command", "/proc/mdstat").value(v, "members").output(o)
}

/// `/proc/self/mountinfo` → the mount points of a file system on an md
/// array (the array's root mounted; bind mounts of a subtree left out).
pub fn md_mounts(mountinfo: &str, arrays: &[MdArray]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in fndn_source_access::reach::parse_mountinfo(mountinfo) {
        let dev = m.source.trim_start_matches("/dev/").trim_start_matches("md/");
        if m.root == "/" && arrays.iter().any(|a| a.name == dev) && !out.contains(&m.point) {
            out.push(m.point);
        }
    }
    out
}

/// One mount of `/proc/self/mountinfo`: the device (major:minor), the
/// root of the mount within its file system, the mount point, the source.
#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub dev: String,
    pub root: String,
    pub target: String,
    pub source: String,
}

/// `/proc/self/mountinfo` → its mounts (`fndn_source_access::reach`: every
/// octal escape undone).
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    fndn_source_access::reach::parse_mountinfo(text).into_iter().map(|m| Mount { dev: m.dev, root: m.root, target: m.point, source: m.source }).collect()
}

/// The mount a path lives on, by the mount table alone (no access to the
/// path): the longest mount point that is the path or one of its parents;
/// of several mounts on one point the last (the visible one).
pub fn mount_of<'a>(path: &str, mounts: &'a [Mount]) -> Option<&'a Mount> {
    let mut best: Option<&Mount> = None;
    for m in mounts {
        let t = m.target.trim_end_matches('/');
        if (path == m.target || m.target == "/" || path.starts_with(&format!("{t}/"))) && best.map(|b| m.target.len() >= b.target.len()).unwrap_or(true) {
            best = Some(m);
        }
    }
    best
}

/// The Ceph mon stores of the mount table: the mount points
/// `/var/lib/ceph/<fsid>/mon.<name>` (on the nodes bind mounts from the
/// local mirror; `/var/lib/ceph` itself is the ceph account's).
pub fn mon_mounts(mounts: &[Mount]) -> Vec<String> {
    let mut v: Vec<String> = mounts
        .iter()
        .filter(|m| {
            let p: Vec<&str> = m.target.split('/').collect();
            p.len() == 6 && p[1] == "var" && p[2] == "lib" && p[3] == "ceph" && p[5].starts_with("mon.")
        })
        .map(|m| m.target.clone())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// ceph-mon-fs:<mon> — a mon store's file system: warn below
/// hlth.ceph-mon.fs-warn-pct free (Ceph's MON_DISK_LOW comes at 30 %, the
/// mon stops at 5 %) and warn when a build cache lives on the same file
/// system (the same device in the mount table — a bind mount of it counts),
/// naming the caches. `free` answers a device's free share and size,
/// `exists` whether a cache is there (a path the agent may not look into
/// counts as there; the mount table decides its file system).
pub fn ceph_mon_fs_checks(mons: &[String], caches: &[String], mounts: &[Mount], free: &dyn Fn(&str) -> Option<(f64, u64)>, exists: &dyn Fn(&str) -> bool, t: &Thresholds) -> Vec<Check> {
    let mut out = Vec::new();
    for mon in mons {
        let name = mon.rsplit('/').next().unwrap_or(mon);
        let id = format!("ceph-mon-fs:{name}");
        let Some(m) = mount_of(mon, mounts) else {
            out.push(Check::new("node", &id, Status::Warn, "disk", mon).output(format!("{name}: {mon} is in no mount of the mount table")));
            continue;
        };
        let fs = mounts.iter().find(|x| x.dev == m.dev && x.root == "/").map(|x| x.target.as_str()).unwrap_or(m.target.as_str());
        let dev = m.source.as_str();
        let shared: Vec<&str> = caches.iter().filter(|c| exists(c)).filter(|c| mount_of(c, mounts).map(|x| x.dev == m.dev).unwrap_or(false)).map(|c| c.as_str()).collect();
        let tail = if shared.is_empty() { "no build cache on it".to_string() } else { format!("build caches on the same file system: {} (op/ao fleet/nodes/install/build-cache-place.sh plan)", shared.join(", ")) };
        let c = match free(&m.dev) {
            None => Check::new("node", &id, Status::Warn, "disk", mon).output(format!("{name} on {fs} ({dev}): free space not measurable; {tail}")),
            Some((pct, total)) => {
                let low = pct < t.ceph_mon_fs_warn_pct;
                let s = if low || !shared.is_empty() { Status::Warn } else { Status::Pass };
                Check::new("node", &id, s, "disk", mon)
                    .value(probes::round1(pct), "% free")
                    .output(format!("{name} on {fs} ({dev}): {pct:.1} % free of {} ({}warn below {} %); {tail}", probes::human(total), if low { "LOW — " } else { "" }, t.ceph_mon_fs_warn_pct))
            }
        };
        out.push(c);
    }
    out
}

/// The size record a build cache carries: aoadm's build directory gets it from
/// its trim (op/ao fleet/nodes/install/build-cache-trim.sh, after every green
/// upgrade), a gate tree's target and home from the gate kit (op/ao
/// fleet/gate/kit/cache-size.py, after every gate run and every clean): its
/// size and its expected size — build-cache-place's number, the one source.
pub const BUILD_CACHE_RECORD: &str = ".ao-cache-size.json";

/// build-cache:<dir> — a build cache above its expected size is warn. The
/// sizes come from the record the trim wrote (`record`: the file's text, or
/// None when the cache has none — then no check: the agent never walks a
/// cache of hundreds of GB).
pub fn build_cache_check(cache: &str, record: Option<&str>) -> Option<Check> {
    let text = record?;
    let id = format!("build-cache:{cache}");
    let Ok(v) = serde_json::from_str::<Value>(text.trim()) else {
        return Some(Check::new("node", &id, Status::Warn, "disk", cache).output(format!("{cache}: the size record {cache}/{BUILD_CACHE_RECORD} is not JSON")));
    };
    let Some(size) = v.get("size_bytes").and_then(Value::as_u64) else {
        return Some(Check::new("node", &id, Status::Warn, "disk", cache).output(format!("{cache}: the size record {cache}/{BUILD_CACHE_RECORD} has no size_bytes")));
    };
    let expected = v.get("expected_bytes").and_then(Value::as_u64).unwrap_or(0);
    let when = v.get("measured_at").and_then(Value::as_str).unwrap_or("?");
    let nonempty = |k: &str| v.get(k).and_then(Value::as_str).filter(|r| !r.is_empty()).map(str::to_string);
    let gate = v.get("by").and_then(Value::as_str) == Some("gate-kit");
    let rel = match (nonempty("release"), nonempty("run")) {
        (Some(r), _) => format!(" after {r}"),
        (None, Some(r)) if gate => format!(" after gate run {r}"),
        _ => String::new(),
    };
    // what makes it small again: a gate tree's clean policy, else the trim of the build directory
    let remedy = if gate { "fleet/gate/gate-node.sh clean (the gate kit's clean policy)" } else { "fleet/nodes/install/build-cache-trim.sh plan" };
    let gb = |b: u64| format!("{:.1} GB", b as f64 / 1e9);
    let (status, text) = if expected == 0 {
        (Status::Pass, format!("{cache}: {} (measured {when}{rel}); no expected size", gb(size)))
    } else if size > expected {
        (Status::Warn, format!("{cache}: {} — ABOVE its expected {} (measured {when}{rel}); {remedy}", gb(size), gb(expected)))
    } else {
        (Status::Pass, format!("{cache}: {} of an expected {} (measured {when}{rel})", gb(size), gb(expected)))
    };
    Some(Check::new("node", &id, status, "disk", cache).value(probes::round1(size as f64 / 1e9), "GB").output(text))
}

/// build-cache:<dir> for every cache of the list, each directory once: a
/// cache reached under two names (on ao02 ~aoops/aogate is a link to
/// /srv/aogate) is checked under the first — by its resolved path and by the
/// names its record lists (`cache`, `paths`). `read` gives a cache's resolved
/// path and its record's text (None: no record, or not readable).
pub fn build_cache_checks(caches: &[String], read: &dyn Fn(&str) -> (String, Option<String>)) -> Vec<Check> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for cache in caches {
        let (real, rec) = read(cache);
        if seen.contains(cache) || seen.contains(&real) {
            continue;
        }
        seen.insert(cache.clone());
        seen.insert(real);
        if let Some(v) = rec.as_deref().and_then(|x| serde_json::from_str::<Value>(x.trim()).ok()) {
            let names = v.get("paths").and_then(Value::as_array).into_iter().flatten().chain(v.get("cache"));
            seen.extend(names.filter_map(Value::as_str).map(str::to_string));
        }
        out.extend(build_cache_check(cache, rec.as_deref()));
    }
    out
}

pub fn node(a: &config::NodeAdapter, t: &Thresholds) -> Vec<Check> {
    if !a.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    // no such file: a kernel without software RAID, nothing to say
    let mdstat = if a.md { std::fs::read_to_string(&a.mdstat).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(String::new()) } else { Err(e) }) } else { Ok(String::new()) };
    let arrays = parse_mdstat(mdstat.as_deref().unwrap_or_default());
    if let Err(e) = &mdstat {
        out.push(Check::new("node", "md", Status::Warn, "disk", &a.mdstat).output(format!("the software RAID arrays cannot be read: {e}")).unseen(&["node:md:*", "node:disk:*", "node:inodes:*"]));
    }
    let mounted = std::fs::read_to_string(&a.mountinfo);
    if let Err(e) = &mounted {
        out.push(Check::new("node", "mounts", Status::Warn, "disk", &a.mountinfo).output(format!("the mount table cannot be read: {e}")).unseen(&["node:disk:*", "node:inodes:*", "node:ceph-mon-fs:*"]));
    }
    let mountinfo = mounted.unwrap_or_default();
    let mut disks = a.disks.clone();
    for m in md_mounts(&mountinfo, &arrays) {
        if !disks.contains(&m) {
            disks.push(m);
        }
    }
    for d in &disks {
        out.extend(probes::disk("node", d, t));
    }
    for arr in &arrays {
        // mdadm --detail answers root only; the agent tries, and goes by /proc/mdstat without it
        let detail = if a.mdstat == config::MDSTAT {
            let o = exec::run(&exec::argv(&["mdadm", "--detail", &format!("/dev/{}", arr.name)]), None, limit(t));
            if o.ok() { parse_mdadm_detail(&o.stdout) } else { None }
        } else {
            None
        };
        out.push(md_check(arr, detail.as_ref()));
    }
    if a.ceph_mon {
        let mounts = parse_mountinfo(&mountinfo);
        let mons = if a.ceph_mon_dirs.is_empty() { mon_mounts(&mounts) } else { a.ceph_mon_dirs.clone() };
        if !mons.is_empty() {
            // the file system's own root first: the mon's bind mount lies below /var/lib/ceph, which the agent may not enter
            let free = |dev: &str| {
                let mut ms: Vec<&Mount> = mounts.iter().filter(|m| m.dev == dev).collect();
                ms.sort_by_key(|m| m.root != "/");
                ms.iter().find_map(|m| probes::statvfs_within(std::path::Path::new(&m.target), limit(t)).ok().map(|(f, _, total)| (f, total)))
            };
            let exists = |p: &str| match std::fs::symlink_metadata(p) {
                Ok(_) => true,
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            };
            out.extend(ceph_mon_fs_checks(&mons, &a.build_caches, &mounts, &free, &exists, t));
        }
    }
    if a.build_cache_size {
        out.extend(build_cache_checks(&a.build_caches, &|cache: &str| {
            let real = std::fs::canonicalize(cache).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| cache.to_string());
            (real, std::fs::read_to_string(std::path::Path::new(cache).join(BUILD_CACHE_RECORD)).ok())
        }));
    }
    out.push(memory_check(std::fs::read_to_string("/proc/meminfo").ok().as_deref().and_then(parse_meminfo), t));
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    out.push(load_check(std::fs::read_to_string("/proc/loadavg").ok().as_deref().and_then(parse_loadavg), cpus, t));
    if a.failed_units {
        let o = exec::run(&exec::argv(&["systemctl", "--failed", "--plain", "--no-legend", "--no-pager"]), None, limit(t));
        if o.ok() {
            let units = parse_failed_units(&o.stdout);
            let show = show_units(&units, t);
            out.extend(failed_unit_checks(&units, &t.failed_units_ignore, &parse_foreign_units(&show), &parse_run_once(&show)));
        } else {
            out.push(Check::new("node", "failed-units", Status::Warn, "unit", "systemctl --failed").output(format!("not readable: {}", o.why())).unseen(&["node:failed-unit:*"]));
        }
    }
    if a.time_sync {
        let o = exec::run(&exec::argv(&["chronyc", "-n", "tracking"]), None, limit(t));
        let parsed = if o.ok() { parse_chrony(&o.stdout) } else { None };
        let parsed = parsed.or_else(|| {
            let td = exec::run(&exec::argv(&["timedatectl", "show", "-p", "NTPSynchronized"]), None, limit(t));
            parse_timedatectl(&td.stdout).map(|s| (0.0, s))
        });
        out.push(clock_check(parsed, t));
    }
    out
}

pub fn memory_check(avail_pct: Option<f64>, t: &Thresholds) -> Check {
    let v = avail_pct.unwrap_or(f64::NAN);
    let s = status::below(v, t.mem_warn_pct, t.mem_fail_pct);
    let c = Check::new("node", "memory", s, "command", "/proc/meminfo");
    match avail_pct {
        Some(p) => c.value((p * 10.0).round() / 10.0, "% available").output(format!("{p:.1} % of memory available (warn below {} %, fail below {} %)", t.mem_warn_pct, t.mem_fail_pct)),
        None => c.output("/proc/meminfo not readable"),
    }
}

pub fn load_check(load5: Option<f64>, cpus: usize, t: &Thresholds) -> Check {
    let per = load5.map(|l| l / cpus.max(1) as f64).unwrap_or(f64::NAN);
    let s = status::above(per, t.load_warn, t.load_fail);
    let c = Check::new("node", "load", s, "command", "/proc/loadavg");
    match load5 {
        Some(l) => c.value((per * 100.0).round() / 100.0, "per cpu").output(format!("load {l:.2} over {cpus} CPU(s) = {per:.2} per CPU (warn above {}, fail above {})", t.load_warn, t.load_fail)),
        None => c.output("/proc/loadavg not readable"),
    }
}

/// What systemd says of the failed `units`. Empty where it does not say:
/// then every one counts as a service of the estate.
fn show_units(units: &[String], t: &Thresholds) -> String {
    if units.is_empty() {
        return String::new();
    }
    let mut argv = vec!["systemctl", "show", "--no-pager", "-p", "Id,FragmentPath,DropInPaths,Type,RemainAfterExit", "--"];
    argv.extend(units.iter().map(String::as_str));
    let o = exec::run(&exec::argv(&argv), None, limit(t));
    if o.ok() { o.stdout } else { String::new() }
}

/// `systemctl show` of units → those that run once and end (`oneshot`, with
/// nothing that stays after it): a scan, a backup, a cleaner. A run that ended
/// badly takes nothing away that work on the node could need.
pub fn parse_run_once(show: &str) -> Vec<String> {
    show.split("\n\n")
        .filter_map(|block| {
            let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().trim();
            let id = get("Id");
            (!id.is_empty() && get("Type") == "oneshot" && get("RemainAfterExit") == "no").then(|| id.to_string())
        })
        .collect()
}

/// `systemctl show` of units (one block each) → those of the operating
/// system: the unit file lies where its packages put them (`/usr/lib/systemd`),
/// nobody changed it on this node (no drop-in outside `/usr/lib`), and it is
/// none of AO's (`ao-*`). What the node's own configuration made or changed
/// (`/etc`, a quadlet, a transient unit) is the estate's: Ceph's units, the
/// proxy, OpenBao, the certificate sync.
pub fn parse_foreign_units(show: &str) -> Vec<String> {
    let vendor = |p: &str| p.starts_with("/usr/lib/systemd/") || p.starts_with("/lib/systemd/");
    show.split("\n\n")
        .filter_map(|block| {
            let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().trim();
            let id = get("Id");
            (!id.is_empty() && !id.starts_with("ao-") && vendor(get("FragmentPath")) && get("DropInPaths").split_whitespace().all(vendor)).then(|| id.to_string())
        })
        .collect()
}

/// One check per failed unit (`failed-unit:<name>`), else one pass: a fail,
/// or a warning for a unit of the operating system that is not AO's
/// (`foreign`) — a fail of the component `node` stops the workload engine on
/// the node, and a printer's upgrade script that failed is no reason for that
/// (ao02, 2026-12-26). The allow-list decides which of them are known and
/// accepted; `ignore` (setting hlth.node.failed-units.ignore: names or globs)
/// are units that are not AO's concern — named in the summary, no check of
/// their own. A unit that runs once (`once`) fails like any other and is an
/// alarm, and it does not close the node ([`crate::fitness::admission`]):
/// a finding of the virus scanner had stopped all work on ao03 (2026-12-31).
pub fn failed_unit_checks(all: &[String], ignore: &[String], foreign: &[String], once: &[String]) -> Vec<Check> {
    let (ignored, units): (Vec<String>, Vec<String>) = all.iter().cloned().partition(|u| ignore.iter().any(|p| crate::allow::glob(p, u)));
    let also = if ignored.is_empty() { String::new() } else { format!(" (ignored by hlth.node.failed-units.ignore: {})", ignored.join(", ")) };
    if units.is_empty() {
        return vec![Check::new("node", "failed-units", Status::Pass, "unit", "systemctl --failed").value(0, "units").output(format!("no failed unit{also}"))];
    }
    let mut out = vec![Check::new("node", "failed-units", Status::Pass, "unit", "systemctl --failed").value(units.len() as u64, "units").output(format!("{} failed unit(s): {}{also}", units.len(), units.join(", ")))];
    for u in &units {
        let (s, whose) = if foreign.contains(u) { (Status::Warn, " (a unit of the operating system, none of AO's: a warning)") } else { (Status::Fail, "") };
        let (kind, how) = if once.contains(u) { (crate::fitness::RUN_ONCE, " (it runs once and ends: an alarm, the node goes on taking work)") } else { ("unit", "") };
        out.push(Check::new("node", &format!("failed-unit:{u}"), s, kind, u).output(format!("{u} is failed{whose}{how}")));
    }
    out
}

pub fn clock_check(parsed: Option<(f64, bool)>, t: &Thresholds) -> Check {
    match parsed {
        Some((ms, sync)) => {
            let s = status::clock(ms, sync, t.clock_warn_ms, t.clock_fail_ms);
            Check::new("node", "time-sync", s, "command", "chronyc tracking")
                .value((ms * 10.0).round() / 10.0, "ms")
                .output(format!("clock offset {ms:.1} ms, {} (warn above {} ms, fail above {} ms)", if sync { "synchronised" } else { "NOT synchronised" }, t.clock_warn_ms, t.clock_fail_ms))
        }
        None => Check::new("node", "time-sync", Status::Warn, "command", "chronyc tracking").output("the time source is not readable (chronyc, timedatectl)"),
    }
}

// ── Ceph ─────────────────────────────────────────────────────────────

/// `ceph health --format json` → (status, the checks' summaries).
pub fn parse_ceph_health(text: &str) -> Option<(Status, Vec<String>)> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let s = Status::parse(v.get("status")?.as_str()?)?;
    let mut why: Vec<String> = v
        .get("checks")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, c)| format!("{k}: {}", c.pointer("/summary/message").and_then(Value::as_str).unwrap_or(""))).collect())
        .unwrap_or_default();
    why.sort();
    Some((s, why))
}

/// `ceph quorum_status --format json` → (in quorum, monitors, the missing).
pub fn parse_ceph_quorum(text: &str) -> Option<(usize, usize, Vec<String>)> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let inq: Vec<String> = v.get("quorum_names")?.as_array()?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    let mons: Vec<String> = v.pointer("/monmap/mons")?.as_array()?.iter().filter_map(|m| m.get("name").and_then(Value::as_str).map(String::from)).collect();
    let missing = mons.iter().filter(|m| !inq.contains(m)).cloned().collect();
    Some((inq.len(), mons.len(), missing))
}

/// `ceph osd stat --format json` → (osds, up, in).
pub fn parse_ceph_osd(text: &str) -> Option<(u64, u64, u64)> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let v = v.get("osdmap").unwrap_or(&v);
    Some((v.get("num_osds")?.as_u64()?, v.get("num_up_osds")?.as_u64()?, v.get("num_in_osds")?.as_u64()?))
}

pub fn ceph(c: &config::Ceph, t: &Thresholds) -> Vec<Check> {
    let prefix: Vec<String> = if c.command.is_empty() { vec!["ceph".into()] } else { c.command.clone() };
    let call = |args: &[&str]| {
        let mut a = prefix.clone();
        a.extend(exec::argv(args));
        a.extend(exec::argv(&["--format", "json", "--connect-timeout", &t.probe_timeout_s.to_string()]));
        exec::run(&a, None, limit(t) + Duration::from_secs(2))
    };
    let h = call(&["health"]);
    let q = call(&["quorum_status"]);
    let o = call(&["osd", "stat"]);
    ceph_checks(&h, &q, &o)
}

pub fn ceph_checks(h: &exec::Output, q: &exec::Output, o: &exec::Output) -> Vec<Check> {
    let mut out = Vec::new();
    out.push(match h.ok().then(|| parse_ceph_health(&h.stdout)).flatten() {
        Some((s, why)) => Check::new("ceph", "health", s, "command", "ceph health").output(if why.is_empty() { "HEALTH_OK".to_string() } else { why.join("; ") }).detail(&h.stdout),
        None => Check::new("ceph", "health", Status::Fail, "command", "ceph health").output(format!("ceph health: no answer — {}", h.why())),
    });
    out.push(match q.ok().then(|| parse_ceph_quorum(&q.stdout)).flatten() {
        Some((n, m, missing)) => {
            let mut o = format!("{n} of {m} monitors in quorum");
            if !missing.is_empty() {
                o.push_str(&format!(" — out: {}", missing.join(", ")));
            }
            Check::new("ceph", "quorum", status::quorum(n, m), "quorum", "ceph quorum_status").value(n as u64, "monitors").output(o)
        }
        None => Check::new("ceph", "quorum", Status::Fail, "quorum", "ceph quorum_status").output(format!("no quorum answer — {}", q.why())),
    });
    out.push(match o.ok().then(|| parse_ceph_osd(&o.stdout)).flatten() {
        Some((n, up, inn)) => {
            let s = if n == 0 || up == 0 { Status::Fail } else if up < n || inn < n { Status::Warn } else { Status::Pass };
            Check::new("ceph", "osds", s, "command", "ceph osd stat").value(up, "up").output(format!("{up} of {n} OSDs up, {inn} in"))
        }
        None => Check::new("ceph", "osds", Status::Fail, "command", "ceph osd stat").output(format!("no OSD answer — {}", o.why())),
    });
    out
}

// ── PostgreSQL / pg_auto_failover ────────────────────────────────────

/// One node of a formation (`pg_autoctl show state --json`).
#[derive(Debug, Clone, PartialEq)]
pub struct PgNode {
    pub name: String,
    pub current: String,
    pub assigned: String,
    pub healthy: bool,
}

pub fn parse_pgaf_state(text: &str) -> Option<Vec<PgNode>> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let arr = v.as_array().or_else(|| v.get("nodes").and_then(Value::as_array))?;
    Some(
        arr.iter()
            .map(|n| PgNode {
                name: n.get("nodename").or_else(|| n.get("node_name")).or_else(|| n.get("nodehost")).and_then(Value::as_str).unwrap_or("?").to_string(),
                current: n.get("current_group_state").or_else(|| n.get("reported_state")).and_then(Value::as_str).unwrap_or("").to_string(),
                assigned: n.get("assigned_group_state").or_else(|| n.get("assigned_state")).and_then(Value::as_str).unwrap_or("").to_string(),
                healthy: n.get("health").map(|h| h.as_i64() == Some(1) || h.as_bool() == Some(true)).unwrap_or(true),
            })
            .collect(),
    )
}

/// THE FORMATION'S RULE: a primary (current = assigned = primary, single
/// or wait_primary) and every standby `secondary` and healthy = pass; a
/// standby lagging, down or in another state, or the primary waiting for
/// one (wait_primary) = warn; no primary = fail. The monitor not answering
/// = warn, and whether there is a primary is not known then: what it said of
/// the primary and the standbys last stays (a fail stays a fail).
pub fn formation_checks(name: &str, nodes: Option<&[PgNode]>, why: &str) -> Vec<Check> {
    let comp = format!("pg-{name}");
    let Some(nodes) = nodes else {
        return vec![Check::new(&comp, "monitor", Status::Warn, "command", "pg_autoctl show state").output(format!("formation {name}: the monitor does not answer — {why}")).unseen(&[&format!("{comp}:*")])];
    };
    let primary = nodes.iter().find(|n| matches!(n.current.as_str(), "primary" | "single" | "wait_primary") && n.current == n.assigned);
    let mut out = vec![Check::new(&comp, "monitor", Status::Pass, "command", "pg_autoctl show state").value(nodes.len() as u64, "nodes").output(format!("formation {name}: the monitor answers ({} node(s))", nodes.len()))];
    out.push(match primary {
        Some(p) if p.current == "wait_primary" => Check::new(&comp, "primary", Status::Warn, "quorum", name).output(format!("{} is primary and waits for a standby (wait_primary)", p.name)),
        Some(p) => Check::new(&comp, "primary", Status::Pass, "quorum", name).output(format!("{} is primary", p.name)),
        None => Check::new(&comp, "primary", Status::Fail, "quorum", name).output(format!("formation {name}: no primary — {}", nodes.iter().map(|n| format!("{} {}→{}", n.name, n.current, n.assigned)).collect::<Vec<_>>().join(", "))),
    });
    let standbys: Vec<&PgNode> = nodes.iter().filter(|n| primary.is_none_or(|p| p.name != n.name)).collect();
    let good = standbys.iter().filter(|n| n.current == "secondary" && n.assigned == "secondary" && n.healthy).count();
    let s = if standbys.is_empty() { Status::Warn } else if good == standbys.len() { Status::Pass } else { Status::Warn };
    let bad: Vec<String> = standbys.iter().filter(|n| !(n.current == "secondary" && n.assigned == "secondary" && n.healthy)).map(|n| format!("{} {}→{}{}", n.name, n.current, n.assigned, if n.healthy { "" } else { " (unhealthy)" })).collect();
    out.push(Check::new(&comp, "standbys", s, "quorum", name).value(good as u64, "in sync").output(if bad.is_empty() { format!("{good} of {} standby(s) in sync", standbys.len()) } else { format!("{good} of {} standby(s) in sync — {}", standbys.len(), bad.join(", ")) }));
    out
}

pub fn formation(f: &config::Formation, t: &Thresholds) -> Vec<Check> {
    let a = if f.command.is_empty() { exec::argv(&["pg_autoctl", "show", "state", "--formation", &f.name, "--json"]) } else { f.command.clone() };
    let o = exec::run(&a, None, limit(t));
    let nodes = if o.ok() { parse_pgaf_state(&o.stdout) } else { None };
    let mut out = formation_checks(&f.name, nodes.as_deref(), &o.why());
    if nodes.is_none() && o.ok() {
        out[0].output = format!("formation {}: the state does not read as JSON", f.name);
    }
    if !f.pooler.is_empty() {
        out.push(probes::port(&format!("pg-{}", f.name), "pooler", &f.pooler, limit(t)));
    }
    out
}

// ── idra: the Raft groups of its three nodes ─────────────────────────

/// THE CHECK idra:cluster from `aoex idra show raft --output json`
/// (`{groups, fail, warn, status}`): a group without a leader or without a
/// majority of its voters answering = fail; a node down, a learner, a node
/// behind its leader by more than idra.raft.max-lag = warn; else pass. The
/// command exits 1 on any finding: its JSON is read all the same. No JSON =
/// fail (the groups are not seen).
pub fn idra_check(stdout: &str, why: &str) -> Check {
    let src = "aoex idra show raft";
    let Some(v) = serde_json::from_str::<Value>(stdout.trim()).ok().filter(|v| v.get("groups").is_some()) else {
        return Check::new("idra", "cluster", Status::Fail, "quorum", src).output(format!("the Raft groups are not seen — {why}"));
    };
    let list = |k: &str| v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>()).unwrap_or_default();
    let (fail, warn) = (list("fail"), list("warn"));
    let groups: Vec<String> = v["groups"]
        .as_array()
        .map(|a| a.iter().map(|g| format!("{} led by {}", g["group"].as_str().unwrap_or("?"), g["leader"].as_u64().map(|l| format!("node {l}")).unwrap_or_else(|| "nobody".into()))).collect())
        .unwrap_or_default();
    let status = if !fail.is_empty() { Status::Fail } else if !warn.is_empty() { Status::Warn } else { Status::Pass };
    let mut o = groups.join(", ");
    let found: Vec<String> = fail.into_iter().chain(warn).collect();
    if !found.is_empty() {
        o.push_str(&format!(" — {}", found.join("; ")));
    }
    Check::new("idra", "cluster", status, "quorum", src).output(o).detail(stdout)
}

pub fn idra(i: &config::Idra, t: &Thresholds) -> Check {
    let a = if i.command.is_empty() { exec::argv(&["aoex", "idra", "show", "raft", "--output", "json"]) } else { i.command.clone() };
    let o = exec::run(&a, None, limit(t) + Duration::from_secs(10));
    idra_check(&o.stdout, &o.why())
}

// ── members: Keycloak, Pomerium, Wiki.js, the GUI daemons ───────────

/// The rule over members' checks: one more check `<rule>` with
/// `status::members` ("any one of three may be down" = warn; none = fail).
pub fn members_rule(component: &str, rule: &str, member_checks: &[Check]) -> Check {
    let total = member_checks.len();
    let ready = member_checks.iter().filter(|c| c.status == Status::Pass).count();
    let down: Vec<String> = member_checks.iter().filter(|c| c.status != Status::Pass).map(|c| c.check.split(':').next_back().unwrap_or(&c.check).to_string()).collect();
    let mut o = format!("{ready} of {total} ready");
    if !down.is_empty() {
        o.push_str(&format!(" — not: {}", down.join(", ")));
    }
    Check::new(component, rule, status::members(ready, total), "request", component).value(ready as u64, "ready").output(o)
}

/// Keycloak: `GET <url>` (the management `/health/ready`) on every node.
pub fn keycloak(m: &config::Members, t: &Thresholds) -> Vec<Check> {
    let members: Vec<Check> = m
        .urls
        .iter()
        .map(|u| {
            let (n, url) = config::named(u, "");
            let url = if url.ends_with("/health/ready") { url } else { format!("{}/health/ready", url.trim_end_matches('/')) };
            probes::request("keycloak", &format!("ready:{n}"), &url, "", limit(t)).about(&n)
        })
        .collect();
    let rule = members_rule("keycloak", "ready", &members);
    let mut out = members;
    out.push(rule);
    out
}

/// Pomerium: every node's entry answers (a GET; any HTTP answer below 500
/// is the proxy serving — it redirects to the login).
pub fn pomerium(m: &config::Members, t: &Thresholds) -> Vec<Check> {
    let members: Vec<Check> = m
        .urls
        .iter()
        .map(|u| {
            let (n, url) = config::named(u, "");
            let h = exec::get(&url, limit(t), None);
            let s = match h.code {
                Some(c) if c < 500 => Status::Pass,
                _ => Status::Fail,
            };
            let o = match (&h.error, h.code) {
                (Some(e), _) => format!("{url}: no answer — {e}"),
                (None, c) => format!("{url}: HTTP {}", c.unwrap_or(0)),
            };
            Check::new("pomerium", &format!("entry:{n}"), s, "request", &url).value(h.millis as u64, "ms").output(o).about(&n)
        })
        .collect();
    let rule = members_rule("pomerium", "entry", &members);
    let mut out = members;
    out.push(rule);
    out
}

/// HAProxy's stats CSV → the servers and those not UP (`pxname/svname
/// status`). The FRONTEND and BACKEND rows are a proxy's aggregates, no
/// server (found live against HAProxy 3.2: a backend of two servers, one
/// down, read "1 of 3 server(s) not up").
pub fn parse_haproxy_csv(text: &str) -> Option<(usize, Vec<String>)> {
    let mut lines = text.lines();
    let head = lines.next()?.trim_start_matches("# ");
    let cols: Vec<&str> = head.split(',').collect();
    let (ip, is, ist) = (cols.iter().position(|c| *c == "pxname")?, cols.iter().position(|c| *c == "svname")?, cols.iter().position(|c| *c == "status")?);
    let mut total = 0;
    let mut down = Vec::new();
    for l in lines.filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() <= ist || f[is] == "FRONTEND" || f[is] == "BACKEND" {
            continue;
        }
        total += 1;
        let st = f[ist];
        if !(st.starts_with("UP") || st == "OPEN" || st == "no check") {
            down.push(format!("{}/{} {st}", f[ip], f[is]));
        }
    }
    Some((total, down))
}

pub fn haproxy(h: &config::Haproxy, t: &Thresholds, now: std::time::SystemTime) -> Vec<Check> {
    let mut out = Vec::new();
    for p in &h.ports {
        out.push(probes::port("haproxy", &format!("port:{p}"), p, limit(t)));
    }
    if !h.stats.is_empty() {
        let r = exec::get(&h.stats, limit(t), None);
        out.push(haproxy_stats_check(&h.stats, r.code.filter(|c| *c == 200).and_then(|_| parse_haproxy_csv(&r.body)), r.error.as_deref().unwrap_or("not a stats CSV")));
    }
    if !h.certsync.is_empty() {
        let age = std::fs::metadata(&h.certsync).and_then(|m| m.modified()).ok().map(|m| now.duration_since(m).unwrap_or_default().as_secs_f64() / 60.0);
        out.push(certsync_check(&h.certsync, age, t));
    }
    out
}

pub fn haproxy_stats_check(url: &str, parsed: Option<(usize, Vec<String>)>, why: &str) -> Check {
    match parsed {
        Some((0, _)) => Check::new("haproxy", "backends", Status::Warn, "request", url).value(0u64, "servers").output("no server behind any backend: nothing is served"),
        Some((n, down)) if down.is_empty() => Check::new("haproxy", "backends", Status::Pass, "request", url).value(n as u64, "servers").output(format!("{n} server(s) up")),
        Some((n, down)) => Check::new("haproxy", "backends", if down.len() >= n { Status::Fail } else { Status::Warn }, "request", url).value((n - down.len().min(n)) as u64, "servers").output(format!("{} of {n} server(s) not up: {}", down.len(), down.join(", "))),
        None => Check::new("haproxy", "backends", Status::Fail, "request", url).output(format!("{url}: no stats — {why}")),
    }
}

pub fn certsync_check(path: &str, age_min: Option<f64>, t: &Thresholds) -> Check {
    match age_min {
        Some(a) => Check::new("haproxy", "cert-sync", status::above(a, t.certsync_warn_min, f64::INFINITY), "command", path).value(a.round(), "minutes").output(format!("certificate sync {a:.0} min ago (warn after {} min)", t.certsync_warn_min)),
        None => Check::new("haproxy", "cert-sync", Status::Warn, "command", path).output(format!("{path}: the certificate sync never wrote")),
    }
}

/// Wiki.js: a page read through each instance's own pool (not its health URL).
pub fn wikijs(w: &config::Wikijs, t: &Thresholds) -> Vec<Check> {
    let page = if w.page.is_empty() { "/" } else { &w.page };
    let expect = if w.expect.is_empty() { "<title>" } else { &w.expect };
    let members: Vec<Check> = w
        .urls
        .iter()
        .map(|u| {
            let (n, url) = config::named(u, "");
            let full = format!("{}{}", url.trim_end_matches('/'), wikijs_page(page, &url));
            probes::request("wikijs", &format!("page:{n}"), &full, expect, limit(t)).about(&n)
        })
        .collect();
    let rule = members_rule("wikijs", "serving", &members);
    let mut out = members;
    out.push(rule);
    out
}

/// The page of one instance: `{host}` stands for the instance URL's host (Wiki.js 3 answers
/// `/_api/sites/<host>` with the site of that host name).
pub fn wikijs_page(page: &str, url: &str) -> String {
    let host = url.split("://").last().unwrap_or(url).split(['/', ':']).next().unwrap_or("");
    page.replace("{host}", host)
}

/// One worker of the estate supervisor's state file (`estate.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct Worker {
    pub family: String,
    pub port: u16,
    pub state: String,
    pub last_reason: String,
}

/// `estate.json` → (the supervisor's pid, its workers).
pub fn parse_estate(text: &str) -> Option<(u32, Vec<Worker>)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let pid = v.pointer("/supervisor/pid")?.as_u64()? as u32;
    let workers = v
        .get("workers")?
        .as_array()?
        .iter()
        .filter_map(|w| {
            Some(Worker {
                family: w.get("family")?.as_str()?.to_string(),
                port: w.get("port").and_then(Value::as_u64).unwrap_or(0) as u16,
                state: w.get("state").and_then(Value::as_str).unwrap_or("").to_string(),
                last_reason: w.get("last_reason").and_then(Value::as_str).unwrap_or("").to_string(),
            })
        })
        .collect();
    Some((pid, workers))
}

/// A worker NOT running is never probed (a connect wakes it): idle =
/// pass (asleep by design), starting / stopping = pass (in passing),
/// backoff / bind-failed = fail. `None`: running — probe it.
pub fn worker_without_probe(w: &Worker) -> Option<Check> {
    let name = format!("daemon:{}", w.family);
    let target = format!("estate worker {} (port {})", w.family, w.port);
    match w.state.as_str() {
        "running" => None,
        "idle" => Some(Check::new("gui", &name, Status::Pass, "unit", &target).output(format!("{}: asleep (idle by design; not woken)", w.family))),
        "starting" | "stopping" => Some(Check::new("gui", &name, Status::Pass, "unit", &target).output(format!("{}: {}", w.family, w.state))),
        s => Some(Check::new("gui", &name, Status::Fail, "unit", &target).output(format!("{}: {s}{}", w.family, if w.last_reason.is_empty() { String::new() } else { format!(" — {}", w.last_reason) }))),
    }
}

/// The AO GUI daemons: the estate supervisor's workers (from its state
/// file — RUNNING workers probed at `/health`, else `/healthz`; the others
/// judged by their state, never woken) and the daemons named by URL.
pub fn gui(g: &config::Gui, data: &std::path::Path, t: &Thresholds) -> Vec<Check> {
    let mut out = Vec::new();
    let path = if g.estate.is_empty() { data.join("state/guip/estate/estate.json") } else { std::path::PathBuf::from(&g.estate) };
    let host = std::env::var("AO_GUIP_PROBE_HOST").ok().filter(|h| !h.is_empty()).unwrap_or_else(|| "127.0.0.1".into());
    match std::fs::read_to_string(&path).ok().as_deref().and_then(parse_estate) {
        Some((pid, workers)) => {
            if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
                out.push(Check::new("gui", "estate", Status::Fail, "unit", &path.display().to_string()).output(format!("the estate supervisor (pid {pid}) does not run — every family's GUI is down")));
            } else {
                out.push(Check::new("gui", "estate", Status::Pass, "unit", &path.display().to_string()).value(workers.len() as u64, "workers").output(format!("the estate supervisor (pid {pid}) runs, {} worker(s) running of {}", workers.iter().filter(|w| w.state == "running").count(), workers.len())));
                for w in &workers {
                    out.push(match worker_without_probe(w) {
                        Some(c) => c,
                        None => {
                            let base = format!("http://{host}:{}", w.port);
                            probe_daemon("gui", &w.family, &base, t)
                        }
                    });
                }
            }
        }
        None if g.urls.is_empty() => out.push(Check::new("gui", "estate", Status::Warn, "unit", &path.display().to_string()).output(format!("{}: no estate supervisor state — the GUI daemons go unchecked", path.display()))),
        None => {}
    }
    for u in &g.urls {
        let (fam, base) = config::named(u, "");
        out.push(probe_daemon("gui", &fam, base.trim_end_matches('/'), t));
    }
    // the logins the GUI takes: the account store's records
    out.extend(accounts_check(data));
    out.extend(accounts_store_check());
    out
}

/// THE ACCOUNT STORE'S RECORDS of the estate whose data root is `data`
/// (`usrl_lib::users_file_in`: `AO_USERS_FILE`, else `<data>/ao/users.toml`),
/// judged by user's own read-only check — the rule `aoex usrm check
/// accounts` runs (`usrl_lib::account_check::check_store_file`: no session
/// plane opened, nothing written, no hash leaves it): a finding (a record
/// no login can use, a password no hash matches, a link without its record
/// or to a provider the identity file lacks) → WARN with the names; none →
/// PASS; no store, or one this account cannot read → none (local mode); a
/// store that does not parse → FAIL.
pub fn accounts_check(data: &std::path::Path) -> Option<Check> {
    let path = usrl_lib::users_file_in(data);
    let target = path.display().to_string();
    Some(match usrl_lib::account_check::check_store_file(&path, &usrl_lib::identity::default_identity_path())? {
        Err(e) => Check::new("gui", "accounts", Status::Fail, "file", &target).output(e),
        Ok(c) if c.findings.is_empty() => Check::new("gui", "accounts", Status::Pass, "file", &target).value(c.accounts as u64, "accounts").output(format!("{} account record(s), {} proven by a provider, every one usable", c.accounts, c.linked)),
        Ok(c) => {
            let named: Vec<String> = c.findings.iter().map(|f| format!("{} ({})", f.account, f.finding)).collect();
            Check::new("gui", "accounts", Status::Warn, "file", &target)
                .value(c.findings.len() as u64, "unusable")
                .output(format!("{} finding(s) of {} account record(s): {} — `aoex usrm check accounts` names each way out (`aoex usrm bind local-account --user <name> --provider <p>` for a record without a password and without a provider link)", c.findings.len(), c.accounts, named.join(" ")))
        }
    })
}

/// THE STORE THE NODES HOLD THE ACCOUNTS IN (`user.store.kind` = cluster):
/// a majority answers → PASS; none does → FAIL with the time of the last
/// answer (nobody signs in anew and nothing is changed until then); this
/// node stands apart, or its setting contradicts the store → FAIL; accounts
/// in files → no check.
pub fn accounts_store_check() -> Option<Check> {
    use fndn_prim::shared::{self, Side};
    let c = |s: Status| Check::new("gui", "accounts-store", s, "store", "accounts");
    match shared::side() {
        Ok(Side::Files) => None,
        Ok(Side::Store) if shared::ACCOUNTS.has_majority() => Some(c(Status::Pass).output("a majority of the nodes answers")),
        Ok(Side::Store) => {
            let since = shared::confirmed_at().map_or("never".to_string(), |t| fndn_prim::time::rfc3339(t as i64));
            Some(c(Status::Fail).output(format!("no majority of the nodes answers for the accounts, last at {since}: nobody signs in anew and nothing is changed here until a second node is back (`aoex usrm show accounts-store`)")))
        }
        Ok(Side::Alone) => Some(c(Status::Warn).output("this node goes on alone: what is changed here counts here only (`aoex usrm show accounts-store`)")),
        Ok(Side::Apart) => Some(c(Status::Fail).output("this node went on alone and the others run together: nobody signs in here until it is joined again (`aoex usrm join accounts --finish true`)")),
        Err(e) => Some(c(Status::Fail).output(e.to_string())),
    }
}

/// THE GLOBAL ACCOUNTS IN STEP ON EVERY NODE (USER 12-22, after a global
/// account enabled again at Keycloak and on ao01 stayed disabled in AO's
/// record on ao02): hourly, `aoex usrm check global-accounts --output json`
/// as its owner says it (Keycloak's state and every node's record compared,
/// the rule usrm keeps). `gui:accounts-in-step`: every account in step →
/// PASS; an account whose enabled / disabled or existence differs between
/// Keycloak and a node (a person refused or let in on one node only) →
/// FAIL with the accounts and nodes named; another field differs, a node
/// does not answer, Keycloak not readable → WARN; usrm not installed or no
/// account store on this node → no check; usrm not answering → WARN.
pub fn accounts_in_step(data: &std::path::Path, t: &Thresholds) -> Vec<Check> {
    if !usrl_lib::users_file_in(data).is_file() {
        return Vec::new();
    }
    let call = fndn_prim::call::Call::family_named("usrm").args(["check", "global-accounts", "--output", "json"]).optional().as_service().timeout(Duration::from_secs((t.probe_timeout_s.max(1) * 12).min(600)));
    accounts_in_step_outcome(&call.run())
}

/// What became of usrm's check, as the check (none: usrm not installed).
pub fn accounts_in_step_outcome(o: &fndn_prim::call::Outcome) -> Vec<Check> {
    use fndn_prim::call::Outcome;
    const CMD: &str = "aoex usrm check global-accounts";
    let c = |st: Status| Check::new("gui", "accounts-in-step", st, "command", CMD);
    let unknown = |why: String| vec![c(Status::Warn).output(format!("the global accounts across the nodes are not known: {why}"))];
    let (stdout, code, stderr) = match o {
        Outcome::Absent(_) => return Vec::new(),
        Outcome::Exited(e) => (e.stdout_text(), e.code(), e.stderr_text()),
        Outcome::Failed(why) => return unknown(why.clone()),
        Outcome::TimedOut { after, .. } => return unknown(format!("`{CMD}` did not answer within {} s", after.as_secs())),
    };
    match serde_json::from_str::<Value>(stdout.trim()) {
        Ok(v) if v.get("accounts").is_some() => vec![accounts_in_step_of(&v)],
        _ => unknown(format!("`{CMD}` ended with exit {} — {}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()), stderr.trim().lines().last().unwrap_or_default())),
    }
}

/// The check of usrm's report (its JSON).
pub fn accounts_in_step_of(v: &Value) -> Check {
    let c = |st: Status| Check::new("gui", "accounts-in-step", st, "command", "aoex usrm check global-accounts");
    let accounts = v.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    let nodes: Vec<String> = v.get("nodes").and_then(Value::as_array).map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let off: Vec<&Value> = accounts.iter().filter(|a| a.get("in_step").and_then(Value::as_bool) == Some(false)).collect();
    let state_off = off.iter().any(|a| a.get("differences").and_then(Value::as_array).is_some_and(|d| d.iter().any(|x| x.get("field").and_then(Value::as_str) == Some("state"))));
    let mut said: Vec<String> = off.iter().map(|a| format!("{} ({})", a.get("user").and_then(Value::as_str).unwrap_or(""), a.get("short").and_then(Value::as_str).unwrap_or(""))).collect();
    for u in v.get("unreachable").and_then(Value::as_array).into_iter().flatten() {
        said.push(format!("the node {} does not answer", u.get("node").and_then(Value::as_str).unwrap_or("")));
    }
    let realm = v.pointer("/realm/state").and_then(Value::as_str).unwrap_or("");
    if realm.starts_with("unreadable") {
        said.push(format!("keycloak {realm}"));
    }
    let all_in = v.get("in_step").and_then(Value::as_bool).unwrap_or(false);
    let st = if all_in {
        Status::Pass
    } else if state_off {
        Status::Fail
    } else {
        Status::Warn
    };
    let check = c(st).value(off.len() as u64, "accounts not in step");
    if all_in {
        check.output(format!("{} global account(s) in step on {} and Keycloak ({})", accounts.len(), nodes.join(", "), if realm.is_empty() { "?" } else { realm }))
    } else {
        check.output(format!("{} — `aoex usrm check global-accounts --user <name>` shows every side, `--repair true` brings the nodes in step (Keycloak wins for enabled, the nodes' majority for AO's own fields)", said.join("; ")))
    }
}

/// How long an engine's unit may be on its way (a restart) before that is a
/// failure. With the cheap interval of 60 s a unit that went down is told
/// after less than two minutes: at most one look finds it younger.
const UNIT_GRACE: Duration = Duration::from_secs(45);

/// THE ENGINES' UNITS ON THIS NODE. `systemctl --failed` does not name a
/// unit that systemd wants to start again and cannot (`activating
/// (auto-restart-queued)`: its processes gone, its cgroup frozen — ao01,
/// 2026-12-25, four hours) nor one that is only stopped; and what runs under
/// an engine (moni's standing watch) says nothing when the engine is down.
/// This agent is a unit of its own. AO's other units (`ao-*`) are asked for the
/// one state no other check shows: frozen.
pub fn engine_units(units: &[String], t: &Thresholds) -> Vec<Check> {
    if units.is_empty() {
        return Vec::new();
    }
    let mut argv = vec!["systemctl", "show", "--no-pager", "-p", "Id,LoadState,UnitFileState,ActiveState,SubState,Result,ConditionResult,FreezerState,NRestarts,StateChangeTimestampMonotonic"];
    argv.extend(units.iter().map(String::as_str));
    argv.push("ao-*.service");
    let o = exec::run(&exec::argv(&argv), None, limit(t));
    // no systemd here: `failed-units` says so
    if !o.ok() {
        return Vec::new();
    }
    let up = std::fs::read_to_string("/proc/uptime").ok().and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(f64::MAX);
    // one the pattern names too is said once
    let mut seen = std::collections::BTreeSet::new();
    let (mut engines, mut others) = (Vec::new(), Vec::new());
    for b in o.stdout.split("\n\n") {
        let id = b.lines().find_map(|l| l.strip_prefix("Id=")).unwrap_or_default().trim();
        if seen.insert(id.to_string()) {
            if units.iter().any(|u| u == id) { &mut engines } else { &mut others }.push(b);
        }
    }
    let mut out = engine_unit_checks(&engines.join("\n\n"), up, t);
    out.extend(frozen_unit_checks(&others.join("\n\n"), up));
    out
}

/// What frees a unit that systemd keeps frozen.
fn frozen_way_out(id: &str) -> String {
    format!(" — its cgroup is frozen: `systemctl thaw {id}`; killed while it was frozen (a backup's write pause and its watchdog) systemd refuses that and every start: `sudo bash <op/ao>/deploy/host/free-frozen-unit.sh {id}` frees and starts it")
}

/// `systemctl show` of AO's units (one block each) at the uptime `up`: one
/// fail per FROZEN unit (`engines:frozen-unit:<unit>`), nothing for the
/// others. A backup's write pause freezes them for seconds: the check has to
/// fail in `hlth.hold.fail` looks in a row (two minutes) before it is told; a
/// unit that is not active either will not come back by itself and is told at
/// once. Of the component `engines`, not `node`: it stops no work on the node.
pub fn frozen_unit_checks(show: &str, up: f64) -> Vec<Check> {
    show.split("\n\n")
        .filter_map(|block| {
            let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().trim();
            let (id, active) = (get("Id"), get("ActiveState"));
            if id.is_empty() || !get("FreezerState").starts_with("fr") {
                return None;
            }
            let age = (up - get("StateChangeTimestampMonotonic").parse::<f64>().unwrap_or(0.0) / 1e6).max(0.0);
            let mut c = Check::new("engines", &format!("frozen-unit:{id}"), Status::Fail, "unit", id).detail(block.trim());
            c = c.output(format!("{id}: frozen, {active} ({}){}", get("SubState"), frozen_way_out(id)));
            c.stands = active != "active" && age >= UNIT_GRACE.as_secs_f64();
            Some(c)
        })
        .collect()
}

/// `systemctl show` of the engines' units (one block each) at the uptime
/// `up`: a unit that is enabled has to be active.
pub fn engine_unit_checks(show: &str, up: f64, t: &Thresholds) -> Vec<Check> {
    let mut out = Vec::new();
    for block in show.split("\n\n") {
        let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or_default().trim();
        let (id, active, sub) = (get("Id"), get("ActiveState"), get("SubState"));
        // not installed, or not meant to run (disabled, masked)
        if id.is_empty() || get("LoadState") == "not-found" || !get("UnitFileState").starts_with("enabled") {
            continue;
        }
        let check = |s: Status| Check::new("engines", &format!("unit:{id}"), s, "unit", id).detail(block.trim());
        // its own start condition said no (ao-wlen-sched in the tiny mode)
        if active == "inactive" && (get("ConditionResult") == "no" || get("Result") == "exec-condition") {
            out.push(check(Status::Pass).output(format!("{id}: not started by its own start condition")));
            continue;
        }
        let frozen = get("FreezerState").starts_with("fr");
        let age = (up - get("StateChangeTimestampMonotonic").parse::<f64>().unwrap_or(0.0) / 1e6).max(0.0);
        let restarts: u64 = get("NRestarts").parse().unwrap_or(0);
        let way_out = if frozen { frozen_way_out(id) } else { String::new() };
        let c = if matches!(active, "active" | "reloading") {
            if frozen {
                // a backup's write pause is seconds long: held like any other check
                check(Status::Fail).output(format!("{id}: active, but frozen{way_out}"))
            } else {
                let s = if age < 300.0 { crate::status::unit(active, sub, restarts, t.unit_restart_warn) } else { Status::Pass };
                check(s).output(format!("{id}: {active} ({sub}), {restarts} restart(s)"))
            }
        } else if age < UNIT_GRACE.as_secs_f64() {
            check(Status::Pass).output(format!("{id}: {active} ({sub}) for {age:.0} s — a restart"))
        } else {
            let mut c = check(Status::Fail).output(format!("{id}: not active — {active} ({sub}) for {}{way_out}", said_age(age)));
            c.stands = true;
            c
        };
        out.push(c);
    }
    out
}

fn said_age(secs: f64) -> String {
    match secs as u64 {
        s @ 0..=119 => format!("{s} s"),
        s @ 120..=7199 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// The engines' health answers (wfen, wlen).
pub fn engines(g: &config::Gui, t: &Thresholds) -> Vec<Check> {
    g.urls
        .iter()
        .map(|u| {
            let (n, base) = config::named(u, "");
            probe_daemon("engines", &n, base.trim_end_matches('/'), t)
        })
        .collect()
}

/// `/health` (the contract), else `/healthz` (live).
pub fn probe_daemon(component: &str, name: &str, base: &str, t: &Thresholds) -> Check {
    let h = exec::get(&format!("{base}/health"), limit(t), None);
    let z = if h.code == Some(200) || h.code == Some(503) { None } else { Some(exec::get(&format!("{base}/healthz"), limit(t), None)) };
    let mut c = gui_check(name, base, &h, z.as_ref());
    c.component = component.into();
    c
}

pub fn gui_check(fam: &str, base: &str, health: &exec::Http, healthz: Option<&exec::Http>) -> Check {
    if health.error.is_none() && matches!(health.code, Some(200) | Some(503)) {
        if let Ok(v) = serde_json::from_str::<Value>(health.body.trim()) {
            if let Some(a) = crate::check::Answer::from_health_json(&v) {
                let mut o = format!("{base}/health: {}", a.status);
                if let Some(r) = &a.reason {
                    o.push_str(&format!(" — {r}"));
                }
                return Check::new("gui", &format!("daemon:{fam}"), a.status, "request", &format!("{base}/health")).output(o).detail(health.body.chars().take(2000).collect::<String>());
            }
        }
    }
    match healthz {
        Some(z) if z.error.is_none() && z.code.is_some_and(|c| (200..300).contains(&c)) => Check::new("gui", &format!("daemon:{fam}"), Status::Pass, "request", &format!("{base}/healthz")).value(z.millis as u64, "ms").output(format!("{base}/healthz: live")),
        Some(z) => Check::new("gui", &format!("daemon:{fam}"), Status::Fail, "request", &format!("{base}/healthz")).output(format!("{base}: not live — {}", z.error.clone().unwrap_or_else(|| format!("HTTP {}", z.code.unwrap_or(0))))),
        None => Check::new("gui", &format!("daemon:{fam}"), Status::Fail, "request", &format!("{base}/health")).output(format!("{base}/health: unreadable health answer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wikijs_page_names_the_instance_host() {
        assert_eq!(wikijs_page("/_api/sites/{host}", "http://192.168.201.11:3081"), "/_api/sites/192.168.201.11");
        assert_eq!(wikijs_page("/_api/sites/{host}", "https://wiki3.lan/"), "/_api/sites/wiki3.lan");
        assert_eq!(wikijs_page("/en/home", "http://a:3000"), "/en/home");
    }

    fn t() -> Thresholds {
        Thresholds::default()
    }
    fn ok(s: &str) -> exec::Output {
        exec::Output { code: Some(0), stdout: s.into(), ..Default::default() }
    }
    fn err() -> exec::Output {
        exec::Output { code: Some(1), stderr: "timed out".into(), ..Default::default() }
    }

    const MD: &str = "../specs/test/cli/fixtures/md";
    fn md(name: &str) -> String {
        std::fs::read_to_string(format!("{}/{MD}/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn idra_cluster_from_show_raft() {
        let ok = r#"{"groups":[{"group":"sqlite","leader":2},{"group":"cache","leader":2}],"fail":[],"warn":[],"status":"pass"}"#;
        let c = idra_check(ok, "");
        assert_eq!((c.component.as_str(), c.check.as_str(), c.status), ("idra", "cluster", Status::Pass));
        assert_eq!(c.output, "sqlite led by node 2, cache led by node 2");
        let warn = r#"{"groups":[{"group":"sqlite","leader":2},{"group":"cache","leader":2}],"fail":[],"warn":["sqlite: node 3 does not answer (refused)"],"status":"warn"}"#;
        let c = idra_check(warn, "exit 1");
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.ends_with("— sqlite: node 3 does not answer (refused)"), "{}", c.output);
        let fail = r#"{"groups":[{"group":"sqlite","leader":null},{"group":"cache","leader":null}],"fail":["sqlite: no leader","sqlite: 1 of 3 voter(s) answer — no majority"],"warn":[],"status":"fail"}"#;
        let c = idra_check(fail, "exit 1");
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.starts_with("sqlite led by nobody"), "{}", c.output);
        let c = idra_check("IDRA1102E cannot be read", "exit 1");
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("not seen — exit 1"));
    }

    #[test]
    fn mdstat_clean_degraded_resync() {
        let clean = parse_mdstat(&md("clean.mdstat"));
        assert_eq!(clean.len(), 1);
        assert_eq!((clean[0].name.as_str(), clean[0].state.as_str(), clean[0].level.as_str()), ("md127", "active", "raid1"));
        assert_eq!((clean[0].devices, clean[0].map.as_str(), clean[0].sync.clone()), (Some((2, 2)), "[UU]", None));
        let c = md_check(&clean[0], None);
        assert_eq!((c.check.as_str(), c.status), ("md:md127", Status::Pass));
        assert!(c.output.contains("2 of 2 members working [UU]"), "{}", c.output);

        let deg = parse_mdstat(&md("degraded.mdstat"));
        assert!(deg[0].degraded());
        assert_eq!(deg[0].faulty(), ["nvme1n1"]);
        let c = md_check(&deg[0], None);
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("DEGRADED") && c.output.contains("faulty: nvme1n1"), "{}", c.output);

        let rs = parse_mdstat(&md("resync.mdstat"));
        assert_eq!(rs[0].sync, Some(("resync".into(), "9.4%".into())));
        let c = md_check(&rs[0], None);
        assert_eq!(c.status, Status::Warn, "{}", c.output);
        assert!(c.output.contains("resync 9.4%"));

        // a rebuild onto a new member: the array is still degraded
        let rc = parse_mdstat(&md("recovery.mdstat"));
        assert_eq!(rc[0].sync, Some(("recovery".into(), "17.3%".into())));
        assert_eq!(md_check(&rc[0], None).status, Status::Fail);

        // the weekly scrub is no finding; an inactive array is
        let ck = parse_mdstat(&md("check.mdstat"));
        assert_eq!(ck.len(), 2);
        let c = md_check(&ck[0], None);
        assert_eq!(c.status, Status::Pass, "{}", c.output);
        assert!(c.output.contains("scrub (check) 52.0%"));
        assert_eq!((ck[1].state.as_str(), md_check(&ck[1], None).status), ("inactive", Status::Fail));

        // resync=DELAYED, no arrays, garbage
        let d = parse_mdstat("md1 : active raid1 sda1[0] sdb1[1]\n      1000 blocks [2/2] [UU]\n        resync=DELAYED\n");
        assert_eq!(d[0].sync, Some(("resync".into(), "DELAYED".into())));
        assert!(parse_mdstat("Personalities : \nunused devices: <none>\n").is_empty());
        assert!(parse_mdstat("garbage").is_empty());
    }

    #[test]
    fn mdadm_detail_escalates() {
        let d = parse_mdadm_detail(&md("mdadm-detail-degraded.txt")).unwrap();
        assert_eq!(d, ("clean, degraded".to_string(), 1));
        // mdstat looks clean, mdadm knows better
        let clean = parse_mdstat(&md("clean.mdstat"));
        assert_eq!(md_check(&clean[0], Some(&d)).status, Status::Fail);
        assert_eq!(md_check(&clean[0], Some(&("clean".into(), 0))).status, Status::Pass);
        assert_eq!(md_check(&clean[0], Some(&("active, resyncing".into(), 0))).status, Status::Warn);
        assert!(parse_mdadm_detail("mdadm: must be super-user to perform this action").is_none());
    }

    #[test]
    fn md_mounts_find_the_array_root_not_its_binds() {
        let arrays = parse_mdstat(&md("clean.mdstat"));
        let mi = "29 1 253:0 / / rw,relatime shared:1 - xfs /dev/mapper/rhel-root rw\n\
                  97 29 9:127 / /srv/local rw,noatime shared:50 - xfs /dev/md127 rw\n\
                  98 29 9:127 /ceph/f/mon.ao02 /var/lib/ceph/f/mon.ao02 rw,noatime shared:50 - xfs /dev/md127 rw\n\
                  99 29 9:126 / /other rw - xfs /dev/md126 rw\n";
        assert_eq!(md_mounts(mi, &arrays), ["/srv/local"]);
        assert!(md_mounts(mi, &[]).is_empty());
    }

    /// ao02's mount table on 11-27 (shortened): the mirror md127 holds the
    /// mon store, the build directory and the gate tree as bind mounts
    const AO02_MOUNTINFO: &str = "29 1 253:0 / / rw,relatime shared:1 - xfs /dev/mapper/rhel-root rw\n\
        97 29 9:127 / /srv/local rw,noatime shared:50 - xfs /dev/md127 rw\n\
        98 29 9:127 /srv-aogate /srv/aogate rw,noatime shared:50 - xfs /dev/md127 rw\n\
        99 29 9:127 /ceph/eae8/mon.ao02 /var/lib/ceph/eae8/mon.ao02 rw,noatime shared:50 - xfs /dev/md127 rw\n\
        100 29 253:2 / /home rw,relatime shared:60 - xfs /dev/mapper/rhel-home rw\n\
        101 100 9:127 /home-ao-build /home/ao-build rw,noatime shared:50 - xfs /dev/md127 rw\n\
        102 29 0:60 / /mnt/with\\040blank rw - tmpfs tmpfs rw\n";

    #[test]
    fn ceph_mon_fs_the_27_nov_case() {
        let mounts = parse_mountinfo(AO02_MOUNTINFO);
        assert_eq!(mounts.len(), 7);
        assert_eq!(mounts[6].target, "/mnt/with blank");
        assert_eq!(mon_mounts(&mounts), ["/var/lib/ceph/eae8/mon.ao02"]);
        assert_eq!(mount_of("/srv/aogate/target", &mounts).unwrap().target, "/srv/aogate");
        assert_eq!(mount_of("/home/aoops/aogate/target", &mounts).unwrap().target, "/home");
        assert_eq!(mount_of("/var/tmp", &mounts).unwrap().target, "/");
        let caches: Vec<String> = config::NodeAdapter::default().build_caches;
        let all = |_: &str| true;
        let mons = mon_mounts(&mounts);
        // 23:50: 29.4 % free and three caches on the mirror
        let c = ceph_mon_fs_checks(&mons, &caches, &mounts, &|d: &str| if d == "9:127" { Some((29.4, 959 << 30)) } else { None }, &all, &t());
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].check.as_str(), c[0].status), ("ceph-mon-fs:mon.ao02", Status::Warn));
        assert!(c[0].output.contains("mon.ao02 on /srv/local (/dev/md127): 29.4 % free"), "{}", c[0].output);
        assert!(c[0].output.contains("LOW"), "{}", c[0].output);
        assert!(c[0].output.contains("build caches on the same file system: /home/ao-build, /srv/aogate/target, /srv/aogate/home"), "{}", c[0].output);
        assert!(!c[0].output.contains("/home/aoops"), "{}", c[0].output);
        // enough room, but the caches share it: still warn
        let c = ceph_mon_fs_checks(&mons, &caches, &mounts, &|_: &str| Some((70.4, 959 << 30)), &all, &t());
        assert_eq!(c[0].status, Status::Warn);
        assert!(!c[0].output.contains("LOW"));
        // the caches moved off (gone from the mirror): pass
        let moved = parse_mountinfo(&format!("{AO02_MOUNTINFO}103 98 253:0 /var/cache/ao-build/srv-aogate-target /srv/aogate/target rw - xfs /dev/mapper/rhel-root rw\n104 98 253:2 /.ao-build-cache/srv-aogate-home /srv/aogate/home rw - xfs /dev/mapper/rhel-home rw\n105 100 253:0 /var/cache/ao-build/home-ao-build /home/ao-build rw - xfs /dev/mapper/rhel-root rw\n"));
        let c = ceph_mon_fs_checks(&mons, &caches, &moved, &|_: &str| Some((95.0, 959 << 30)), &all, &t());
        assert_eq!(c[0].status, Status::Pass, "{}", c[0].output);
        assert!(c[0].output.contains("no build cache on it"));
        // a cache that is not there is not named; free space not measurable = warn
        let c = ceph_mon_fs_checks(&mons, &caches, &mounts, &|_: &str| None, &|p: &str| p == "/srv/aogate/target", &t());
        assert_eq!(c[0].status, Status::Warn);
        assert!(c[0].output.contains("not measurable") && c[0].output.contains(": /srv/aogate/target (") && !c[0].output.contains("/home/ao-build"), "{}", c[0].output);
        // the threshold is the setting's
        let mut t2 = t();
        t2.ceph_mon_fs_warn_pct = 20.0;
        let c = ceph_mon_fs_checks(&mons, &[], &mounts, &|_: &str| Some((29.4, 1 << 40)), &all, &t2);
        assert_eq!(c[0].status, Status::Pass);
        // no mon store in the table: no check
        assert!(mon_mounts(&parse_mountinfo("29 1 253:0 / / rw - xfs /dev/sda1 rw\n")).is_empty());
    }

    #[test]
    fn build_cache_size_from_the_trim_record() {
        // no record: no check (the agent never walks the cache)
        assert!(build_cache_check("/home/ao-build", None).is_none());
        // after a trim: 25 GB of an expected 40 GB = pass
        let c = build_cache_check("/home/ao-build", Some(r#"{"cache":"/home/ao-build","size_bytes":25000000000,"expected_bytes":40000000000,"measured_at":"2026-11-28T05:10:00Z","release":"v1.1.29"}"#)).unwrap();
        assert_eq!((c.check.as_str(), c.status), ("build-cache:/home/ao-build", Status::Pass));
        assert!(c.output.contains("25.0 GB of an expected 40.0 GB (measured 2026-11-28T05:10:00Z after v1.1.29)"), "{}", c.output);
        // 11-27: 289 GB of 40 = warn, the trim named
        let c = build_cache_check("/home/ao-build", Some(r#"{"size_bytes":289000000000,"expected_bytes":40000000000,"measured_at":"2026-11-27T23:00:00Z"}"#)).unwrap();
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("289.0 GB — ABOVE its expected 40.0 GB") && c.output.contains("build-cache-trim.sh plan"), "{}", c.output);
        // no expected size: pass, said so; a broken record: warn
        assert_eq!(build_cache_check("/x", Some(r#"{"size_bytes":1}"#)).unwrap().status, Status::Pass);
        assert!(build_cache_check("/x", Some(r#"{"size_bytes":1}"#)).unwrap().output.contains("no expected size"));
        let c = build_cache_check("/x", Some("not json")).unwrap();
        assert!(c.status == Status::Warn && c.output.contains("not JSON"), "{}", c.output);
        let c = build_cache_check("/x", Some("{}")).unwrap();
        assert!(c.status == Status::Warn && c.output.contains("no size_bytes"), "{}", c.output);
    }

    #[test]
    fn build_cache_size_from_the_gate_kit_record() {
        // the gate kit's record (fleet/gate/kit/cache-size.py): the run named, its clean policy the remedy
        let rec = |size: u64| format!(r#"{{"cache":"/srv/aogate/target","paths":["/srv/aogate/target","/home/aoops/aogate/target"],"size_bytes":{size},"expected_bytes":170000000000,"measured_at":"2026-11-28T09:40:00Z","by":"gate-kit","run":"release-20261128-082500","node":"ao02"}}"#);
        let c = build_cache_check("/srv/aogate/target", Some(&rec(174_000_000_000))).unwrap();
        assert_eq!((c.check.as_str(), c.status), ("build-cache:/srv/aogate/target", Status::Warn));
        assert!(c.output.contains("174.0 GB — ABOVE its expected 170.0 GB (measured 2026-11-28T09:40:00Z after gate run release-20261128-082500); fleet/gate/gate-node.sh clean"), "{}", c.output);
        assert!(!c.output.contains("build-cache-trim"), "{}", c.output);
        let c = build_cache_check("/srv/aogate/target", Some(&rec(89_000_000_000))).unwrap();
        assert_eq!(c.status, Status::Pass);
        assert!(c.output.contains("89.0 GB of an expected 170.0 GB"), "{}", c.output);
        // the defaults name the gate trees' target and home under both of their places
        let d = config::NodeAdapter::default().build_caches;
        for p in ["/home/ao-build", "/srv/aogate/target", "/srv/aogate/home", "/home/aoops/aogate/target", "/home/aoops/aogate/home"] {
            assert!(d.iter().any(|x| x == p), "{p} not in the default build_caches: {d:?}");
        }
        // ao02: ~aoops/aogate → /srv/aogate — each cache once, under its first name
        let ao02 = |c: &str| -> (String, Option<String>) {
            let real = c.replace("/home/aoops/aogate", "/srv/aogate");
            let text = match real.as_str() {
                "/srv/aogate/target" => Some(rec(174_000_000_000)),
                "/srv/aogate/home" => Some(r#"{"cache":"/srv/aogate/home","paths":["/srv/aogate/home","/home/aoops/aogate/home"],"size_bytes":74000000000,"expected_bytes":75000000000,"by":"gate-kit"}"#.to_string()),
                "/home/ao-build" => Some(r#"{"cache":"/home/ao-build","size_bytes":40000000000,"expected_bytes":40000000000}"#.to_string()),
                _ => None,
            };
            (real, text)
        };
        let c = build_cache_checks(&d, &ao02);
        let ids: Vec<&str> = c.iter().map(|x| x.check.as_str()).collect();
        assert_eq!(ids, ["build-cache:/home/ao-build", "build-cache:/srv/aogate/target", "build-cache:/srv/aogate/home"]);
        // the link not resolved (canonicalize failed) but the record read: the record's own names keep it once
        let unresolved = |c: &str| -> (String, Option<String>) { (c.to_string(), ao02(c).1) };
        assert_eq!(build_cache_checks(&d, &unresolved).len(), 3);
        // ao03: the gate tree in the account's home — checked there
        let ao03 = |c: &str| -> (String, Option<String>) {
            let r = r#"{"cache":"/home/aoops/aogate/target","paths":["/home/aoops/aogate/target"],"size_bytes":89000000000,"expected_bytes":100000000000,"by":"gate-kit","run":"release-20261128-082500"}"#;
            (c.to_string(), (c == "/home/aoops/aogate/target").then(|| r.to_string()))
        };
        let c = build_cache_checks(&d, &ao03);
        assert_eq!(c.iter().map(|x| x.check.as_str()).collect::<Vec<_>>(), ["build-cache:/home/aoops/aogate/target"]);
    }

    #[test]
    fn node_parsers() {
        assert_eq!(parse_meminfo("MemTotal: 1000 kB\nMemFree: 10 kB\nMemAvailable: 250 kB\n"), Some(25.0));
        assert_eq!(parse_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(parse_loadavg("0.50 1.25 2.00 1/100 42"), Some(1.25));
        assert_eq!(parse_loadavg(""), None);
        let f = parse_failed_units("● pmlogger_farm.service loaded failed failed pmlogger farm\nyggdrasil.service loaded failed failed y\n");
        assert_eq!(f, vec!["pmlogger_farm.service", "yggdrasil.service"]);
        assert!(parse_failed_units("").is_empty());
        let (ms, sync) = parse_chrony("Reference ID    : A\nSystem time     : 0.000700000 seconds slow of NTP time\nLeap status     : Normal\n").unwrap();
        assert!((ms + 0.7).abs() < 1e-9 && sync);
        let (_, unsync) = parse_chrony("System time : 0.1 seconds fast of NTP time\nLeap status : Not synchronised\n").unwrap();
        assert!(!unsync);
        assert!(parse_chrony("garbage").is_none());
        assert_eq!(parse_timedatectl("NTPSynchronized=no\n"), Some(false));
    }

    #[test]
    fn an_account_record_copied_without_its_link_warns_by_name() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("ao").join("users.toml");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        assert!(accounts_check(d.path()).is_none(), "no store: local mode, no check");
        std::fs::write(&f, crate::prim_accounts_diff::CLEAN).unwrap();
        let c = accounts_check(d.path()).unwrap();
        assert_eq!(c.status, Status::Pass, "{c:?}");
        std::fs::write(&f, format!("{}\n[[users]]\nname = \"bs29\"\npassword = \"\"\ntotp = \"\"\ngroups = [\"kc:/ao-users\"]\n", crate::prim_accounts_diff::CLEAN)).unwrap();
        let c = accounts_check(d.path()).unwrap();
        assert_eq!(c.status, Status::Warn, "{c:?}");
        let o = format!("{c:?}");
        assert!(o.contains("bs29 (no-credential)") && o.contains("aoex usrm check accounts"), "{o}");
        assert!(!o.contains("pbkdf2") && !o.contains("SEED"), "no hash, no seed: {o}");
        std::fs::write(&f, "users = [").unwrap();
        assert_eq!(accounts_check(d.path()).unwrap().status, Status::Fail);
    }

    #[test]
    fn the_global_accounts_in_step_pass_a_stale_disable_fails_a_silent_node_warns() {
        let ok = serde_json::json!({"nodes": ["ao01", "ao02"], "realm": {"provider": "kc", "state": "read"}, "in_step": true, "unreachable": [], "accounts": [{"user": "anna", "in_step": true, "short": "in step", "differences": []}]});
        let c = accounts_in_step_of(&ok);
        assert_eq!((c.key().as_str(), c.status), ("gui:accounts-in-step", Status::Pass));
        assert!(c.output.contains("1 global account(s) in step on ao01, ao02"), "{}", c.output);
        let stale = serde_json::json!({"nodes": ["ao01", "ao02"], "realm": {"state": "read"}, "in_step": false, "unreachable": [], "accounts": [{"user": "fs06", "in_step": false, "short": "ao02: disabled", "differences": [{"side": "ao02", "field": "state", "has": "disabled", "want": "enabled"}]}]});
        let c = accounts_in_step_of(&stale);
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.starts_with("fs06 (ao02: disabled)"), "{}", c.output);
        let roles = serde_json::json!({"nodes": ["ao01", "ao02"], "realm": {"state": "read"}, "in_step": false, "unreachable": [], "accounts": [{"user": "dave", "in_step": false, "short": "ao02: roles viewer", "differences": [{"side": "ao02", "field": "roles", "has": "viewer", "want": "operator"}]}]});
        assert_eq!(accounts_in_step_of(&roles).status, Status::Warn);
        let silent = serde_json::json!({"nodes": ["ao01", "ao03"], "realm": {"state": "read"}, "in_step": false, "unreachable": [{"node": "ao03", "why": "does not answer"}], "accounts": []});
        let c = accounts_in_step_of(&silent);
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("the node ao03 does not answer"), "{}", c.output);
        // usrm not installed: no check
        assert!(accounts_in_step_outcome(&fndn_prim::call::Outcome::Absent("aoex-usrm".into())).is_empty());
        assert_eq!(accounts_in_step_outcome(&fndn_prim::call::Outcome::Failed("no".into()))[0].status, Status::Warn);
    }

    #[test]
    fn node_checks() {
        assert_eq!(memory_check(Some(50.0), &t()).status, Status::Pass);
        assert_eq!(memory_check(Some(7.0), &t()).status, Status::Warn);
        assert_eq!(memory_check(Some(2.0), &t()).status, Status::Fail);
        assert_eq!(memory_check(None, &t()).status, Status::Fail);
        assert_eq!(load_check(Some(4.0), 8, &t()).status, Status::Pass);
        assert_eq!(load_check(Some(24.0), 8, &t()).status, Status::Warn);
        assert_eq!(load_check(Some(40.0), 8, &t()).status, Status::Fail);
        assert_eq!(load_check(None, 8, &t()).status, Status::Fail);
        let f = failed_unit_checks(&["pmlogger_farm.service".into()], &[], &[], &[]);
        assert_eq!(f.len(), 2);
        assert_eq!(f[1].status, Status::Fail);
        assert_eq!(failed_unit_checks(&[], &[], &[], &[])[0].status, Status::Pass);
        // hlth.node.failed-units.ignore: names or globs, named in the summary, no check of their own
        let units: Vec<String> = ["yggdrasil.service", "pmlogger_farm.service", "ao-lab-expose-18006.socket"].iter().map(|u| u.to_string()).collect();
        let f = failed_unit_checks(&units, &["yggdrasil.service".into(), "ao-lab-*".into()], &[], &[]);
        assert_eq!(f.len(), 2, "{f:?}");
        assert_eq!(f[1].check, "failed-unit:pmlogger_farm.service");
        assert!(f[0].output.contains("ignored by hlth.node.failed-units.ignore: yggdrasil.service, ao-lab-expose-18006.socket"), "{}", f[0].output);
        let all = failed_unit_checks(&units, &["*".into()], &[], &[]);
        assert_eq!((all.len(), all[0].status), (1, Status::Pass));
        // a pattern that names nothing hides nothing
        assert_eq!(failed_unit_checks(&units, &["nginx.service".into()], &[], &[]).len(), 4);
        assert_eq!(clock_check(Some((3.0, true)), &t()).status, Status::Pass);
        assert_eq!(clock_check(Some((3000.0, true)), &t()).status, Status::Fail);
        assert_eq!(clock_check(None, &t()).status, Status::Warn);
    }

    const HEALTH_WARN: &str = r#"{"status":"HEALTH_WARN","checks":{"MON_DOWN":{"severity":"HEALTH_WARN","summary":{"message":"1/3 mons down, quorum ao01,ao03","count":1}}},"mutes":[]}"#;
    const QUORUM_2: &str = r#"{"election_epoch":40,"quorum":[0,2],"quorum_names":["ao01","ao03"],"quorum_leader_name":"ao01","monmap":{"mons":[{"rank":0,"name":"ao01"},{"rank":1,"name":"ao02"},{"rank":2,"name":"ao03"}]}}"#;
    const OSD: &str = r#"{"epoch":12,"num_osds":3,"num_up_osds":3,"osd_up_since":0,"num_in_osds":3}"#;

    #[test]
    fn ceph_the_24_nov_case() {
        let c = ceph_checks(&ok(HEALTH_WARN), &ok(QUORUM_2), &ok(OSD));
        assert_eq!(c[0].status, Status::Warn);
        assert!(c[0].output.contains("MON_DOWN: 1/3 mons down"));
        assert_eq!(c[1].status, Status::Warn, "2 of 3 monitors is warn");
        assert!(c[1].output.contains("out: ao02"), "{}", c[1].output);
        assert_eq!(c[2].status, Status::Pass);
        // negatives: no answer is fail, HEALTH_ERR is fail
        let dead = ceph_checks(&err(), &err(), &err());
        assert!(dead.iter().all(|c| c.status == Status::Fail));
        assert_eq!(parse_ceph_health(r#"{"status":"HEALTH_ERR","checks":{}}"#).unwrap().0, Status::Fail);
        assert!(parse_ceph_health("{}").is_none());
        assert_eq!(parse_ceph_osd(r#"{"osdmap":{"num_osds":3,"num_up_osds":2,"num_in_osds":3}}"#), Some((3, 2, 3)));
        let osd_down = ceph_checks(&ok(HEALTH_WARN), &ok(QUORUM_2), &ok(r#"{"num_osds":3,"num_up_osds":2,"num_in_osds":3}"#));
        assert_eq!(osd_down[2].status, Status::Warn);
    }

    const PGAF_OK: &str = r#"[{"nodename":"ao01","current_group_state":"primary","assigned_group_state":"primary","health":1},{"nodename":"ao02","current_group_state":"secondary","assigned_group_state":"secondary","health":1},{"nodename":"ao03","current_group_state":"secondary","assigned_group_state":"secondary","health":1}]"#;

    #[test]
    fn formation_rules() {
        let n = parse_pgaf_state(PGAF_OK).unwrap();
        let c = formation_checks("default", Some(&n), "");
        assert!(c.iter().all(|c| c.status == Status::Pass), "{c:?}");
        let lag = parse_pgaf_state(&PGAF_OK.replacen("\"secondary\",\"assigned_group_state\":\"secondary\",\"health\":1}]", "\"catchingup\",\"assigned_group_state\":\"secondary\",\"health\":1}]", 1)).unwrap();
        let c = formation_checks("default", Some(&lag), "");
        assert_eq!(c.iter().find(|c| c.check == "standbys").unwrap().status, Status::Warn);
        let wait = parse_pgaf_state(r#"[{"nodename":"ao01","current_group_state":"wait_primary","assigned_group_state":"wait_primary","health":1},{"nodename":"ao02","current_group_state":"demoted","assigned_group_state":"catchingup","health":0}]"#).unwrap();
        let c = formation_checks("apps", Some(&wait), "");
        assert_eq!(c.iter().find(|c| c.check == "primary").unwrap().status, Status::Warn);
        let none = parse_pgaf_state(r#"[{"nodename":"ao01","current_group_state":"demoted","assigned_group_state":"primary","health":0}]"#).unwrap();
        let c = formation_checks("apps", Some(&none), "");
        assert_eq!(c.iter().find(|c| c.check == "primary").unwrap().status, Status::Fail, "no primary");
        assert_eq!(c[0].component, "pg-apps");
        let gone = formation_checks("default", None, "connection refused");
        assert_eq!(gone[0].status, Status::Warn);
        assert!(parse_pgaf_state("nope").is_none());
        // the field healthy: absent = healthy (an older pg_autoctl), false = the standby is not in sync
        let n = parse_pgaf_state(r#"[{"nodename":"ao02","current_group_state":"secondary","assigned_group_state":"secondary"}]"#).unwrap();
        assert!(n[0].healthy, "a state without health is not taken as unhealthy");
        let sick = vec![
            PgNode { name: "ao01".into(), current: "primary".into(), assigned: "primary".into(), healthy: true },
            PgNode { name: "ao02".into(), current: "secondary".into(), assigned: "secondary".into(), healthy: false },
        ];
        let c = formation_checks("default", Some(&sick), "");
        let sb = c.iter().find(|c| c.check == "standbys").unwrap();
        assert_eq!(sb.status, Status::Warn, "healthy: false is a standby out of sync");
        assert!(sb.output.contains("(unhealthy)"));
    }

    #[test]
    fn members_and_haproxy() {
        let m = |s: Status, n: &str| Check::new("keycloak", &format!("ready:{n}"), s, "request", n);
        assert_eq!(members_rule("keycloak", "ready", &[m(Status::Pass, "a"), m(Status::Fail, "b"), m(Status::Pass, "c")]).status, Status::Warn);
        assert_eq!(members_rule("keycloak", "ready", &[m(Status::Fail, "a"), m(Status::Fail, "b")]).status, Status::Fail);
        assert_eq!(members_rule("keycloak", "ready", &[]).status, Status::Fail);
        assert!(members_rule("keycloak", "ready", &[m(Status::Pass, "a"), m(Status::Fail, "b")]).output.contains("not: b"));
        let csv = "# pxname,svname,qcur,status,x\nfe,FRONTEND,0,OPEN,\npomerium,ao01,0,UP,\npomerium,ao02,0,DOWN,\npomerium,BACKEND,0,UP,\n";
        let (n, down) = parse_haproxy_csv(csv).unwrap();
        assert_eq!((n, down.clone()), (2, vec!["pomerium/ao02 DOWN".to_string()]));
        // a `listen stats` section: its FRONTEND and BACKEND rows, no server
        assert_eq!(parse_haproxy_csv("# pxname,svname,status\nstats,FRONTEND,OPEN\nstats,BACKEND,UP\n"), Some((0, vec![])));
        assert_eq!(haproxy_stats_check("u", Some((n, down)), "").status, Status::Warn);
        assert_eq!(haproxy_stats_check("u", None, "refused").status, Status::Fail);
        let none = haproxy_stats_check("u", parse_haproxy_csv("# pxname,svname,status\nstats,FRONTEND,OPEN\n"), "");
        assert_eq!(none.status, Status::Warn, "a proxy with nothing behind it serves nothing: {}", none.output);
        assert!(parse_haproxy_csv("no header").is_none());
        assert_eq!(certsync_check("/x", Some(10.0), &t()).status, Status::Pass);
        assert_eq!(certsync_check("/x", Some(45.0), &t()).status, Status::Warn);
        assert_eq!(certsync_check("/x", None, &t()).status, Status::Warn);
    }

    #[test]
    fn gui_reads_the_contract_or_healthz() {
        let h = exec::Http { code: Some(200), body: r#"{"status":"warn","output":"ai:ollama: claimed available, nothing answers","checks":{}}"#.into(), error: None, millis: 1 };
        let c = gui_check("ao", "http://x", &h, None);
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("ai:ollama"));
        let missing = exec::Http { code: Some(404), body: String::new(), error: None, millis: 1 };
        let z = exec::Http { code: Some(200), body: "ok".into(), error: None, millis: 1 };
        assert_eq!(gui_check("ao", "http://x", &missing, Some(&z)).status, Status::Pass);
        let dead = exec::Http { error: Some("refused".into()), ..Default::default() };
        assert_eq!(gui_check("ao", "http://x", &dead, Some(&dead)).status, Status::Fail);
        let junk = exec::Http { code: Some(200), body: "not json".into(), error: None, millis: 1 };
        assert_eq!(gui_check("ao", "http://x", &junk, None).status, Status::Fail);
    }

    const ESTATE: &str = r#"{"supervisor":{"pid":1,"state":"running"},"workers":[
        {"family":"ao","port":7820,"state":"running","last_reason":null},
        {"family":"moni","port":7831,"state":"idle"},
        {"family":"prot","port":7840,"state":"backoff","last_reason":"exited 101 three times"},
        {"family":"obsv","port":7841,"state":"starting"}]}"#;

    #[test]
    fn sleeping_workers_are_never_woken() {
        let (pid, w) = parse_estate(ESTATE).unwrap();
        assert_eq!((pid, w.len()), (1, 4));
        assert!(worker_without_probe(&w[0]).is_none(), "a running worker is probed");
        let idle = worker_without_probe(&w[1]).unwrap();
        assert_eq!(idle.status, Status::Pass);
        assert!(idle.output.contains("not woken"));
        let back = worker_without_probe(&w[2]).unwrap();
        assert_eq!(back.status, Status::Fail);
        assert!(back.output.contains("three times"));
        assert_eq!(worker_without_probe(&w[3]).unwrap().status, Status::Pass);
        assert!(parse_estate("{}").is_none());
    }

    #[test]
    fn the_gui_adapter_reads_the_state_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("estate.json");
        // a supervisor that is gone
        std::fs::write(&f, ESTATE.replace("\"pid\":1", "\"pid\":4000000000")).unwrap();
        let g = config::Gui { urls: vec![], estate: f.display().to_string() };
        let c = gui(&g, d.path(), &t());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].status, Status::Fail);
        // a sleeping estate (pid 1 lives): nobody is probed, nobody woken
        std::fs::write(&f, ESTATE.replace("\"state\":\"running\",\"last", "\"state\":\"idle\",\"last")).unwrap();
        let c = gui(&g, d.path(), &t());
        assert_eq!(c.len(), 5);
        assert!(c.iter().all(|c| c.probe.kind == "unit"), "no request was made: {c:?}");
        // no state file and no URL: said, not passed
        let none = gui(&config::Gui::default(), d.path(), &t());
        assert_eq!(none[0].status, Status::Warn);
    }
}

/// The mountinfo readers before `fndn_source_access::reach` against the
/// primitive over the shared mount corpus.
#[cfg(test)]
mod mounts_differential {
    use super::*;

    fn legacy_md_mounts(mountinfo: &str, arrays: &[MdArray]) -> Vec<String> {
        let mut out = Vec::new();
        for l in mountinfo.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            let Some(sep) = f.iter().position(|x| *x == "-") else { continue };
            let (Some(root), Some(target), Some(source)) = (f.get(3), f.get(4), f.get(sep + 2)) else { continue };
            let dev = source.trim_start_matches("/dev/").trim_start_matches("md/");
            if *root == "/" && arrays.iter().any(|a| a.name == dev) && !out.iter().any(|t| t == target) {
                out.push(target.to_string());
            }
        }
        out
    }

    /// mountinfo escapes a blank, a tab, a newline and a backslash as \ooo.
    fn unescape_mountinfo(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
                out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
                i += 4;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn legacy_parse_mountinfo(text: &str) -> Vec<Mount> {
        text.lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                let sep = f.iter().position(|x| *x == "-")?;
                Some(Mount { dev: f.get(2)?.to_string(), root: unescape_mountinfo(f.get(3)?), target: unescape_mountinfo(f.get(4)?), source: f.get(sep + 2).map(|s| s.to_string()).unwrap_or_default() })
            })
            .collect()
    }

    #[test]
    fn same_as_before() {
        use fndn_prim::fixtures::{assert_divergences, MOUNTINFO};
        let lines: Vec<String> = MOUNTINFO.lines().map(str::to_string).collect();
        assert_divergences("mounts", "op/hlth lib adapters.rs parse_mountinfo", &lines, |l| legacy_parse_mountinfo(l), |l| parse_mountinfo(l), &[
            ("28 22 0:47 / /mnt/my\\040share rw,relatime shared:42 - cifs //win/my\\040share rw,vers=3.1.1,sec=krb5,cache=strict", "the source keeps its escapes"),
            ("35 22 0:53 / /mnt/tab\\011dir rw,relatime - tmpfs tmp\\134fs rw,size=1024k", "the source keeps its escapes"),
        ]);
        let arrays: Vec<MdArray> = ["mapper/rhel-home", "mapper/rhel-root"].iter().map(|n| MdArray { name: n.to_string(), ..Default::default() }).collect();
        assert_divergences("mounts", "op/hlth lib adapters.rs md_mounts", &lines, |l| legacy_md_mounts(l, &arrays), |l| md_mounts(l, &arrays), &[]);
    }

    const DOWN: &str = "Id=ao-wfen.service\nLoadState=loaded\nUnitFileState=enabled\nActiveState=activating\nSubState=auto-restart-queued\nResult=success\nConditionResult=yes\nFreezerState=frozen\nNRestarts=0\nStateChangeTimestampMonotonic=1889848161198\n";

    /// AO01, 2026-12-25: both engines killed by their watchdog in a backup's
    /// pause, their cgroups left frozen — `activating (auto-restart-queued)`
    /// for four hours, no failed unit, no alert.
    #[test]
    fn an_engine_unit_that_is_not_active_fails() {
        let t = Thresholds::default();
        let show = format!(
            "{DOWN}\n{}\n{}\n{}\n{}",
            "Id=ao-wlen.service\nLoadState=loaded\nUnitFileState=enabled\nActiveState=active\nSubState=running\nResult=success\nConditionResult=yes\nFreezerState=running\nNRestarts=0\nStateChangeTimestampMonotonic=1867770865603\n",
            "Id=ao-wlen-sched.service\nLoadState=loaded\nUnitFileState=enabled\nActiveState=inactive\nSubState=dead\nResult=exec-condition\nConditionResult=yes\nFreezerState=running\nNRestarts=0\nStateChangeTimestampMonotonic=1\n",
            "Id=ao-x.service\nLoadState=not-found\nUnitFileState=\nActiveState=inactive\nSubState=dead\n",
            "Id=ao-y.service\nLoadState=loaded\nUnitFileState=disabled\nActiveState=inactive\nSubState=dead\n",
        );
        let c = engine_unit_checks(&show, 1_904_851.79, &t);
        let got: Vec<(&str, Status, bool)> = c.iter().map(|c| (c.check.as_str(), c.status, c.stands)).collect();
        assert_eq!(got, [("unit:ao-wfen.service", Status::Fail, true), ("unit:ao-wlen.service", Status::Pass, false), ("unit:ao-wlen-sched.service", Status::Pass, false)]);
        assert_eq!(c[0].component, "engines");
        assert!(c[0].output.contains("activating (auto-restart-queued) for 4 h") && c[0].output.contains("frozen"), "{}", c[0].output);
        // stopped, failed: the same; active but frozen: held like any other
        for (a, s) in [("inactive", "dead"), ("failed", "failed"), ("deactivating", "stop-sigterm")] {
            let show = DOWN.replace("activating", a).replace("auto-restart-queued", s).replace("=frozen", "=running");
            assert_eq!(engine_unit_checks(&show, 1_904_851.0, &t)[0].status, Status::Fail, "{a}");
        }
        let c = &engine_unit_checks(&DOWN.replace("activating", "active").replace("auto-restart-queued", "running"), 1_904_851.0, &t)[0];
        assert_eq!((c.status, c.stands), (Status::Fail, false));
    }

    /// AO03, 2026-12-31 14:41: the virus scanner found something and ended
    /// with 1; every step was refused there for a quarter of an hour. A unit
    /// that runs once stays a red check and closes no node; one that sets
    /// something up and stays, or serves, does.
    #[test]
    fn a_run_that_ended_badly_is_an_alarm_and_closes_no_node() {
        let show = "Id=clamscan-ao.service\nType=oneshot\nRemainAfterExit=no\nFragmentPath=/etc/systemd/system/clamscan-ao.service\nDropInPaths=\n\n\
                    Id=ao-net.service\nType=oneshot\nRemainAfterExit=yes\nFragmentPath=/etc/systemd/system/ao-net.service\nDropInPaths=\n\n\
                    Id=ao-wlen.service\nType=notify\nRemainAfterExit=no\nFragmentPath=/etc/systemd/system/ao-wlen.service\nDropInPaths=\n";
        let once = parse_run_once(show);
        assert_eq!(once, ["clamscan-ao.service"]);
        for (u, closes) in [("clamscan-ao.service", "warn"), ("ao-net.service", "fail"), ("ao-wlen.service", "fail"), ("unknown.service", "fail")] {
            let c = failed_unit_checks(&[u.to_string()], &[], &[], &once);
            assert_eq!(c[1].status, Status::Fail, "{u}: the alarm stays");
            assert_eq!(crate::fitness::admission("ao03", &c, &[], 1).status, closes, "{u}");
        }
    }

    /// AO02, 2026-12-26 08:22: foomaticrip-upgrade.service of cups-filters had
    /// failed (start-limit-hit), the node was `overloaded` for the workload
    /// engine and ao-icsf waited. A failed unit of the operating system warns;
    /// one of AO's, or one the estate configured, still stops admission.
    #[test]
    fn a_failed_unit_of_the_operating_system_stops_no_work() {
        let show = "Id=foomaticrip-upgrade.service\nFragmentPath=/usr/lib/systemd/system/foomaticrip-upgrade.service\nDropInPaths=\n\n\
                    Id=yggdrasil.service\nFragmentPath=/usr/lib/systemd/system/yggdrasil.service\nDropInPaths=/usr/lib/systemd/system/yggdrasil.service.d/rhcd.conf\n\n\
                    Id=ao-wfen.service\nFragmentPath=/etc/systemd/system/ao-wfen.service\nDropInPaths=\n\n\
                    Id=ao-packaged.service\nFragmentPath=/usr/lib/systemd/system/ao-packaged.service\nDropInPaths=\n\n\
                    Id=openbao.service\nFragmentPath=/usr/lib/systemd/system/openbao.service\nDropInPaths=/etc/systemd/system/openbao.service.d/ao.conf\n\n\
                    Id=pa-routes.service\nFragmentPath=/etc/systemd/system/pa-routes.service\nDropInPaths=\n\n\
                    Id=keycloak.service\nFragmentPath=/run/systemd/generator/keycloak.service\nDropInPaths=\n\n\
                    Id=gone.service\nFragmentPath=\nDropInPaths=\n";
        let foreign = parse_foreign_units(show);
        assert_eq!(foreign, ["foomaticrip-upgrade.service", "yggdrasil.service"]);
        let verdict = |u: &str| {
            let c = failed_unit_checks(&[u.to_string()], &[], &foreign, &[]);
            assert!(c[1].output.contains(u), "{}", c[1].output);
            crate::fitness::admission("ao02", &c, &[], 1).status
        };
        assert_eq!(verdict("foomaticrip-upgrade.service"), "warn");
        for own in ["ao-wfen.service", "ao-packaged.service", "openbao.service", "pa-routes.service", "keycloak.service", "gone.service"] {
            assert_eq!(verdict(own), "fail", "{own}");
        }
    }

    /// Any unit of AO's that stays frozen fails with what frees it; a backup's
    /// pause of seconds is seen by one look at most and told nobody.
    #[test]
    fn a_frozen_unit_fails_with_the_way_out() {
        let unit = |active: &str, sub: &str, freezer: &str| format!("Id=ao-mail.service\nActiveState={active}\nSubState={sub}\nFreezerState={freezer}\nStateChangeTimestampMonotonic=1000000\n");
        assert!(frozen_unit_checks(&unit("active", "running", "running"), 500.0).is_empty());
        let c = &frozen_unit_checks(&unit("active", "running", "frozen"), 500.0)[0];
        assert_eq!((c.component.as_str(), c.check.as_str(), c.status, c.stands), ("engines", "frozen-unit:ao-mail.service", Status::Fail, false));
        assert!(c.output.contains("systemctl thaw ao-mail.service") && c.output.contains("free-frozen-unit.sh ao-mail.service"), "{}", c.output);
        let c = &frozen_unit_checks(&unit("activating", "auto-restart-queued", "frozen"), 500.0)[0];
        assert!(c.stands, "killed while frozen: it does not come back by itself");
        assert_eq!(crate::fitness::admission("ao01", std::slice::from_ref(c), &[], 1).status, "pass", "it stops no work on the node");
        // one look of the pause, then running: never published
        let t = Thresholds::default();
        let mut held = None;
        let mut step = |s: Status| crate::hold::step(&mut held, s, chrono::Utc::now(), t.hold_fail, t.hold_recover).map(|c| c.to);
        assert_ne!((step(Status::Pass), step(Status::Fail)).1, Some(Status::Fail));
        assert_ne!(step(Status::Pass), Some(Status::Fail));
        step(Status::Fail);
        assert_eq!(step(Status::Fail), Some(Status::Fail), "two looks in a row");
    }

    /// CRITICAL WITHIN TWO MINUTES, whenever between two looks the engine
    /// goes down; a restart of half a minute is told nobody.
    #[test]
    fn an_engine_that_goes_down_is_published_within_two_minutes() {
        let t = Thresholds::default();
        let every = t.interval_cheap_s;
        let looks = |down_at: u64, back_at: u64| -> Option<u64> {
            let mut held = None;
            for look in (0..=10 * every).step_by(every as usize) {
                let show = if look >= down_at && look < back_at { DOWN.replace("1889848161198", &(down_at * 1_000_000).to_string()) } else { DOWN.replace("activating", "active").replace("auto-restart-queued", "running").replace("=frozen", "=running") };
                let c = &engine_unit_checks(&show, look as f64, &t)[0];
                let need = if c.stands { 1 } else { t.hold_fail };
                if let Some(ch) = crate::hold::step(&mut held, c.status, chrono::Utc::now(), need, t.hold_recover) {
                    if ch.to == Status::Fail {
                        return Some(look);
                    }
                }
            }
            None
        };
        for down_at in 1..=2 * every {
            let told = looks(down_at, u64::MAX).expect("told");
            assert!(told - down_at < 120, "down at {down_at} s, told at {told} s");
            assert_eq!(looks(down_at, down_at + 30), None, "a restart of 30 s");
        }
        assert_eq!(crate::events::severity_of("hlth.ao.check.fail"), "critical");
    }
}
