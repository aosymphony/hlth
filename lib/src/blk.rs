//! THE NODE'S DRIVES — check `disk-health` of the node adapter: the drives'
//! own health (SMART, the NVMe health log) and the paths of the node's
//! multipath maps, read through the node kit's root-owned read-only helper
//! `ao-blk-health-read` (no arguments; the kit's
//! fleet/nodes/install/blk-health-ro.sh installs it and the root unit +
//! timer publishing its answer, which the agent reads: crate::reading). The helper's format is documented in the helper itself
//! (specs/deploy/host/ao-blk-health-read).
//!
//! THE RULES per drive: SMART overall assessment FAILED = fail; an NVMe
//! critical warning bit = fail; MEDIA ERRORS GROWN beyond the drive's
//! baseline = fail; percentage used above `hlth.disk-health.wear-fail-pct`
//! = fail, above `…wear-warn-pct` = warn; pending sectors = warn;
//! reallocated sectors grown beyond the baseline = warn. Per multipath map:
//! a failed path = fail, fewer than two active paths = warn.
//!
//! THE BASELINE (`$AO_DATA/hlth/disk-health.json`): each drive's media
//! errors and reallocated sectors, keyed by its serial number, recorded at
//! its first reading and never raised by a run — a growth stays a fail
//! until an operator acknowledges it by deleting the drive's entry (the
//! next run records the drive's values anew).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check::Check;
use crate::config::Thresholds;
use crate::status::Status;

pub const HELPER: &str = "/usr/local/libexec/ao-blk-health-read";
pub const HEADER: &str = "ao-blk-health-read 1";
pub const BASELINE_FILE: &str = "disk-health.json";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drive {
    pub device: String,
    pub serial: String,
    pub model: String,
    pub passed: Option<bool>,
    pub critical_warning: Option<f64>,
    pub media_errors: Option<f64>,
    pub percentage_used: Option<f64>,
    pub reallocated: Option<f64>,
    pub pending: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MpMap {
    pub name: String,
    pub paths: usize,
    pub active: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    /// drives whose health was read (SMART available, or an NVMe log)
    pub drives: Vec<Drive>,
    /// devices scanned without a health reading (a RAID controller's virtual disk)
    pub unreadable: Vec<String>,
    pub multipath: Option<Vec<MpMap>>,
}

/// Each drive's counters at its first reading, by serial number.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    #[serde(default)]
    pub drives: BTreeMap<String, Counters>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub media_errors: f64,
    #[serde(default)]
    pub reallocated: f64,
    #[serde(default)]
    pub recorded: String,
}

fn f(v: &Value, path: &[&str]) -> Option<f64> {
    let mut cur = v;
    for p in path {
        cur = cur.get(p)?;
    }
    cur.as_f64()
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn ata_raw(v: &Value, id: u64) -> Option<f64> {
    v.get("ata_smart_attributes")?.get("table")?.as_array()?.iter().find(|a| a.get("id").and_then(Value::as_u64) == Some(id)).and_then(|a| f(a, &["raw", "value"]))
}

/// One `smartctl -j -a` document; None = no health reading.
pub fn smartctl(v: &Value) -> Result<Drive, String> {
    let dev = v.get("device").cloned().unwrap_or(Value::Null);
    let name = { let i = s(&dev, "info_name"); if i.is_empty() { s(&dev, "name") } else { i } };
    let nvme = v.get("nvme_smart_health_information_log");
    let available = v.get("smart_support").and_then(|x| x.get("available")).and_then(Value::as_bool);
    if available == Some(false) || (v.get("smart_status").is_none() && nvme.is_none()) {
        return Err(name);
    }
    let protocol = s(&dev, "protocol");
    let mut d = Drive {
        device: name,
        serial: s(v, "serial_number"),
        model: { let m = s(v, "model_name"); if m.is_empty() { s(v, "scsi_model_name") } else { m } },
        passed: v.get("smart_status").and_then(|x| x.get("passed")).and_then(Value::as_bool),
        ..Default::default()
    };
    if let Some(n) = nvme {
        d.critical_warning = f(n, &["critical_warning"]);
        d.media_errors = f(n, &["media_errors"]);
        d.percentage_used = f(n, &["percentage_used"]);
    }
    if protocol == "SCSI" {
        d.reallocated = f(v, &["scsi_grown_defect_list"]);
        let log = v.get("scsi_error_counter_log");
        let unc: Vec<f64> = ["read", "write", "verify"].iter().filter_map(|k| log.and_then(|l| f(l, &[k, "total_uncorrected_errors"]))).collect();
        if !unc.is_empty() {
            d.media_errors = Some(unc.iter().sum());
        }
    }
    if protocol == "ATA" {
        d.reallocated = ata_raw(v, 5);
        d.pending = ata_raw(v, 197);
        d.media_errors = ata_raw(v, 198);
    }
    Ok(d)
}

/// The helper's answer → the reading; Err = not the helper's format.
pub fn parse(out: &str) -> Result<Reading, String> {
    if out.lines().next().map(str::trim) != Some(HEADER) {
        return Err(format!("not the helper's format (first line `{}`)", out.lines().next().unwrap_or("").trim()));
    }
    let mut sec: Vec<(String, Vec<&str>)> = Vec::new();
    for l in out.lines().skip(1) {
        if let Some(n) = l.strip_prefix("@@") {
            sec.push((n.trim().to_string(), Vec::new()));
        } else if let Some(last) = sec.last_mut() {
            last.1.push(l);
        }
    }
    if !sec.iter().any(|(n, _)| n == "end") {
        return Err("the helper did not finish (no @@end)".into());
    }
    let mut r = Reading::default();
    for (name, lines) in &sec {
        let doc = || serde_json::from_str::<Value>(&lines.join("\n")).ok();
        if let Some(rest) = name.strip_prefix("dev ") {
            match doc().map(|v| smartctl(&v)) {
                Some(Ok(d)) => r.drives.push(d),
                Some(Err(n)) => r.unreadable.push(n),
                None => r.unreadable.push(rest.to_string()),
            }
        } else if let Some(c) = name.strip_prefix("nvme ") {
            match doc() {
                Some(v) => r.drives.push(Drive {
                    device: c.trim().into(),
                    critical_warning: f(&v, &["critical_warning"]),
                    media_errors: f(&v, &["media_errors"]),
                    percentage_used: f(&v, &["percent_used"]),
                    ..Default::default()
                }),
                None => r.unreadable.push(c.trim().into()),
            }
        } else if name == "multipath" {
            r.multipath = Some(multipath(lines));
        }
    }
    // a drive seen twice (/dev/sdX and behind a RAID controller) once, by serial, under its block device name
    r.drives.sort_by(|a, b| (a.device.starts_with("/dev/bus/"), &a.device).cmp(&(b.device.starts_with("/dev/bus/"), &b.device)));
    let mut seen = std::collections::BTreeSet::new();
    r.drives.retain(|d| d.serial.is_empty() || seen.insert(d.serial.clone()));
    Ok(r)
}

/// `multipath -ll` → the maps with their path counts.
pub fn multipath(lines: &[&str]) -> Vec<MpMap> {
    let mut maps: Vec<MpMap> = Vec::new();
    for l in lines {
        let t = l.trim_start_matches(|c: char| c == '|' || c == '`' || c == '-' || c == '+' || c.is_whitespace());
        if t.is_empty() || t.starts_with("size=") || t.contains("policy=") {
            continue;
        }
        let w: Vec<&str> = t.split_whitespace().collect();
        let hctl = w.first().is_some_and(|x| x.split(':').count() == 4 && x.split(':').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())));
        if hctl && w.len() >= 5 {
            if let Some(m) = maps.last_mut() {
                m.paths += 1;
                if w[3] == "failed" || w[4] == "faulty" {
                    m.failed += 1;
                } else if w[3] == "active" && w[4] == "ready" {
                    m.active += 1;
                }
            }
        } else if l.starts_with(|c: char| !c.is_whitespace() && c != '|' && c != '`') {
            maps.push(MpMap { name: w[0].to_string(), ..Default::default() });
        }
    }
    maps
}

/// The checks of one reading against the baseline; the baseline gains the
/// drives it did not hold yet (returned: changed).
pub fn checks(r: &Reading, base: &mut Baseline, t: &Thresholds, now: &str) -> (Vec<Check>, bool) {
    let mut out = Vec::new();
    let mut changed = false;
    let mut problems = 0usize;
    for d in &r.drives {
        let key = if d.serial.is_empty() { d.device.clone() } else { d.serial.clone() };
        let b = base.drives.entry(key).or_insert_with(|| {
            changed = true;
            Counters { device: d.device.clone(), media_errors: d.media_errors.unwrap_or(0.0), reallocated: d.reallocated.unwrap_or(0.0), recorded: now.to_string() }
        });
        let mut why: Vec<(Status, String)> = Vec::new();
        if d.passed == Some(false) {
            why.push((Status::Fail, "SMART overall assessment FAILED".into()));
        }
        if let Some(c) = d.critical_warning.filter(|c| *c > 0.0) {
            why.push((Status::Fail, format!("NVMe critical warning {c}")));
        }
        if let Some(m) = d.media_errors.filter(|m| *m > b.media_errors) {
            why.push((Status::Fail, format!("media errors grew from {} to {m} (baseline {})", b.media_errors, b.recorded)));
        }
        if let Some(p) = d.percentage_used {
            if p > t.blk_wear_fail_pct {
                why.push((Status::Fail, format!("{p} % used (fail above {} %)", t.blk_wear_fail_pct)));
            } else if p > t.blk_wear_warn_pct {
                why.push((Status::Warn, format!("{p} % used (warn above {} %)", t.blk_wear_warn_pct)));
            }
        }
        if let Some(p) = d.pending.filter(|p| *p > 0.0) {
            why.push((Status::Warn, format!("{p} pending sector(s)")));
        }
        if let Some(x) = d.reallocated.filter(|x| *x > b.reallocated) {
            why.push((Status::Warn, format!("reallocated sectors grew from {} to {x}", b.reallocated)));
        }
        if !why.is_empty() {
            problems += 1;
            let st = Status::worst_of(why.iter().map(|w| w.0));
            let text: Vec<&str> = why.iter().map(|w| w.1.as_str()).collect();
            out.push(Check::new("node", &format!("disk-health:{}", d.device), st, "disk", &d.device).output(format!("{} {}: {}", d.model, d.serial, text.join("; ")).trim().to_string()));
        }
    }
    let maps = r.multipath.as_deref().unwrap_or_default();
    for m in maps {
        let st = if m.failed > 0 { Status::Fail } else if m.active < 2 { Status::Warn } else { continue };
        problems += 1;
        out.push(Check::new("node", &format!("disk-health:mp:{}", m.name), st, "disk", &m.name).output(format!("multipath map {}: {} path(s), {} active, {} failed", m.name, m.paths, m.active, m.failed)));
    }
    let st = Status::worst_of(out.iter().map(|c| c.status));
    let mut summary = format!("{} drive(s) read", r.drives.len());
    if !r.unreadable.is_empty() {
        summary.push_str(&format!(", {} without a health reading ({})", r.unreadable.len(), r.unreadable.join(", ")));
    }
    if r.multipath.is_some() {
        summary.push_str(&format!(", {} multipath map(s)", maps.len()));
    }
    summary.push_str(&if problems == 0 { ", no finding".to_string() } else { format!(", {problems} with a finding") });
    out.insert(0, Check::new("node", "disk-health", st, "command", HELPER).value(r.drives.len() as u64, "drives").output(summary));
    (out, changed)
}

pub fn load_baseline(state: &Path) -> Baseline {
    std::fs::read_to_string(state.join(BASELINE_FILE)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_baseline(state: &Path, b: &Baseline) -> std::io::Result<()> {
    std::fs::create_dir_all(state)?;
    fndn_prim::durable::atomic_write(&state.join(BASELINE_FILE), serde_json::to_string_pretty(b).unwrap_or_default().as_ref(), 0o666)
}

/// The published reading older than this is not the drives' state now (the kit's timer writes it every 5 minutes).
pub const MAX_AGE_S: u64 = 1200;

/// The check: the helper's answer (crate::reading: the node's published
/// reading, as root the helper itself, else `sudo -n`), judged; keeps the baseline.
pub fn disk_health(helper: &str, readings: &Path, state: &Path, t: &Thresholds) -> Vec<Check> {
    if !Path::new(helper).exists() && !crate::reading::published(readings, helper).exists() {
        return vec![Check::new("node", "disk-health", Status::Warn, "command", helper).output(format!("the helper {helper} is not installed — the drives go unchecked (fleet/nodes/install/blk-health-ro.sh --apply)"))];
    }
    let out = match crate::reading::read(helper, readings, std::time::Duration::from_secs(MAX_AGE_S), std::time::Duration::from_secs(t.probe_timeout_s.max(60))) {
        Ok((out, _)) => out,
        Err(why) => return vec![Check::new("node", "disk-health", Status::Warn, "command", helper).output(format!("{why} (fleet/nodes/install/blk-health-ro.sh --apply)"))],
    };
    match parse(&out) {
        Ok(r) => {
            let mut base = load_baseline(state);
            let (c, changed) = checks(&r, &mut base, t, &chrono::Utc::now().to_rfc3339());
            if changed {
                let _ = save_baseline(state, &base);
            }
            c
        }
        Err(e) => vec![Check::new("node", "disk-health", Status::Warn, "command", helper).output(format!("the helper's answer does not read: {e}"))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_on_the_disk_before_it_has_its_name() {
        let d = std::env::temp_dir().join(format!("ao-hlth-blk-durable-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let before = fndn_prim::durable::written_here();
        save_baseline(&d, &Baseline::default()).unwrap();
        assert!(fndn_prim::durable::written_here() > before, "not written through fndn_prim::durable");
        let _ = std::fs::remove_dir_all(&d);
    }

    const AO01: &str = include_str!("../../specs/test/cli/fixtures/blk/ao01-helper.out");
    const STANDIN: &str = include_str!("../../specs/test/cli/fixtures/blk/standin-helper.out");

    fn find<'a>(c: &'a [Check], k: &str) -> Option<&'a Check> {
        c.iter().find(|x| x.check == k)
    }

    #[test]
    fn the_recorded_ao01_drives_pass_and_seed_the_baseline() {
        let r = parse(AO01).unwrap();
        assert_eq!(r.drives.len(), 8, "11 scanned: two SAS disks seen twice, the RAID virtual disk without SMART");
        assert_eq!(r.unreadable, vec!["/dev/sdc".to_string()]);
        assert!(r.multipath.is_none());
        let mut b = Baseline::default();
        let (c, changed) = checks(&r, &mut b, &Thresholds::default(), "t0");
        assert!(changed && b.drives.len() == 8);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].status, Status::Pass);
        assert!(c[0].output.contains("8 drive(s) read") && c[0].output.contains("/dev/sdc"), "{}", c[0].output);
        // the SAS disk's 4 lifetime uncorrected errors are its baseline, not a finding
        assert_eq!(b.drives["Z1Z815NQ"].media_errors, 4.0);
        let (_, again) = checks(&r, &mut b, &Thresholds::default(), "t1");
        assert!(!again, "a second run changes nothing");
    }

    #[test]
    fn growth_critical_warning_wear_and_paths_are_judged() {
        let r = parse(STANDIN).unwrap();
        let mut b = Baseline::default();
        b.drives.insert("SIN0002".into(), Counters { device: "/dev/sda".into(), media_errors: 0.0, reallocated: 8.0, recorded: "t0".into() });
        let (c, _) = checks(&r, &mut b, &Thresholds::default(), "t1");
        assert_eq!(c[0].status, Status::Fail);
        let nvme = find(&c, "disk-health:/dev/nvme0").unwrap();
        assert_eq!(nvme.status, Status::Fail);
        assert!(nvme.output.contains("FAILED") && nvme.output.contains("critical warning 4") && nvme.output.contains("87 % used"), "{}", nvme.output);
        let sata = find(&c, "disk-health:/dev/sda [SAT]").unwrap();
        assert_eq!(sata.status, Status::Fail, "media errors grew 0 → 2");
        assert!(sata.output.contains("grew from 0 to 2") && sata.output.contains("3 pending"), "{}", sata.output);
        assert!(!sata.output.contains("reallocated"), "8 = the baseline: no growth");
        assert!(find(&c, "disk-health:/dev/nvme1").is_none(), "a healthy drive has no check of its own");
        assert_eq!(find(&c, "disk-health:mp:mpatha").unwrap().status, Status::Fail);
        assert_eq!(find(&c, "disk-health:mp:mpathb").unwrap().status, Status::Warn);
        // the baseline is never raised by a run: the growth stays a fail
        assert_eq!(b.drives["SIN0002"].media_errors, 0.0);
        // wear between warn and fail is a warn
        let worn = Reading { drives: vec![Drive { device: "/dev/nvme9".into(), percentage_used: Some(85.0), ..Default::default() }], ..Default::default() };
        let (c, _) = checks(&worn, &mut Baseline::default(), &Thresholds::default(), "t");
        assert_eq!(c[0].status, Status::Warn);
    }

    #[test]
    fn refusals_and_the_baseline_file() {
        assert!(parse("sudo: a password is required\n").is_err());
        assert!(parse("ao-blk-health-read 1\n@@hostname\nh\n").unwrap_err().contains("@@end"));
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_baseline(d.path()), Baseline::default());
        let mut b = Baseline::default();
        b.drives.insert("S1".into(), Counters { device: "/dev/nvme0".into(), media_errors: 3.0, ..Default::default() });
        save_baseline(&d.path().join("hlth"), &b).unwrap();
        assert_eq!(load_baseline(&d.path().join("hlth")), b);
        let c = disk_health("/nonexistent/ao-blk-health-read", d.path(), d.path(), &Thresholds::default());
        assert_eq!(c[0].status, Status::Warn);
        assert!(c[0].output.contains("not installed"));
    }
}
