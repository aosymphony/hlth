//! THE NODE'S FITNESS FOR NEW WORK — the readings of `fndn-hostread` (the
//! same reader the workload engine's admission uses) turned into checks of
//! the component `node`, held against flapping like every other check, and
//! the ADMISSION DOCUMENT the workload engine reads before a step starts
//! (`$AO_DATA/hlth/admission.json`).
//!
//! Checks (each `node:<check>`):
//!
//! - `edac` — memory errors (EDAC): a new uncorrected one = fail, new
//!   corrected ones = warn
//! - `thermal` — cores' thermal throttle events grown, or a core held under
//!   half its maximum frequency = warn
//! - `ro-mount` — a local file system mounted read-only that is not meant
//!   to be (`/`, `/var`, `/home`, AO_DATA, every disk mount) = fail; judged
//!   on the HOST's mounts (`/proc/1/mountinfo`, the agent's own sandbox
//!   shows `/usr` and `/etc` read-only), `/proc/self/mountinfo` when PID 1's
//!   table does not read
//! - `pools` — a ZFS pool not ONLINE or a btrfs device missing = fail
//! - `storage-links` — an iSCSI session not logged in, an FC port not
//!   online, an NVMe controller not live = fail
//! - `kernel-io` — block I/O errors, file system errors, NVMe timeouts, NFS
//!   servers not responding in the kernel log within the window = warn
//!   (fail from 10)
//! - `net-errors:<card>` — errors and drops against packets over the pass:
//!   above 0.1 % warn, above 1 % fail; a CONFIGURED physical card down = fail
//!   (configured: bond/bridge member, IPv4 route, global IPv6 address,
//!   NetworkManager profile, ifcfg file); a down card that is not configured
//!   passes ("carrier not checked"); a card in `hlth.net.ignore-ports` passes
//! - `tcp-retrans` — retransmitted segments above 1 % warn, above 5 % fail
//! - `ib:<dev>/<port>` — symbol errors, link downed, receive errors grown
//!   = warn (link downed = fail)
//! - `gpu:<index>` — an uncorrected ECC error, a row-remap failure, retired
//!   pages pending, a PCIe link below its maximum, hardware/thermal
//!   throttling, an XID or a GPU off the bus in the kernel log
//! - `oom` — the OOM killer ran within the window = warn
//!
//! A reading that is not there (no EDAC, no kernel log for this account,
//! no GPU tools) gives NO check and is listed as UNKNOWN in the admission
//! document — never healthy, never bad.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fndn_hostread as hr;

use crate::check::Check;
use crate::status::Status;

/// How long a kernel log event counts (seconds).
pub const KMSG_WINDOW_SECS: f64 = 900.0;

/// The last pass's readings (for what grew), the kernel log's cursor and
/// the events of the window.
#[derive(Default)]
pub struct Fitness {
    cpu: Option<hr::cpu::Cpu>,
    mem: Option<hr::mem::Mem>,
    net: Option<hr::net::Net>,
    kmsg_seq: Option<u64>,
    events: Vec<(f64, hr::kmsg::Event)>,
    gpu_ecc: BTreeMap<u32, u64>,
    /// physical ports never judged (setting `hlth.net.ignore-ports`; empty by default)
    pub ignore_ports: Vec<String>,
    /// what could not be read, said in the admission document
    pub unknown: Vec<String>,
}

static STATE: Mutex<Option<Fitness>> = Mutex::new(None);

/// The host's root (`AO_HLTH_HOST_ROOT`: a test's fake /proc and /sys).
pub fn root() -> hr::Root {
    hr::Root::from_env("AO_HLTH_HOST_ROOT")
}

/// THE CHECKS OF ONE PASS on the agent's own state.
pub fn checks(root: &hr::Root, data: &Path, tools: &dyn hr::gpu::Tools, kernel_log: Option<Vec<String>>, ignore_ports: &[String]) -> (Vec<Check>, Vec<String>) {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(Fitness::default);
    st.ignore_ports = ignore_ports.to_vec();
    let out = st.pass(root, data, tools, kernel_log);
    (out, st.unknown.clone())
}

/// A physical port is CONFIGURED when something uses it: a bond or bridge
/// (`master`), an IPv4 route row, an IPv6 address that is not link/host scope,
/// a NetworkManager profile (`run/NetworkManager/devices/<ifindex>` has a
/// `connection-uuid=` line) or an initscripts `ifcfg-<name>` file. A port that
/// is none of these is unused: no carrier on it is no finding.
pub fn port_configured(root: &hr::Root, name: &str, master: Option<&str>) -> bool {
    if master.is_some() {
        return true;
    }
    if root.proc("net/route").map(|t| t.lines().skip(1).any(|l| l.split_whitespace().next() == Some(name))).unwrap_or(false) {
        return true;
    }
    // /proc/net/if_inet6: addr ifindex prefixlen scope flags name — scope 0x20 (link) and 0x10 (host) do not count
    if root.proc("net/if_inet6").map(|t| t.lines().any(|l| { let f: Vec<&str> = l.split_whitespace().collect(); f.len() >= 6 && f[5] == name && !matches!(f[3], "20" | "10") })).unwrap_or(false) {
        return true;
    }
    if let Some(idx) = root.sys(&format!("class/net/{name}/ifindex")).and_then(|t| t.trim().parse::<u64>().ok()) {
        if let Ok(t) = std::fs::read_to_string(root.path(&format!("/run/NetworkManager/devices/{idx}"))) {
            if t.lines().any(|l| l.trim_start().starts_with("connection-uuid=")) {
                return true;
            }
        }
    }
    root.path(&format!("/etc/sysconfig/network-scripts/ifcfg-{name}")).exists()
}

/// What the last pass could not read.
pub fn unknown() -> Vec<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| f.unknown.clone()).unwrap_or_default()
}

fn c(check: &str, status: Status, target: &str, out: String) -> Check {
    Check::new("node", check, status, "reading", target).output(out)
}

/// XIDs that mean the GPU is not fit for work (double-bit ECC, row remap,
/// NVLink, off the bus, the GSP / contained errors).
pub fn xid_fails(n: u32) -> bool {
    matches!(n, 48 | 61 | 62 | 63 | 64 | 74 | 79 | 92 | 94 | 95 | 119 | 120)
}

impl Fitness {
    pub fn pass(&mut self, root: &hr::Root, data: &Path, tools: &dyn hr::gpu::Tools, kernel_log: Option<Vec<String>>) -> Vec<Check> {
        let mut out = Vec::new();
        self.unknown.clear();
        let now = hr::now_secs();

        // ── memory: EDAC, OOM
        let mem = hr::mem::read(root, None);
        match (mem.edac_ce, mem.edac_ue) {
            (None, None) => self.unknown.push("edac: no memory controller under /sys/devices/system/edac (no EDAC driver)".into()),
            (ce, ue) => {
                let (pce, pue) = self.mem.as_ref().map(|m| (m.edac_ce, m.edac_ue)).unwrap_or((ce, ue));
                let nce = ce.unwrap_or(0).saturating_sub(pce.unwrap_or(0));
                let nue = ue.unwrap_or(0).saturating_sub(pue.unwrap_or(0));
                let st = if nue > 0 { Status::Fail } else if nce > 0 { Status::Warn } else { Status::Pass };
                out.push(c("edac", st, "/sys/devices/system/edac/mc", format!("{nue} new uncorrected, {nce} new corrected memory errors ({} / {} since boot)", ue.unwrap_or(0), ce.unwrap_or(0))).value(nue as f64, "errors"));
            }
        }
        let oom_new = match (self.mem.as_ref().and_then(|m| m.vmstat.as_ref()).and_then(|v| v.oom_kill), mem.vmstat.as_ref().and_then(|v| v.oom_kill)) {
            (Some(a), Some(b)) => Some(b.saturating_sub(a)),
            _ => None,
        };
        self.mem = Some(mem);

        // ── cpu: thermal throttling, frequency held down
        let cpu = hr::cpu::read(root, None);
        match (cpu.thermal_throttle_events, self.cpu.as_ref().and_then(|p| p.thermal_throttle_events)) {
            (Some(now_n), prev) => {
                let grown = now_n.saturating_sub(prev.unwrap_or(now_n));
                let low = cpu.freq_ratio_min.filter(|r| *r < 0.5);
                let st = if grown > 0 || low.is_some() { Status::Warn } else { Status::Pass };
                out.push(c("thermal", st, "/sys/devices/system/cpu/*/thermal_throttle", format!("{grown} new thermal throttle events{}", low.map(|r| format!(", a core at {:.0} % of its maximum frequency", r * 100.0)).unwrap_or_default())).value(grown as f64, "events"));
            }
            (None, _) => self.unknown.push("thermal: no thermal_throttle counters (a virtual machine, or not an Intel CPU)".into()),
        }
        self.cpu = Some(cpu);

        // ── file systems: read-only, pools
        // the HOST's mounts: PID 1's namespace (the agent's own unit sandbox — ProtectSystem — shows /usr, /etc read-only)
        let (mounts, mount_view) = match root.proc("1/mountinfo").map(|t| hr::fs::parse_mountinfo(&t)).filter(|m| !m.is_empty()) {
            Some(m) => (m, "/proc/1/mountinfo, the host's"),
            None => (hr::fs::mounts(root), "/proc/self/mountinfo, the agent's own view"),
        };
        if mounts.is_empty() {
            self.unknown.push("mounts: neither /proc/1/mountinfo nor /proc/self/mountinfo reads".into());
        } else {
            let data_s = data.display().to_string();
            let must_rw = |m: &hr::fs::Mount| {
                !m.is_virtual() && (["/", "/var", "/home", "/tmp", "/srv"].contains(&m.mount_point.as_str()) || data_s.starts_with(&m.mount_point) && m.mount_point != "/" || m.source.starts_with("/dev/") && !m.mount_point.starts_with("/boot") && !["iso9660", "squashfs", "erofs"].contains(&m.fstype.as_str()))
            };
            let ro: Vec<String> = mounts.iter().filter(|m| m.ro && must_rw(m)).map(|m| format!("{} ({} {})", m.mount_point, m.fstype, m.source)).collect();
            out.push(c("ro-mount", if ro.is_empty() { Status::Pass } else { Status::Fail }, "mountinfo", if ro.is_empty() { format!("no local file system read-only ({mount_view})") } else { format!("read-only: {} ({mount_view})", ro.join(", ")) }));
        }
        let pools = hr::fs::pools(root);
        if !pools.is_empty() {
            let bad: Vec<String> = pools.iter().filter(|p| !p.ok).map(|p| format!("{} {} {}", p.kind, p.name, p.state)).collect();
            out.push(c("pools", if bad.is_empty() { Status::Pass } else { Status::Fail }, "zfs/btrfs", if bad.is_empty() { format!("{} pools healthy", pools.len()) } else { bad.join("; ") }));
        }
        let links = hr::disk::storage_links(root);
        if !links.is_empty() {
            let bad: Vec<String> = links.iter().filter(|l| !l.ok).map(|l| format!("{} {} {}", l.kind, l.name, l.state)).collect();
            out.push(c("storage-links", if bad.is_empty() { Status::Pass } else { Status::Fail }, "iscsi/fc/nvme", if bad.is_empty() { format!("{} storage links up", links.len()) } else { format!("{} of {} down: {}", bad.len(), links.len(), bad.join("; ")) }));
        }

        // ── the kernel log
        match kernel_log {
            Some(lines) => {
                for l in &lines {
                    if let Some(e) = hr::kmsg::classify(l) {
                        self.events.push((now, e));
                    }
                }
            }
            None => self.unknown.push("kernel log: /dev/kmsg does not read for this account (kernel.dmesg_restrict) — I/O errors, XIDs and OOM kills from the log are not seen".into()),
        }
        self.events.retain(|(t, _)| now - *t <= KMSG_WINDOW_SECS);
        let io: Vec<&hr::kmsg::Event> = self.events.iter().map(|(_, e)| e).filter(|e| matches!(e, hr::kmsg::Event::IoError(_) | hr::kmsg::Event::FsError(_) | hr::kmsg::Event::NvmeTimeout(_) | hr::kmsg::Event::NfsNotResponding(_))).collect();
        let mut by: BTreeMap<String, usize> = BTreeMap::new();
        for e in &io {
            *by.entry(format!("{e:?}")).or_insert(0) += 1;
        }
        out.push(c(
            "kernel-io",
            if io.len() >= 10 { Status::Fail } else if !io.is_empty() { Status::Warn } else { Status::Pass },
            "/dev/kmsg",
            if io.is_empty() { format!("no I/O error in the kernel log in {} min", KMSG_WINDOW_SECS as u64 / 60) } else { format!("{} in {} min: {}", io.len(), KMSG_WINDOW_SECS as u64 / 60, by.iter().map(|(k, n)| format!("{n}× {k}")).collect::<Vec<_>>().join(", ")) },
        ).value(io.len() as f64, "events"));
        let ooms = self.events.iter().filter(|(_, e)| matches!(e, hr::kmsg::Event::OomKill)).count() as u64 + oom_new.unwrap_or(0);
        out.push(c("oom", if ooms > 0 { Status::Warn } else { Status::Pass }, "/proc/vmstat oom_kill", format!("{ooms} OOM kills in the window")).value(ooms as f64, "kills"));
        if self.events.iter().any(|(_, e)| matches!(e, hr::kmsg::Event::Memory(true))) {
            out.push(c("machine-check", Status::Fail, "/dev/kmsg", "an uncorrected machine check / memory error in the kernel log".into()));
        }

        // ── the network
        let net = hr::net::read(root, false);
        if net.ifaces.is_empty() {
            self.unknown.push("network: no card under /sys/class/net".into());
        }
        if let Some(prev) = &self.net {
            let r = hr::net::rates(prev, &net);
            for i in net.ifaces.iter().filter(|i| i.physical) {
                let ir = r.ifaces.iter().find(|x| x.name == i.name);
                let target = format!("/sys/class/net/{}/statistics", i.name);
                if self.ignore_ports.iter().any(|p| p == &i.name) {
                    out.push(c(&format!("net-errors:{}", i.name), Status::Pass, &target, format!("{} ignored (setting hlth.net.ignore-ports)", i.name)));
                    continue;
                }
                let down = i.oper_up == Some(false) && i.master.is_none();
                if down && !port_configured(root, &i.name, i.master.as_deref()) {
                    out.push(c(&format!("net-errors:{}", i.name), Status::Pass, &target, format!("{} is down and not configured (no address, no bond/bridge, no network profile) — carrier not checked", i.name)));
                    continue;
                }
                let bad = ir.and_then(|x| x.bad_ratio).unwrap_or(0.0);
                let st = if down || bad > 0.01 { Status::Fail } else if bad > 0.001 { Status::Warn } else { Status::Pass };
                out.push(c(
                    &format!("net-errors:{}", i.name),
                    st,
                    &format!("/sys/class/net/{}/statistics", i.name),
                    if down {
                        format!("{} has no carrier", i.name)
                    } else {
                        format!("{:.3} % of the packets bad ({:.1} errors/s, {:.1} drops/s, {:.1} overruns/s)", bad * 100.0, ir.map(|x| x.errors_per_sec).unwrap_or(0.0), ir.map(|x| x.drops_per_sec).unwrap_or(0.0), ir.map(|x| x.overruns_per_sec).unwrap_or(0.0))
                    },
                ).value(bad * 100.0, "%"));
            }
            if let Some(t) = r.tcp_retrans_ratio {
                let st = if t > 0.05 { Status::Fail } else if t > 0.01 { Status::Warn } else { Status::Pass };
                out.push(c("tcp-retrans", st, "/proc/net/snmp", format!("{:.2} % of the TCP segments retransmitted over the pass", t * 100.0)).value(t * 100.0, "%"));
            }
            let mut ib: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
            for (k, n) in &r.ib_grown {
                let (port, counter) = k.split_once(' ').unwrap_or((k.as_str(), ""));
                if ["symbol_error", "link_downed", "port_rcv_errors", "link_error_recovery", "local_link_integrity_errors", "excessive_buffer_overrun_errors"].contains(&counter) {
                    ib.entry(port.to_string()).or_default().push((counter.to_string(), *n));
                }
            }
            for p in &net.ib {
                let key = format!("{}/{}", p.device, p.port);
                let grown = ib.remove(&key).unwrap_or_default();
                let st = if grown.iter().any(|(c, _)| c == "link_downed") || p.active == Some(false) { Status::Fail } else if !grown.is_empty() { Status::Warn } else { Status::Pass };
                out.push(c(&format!("ib:{key}"), st, &format!("/sys/class/infiniband/{}/ports/{}/counters", p.device, p.port), if grown.is_empty() { format!("{key}: no error counter grew{}", if p.active == Some(false) { " — port NOT ACTIVE" } else { "" }) } else { format!("{key}: {}", grown.iter().map(|(c, n)| format!("{c} +{n}")).collect::<Vec<_>>().join(", ")) }));
            }
        }
        self.net = Some(net);

        // ── GPUs
        let gpus = hr::gpu::read(root, tools);
        for gp in &gpus {
            let mut fail = Vec::new();
            let mut warn = Vec::new();
            let prev = self.gpu_ecc.insert(gp.index, gp.ecc_uncorrected.unwrap_or(0));
            // the first pass is the baseline: the count since boot is said, not judged
            let base = prev.unwrap_or(gp.ecc_uncorrected.unwrap_or(0));
            if gp.ecc_uncorrected.unwrap_or(0) > base {
                fail.push(format!("{} new uncorrected ECC errors", gp.ecc_uncorrected.unwrap_or(0) - base));
            }
            if gp.remap_failure == Some(true) {
                fail.push("row remapping failed".into());
            }
            if gp.retired_pending == Some(true) || gp.remapped_pending == Some(true) {
                warn.push("retired/remapped rows pending (a reset is due)".into());
            }
            if gp.link_degraded() == Some(true) {
                warn.push(format!("PCIe link gen {}/{} width {}/{}", gp.pcie_gen.unwrap_or(0), gp.pcie_gen_max.unwrap_or(0), gp.pcie_width.unwrap_or(0), gp.pcie_width_max.unwrap_or(0)));
            }
            let hot: Vec<&String> = gp.throttle.iter().filter(|t| t.contains("thermal") || t.contains("hw ")).collect();
            if !hot.is_empty() {
                warn.push(format!("throttled: {}", hot.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
            }
            for (_, e) in &self.events {
                match e {
                    hr::kmsg::Event::Xid(bus, n) if bus.is_empty() || gp.bus.contains(bus.trim_start_matches("0000:")) => {
                        if xid_fails(*n) {
                            fail.push(format!("XID {n}"));
                        } else {
                            warn.push(format!("XID {n}"));
                        }
                    }
                    hr::kmsg::Event::GpuLost(bus) if bus.is_empty() || gp.bus.contains(bus.trim_start_matches("0000:")) => fail.push("fell off the bus".into()),
                    _ => {}
                }
            }
            fail.dedup();
            warn.dedup();
            let st = if !fail.is_empty() { Status::Fail } else if !warn.is_empty() { Status::Warn } else { Status::Pass };
            let said: Vec<String> = fail.into_iter().chain(warn).collect();
            out.push(c(&format!("gpu:{}", gp.index), st, &gp.bus, format!("{} {}: {}", gp.vendor, gp.model, if said.is_empty() { "healthy".into() } else { said.join("; ") })));
        }
        if gpus.is_empty() && self.events.iter().any(|(_, e)| matches!(e, hr::kmsg::Event::GpuLost(_))) {
            out.push(c("gpu:lost", Status::Fail, "/dev/kmsg", "a GPU fell off the bus and is not seen any more".into()));
        }
        out
    }
}

/// THE ADMISSION DOCUMENT the workload engine reads before a step starts
/// (`wlen` `resources::health::Doc`): the node, when, the worst status of
/// the checks that judge the node's fitness (component `node`, and
/// `certificates` of this node), each warn or fail as a finding, and what
/// could not be read.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdmissionDoc {
    pub node: String,
    pub at_ms: u64,
    pub status: String,
    pub findings: Vec<Finding>,
    pub unknown: Vec<String>,
    /// the judged file systems with the level at which they stop admission
    /// ([`crate::admission::limits`]; moni's platform watch reads them)
    #[serde(default)]
    pub limits: Vec<Limit>,
}

/// One judged reading and the level below which it stops admission.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Limit {
    pub check: String,
    pub value: f64,
    pub unit: String,
    pub fail_below: f64,
    /// within `hlth.admission.headroom-points` of it
    pub near: bool,
    pub reading: String,
    /// the checks of other paths on the same file system: one reading, one news
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub same: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Finding {
    pub check: String,
    pub status: String,
    pub reading: String,
}

/// The components that judge a node's fitness for new work.
pub const ADMISSION_COMPONENTS: &[&str] = &["node", "certificates"];

/// The probe's kind of a failed unit that runs once and ends.
pub const RUN_ONCE: &str = "run-once";

/// (a red run that takes nothing away from work counts as a warning here)
pub fn admission(node: &str, checks: &[Check], unknown: &[String], at_ms: u64) -> AdmissionDoc {
    let mine: Vec<&Check> = checks.iter().filter(|c| ADMISSION_COMPONENTS.contains(&c.component.as_str()) && (c.about.is_empty() || c.about == node) && c.accepted.is_none()).collect();
    let weight = |c: &Check| if c.probe.kind == RUN_ONCE { c.status.min(Status::Warn) } else { c.status };
    let worst = mine.iter().map(|c| weight(c)).max().unwrap_or(Status::Pass);
    let word = |s: Status| match s {
        Status::Pass => "pass",
        Status::Warn => "warn",
        Status::Fail => "fail",
    };
    AdmissionDoc {
        node: node.to_string(),
        at_ms,
        status: word(worst).to_string(),
        findings: mine.iter().filter(|c| c.status != Status::Pass).map(|c| Finding { check: format!("{}:{}", c.component, c.check), status: word(weight(c)).to_string(), reading: c.output.clone() }).collect(),
        unknown: unknown.to_vec(),
        limits: Vec::new(),
    }
}

/// Where the admission document is: `<state dir>/admission.json`.
pub fn admission_path(state_dir: &Path) -> PathBuf {
    state_dir.join("admission.json")
}

/// Write it whole (tmp + rename), readable by the workload engine (0644).
pub fn write_admission(p: &Path, d: &AdmissionDoc) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(d).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
    std::fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
}

/// The kernel log since the last pass (`None` = it does not read here).
pub fn kernel_log(seq: &mut Option<u64>) -> Option<Vec<String>> {
    match hr::kmsg::read_kmsg(*seq) {
        Ok((lines, s)) => {
            *seq = s.or(*seq);
            Some(lines)
        }
        Err(_) => None,
    }
}

/// The agent's cursor in the kernel log.
pub static KMSG_SEQ: Mutex<Option<u64>> = Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let put = |p: &str, t: &str| {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        };
        put("proc/meminfo", "MemTotal: 16000000 kB\nMemAvailable: 8000000 kB\n");
        put("proc/vmstat", "oom_kill 0\n");
        put("sys/devices/system/edac/mc/mc0/ce_count", "0\n");
        put("sys/devices/system/edac/mc/mc0/ue_count", "0\n");
        put("proc/self/mountinfo", "22 1 253:0 / / rw,relatime - xfs /dev/mapper/rhel-root rw\n23 1 253:2 / /srv/data ro,relatime - xfs /dev/sdb1 ro\n24 1 0:5 / /proc rw - proc proc rw\n");
        put("proc/net/snmp", "Tcp: OutSegs RetransSegs\nTcp: 1000 1\n");
        put("sys/class/net/eth0/operstate", "up\n");
        put("sys/class/net/eth0/carrier", "1\n");
        put("sys/class/net/eth0/speed", "10000\n");
        put("sys/class/net/eth0/mtu", "1500\n");
        put("sys/class/net/eth0/device/vendor", "0x8086\n");
        for (k, v) in [("rx_packets", "1000"), ("tx_packets", "1000"), ("rx_errors", "0"), ("tx_errors", "0"), ("rx_dropped", "0"), ("tx_dropped", "0"), ("rx_bytes", "0"), ("tx_bytes", "0"), ("rx_over_errors", "0")] {
            put(&format!("sys/class/net/eth0/statistics/{k}"), &format!("{v}\n"));
        }
        d
    }

    #[test]
    fn a_read_only_data_mount_fails_new_memory_errors_count_and_missing_readings_are_unknown() {
        let d = tree();
        let r = hr::Root::at(d.path());
        let tools = hr::gpu::Recorded::default();
        let mut f = Fitness::default();
        let first = f.pass(&r, Path::new("/srv/data/ao"), &tools, None);
        let ro = first.iter().find(|c| c.check == "ro-mount").unwrap();
        assert_eq!(ro.status, Status::Fail, "{}", ro.output);
        assert!(ro.output.contains("/srv/data"));
        assert!(f.unknown.iter().any(|u| u.starts_with("kernel log")), "{:?}", f.unknown);
        assert!(f.unknown.iter().any(|u| u.starts_with("thermal")), "no throttle counters → unknown, not pass");
        // a new uncorrected memory error, packets going bad, I/O errors in the log
        std::fs::write(d.path().join("sys/devices/system/edac/mc/mc0/ue_count"), "1\n").unwrap();
        std::fs::write(d.path().join("sys/class/net/eth0/statistics/rx_packets"), "2000\n").unwrap();
        std::fs::write(d.path().join("sys/class/net/eth0/statistics/rx_errors"), "50\n").unwrap();
        std::fs::write(d.path().join("proc/net/snmp"), "Tcp: OutSegs RetransSegs\nTcp: 2000 101\n").unwrap();
        let log = vec!["3,1234,5678,-;blk_update_request: I/O error, dev sdb, sector 2048 op 0x0:(READ)".to_string(), "4,1235,5679,-;NVRM: Xid (PCI:0000:3b:00): 79, GPU has fallen off the bus.".to_string()];
        let second = f.pass(&r, Path::new("/srv/data/ao"), &tools, Some(log));
        let by = |k: &str| second.iter().find(|c| c.check == k).unwrap_or_else(|| panic!("no {k}: {second:?}"));
        assert_eq!(by("edac").status, Status::Fail);
        assert_eq!(by("net-errors:eth0").status, Status::Fail, "{}", by("net-errors:eth0").output);
        assert_eq!(by("tcp-retrans").status, Status::Fail, "{}", by("tcp-retrans").output);
        assert_eq!(by("kernel-io").status, Status::Warn, "{}", by("kernel-io").output);
        let doc = admission("ao03", &second, &f.unknown, 5);
        assert_eq!(doc.status, "fail");
        assert!(doc.findings.iter().any(|x| x.check == "node:edac"));
        assert!(second.iter().any(|c| c.check == "gpu:lost" && c.status == Status::Fail), "XID 79 with no GPU seen any more");
    }

    /// a physical port that is administratively up but has no carrier (eno1np0 of the nodes)
    fn down_port(d: &tempfile::TempDir, name: &str, ifindex: u32) {
        let put = |p: &str, t: &str| {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        };
        put(&format!("sys/class/net/{name}/operstate"), "down\n");
        put(&format!("sys/class/net/{name}/carrier"), "0\n");
        put(&format!("sys/class/net/{name}/ifindex"), &format!("{ifindex}\n"));
        put(&format!("sys/class/net/{name}/mtu"), "1500\n");
        put(&format!("sys/class/net/{name}/device/vendor"), "0x8086\n");
        for k in ["rx_packets", "tx_packets", "rx_errors", "tx_errors", "rx_dropped", "tx_dropped", "rx_bytes", "tx_bytes", "rx_over_errors"] {
            put(&format!("sys/class/net/{name}/statistics/{k}"), "0\n");
        }
    }

    fn net_check(d: &tempfile::TempDir, f: &mut Fitness, name: &str) -> (Check, Vec<Check>) {
        let r = hr::Root::at(d.path());
        let tools = hr::gpu::Recorded::default();
        f.pass(&r, Path::new("/x"), &tools, Some(vec![]));
        let out = f.pass(&r, Path::new("/x"), &tools, Some(vec![]));
        let ch = out.iter().find(|c| c.check == format!("net-errors:{name}")).unwrap_or_else(|| panic!("no net-errors:{name}")).clone();
        (ch, out)
    }

    #[test]
    fn a_down_port_that_is_not_configured_passes_without_a_carrier_check() {
        let d = tree();
        down_port(&d, "eno1np0", 2);
        // NetworkManager manages it but there is no profile; the only IPv6 address is link-scope on another card
        std::fs::create_dir_all(d.path().join("run/NetworkManager/devices")).unwrap();
        std::fs::write(d.path().join("run/NetworkManager/devices/2"), "[device]\nmanaged=true\n").unwrap();
        std::fs::write(d.path().join("proc/net/route"), "Iface\tDestination\tGateway\tFlags\nbond0\t00000000\t0100000A\t0003\n").unwrap();
        std::fs::write(d.path().join("proc/net/if_inet6"), "fe80000000000000000000000000000a 02 40 20 80 eno1np0\n").unwrap();
        let r = hr::Root::at(d.path());
        assert!(!port_configured(&r, "eno1np0", None), "no route, no global address, no profile, no ifcfg, no master: not configured (false)");
        assert!(port_configured(&r, "eno1np0", Some("bond0")), "a bond's member is configured");
        let (ch, out) = net_check(&d, &mut Fitness::default(), "eno1np0");
        assert_eq!(ch.status, Status::Pass, "{}", ch.output);
        assert!(ch.output.contains("down and not configured") && ch.output.contains("carrier not checked"), "{}", ch.output);
        let net_bad: Vec<_> = out.iter().filter(|c| c.check.starts_with("net-errors") && c.status != Status::Pass).collect();
        assert!(net_bad.is_empty(), "{net_bad:?}");
    }

    #[test]
    fn a_down_port_with_an_address_a_profile_or_a_master_still_fails() {
        // an IPv4 route row
        let d = tree();
        down_port(&d, "eno1np0", 2);
        std::fs::write(d.path().join("proc/net/route"), "Iface\tDestination\tGateway\tFlags\neno1np0\t0000000A\t00000000\t0001\n").unwrap();
        let (ch, out) = net_check(&d, &mut Fitness::default(), "eno1np0");
        assert_eq!(ch.status, Status::Fail);
        assert!(ch.output.contains("no carrier"), "{}", ch.output);
        assert!(admission("n", &out, &[], 1).findings.iter().any(|x| x.check == "node:net-errors:eno1np0"));
        // a global IPv6 address
        let d = tree();
        down_port(&d, "eno1np0", 2);
        std::fs::write(d.path().join("proc/net/if_inet6"), "20010db8000000000000000000000001 02 40 00 80 eno1np0\n").unwrap();
        assert_eq!(net_check(&d, &mut Fitness::default(), "eno1np0").0.status, Status::Fail);
        // a NetworkManager profile
        let d = tree();
        down_port(&d, "ens1f0np0", 5);
        std::fs::create_dir_all(d.path().join("run/NetworkManager/devices")).unwrap();
        std::fs::write(d.path().join("run/NetworkManager/devices/5"), "[device]\nmanaged=true\n\n[connection]\nconnection-uuid=3f0c0a52-0000-4000-8000-000000000001\n").unwrap();
        let (ch, _) = net_check(&d, &mut Fitness::default(), "ens1f0np0");
        assert_eq!(ch.status, Status::Fail, "{}", ch.output);
        assert!(ch.output.contains("no carrier"));
        // an initscripts file
        let d = tree();
        down_port(&d, "eno2np1", 3);
        std::fs::create_dir_all(d.path().join("etc/sysconfig/network-scripts")).unwrap();
        std::fs::write(d.path().join("etc/sysconfig/network-scripts/ifcfg-eno2np1"), "DEVICE=eno2np1\n").unwrap();
        assert_eq!(net_check(&d, &mut Fitness::default(), "eno2np1").0.status, Status::Fail);
    }

    #[test]
    fn a_port_named_in_the_ignore_setting_is_never_judged() {
        let d = tree();
        down_port(&d, "eno1np0", 2);
        std::fs::write(d.path().join("proc/net/route"), "Iface\tDestination\tGateway\tFlags\neno1np0\t0000000A\t00000000\t0001\n").unwrap();
        let mut f = Fitness { ignore_ports: vec!["eno1np0".into()], ..Default::default() };
        let (ch, _) = net_check(&d, &mut f, "eno1np0");
        assert_eq!(ch.status, Status::Pass, "{}", ch.output);
        assert!(ch.output.contains("ignored (setting hlth.net.ignore-ports)"), "{}", ch.output);
    }

    #[test]
    fn ro_mount_judges_the_hosts_mounts_and_falls_back_to_the_agents_own() {
        let d = tree();
        let r = hr::Root::at(d.path());
        let tools = hr::gpu::Recorded::default();
        // the agent's sandbox (ProtectSystem) shows /usr read-only, the host's PID 1 does not
        std::fs::write(d.path().join("proc/self/mountinfo"), "22 1 253:0 / / rw,relatime - xfs /dev/mapper/rhel-root rw\n30 22 253:0 /usr /usr ro,relatime - xfs /dev/mapper/rhel-root rw\n").unwrap();
        std::fs::create_dir_all(d.path().join("proc/1")).unwrap();
        std::fs::write(d.path().join("proc/1/mountinfo"), "22 1 253:0 / / rw,relatime - xfs /dev/mapper/rhel-root rw\n").unwrap();
        let out = Fitness::default().pass(&r, Path::new("/x"), &tools, Some(vec![]));
        let ro = out.iter().find(|c| c.check == "ro-mount").unwrap();
        assert_eq!(ro.status, Status::Pass, "{}", ro.output);
        assert!(ro.output.contains("/proc/1/mountinfo"), "{}", ro.output);
        // PID 1's table does not read: the agent's own view is used
        std::fs::remove_file(d.path().join("proc/1/mountinfo")).unwrap();
        let out = Fitness::default().pass(&r, Path::new("/x"), &tools, Some(vec![]));
        let ro = out.iter().find(|c| c.check == "ro-mount").unwrap();
        assert_eq!(ro.status, Status::Fail, "{}", ro.output);
        assert!(ro.output.contains("/proc/self/mountinfo"), "{}", ro.output);
        // an empty PID 1 table falls back as well
        std::fs::write(d.path().join("proc/1/mountinfo"), "").unwrap();
        let out = Fitness::default().pass(&r, Path::new("/x"), &tools, Some(vec![]));
        assert_eq!(out.iter().find(|c| c.check == "ro-mount").unwrap().status, Status::Fail);
    }

    #[test]
    fn gpu_findings_from_recorded_tools() {
        let d = tree();
        let r = hr::Root::at(d.path());
        let mut rec = BTreeMap::new();
        rec.insert(
            format!("nvidia-smi --query-gpu={} --format=csv,noheader,nounits", hr::gpu::NV_QUERY),
            "0, GPU-1, NVIDIA A100-SXM4-80GB, 00000000:3B:00.0, 0, 0, 81920, 0, 40, 60.0, 400.0, 3, 4, 16, 16, 0x0000000000000040, 0, 2, No, Disabled\n".to_string(),
        );
        let tools = hr::gpu::Recorded(rec);
        let mut f = Fitness::default();
        let out = f.pass(&r, Path::new("/x"), &tools, Some(vec![]));
        let g = out.iter().find(|c| c.check == "gpu:0").expect("the GPU's check");
        assert_eq!(g.status, Status::Warn, "first pass: ECC since boot is the baseline, link gen 3/4 + hw thermal warn: {}", g.output);
        assert!(g.output.contains("PCIe") && g.output.contains("hw thermal"), "{}", g.output);
    }

    #[test]
    fn the_admission_document_counts_only_the_nodes_fitness() {
        let checks = vec![
            Check::new("node", "edac", Status::Pass, "reading", "x"),
            Check::new("wikijs", "http", Status::Fail, "http", "x"),
            Check::new("certificates", "cert:/etc/pki/a.pem", Status::Warn, "certificate", "x").output("expires in 9 days"),
            Check::new("node", "load", Status::Fail, "reading", "x").about("ao02"),
        ];
        let d = admission("ao01", &checks, &["thermal: none".into()], 7);
        assert_eq!(d.status, "warn", "a service down is not the node unfit; another node's check is not this one's");
        assert_eq!(d.findings.len(), 1);
        assert_eq!(d.findings[0].reading, "expires in 9 days");
        let t = tempfile::tempdir().unwrap();
        let p = admission_path(t.path());
        write_admission(&p, &d).unwrap();
        let back: AdmissionDoc = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(back, d);
    }
}
