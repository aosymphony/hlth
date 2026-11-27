//! THE INFINIBAND SUBNET MANAGER — check `ib-sm` of the node adapter: the
//! subnet manager every ACTIVE InfiniBand port of the node sees, read
//! through the node kit's root-owned read-only helper `ao-ib-sm-read`
//! (no arguments; the kit's fleet/nodes/install/ib-sm-ro.sh installs it
//! and the root unit + timer publishing its answer, which the agent
//! reads: crate::reading).
//! The helper runs `sminfo -C <ca> -P <port>` per port (a SubnGet(SMInfo)
//! query, which needs root); its format is documented in the helper itself
//! (specs/deploy/host/ao-ib-sm-read). The `sminfo` line — `sminfo: sm lid
//! <lid> sm guid <guid>, activity count <n> priority <p> state <s> <label>`
//! — is the form infiniband-diags prints (sample: Oracle's Sun Datacenter
//! InfiniBand Switch reference, page "sminfo Command"); the states are
//! sminfo(8)'s (rdma-core): 0 not active, 1 discovering, 2 standby,
//! 3 master. Only the number is read, not the label.
//!
//! THE RULES: no active InfiniBand port (a node without InfiniBand, or
//! RoCE only) = no check; a port no SM answers = fail (the subnet has no
//! subnet manager: no new LIDs, no routes after a change); an SM not in
//! state master = fail; ports that see different masters = warn (two
//! subnets, or a hand-over in progress); the helper not installed,
//! refused, or `sminfo` missing = warn (the SM goes unchecked).

use std::path::Path;

use crate::check::Check;
use crate::config::Thresholds;
use crate::status::Status;

pub const HELPER: &str = "/usr/local/libexec/ao-ib-sm-read";
pub const HEADER: &str = "ao-ib-sm-read 1";
pub const SYSFS: &str = "/sys/class/infiniband";

/// What one `sminfo` line says.
#[derive(Debug, Clone, PartialEq)]
pub struct SmInfo {
    pub lid: u32,
    pub guid: String,
    pub activity: u64,
    pub priority: u32,
    pub state: u32,
}

/// One port the helper asked, and the SM's answer (None: no SM answered).
#[derive(Debug, Clone, PartialEq)]
pub struct PortSm {
    pub ca: String,
    pub port: String,
    pub sm: Option<SmInfo>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub ports: Vec<PortSm>,
    /// `sminfo` is not installed on the node
    pub no_sminfo: bool,
}

/// `sminfo: sm lid 25 sm guid 0x21283a8620b0f0, activity count 25950
/// priority 13 state 3 SMINFO_MASTER` → its numbers.
pub fn sminfo_line(line: &str) -> Option<SmInfo> {
    let rest = line.trim().strip_prefix("sminfo:")?;
    let words: Vec<&str> = rest.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    let after = |seq: &[&str]| -> Option<&str> { words.windows(seq.len() + 1).find(|w| &w[..seq.len()] == seq).map(|w| w[seq.len()]) };
    let n = |v: Option<&str>| -> Option<u64> {
        let v = v?;
        match v.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => v.parse().ok(),
        }
    };
    Some(SmInfo {
        lid: n(after(&["sm", "lid"]))? as u32,
        guid: after(&["sm", "guid"])?.to_ascii_lowercase(),
        activity: n(after(&["activity", "count"])).unwrap_or(0),
        priority: n(after(&["priority"])).unwrap_or(0) as u32,
        state: n(after(&["state"]))? as u32,
    })
}

/// The helper's answer.
pub fn parse(out: &str) -> Result<Reading, String> {
    let mut lines = out.lines();
    if lines.next().map(str::trim) != Some(HEADER) {
        return Err(format!("not the helper's format (want the first line `{HEADER}`)"));
    }
    let mut r = Reading::default();
    let mut ended = false;
    for l in lines {
        let l = l.trim();
        if let Some(p) = l.strip_prefix("@@port ") {
            let mut w = p.split_whitespace();
            r.ports.push(PortSm { ca: w.next().unwrap_or("").to_string(), port: w.next().unwrap_or("").to_string(), sm: None });
        } else if l == "@@nosminfo" {
            r.no_sminfo = true;
        } else if l == "@@end" {
            ended = true;
        } else if let (Some(last), Some(sm)) = (r.ports.last_mut(), sminfo_line(l)) {
            last.sm.get_or_insert(sm);
        }
    }
    if !ended {
        return Err("the helper's answer ends early (no @@end)".into());
    }
    Ok(r)
}

/// The node's active InfiniBand ports (`<ca>/<port>`), from sysfs — no
/// privilege needed.
pub fn active_ib_ports(sysfs: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(cas) = std::fs::read_dir(sysfs) else { return out };
    for ca in cas.flatten() {
        let Ok(ports) = std::fs::read_dir(ca.path().join("ports")) else { continue };
        for p in ports.flatten() {
            let read = |f: &str| std::fs::read_to_string(p.path().join(f)).unwrap_or_default();
            if read("link_layer").trim() == "InfiniBand" && read("state").contains("ACTIVE") {
                out.push(format!("{}/{}", ca.file_name().to_string_lossy(), p.file_name().to_string_lossy()));
            }
        }
    }
    out.sort();
    out
}

fn state_name(s: u32) -> &'static str {
    match s {
        0 => "not active",
        1 => "discovering",
        2 => "standby",
        3 => "master",
        _ => "unknown",
    }
}

/// The verdict of a reading.
pub fn checks(r: &Reading, helper: &str) -> Vec<Check> {
    if r.no_sminfo {
        return vec![Check::new("node", "ib-sm", Status::Warn, "command", helper).output("sminfo is not installed (infiniband-diags) — the subnet manager goes unchecked")];
    }
    if r.ports.is_empty() {
        return vec![];
    }
    let mut bad = Vec::new();
    let mut masters = std::collections::BTreeSet::new();
    for p in &r.ports {
        match &p.sm {
            None => bad.push(format!("{}/{}: no subnet manager answers", p.ca, p.port)),
            Some(sm) if sm.state != 3 => bad.push(format!("{}/{}: the SM (lid {}, guid {}) is {} (state {})", p.ca, p.port, sm.lid, sm.guid, state_name(sm.state), sm.state)),
            Some(sm) => {
                masters.insert((sm.guid.clone(), sm.lid, sm.priority));
            }
        }
    }
    let what = |m: &(String, u32, u32)| format!("lid {} guid {} priority {}", m.1, m.0, m.2);
    let (status, out) = if !bad.is_empty() {
        (Status::Fail, bad.join("; "))
    } else if masters.len() > 1 {
        (Status::Warn, format!("the ports see different masters: {}", masters.iter().map(what).collect::<Vec<_>>().join(" · ")))
    } else {
        (Status::Pass, format!("subnet manager master {} — seen by {} active InfiniBand port(s)", masters.iter().next().map(what).unwrap_or_default(), r.ports.len()))
    };
    vec![Check::new("node", "ib-sm", status, "command", helper).output(out)]
}

/// The published reading older than this is not the fabric's state now (the kit's timer writes it every minute).
pub const MAX_AGE_S: u64 = 300;

/// Check `ib-sm`: none where the node has no active InfiniBand port.
pub fn ib_sm(helper: &str, readings: &Path, sysfs: &Path, t: &Thresholds) -> Vec<Check> {
    if active_ib_ports(sysfs).is_empty() {
        return vec![];
    }
    if !Path::new(helper).exists() && !crate::reading::published(readings, helper).exists() {
        return vec![Check::new("node", "ib-sm", Status::Warn, "command", helper).output(format!("the helper {helper} is not installed — the subnet manager goes unchecked (fleet/nodes/install/ib-sm-ro.sh --apply)"))];
    }
    let out = match crate::reading::read(helper, readings, std::time::Duration::from_secs(MAX_AGE_S), std::time::Duration::from_secs(t.probe_timeout_s.max(30))) {
        Ok((out, _)) => out,
        Err(why) => return vec![Check::new("node", "ib-sm", Status::Warn, "command", helper).output(format!("{why} (fleet/nodes/install/ib-sm-ro.sh --apply)"))],
    };
    match parse(&out) {
        Ok(r) => checks(&r, helper),
        Err(e) => vec![Check::new("node", "ib-sm", Status::Warn, "command", helper).output(format!("the helper's answer does not read: {e}"))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = include_str!("../../specs/test/cli/fixtures/ibsm/master.out");
    const NOMASTER: &str = include_str!("../../specs/test/cli/fixtures/ibsm/nomaster.out");
    const NOSMINFO: &str = include_str!("../../specs/test/cli/fixtures/ibsm/nosminfo.out");

    #[test]
    fn the_documented_sminfo_line_reads() {
        let sm = sminfo_line("sminfo: sm lid 25 sm guid 0x21283a8620b0f0, activity count 25950 priority 13 state 3 SMINFO_MASTER").unwrap();
        assert_eq!(sm, SmInfo { lid: 25, guid: "0x21283a8620b0f0".into(), activity: 25950, priority: 13, state: 3 });
        assert!(sminfo_line("ibwarn: [123] mad_rpc: _do_madrpc failed").is_none());
    }

    #[test]
    fn a_master_seen_by_every_port_passes() {
        let c = checks(&parse(MASTER).unwrap(), HELPER);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].status, Status::Pass);
        assert!(c[0].output.contains("lid 25 guid 0x21283a8620b0f0 priority 13") && c[0].output.contains("2 active"), "{}", c[0].output);
    }

    #[test]
    fn a_standby_sm_and_a_port_no_sm_answers_fail() {
        let c = checks(&parse(NOMASTER).unwrap(), HELPER);
        assert_eq!(c[0].status, Status::Fail);
        assert!(c[0].output.contains("mlx5_0/1: the SM (lid 7, guid 0x0002c9030021f970) is standby (state 2)"), "{}", c[0].output);
        assert!(c[0].output.contains("mlx5_1/1: no subnet manager answers"), "{}", c[0].output);
    }

    #[test]
    fn two_masters_warn_and_no_sminfo_warns() {
        let two = MASTER.replacen("sm lid 25 sm guid 0x21283a8620b0f0, activity count 25951", "sm lid 3 sm guid 0x0002c9030021f970, activity count 1", 1);
        let r = parse(&two).unwrap();
        assert_eq!(r.ports.iter().filter_map(|p| p.sm.as_ref()).map(|s| s.lid).collect::<Vec<_>>(), [25, 3]);
        assert_eq!(checks(&r, HELPER)[0].status, Status::Warn);
        let c = checks(&parse(NOSMINFO).unwrap(), HELPER);
        assert_eq!(c[0].status, Status::Warn);
        assert!(parse("garbage\n").is_err() && parse("ao-ib-sm-read 1\n@@hostname\nh\n").is_err());
    }

    #[test]
    fn no_active_infiniband_port_no_check() {
        let d = tempfile::tempdir().unwrap();
        // a RoCE port and a down InfiniBand port
        for (ca, ll, st) in [("mlx5_0", "Ethernet", "4: ACTIVE"), ("mlx5_1", "InfiniBand", "1: DOWN")] {
            let p = d.path().join(ca).join("ports").join("1");
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("link_layer"), format!("{ll}\n")).unwrap();
            std::fs::write(p.join("state"), format!("{st}\n")).unwrap();
        }
        assert!(active_ib_ports(d.path()).is_empty());
        assert!(ib_sm("/nonexistent/ao-ib-sm-read", d.path(), d.path(), &Thresholds::default()).is_empty());
        let p = d.path().join("mlx5_1/ports/1");
        std::fs::write(p.join("state"), "4: ACTIVE\n").unwrap();
        assert_eq!(active_ib_ports(d.path()), ["mlx5_1/1"]);
        let c = ib_sm("/nonexistent/ao-ib-sm-read", d.path(), d.path(), &Thresholds::default());
        assert_eq!(c[0].status, Status::Warn, "an active InfiniBand port and no helper: warn");
    }
}
