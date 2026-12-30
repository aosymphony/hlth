//! THE ESTATE'S HEALTH CONFIGURATION.
//!
//! Two files under `$AO_HOME/config/hlth/`:
//!
//! - `hlth.yaml` — WHAT is checked on this estate: the node's name, the
//!   peers (the other nodes' agents), and the adapters switched on with
//!   their endpoints (Ceph, the PostgreSQL formations, Keycloak,
//!   Pomerium + HAProxy, Wiki.js, the GUI daemons, certificates, backups,
//!   tokens) plus plain probes. Absent: the node adapter and the secrets
//!   inventory only — a node checks itself out of the box.
//! - `hlth.env` — THE THRESHOLDS (cfgs settings `hlth.*`, store env-file):
//!   `NAME=value` lines; a value in the process environment wins. The
//!   defaults are the check catalogue's (docs/md/checks.md).
//!
//! The allow-list (known and accepted) is its own file, `allow.yaml`
//! (crate::allow).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The agent's default port (loopback and the node network).
pub const DEFAULT_PORT: u16 = 7899;

/// HOW OFTEN a probe runs — by its cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cost {
    /// units, disk, ports, quorum — every 60 s
    Cheap,
    /// requests (and journeys) — every 5 min
    Request,
    /// tokens, certificates, backups — every hour
    Hourly,
}

impl Cost {
    pub fn word(self) -> &'static str {
        match self {
            Cost::Cheap => "cheap",
            Cost::Request => "request",
            Cost::Hourly => "hourly",
        }
    }
    /// The interval in seconds by the thresholds.
    pub fn interval(self, t: &Thresholds) -> u64 {
        match self {
            Cost::Cheap => t.interval_cheap_s,
            Cost::Request => t.interval_request_s,
            Cost::Hourly => t.interval_hourly_s,
        }
    }
}

/// THE THRESHOLDS — every one a cfgs setting (`hlth.<name>`, env
/// `AO_HLTH_<NAME>`), the default the catalogue's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Thresholds {
    pub disk_warn_pct: f64,
    pub disk_fail_pct: f64,
    pub inode_warn_pct: f64,
    pub inode_fail_pct: f64,
    pub mem_warn_pct: f64,
    pub mem_fail_pct: f64,
    /// load average (5 min) per CPU
    pub load_warn: f64,
    pub load_fail: f64,
    pub clock_warn_ms: f64,
    pub clock_fail_ms: f64,
    pub cert_warn_days: f64,
    pub cert_fail_days: f64,
    pub token_warn_days: f64,
    pub backup_grace_h: f64,
    pub backup_fail_h: f64,
    pub certsync_warn_min: f64,
    pub unit_restart_warn: u64,
    pub hold_fail: u32,
    pub hold_recover: u32,
    /// a peer agent silent for this many cheap intervals = fail
    pub silent_intervals: u32,
    pub interval_cheap_s: u64,
    pub interval_request_s: u64,
    pub interval_hourly_s: u64,
    pub probe_timeout_s: u64,
    /// Foreman/Katello (orcharhino, Satellite): a task running longer than this many hours = warn
    pub fm_task_running_warn_h: f64,
    /// paused tasks: one = warn, this many = fail
    pub fm_task_paused_fail: u64,
    /// sync/publish/promote tasks ended in error within 24 h: warn from, fail from
    pub fm_task_errors_warn: u64,
    pub fm_task_errors_fail: u64,
    /// the subscription manifest expires within this many days: warn, fail
    pub fm_manifest_warn_days: f64,
    pub fm_manifest_fail_days: f64,
    /// a capsule's last content sync is older than this many hours = warn
    pub fm_capsule_sync_warn_h: f64,
    /// a drive's percentage used (NVMe wear) above this = warn, above the fail level = fail
    pub blk_wear_warn_pct: f64,
    pub blk_wear_fail_pct: f64,
    /// a Ceph mon store's file system below this free = warn (Ceph's own
    /// MON_DISK_LOW comes at 30 %); a build cache on it is warn as well
    pub ceph_mon_fs_warn_pct: f64,
    /// failed units that are not AO's concern: names or globs, never reported
    pub failed_units_ignore: Vec<String>,
    /// physical network ports never judged for carrier or errors (names)
    pub net_ignore_ports: Vec<String>,
    /// percentage points above the fail level of a file system's space or
    /// inodes at which the node is NEAR its admission limit
    pub admission_headroom: f64,
    /// minutes a file system is near that limit before it is told (0 = at once)
    pub admission_warn_after_min: f64,
    /// hours after which a node that still takes no new work is told again (0 = once)
    pub admission_remind_h: f64,
    /// the estate's CA bundle (PEM): trusted by every certificate check
    /// beside the system store and a connection's own `ca_file`
    pub tls_ca_bundle: String,
    /// plugin checks (crate::plugins) run at all — off by default
    pub plugin_enabled: bool,
    /// the directories a plugin program must lie in (resolved, no link out)
    pub plugin_dirs: Vec<String>,
    /// the OTLP/HTTP metrics receiver the agent pushes the check states to (crate::otlp); empty = no push
    pub otlp_endpoint: String,
    /// the push's bearer token: a secret reference, never the value; empty = none
    pub otlp_token: String,
}

/// The plugin directories by default: AO's own, then the distributions' Nagios plugins.
pub const PLUGIN_DIRS: &str = "/usr/local/libexec/ao-hlth-plugins /usr/lib64/nagios/plugins /usr/lib/nagios/plugins";

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            disk_warn_pct: 20.0,
            disk_fail_pct: 10.0,
            inode_warn_pct: 20.0,
            inode_fail_pct: 10.0,
            mem_warn_pct: 10.0,
            mem_fail_pct: 5.0,
            load_warn: 2.0,
            load_fail: 4.0,
            clock_warn_ms: 500.0,
            clock_fail_ms: 2000.0,
            cert_warn_days: 21.0,
            cert_fail_days: 7.0,
            token_warn_days: 21.0,
            backup_grace_h: 2.0,
            backup_fail_h: 48.0,
            certsync_warn_min: 30.0,
            unit_restart_warn: 5,
            hold_fail: 2,
            hold_recover: 3,
            silent_intervals: 3,
            interval_cheap_s: 60,
            interval_request_s: 300,
            interval_hourly_s: 3600,
            probe_timeout_s: 10,
            fm_task_running_warn_h: 6.0,
            fm_task_paused_fail: 5,
            fm_task_errors_warn: 1,
            fm_task_errors_fail: 5,
            fm_manifest_warn_days: 30.0,
            fm_manifest_fail_days: 7.0,
            fm_capsule_sync_warn_h: 48.0,
            blk_wear_warn_pct: 80.0,
            blk_wear_fail_pct: 100.0,
            ceph_mon_fs_warn_pct: 35.0,
            admission_headroom: 5.0,
            admission_warn_after_min: 15.0,
            admission_remind_h: 4.0,
            failed_units_ignore: Vec::new(),
            net_ignore_ports: Vec::new(),
            tls_ca_bundle: String::new(),
            plugin_enabled: false,
            otlp_endpoint: String::new(),
            otlp_token: String::new(),
            plugin_dirs: split_list(PLUGIN_DIRS),
        }
    }
}

/// THE SETTINGS: (env name, cfgs key, what) — the catalogue
/// specs/configs/settings.yaml declares the same list (a unit test keeps
/// them equal).
pub const SETTINGS: &[(&str, &str)] = &[
    ("AO_HLTH_DISK_WARN_PCT", "hlth.disk.warn-pct"),
    ("AO_HLTH_DISK_FAIL_PCT", "hlth.disk.fail-pct"),
    ("AO_HLTH_INODE_WARN_PCT", "hlth.inode.warn-pct"),
    ("AO_HLTH_INODE_FAIL_PCT", "hlth.inode.fail-pct"),
    ("AO_HLTH_MEMORY_WARN_PCT", "hlth.memory.warn-pct"),
    ("AO_HLTH_MEMORY_FAIL_PCT", "hlth.memory.fail-pct"),
    ("AO_HLTH_LOAD_WARN", "hlth.load.warn"),
    ("AO_HLTH_LOAD_FAIL", "hlth.load.fail"),
    ("AO_HLTH_CLOCK_WARN_MS", "hlth.clock.warn-ms"),
    ("AO_HLTH_CLOCK_FAIL_MS", "hlth.clock.fail-ms"),
    ("AO_HLTH_CERTIFICATE_WARN_DAYS", "hlth.certificate.warn-days"),
    ("AO_HLTH_CERTIFICATE_FAIL_DAYS", "hlth.certificate.fail-days"),
    ("AO_HLTH_TOKEN_WARN_DAYS", "hlth.token.warn-days"),
    ("AO_HLTH_BACKUP_GRACE_HOURS", "hlth.backup.grace-hours"),
    ("AO_HLTH_BACKUP_FAIL_HOURS", "hlth.backup.fail-hours"),
    ("AO_HLTH_CERTSYNC_WARN_MINUTES", "hlth.certsync.warn-minutes"),
    ("AO_HLTH_UNIT_RESTART_WARN", "hlth.unit.restart-warn"),
    ("AO_HLTH_HOLD_FAIL", "hlth.hold.fail"),
    ("AO_HLTH_HOLD_RECOVER", "hlth.hold.recover"),
    ("AO_HLTH_PEER_SILENT_INTERVALS", "hlth.peer.silent-intervals"),
    ("AO_HLTH_INTERVAL_CHEAP_SECONDS", "hlth.interval.cheap-seconds"),
    ("AO_HLTH_INTERVAL_REQUEST_SECONDS", "hlth.interval.request-seconds"),
    ("AO_HLTH_INTERVAL_HOURLY_SECONDS", "hlth.interval.hourly-seconds"),
    ("AO_HLTH_PROBE_TIMEOUT_SECONDS", "hlth.probe.timeout-seconds"),
    ("AO_HLTH_FOREMAN_TASK_RUNNING_WARN_HOURS", "hlth.foreman.task-running-warn-hours"),
    ("AO_HLTH_FOREMAN_TASK_PAUSED_FAIL", "hlth.foreman.task-paused-fail"),
    ("AO_HLTH_FOREMAN_TASK_ERRORS_WARN", "hlth.foreman.task-errors-warn"),
    ("AO_HLTH_FOREMAN_TASK_ERRORS_FAIL", "hlth.foreman.task-errors-fail"),
    ("AO_HLTH_FOREMAN_MANIFEST_WARN_DAYS", "hlth.foreman.manifest-warn-days"),
    ("AO_HLTH_FOREMAN_MANIFEST_FAIL_DAYS", "hlth.foreman.manifest-fail-days"),
    ("AO_HLTH_FOREMAN_CAPSULE_SYNC_WARN_HOURS", "hlth.foreman.capsule-sync-warn-hours"),
    ("AO_HLTH_DISK_HEALTH_WEAR_WARN_PCT", "hlth.disk-health.wear-warn-pct"),
    ("AO_HLTH_DISK_HEALTH_WEAR_FAIL_PCT", "hlth.disk-health.wear-fail-pct"),
    ("AO_HLTH_CEPH_MON_FS_WARN_PCT", "hlth.ceph-mon.fs-warn-pct"),
    ("AO_HLTH_ADMISSION_HEADROOM_POINTS", "hlth.admission.headroom-points"),
    ("AO_HLTH_ADMISSION_WARN_AFTER_MINUTES", "hlth.admission.warn-after-minutes"),
    ("AO_HLTH_ADMISSION_REMIND_HOURS", "hlth.admission.remind-hours"),
    ("AO_HLTH_NODE_FAILED_UNITS_IGNORE", "hlth.node.failed-units.ignore"),
    ("AO_HLTH_NET_IGNORE_PORTS", "hlth.net.ignore-ports"),
    ("AO_HLTH_TLS_CA_BUNDLE", "hlth.tls.ca-bundle"),
    ("AO_HLTH_PLUGIN_ENABLED", "hlth.plugin.enabled"),
    ("AO_HLTH_PLUGIN_DIRS", "hlth.plugin.dirs"),
    ("AO_HLTH_OTLP_ENDPOINT", "hlth.otlp.endpoint"),
    ("AO_HLTH_OTLP_TOKEN", "hlth.otlp.token"),
];

/// The settings whose value is text, not a number.
pub const TEXT_SETTINGS: &[&str] = &["AO_HLTH_NODE_FAILED_UNITS_IGNORE", "AO_HLTH_NET_IGNORE_PORTS", "AO_HLTH_TLS_CA_BUNDLE", "AO_HLTH_PLUGIN_DIRS", "AO_HLTH_OTLP_ENDPOINT", "AO_HLTH_OTLP_TOKEN"];
/// The settings whose value is yes or no.
pub const BOOL_SETTINGS: &[&str] = &["AO_HLTH_PLUGIN_ENABLED"];

/// A yes-or-no value: true · false (and on/off, yes/no, 1/0).
pub fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// A list setting's value: names separated by commas or blanks.
pub fn split_list(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace()).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

impl Thresholds {
    /// The thresholds from `NAME=value` pairs (the env file, then the
    /// process environment over it). A value that does not parse, or is
    /// out of its sense (a negative percentage, a fail level looser than
    /// its warn level), is refused with its name — never silently taken.
    pub fn from_pairs(pairs: &BTreeMap<String, String>) -> Result<Thresholds, String> {
        let mut t = Thresholds::default();
        for (name, _) in SETTINGS {
            let Some(raw) = pairs.get(*name).map(|v| v.trim()).filter(|v| !v.is_empty()) else { continue };
            match *name {
                "AO_HLTH_NODE_FAILED_UNITS_IGNORE" => {
                    // `none` (the catalogue's default: a text setting is never empty) = no unit ignored
                    t.failed_units_ignore = if raw.eq_ignore_ascii_case("none") { Vec::new() } else { split_list(raw) };
                    continue;
                }
                "AO_HLTH_NET_IGNORE_PORTS" => {
                    t.net_ignore_ports = if raw.eq_ignore_ascii_case("none") { Vec::new() } else { split_list(raw) };
                    continue;
                }
                "AO_HLTH_PLUGIN_ENABLED" => {
                    t.plugin_enabled = parse_bool(raw).ok_or_else(|| format!("{name}={raw}: true or false"))?;
                    continue;
                }
                "AO_HLTH_PLUGIN_DIRS" => {
                    let dirs = split_list(raw);
                    if let Some(d) = dirs.iter().find(|d| !d.starts_with('/')) {
                        return Err(format!("{name}: `{d}` must be an absolute path"));
                    }
                    t.plugin_dirs = dirs;
                    continue;
                }
                "AO_HLTH_OTLP_ENDPOINT" => {
                    crate::otlp::check_endpoint(raw).map_err(|e| format!("{name}={raw}: {e}"))?;
                    t.otlp_endpoint = raw.to_string();
                    continue;
                }
                "AO_HLTH_OTLP_TOKEN" => {
                    // the reference is shown, it is no secret; a value is refused unseen
                    crate::otlp::check_token(raw).map_err(|e| format!("{name}: {e}"))?;
                    t.otlp_token = raw.to_string();
                    continue;
                }
                "AO_HLTH_TLS_CA_BUNDLE" => {
                    if !raw.starts_with('/') {
                        return Err(format!("{name}={raw}: must be an absolute path"));
                    }
                    t.tls_ca_bundle = raw.to_string();
                    continue;
                }
                _ => {}
            }
            let num: f64 = raw.parse().map_err(|_| format!("{name}={raw}: not a number"))?;
            if !num.is_finite() || num < 0.0 {
                return Err(format!("{name}={raw}: must be a number ≥ 0"));
            }
            let int = || -> Result<u64, String> { if num.fract() == 0.0 { Ok(num as u64) } else { Err(format!("{name}={raw}: must be a whole number")) } };
            match *name {
                "AO_HLTH_DISK_WARN_PCT" => t.disk_warn_pct = num,
                "AO_HLTH_DISK_FAIL_PCT" => t.disk_fail_pct = num,
                "AO_HLTH_INODE_WARN_PCT" => t.inode_warn_pct = num,
                "AO_HLTH_INODE_FAIL_PCT" => t.inode_fail_pct = num,
                "AO_HLTH_MEMORY_WARN_PCT" => t.mem_warn_pct = num,
                "AO_HLTH_MEMORY_FAIL_PCT" => t.mem_fail_pct = num,
                "AO_HLTH_LOAD_WARN" => t.load_warn = num,
                "AO_HLTH_LOAD_FAIL" => t.load_fail = num,
                "AO_HLTH_CLOCK_WARN_MS" => t.clock_warn_ms = num,
                "AO_HLTH_CLOCK_FAIL_MS" => t.clock_fail_ms = num,
                "AO_HLTH_CERTIFICATE_WARN_DAYS" => t.cert_warn_days = num,
                "AO_HLTH_CERTIFICATE_FAIL_DAYS" => t.cert_fail_days = num,
                "AO_HLTH_TOKEN_WARN_DAYS" => t.token_warn_days = num,
                "AO_HLTH_BACKUP_GRACE_HOURS" => t.backup_grace_h = num,
                "AO_HLTH_BACKUP_FAIL_HOURS" => t.backup_fail_h = num,
                "AO_HLTH_CERTSYNC_WARN_MINUTES" => t.certsync_warn_min = num,
                "AO_HLTH_UNIT_RESTART_WARN" => t.unit_restart_warn = int()?,
                "AO_HLTH_HOLD_FAIL" => t.hold_fail = int()?.max(1) as u32,
                "AO_HLTH_HOLD_RECOVER" => t.hold_recover = int()?.max(1) as u32,
                "AO_HLTH_PEER_SILENT_INTERVALS" => t.silent_intervals = int()?.max(1) as u32,
                "AO_HLTH_INTERVAL_CHEAP_SECONDS" => t.interval_cheap_s = int()?.max(1),
                "AO_HLTH_INTERVAL_REQUEST_SECONDS" => t.interval_request_s = int()?.max(1),
                "AO_HLTH_INTERVAL_HOURLY_SECONDS" => t.interval_hourly_s = int()?.max(1),
                "AO_HLTH_PROBE_TIMEOUT_SECONDS" => t.probe_timeout_s = int()?.max(1),
                "AO_HLTH_FOREMAN_TASK_RUNNING_WARN_HOURS" => t.fm_task_running_warn_h = num,
                "AO_HLTH_FOREMAN_TASK_PAUSED_FAIL" => t.fm_task_paused_fail = int()?.max(1),
                "AO_HLTH_FOREMAN_TASK_ERRORS_WARN" => t.fm_task_errors_warn = int()?.max(1),
                "AO_HLTH_FOREMAN_TASK_ERRORS_FAIL" => t.fm_task_errors_fail = int()?.max(1),
                "AO_HLTH_FOREMAN_MANIFEST_WARN_DAYS" => t.fm_manifest_warn_days = num,
                "AO_HLTH_FOREMAN_MANIFEST_FAIL_DAYS" => t.fm_manifest_fail_days = num,
                "AO_HLTH_FOREMAN_CAPSULE_SYNC_WARN_HOURS" => t.fm_capsule_sync_warn_h = num,
                "AO_HLTH_DISK_HEALTH_WEAR_WARN_PCT" => t.blk_wear_warn_pct = num,
                "AO_HLTH_DISK_HEALTH_WEAR_FAIL_PCT" => t.blk_wear_fail_pct = num,
                "AO_HLTH_CEPH_MON_FS_WARN_PCT" => t.ceph_mon_fs_warn_pct = num,
                "AO_HLTH_ADMISSION_HEADROOM_POINTS" => t.admission_headroom = num,
                "AO_HLTH_ADMISSION_WARN_AFTER_MINUTES" => t.admission_warn_after_min = num,
                "AO_HLTH_ADMISSION_REMIND_HOURS" => t.admission_remind_h = num,
                _ => {}
            }
        }
        let pairs_ok = [
            ("disk", t.disk_fail_pct <= t.disk_warn_pct),
            ("inode", t.inode_fail_pct <= t.inode_warn_pct),
            ("memory", t.mem_fail_pct <= t.mem_warn_pct),
            ("certificate", t.cert_fail_days <= t.cert_warn_days),
            ("load", t.load_fail >= t.load_warn),
            ("clock", t.clock_fail_ms >= t.clock_warn_ms),
            ("foreman task errors", t.fm_task_errors_fail >= t.fm_task_errors_warn),
            ("subscription manifest", t.fm_manifest_fail_days <= t.fm_manifest_warn_days),
            ("drive wear", t.blk_wear_fail_pct >= t.blk_wear_warn_pct),
        ];
        if let Some((what, _)) = pairs_ok.iter().find(|(_, ok)| !ok) {
            return Err(format!("the {what} fail level is looser than its warn level"));
        }
        Ok(t)
    }

    /// The estate's thresholds: `$AO_HOME/config/hlth/hlth.env`, the process
    /// environment over it.
    pub fn load(ao_home: &Path) -> Result<Thresholds, String> {
        let file = read_env_file(&ao_home.join("config/hlth/hlth.env"));
        Thresholds::from_pairs(&Self::pairs_from(&file, &|k| std::env::var(k).ok()))
    }

    /// The settings' pairs: each variable from the environment (`env`), else
    /// the file (a former name of a renamed one is read by no reader:
    /// `aoex cfgs migrate envs` renames it, the activation stops while one
    /// remains).
    pub fn pairs_from(file: &BTreeMap<String, String>, env: &dyn Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
        let get = |k: &str| env(k).or_else(|| file.get(k).cloned());
        let mut pairs = BTreeMap::new();
        for (name, _) in SETTINGS {
            if let Some(v) = get(name) {
                pairs.insert(name.to_string(), v);
            }
        }
        pairs
    }
}

/// `NAME=value` lines — the fleet's one env dialect (`fndn_prim::read`:
/// the last assignment wins, matched quotes only, `export `, an inline ` #`
/// comment); an absent or unreadable file is empty.
pub fn read_env_file(p: &Path) -> BTreeMap<String, String> {
    fndn_prim::read::read_env(&fndn_prim::read::Source::path(p), &fndn_prim::read::Opts::default())
        .ok()
        .flatten()
        .map(|m| (*m).clone().into_map())
        .unwrap_or_default()
}

// ── hlth.yaml ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// this node's name (default: the short host name)
    #[serde(default)]
    pub node: String,
    /// the agent's address (default 0.0.0.0:7899)
    #[serde(default)]
    pub listen: String,
    /// the other nodes' agents: `name=host:port` or `host:port`
    #[serde(default)]
    pub peers: Vec<String>,
    #[serde(default)]
    pub node_adapter: NodeAdapter,
    #[serde(default)]
    pub ceph: Option<Ceph>,
    /// a block of a storage system AO no longer supports, left in older
    /// node files: read and ignored, so such a file still loads
    #[serde(default, rename = "daos", skip_serializing)]
    pub retired_storage: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    pub formations: Vec<Formation>,
    #[serde(default)]
    pub keycloak: Option<Members>,
    /// idra's three nodes: the check idra:cluster (its Raft groups)
    #[serde(default)]
    pub idra: Option<Idra>,
    #[serde(default)]
    pub pomerium: Option<Members>,
    #[serde(default)]
    pub haproxy: Option<Haproxy>,
    #[serde(default)]
    pub wikijs: Option<Wikijs>,
    #[serde(default)]
    pub gui: Option<Gui>,
    /// the engines' health answers (`wfen=http://127.0.0.1:7701`, `wlen=http://127.0.0.1:7402`)
    #[serde(default)]
    pub engines: Option<Gui>,
    /// the standing runs (daemons without a server): ao-wfen@<name>, moni's watch
    #[serde(default)]
    pub standing: Standing,
    #[serde(default)]
    pub certificates: Vec<Certificate>,
    #[serde(default)]
    pub secrets: Secrets,
    /// the estate-wide files: this node's digests, compared with the peers' (crate::estate)
    #[serde(default)]
    pub estate: EstateFiles,
    #[serde(default)]
    pub backups: Vec<Backup>,
    #[serde(default)]
    pub tokens: Vec<Token>,
    /// plain probes: a port, a unit, a request
    #[serde(default)]
    pub probes: Vec<PlainProbe>,
    /// the synthetic journeys (off by default)
    #[serde(default)]
    pub journeys: Journeys,
    /// provider health: the providers registered with prvd (crate::providers)
    #[serde(default)]
    pub providers: crate::providers::ProvidersCfg,
    /// the node's PKCS#11 token (crate::hsm): absent = no check
    #[serde(default)]
    pub hsm: Option<crate::hsm::HsmCfg>,
    /// scheduled downtimes (crate::downtime): the checks covered are shown, not counted, not alerted
    #[serde(default)]
    pub downtimes: Vec<crate::downtime::Window>,
    /// where else downtimes come from
    #[serde(default)]
    pub maintenance: Maintenance,
    /// declared dependencies (crate::deps): a child of a failing parent is unreachable, its alert held
    #[serde(default)]
    pub dependencies: Vec<crate::deps::Dependency>,
    /// the read-only status page (crate::statuspage): off by default
    #[serde(default)]
    pub status_page: crate::statuspage::StatusPageCfg,
    /// other estates whose status pages are shown in one view (crate::estates)
    #[serde(default)]
    pub estates: Vec<crate::estates::EstateCfg>,
    /// programs run when a check changes (crate::actions): none by default
    #[serde(default)]
    pub actions: Vec<crate::actions::ActionCfg>,
}

/// moni's maintenance windows as downtimes of hlth (crate::downtime).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maintenance {
    /// read moni's maintenance windows (`hlth:<glob>`, `node:<name>` prefixes); default on
    #[serde(default = "yes")]
    pub moni: bool,
    /// the file (default: moni's, `$AO_HOME/config/moni/maintenance.yaml`)
    #[serde(default)]
    pub file: String,
}

impl Default for Maintenance {
    fn default() -> Self {
        Maintenance { moni: true, file: String::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journeys {
    #[serde(default)]
    pub login: LoginJourney,
    /// declared multi-step journeys (crate::journeys): each a check `journey:<name>`
    #[serde(default)]
    pub list: Vec<crate::journeys::Journey>,
}

/// THE LOGIN JOURNEY: a probe account logs in through the public entry
/// (HAProxy → Pomerium → Keycloak) and opens the GUI. Off by default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginJourney {
    #[serde(default)]
    pub enabled: bool,
    /// the public entry (`https://ao.example.org/`)
    #[serde(default)]
    pub url: String,
    /// the probe account (default `probe`, the least-privilege viewer)
    #[serde(default)]
    pub account: String,
    /// the file holding its password, relative to $AO_HOME (default
    /// config/hlth/probe.password, 0600); read for the login only, never logged
    #[serde(default)]
    pub password_file: String,
    /// text the GUI page must contain (default `<title>`)
    #[serde(default)]
    pub expect: String,
    /// the whole journey's limit in seconds (default 10)
    #[serde(default)]
    pub limit_s: Option<u64>,
    /// the CA file of the entry's certificate (default: the system's)
    #[serde(default)]
    pub ca_file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeAdapter {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// the file systems whose free space is checked
    #[serde(default = "default_disks")]
    pub disks: Vec<String>,
    #[serde(default = "yes")]
    pub failed_units: bool,
    /// check unit:<unit> of the component `engines`: the engines' units
    /// (default ao-wfen, ao-wlen, ao-wlen-sched) — an enabled one that is not
    /// active is fail; `[]` = no check
    #[serde(default = "default_engine_units")]
    pub engine_units: Vec<String>,
    #[serde(default = "yes")]
    pub time_sync: bool,
    /// check disk-health: the drives' SMART / NVMe health and the multipath
    /// paths through the node kit's read-only helper (crate::blk)
    #[serde(default = "yes")]
    pub disk_health: bool,
    /// the helper (default /usr/local/libexec/ao-blk-health-read)
    #[serde(default = "default_blk_helper")]
    pub disk_health_helper: String,
    /// check ib-sm: the InfiniBand subnet manager every active InfiniBand
    /// port of the node sees, through the node kit's read-only helper
    /// (crate::ibsm); no InfiniBand port, no check
    #[serde(default = "yes")]
    pub ib_sm: bool,
    /// the helper (default /usr/local/libexec/ao-ib-sm-read)
    #[serde(default = "default_ib_sm_helper")]
    pub ib_sm_helper: String,
    /// where the node's InfiniBand devices are listed (default
    /// /sys/class/infiniband): no active InfiniBand port there, no check
    #[serde(default = "default_ib_sysfs")]
    pub ib_sm_sysfs: String,
    /// where the node publishes its root-only readings (default
    /// /run/ao-read; crate::reading): the helpers' answers, written by the
    /// kit's root units — the agent itself gets no privilege
    #[serde(default = "default_readings")]
    pub readings: String,
    /// the software RAID arrays (/proc/mdstat): a missing or faulty member,
    /// a resync; the file system on an array joins the disk checks
    #[serde(default = "yes")]
    pub md: bool,
    /// check the node's fitness for new work (crate::fitness: EDAC, thermal
    /// throttling, read-only mounts, pools, storage links, kernel I/O
    /// errors, network errors and retransmits, InfiniBand, GPUs) and write
    /// the admission document the workload engine reads
    #[serde(default = "yes")]
    pub fitness: bool,
    /// where the arrays are read (default /proc/mdstat; a recorded copy
    /// stands in for a test — `mdadm --detail` is then not asked)
    #[serde(default = "default_mdstat")]
    pub mdstat: String,
    /// check ceph-mon-fs:<mon>: the free space of every Ceph mon store's
    /// file system (warn below hlth.ceph-mon.fs-warn-pct) and no build cache
    /// on it; no mon store on the node, no check
    #[serde(default = "yes")]
    pub ceph_mon: bool,
    /// the mon stores (default: every mount point /var/lib/ceph/<fsid>/mon.<name>
    /// of the mount table — the directory itself is the ceph account's, the
    /// agent reads only the mount table)
    #[serde(default)]
    pub ceph_mon_dirs: Vec<String>,
    /// the build caches that must not share a file system with a mon store
    /// (default: aoadm's build directory and the gate trees' target and home)
    #[serde(default = "default_build_caches")]
    pub build_caches: Vec<String>,
    /// check build-cache:<dir>: a build cache above its expected size is warn —
    /// from the size record in it (`.ao-cache-size.json`: the trim's, op/ao
    /// fleet/nodes/install/build-cache-trim.sh, in the build directory; the
    /// gate kit's, fleet/gate/kit/cache-size.py, in a gate tree's target and
    /// home); each cache once; no record, no check
    #[serde(default = "yes")]
    pub build_cache_size: bool,
    /// where the mount table is read (default /proc/self/mountinfo; a
    /// recorded copy stands in for a test)
    #[serde(default = "default_mountinfo")]
    pub mountinfo: String,
}

impl Default for NodeAdapter {
    fn default() -> Self {
        NodeAdapter { enabled: true, disks: default_disks(), failed_units: true, engine_units: default_engine_units(), time_sync: true, disk_health: true, disk_health_helper: default_blk_helper(), ib_sm: true, ib_sm_helper: default_ib_sm_helper(), ib_sm_sysfs: default_ib_sysfs(), readings: default_readings(), md: true, fitness: true, mdstat: default_mdstat(), ceph_mon: true, ceph_mon_dirs: Vec::new(), build_caches: default_build_caches(), build_cache_size: true, mountinfo: default_mountinfo() }
    }
}

fn yes() -> bool {
    true
}
fn default_engine_units() -> Vec<String> {
    ["ao-wfen.service", "ao-wlen.service", "ao-wlen-sched.service"].map(String::from).to_vec()
}
fn default_readings() -> String {
    crate::reading::DIR.to_string()
}
fn default_blk_helper() -> String {
    crate::blk::HELPER.to_string()
}
fn default_ib_sm_helper() -> String {
    crate::ibsm::HELPER.to_string()
}
fn default_ib_sysfs() -> String {
    crate::ibsm::SYSFS.to_string()
}
fn default_mdstat() -> String {
    MDSTAT.into()
}
/// The kernel's list of the software RAID arrays.
pub const MDSTAT: &str = "/proc/mdstat";
/// The mount table of the agent's own mount namespace.
pub const MOUNTINFO: &str = "/proc/self/mountinfo";
fn default_mountinfo() -> String {
    MOUNTINFO.into()
}
/// The build caches of an AO node (op/ao fleet/nodes/install/build-cache-place.sh
/// keeps them off a mon's file system): aoadm's build directory, the gate trees.
fn default_build_caches() -> Vec<String> {
    ["/home/ao-build", "/srv/aogate/target", "/srv/aogate/home", "/home/aoops/aogate/target", "/home/aoops/aogate/home"].iter().map(|s| s.to_string()).collect()
}
fn default_disks() -> Vec<String> {
    vec!["/".into(), "/home".into(), "/dat".into()]
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ceph {
    /// the command prefix (default `ceph`; e.g. `cephadm shell -- ceph`)
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Formation {
    /// `default` (the login database) or `apps`
    pub name: String,
    /// the command that prints the formation's state as JSON (default
    /// `pg_autoctl show state --formation <name> --json`); a monitor URI
    /// belongs into the environment of the unit (PG_AUTOCTL_MONITOR), never here
    #[serde(default)]
    pub command: Vec<String>,
    /// the pooler (host:port), probed as a port
    #[serde(default)]
    pub pooler: String,
}

/// A service of equal members: one health URL per member.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idra {
    /// the command that prints the Raft groups as JSON (default `aoex idra
    /// show raft --output json`: Hiqlite's management API of the three nodes,
    /// read with the cluster's secret in the estate idra runs in)
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Members {
    /// `name=url` or `url`
    pub urls: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Haproxy {
    /// the stats CSV URL (`http://127.0.0.1:8404/stats;csv`)
    #[serde(default)]
    pub stats: String,
    /// the public entry ports on this node
    #[serde(default)]
    pub ports: Vec<String>,
    /// the file the certificate sync writes (its age is the sync age)
    #[serde(default)]
    pub certsync: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wikijs {
    /// `name=url` or `url` of every instance
    pub urls: Vec<String>,
    /// the page read through the instance's pool (default `/`); `{host}` = the instance URL's host
    #[serde(default)]
    pub page: String,
    /// text the page must contain (default `<title>`)
    #[serde(default)]
    pub expect: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gui {
    /// `family=url` of GUI daemons outside the estate supervisor (probed every time)
    #[serde(default)]
    pub urls: Vec<String>,
    /// the estate supervisor's state file (default
    /// `$AO_DATA/state/guip/estate/estate.json`): only RUNNING workers are
    /// probed — a connect to a sleeping family's port would wake its worker
    #[serde(default)]
    pub estate: String,
}

/// THE STANDING RUNS (crate::standing) — on by default, silent on a node
/// that has no standing workflow file and no moni.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Standing {
    /// the standing workflows `ao-wfen@<name>` (one per file in `wfen_dir`)
    #[serde(default = "yes")]
    pub wfen: bool,
    /// moni's standing watch (`aoex moni status standing`)
    #[serde(default = "yes")]
    pub moni: bool,
    /// the standing workflow files (default `$AO_HOME/config/wfen/standing`)
    #[serde(default)]
    pub wfen_dir: String,
    /// the workflow engine's journal (default `$AO_DATA/wfen/journal`)
    #[serde(default)]
    pub journal: String,
}

impl Default for Standing {
    fn default() -> Self {
        Standing { wfen: true, moni: true, wfen_dir: String::new(), journal: String::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Certificate {
    /// `host:port` of a TLS endpoint …
    #[serde(default)]
    pub endpoint: String,
    /// … or a PEM file
    #[serde(default)]
    pub file: String,
    /// the server name to send (default: the endpoint's host)
    #[serde(default)]
    pub servername: String,
    /// the CA file the chain is verified against (default: the system's)
    #[serde(default)]
    pub ca_file: String,
    /// the protocol to start TLS for (`postgres` for a database link)
    #[serde(default)]
    pub starttls: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// the inventory (default: the installed ao/specs/install/node-secrets.yaml)
    #[serde(default)]
    pub inventory: String,
}

impl Default for Secrets {
    fn default() -> Self {
        Secrets { enabled: true, inventory: String::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EstateFiles {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// the declaration (default: the installed ao/specs/install/estate-sync.yaml)
    #[serde(default)]
    pub inventory: String,
    /// the estate store (default: $AO_DATA/cephfs/estate)
    #[serde(default)]
    pub plane: String,
}

impl Default for EstateFiles {
    fn default() -> Self {
        EstateFiles { enabled: true, inventory: String::new(), plane: String::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    /// the store (`apps`, `login`, `wiki`)
    pub store: String,
    /// the directory the backups land in (the newest file under it counts)
    pub path: String,
    /// the schedule in hours (default 24)
    #[serde(default)]
    pub schedule_hours: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    /// `confluence`, `atlassian`, `anthropic`
    pub name: String,
    /// a read-only URL the token must be accepted at
    pub url: String,
    /// bearer | basic | header:<Name>
    #[serde(default)]
    pub auth: String,
    /// the env file holding it (relative to $AO_HOME)
    pub env_file: String,
    /// the variable holding the token
    pub token_var: String,
    /// basic: the variable holding the user
    #[serde(default)]
    pub user_var: String,
    /// the date it expires (YYYY-MM-DD), when known
    #[serde(default)]
    pub expires: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlainProbe {
    /// port | unit | request | icmp | dns | grpc
    pub kind: String,
    pub component: String,
    /// host:port · a unit name · a URL · a host (icmp) · a name (dns) · host:port (grpc)
    pub target: String,
    /// the check's name (default: the kind and the target)
    #[serde(default)]
    pub check: String,
    /// also run against every peer (the target's `{node}` replaced)
    #[serde(default)]
    pub remote: bool,
    /// dns: the name server (`host`, `host:port`; default the system's first `nameserver`)
    #[serde(default)]
    pub server: String,
    /// dns: the record type (A, AAAA, CNAME, MX, NS, PTR, SOA, SRV, TXT; default A)
    #[serde(default)]
    pub record: String,
    /// dns: a record the answer must hold · request: text the body must contain
    #[serde(default)]
    pub expect: String,
    /// dns: ask for DNSSEC (the DO bit); an answer the server did not validate (no AD flag) is warn
    #[serde(default)]
    pub dnssec: bool,
    /// grpc: the service asked (empty: the server as a whole)
    #[serde(default)]
    pub service: String,
    /// grpc: over TLS
    #[serde(default)]
    pub tls: bool,
    /// grpc: the helper making the health call (default `grpc_health_probe`)
    #[serde(default)]
    pub helper: String,
    /// plugin: the program's arguments (the target is the program)
    #[serde(default)]
    pub args: Vec<String>,
}

/// The plain probe kinds.
pub const PROBE_KINDS: &[&str] = &["port", "unit", "request", "icmp", "dns", "grpc", "plugin"];

impl PlainProbe {
    /// The class a plain probe runs in: requests, gRPC calls and plugins
    /// every 5 min, the rest (port, unit, icmp, dns) every cheap interval.
    pub fn cost(&self) -> Cost {
        match self.kind.as_str() {
            "request" | "grpc" | "plugin" => Cost::Request,
            _ => Cost::Cheap,
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let c: Config = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
        for p in &c.probes {
            if !PROBE_KINDS.contains(&p.kind.as_str()) {
                return Err(format!("probe {}: kind `{}` is none of {}", p.target, p.kind, PROBE_KINDS.join(", ")));
            }
            if p.kind == "plugin" && !p.target.starts_with('/') {
                return Err(format!("probe {}: a plugin is named by its absolute path", p.target));
            }
            if p.kind == "dns" && crate::netprobes::qtype(&p.record).is_none() {
                return Err(format!("probe {}: record `{}` is none of A, AAAA, CNAME, MX, NS, PTR, SOA, SRV, TXT", p.target, p.record));
            }
        }
        if c.journeys.login.enabled && !c.journeys.login.url.starts_with("http") {
            return Err("journeys.login: enabled without a url (the public entry, https://…)".into());
        }
        for f in &c.formations {
            if f.name.trim().is_empty() {
                return Err("a formation without a name".into());
            }
        }
        for t in &c.tokens {
            if !(t.auth.is_empty() || t.auth == "bearer" || t.auth == "basic" || t.auth.starts_with("header:")) {
                return Err(format!("token {}: auth `{}` is none of bearer, basic, header:<Name>", t.name, t.auth));
            }
        }
        c.providers.check()?;
        for d in &c.downtimes {
            d.check()?;
        }
        for d in &c.dependencies {
            d.check()?;
        }
        let mut names = std::collections::BTreeSet::new();
        for j in &c.journeys.list {
            j.check()?;
            if !names.insert(j.name.as_str()) || j.name == "login" {
                return Err(format!("journey {}: the name is taken", j.name));
            }
        }
        Ok(c)
    }

    /// `$AO_HOME/config/hlth/hlth.yaml`, or the default (node + secrets).
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => Config::parse(&t).and_then(|c| crate::actions::wrong(&c.actions).map_or(Ok(c), Err)).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn node_name(&self) -> String {
        if !self.node.trim().is_empty() {
            return self.node.trim().to_string();
        }
        hostname()
    }

    pub fn listen_addr(&self) -> String {
        if self.listen.trim().is_empty() {
            format!("0.0.0.0:{DEFAULT_PORT}")
        } else {
            self.listen.trim().to_string()
        }
    }

    /// The peers as (name, `host:port`).
    pub fn peer_list(&self) -> Vec<(String, String)> {
        self.peers.iter().map(|p| named(p, &format!(":{DEFAULT_PORT}"))).collect()
    }
}

/// `name=value` or `value` (the name then the value's host).
pub fn named(s: &str, default_port: &str) -> (String, String) {
    let s = s.trim();
    if let Some((n, v)) = s.split_once('=') {
        return (n.trim().to_string(), v.trim().to_string());
    }
    let host = s.split("://").last().unwrap_or(s).split(['/', ':']).next().unwrap_or(s).to_string();
    let host_short = host.split('.').next().unwrap_or(&host).to_string();
    let v = if !s.contains("://") && !s.contains(':') && !default_port.is_empty() { format!("{s}{default_port}") } else { s.to_string() };
    (host_short, v)
}

/// The short host name (`/proc/sys/kernel/hostname`, else `HOSTNAME`).
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|h| h.trim().split('.').next().unwrap_or("").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

/// THE ESTATE'S ROOTS: `AO_HOME` (default the installation's
/// own default /usr/local) and `AO_DATA`.
#[derive(Debug, Clone)]
pub struct Roots {
    pub home: PathBuf,
    pub data: PathBuf,
}

impl Roots {
    pub fn from_env() -> Roots {
        let get = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| d.to_string());
        Roots { home: PathBuf::from(get("AO_HOME", "/usr/local")), data: PathBuf::from(get("AO_DATA", "/var/lib/ao")) }
    }
    pub fn config_dir(&self) -> PathBuf {
        self.home.join("config/hlth")
    }
    pub fn config_file(&self) -> PathBuf {
        self.config_dir().join("hlth.yaml")
    }
    pub fn allow_file(&self) -> PathBuf {
        self.config_dir().join("allow.yaml")
    }
    /// `$AO_DATA/hlth` — the state now
    pub fn state_dir(&self) -> PathBuf {
        self.data.join("hlth")
    }
    /// `$AO_DATA/hlth/ledger.jsonl` — the transition ledger (crate::report)
    pub fn ledger_file(&self) -> PathBuf {
        self.state_dir().join("ledger.jsonl")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn thresholds_default_to_the_catalogue() {
        let t = Thresholds::default();
        assert_eq!((t.disk_warn_pct, t.disk_fail_pct), (20.0, 10.0));
        assert_eq!((t.cert_warn_days, t.cert_fail_days), (21.0, 7.0));
        assert_eq!((t.clock_warn_ms, t.clock_fail_ms), (500.0, 2000.0));
        assert_eq!((t.hold_fail, t.hold_recover, t.silent_intervals), (2, 3, 3));
        assert_eq!((t.interval_cheap_s, t.interval_request_s, t.interval_hourly_s), (60, 300, 3600));
        assert_eq!(Thresholds::from_pairs(&BTreeMap::new()).unwrap(), t);
    }

    #[test]
    fn thresholds_are_overridden_and_checked() {
        let t = Thresholds::from_pairs(&pairs(&[("AO_HLTH_DISK_WARN_PCT", "25"), ("AO_HLTH_HOLD_FAIL", "3")])).unwrap();
        assert_eq!((t.disk_warn_pct, t.hold_fail), (25.0, 3));
        // negatives: not a number, negative, a fraction for a count, fail looser than warn
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_DISK_WARN_PCT", "lots")])).unwrap_err().contains("not a number"));
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_DISK_FAIL_PCT", "-1")])).is_err());
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_HOLD_FAIL", "1.5")])).unwrap_err().contains("whole"));
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_DISK_FAIL_PCT", "30")])).unwrap_err().contains("disk"));
        // the text settings: a list, an absolute path
        let t = Thresholds::from_pairs(&pairs(&[("AO_HLTH_NODE_FAILED_UNITS_IGNORE", "yggdrasil.service, pmlogger_farm.service ao-lab-*"), ("AO_HLTH_TLS_CA_BUNDLE", "/etc/ao/ca.pem")])).unwrap();
        assert_eq!(t.failed_units_ignore, ["yggdrasil.service", "pmlogger_farm.service", "ao-lab-*"]);
        assert_eq!(t.tls_ca_bundle, "/etc/ao/ca.pem");
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_TLS_CA_BUNDLE", "ca.pem")])).unwrap_err().contains("absolute"));
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_NODE_FAILED_UNITS_IGNORE", "none")])).unwrap().failed_units_ignore.is_empty());
        // the plugin checks: off by default, the directories absolute
        assert!(!Thresholds::default().plugin_enabled);
        assert_eq!(Thresholds::default().plugin_dirs[0], "/usr/local/libexec/ao-hlth-plugins");
        let p = Thresholds::from_pairs(&pairs(&[("AO_HLTH_PLUGIN_ENABLED", "true"), ("AO_HLTH_PLUGIN_DIRS", "/opt/plugins")])).unwrap();
        assert!(p.plugin_enabled && p.plugin_dirs == ["/opt/plugins"]);
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_PLUGIN_ENABLED", "maybe")])).unwrap_err().contains("true or false"));
        // the OTLP push: off by default; an endpoint that is no URL and a token by value are refused
        assert!(Thresholds::default().otlp_endpoint.is_empty());
        let o = Thresholds::from_pairs(&pairs(&[("AO_HLTH_OTLP_ENDPOINT", "https://obsv.example:4318/v1/metrics"), ("AO_HLTH_OTLP_TOKEN", "env:OBSV_TOKEN")])).unwrap();
        assert_eq!((o.otlp_endpoint.as_str(), o.otlp_token.as_str()), ("https://obsv.example:4318/v1/metrics", "env:OBSV_TOKEN"));
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_OTLP_ENDPOINT", "obsv:4318")])).unwrap_err().contains("AO_HLTH_OTLP_ENDPOINT"));
        let e = Thresholds::from_pairs(&pairs(&[("AO_HLTH_OTLP_TOKEN", "s3cret-value")])).unwrap_err();
        assert!(e.contains("AO_HLTH_OTLP_TOKEN") && !e.contains("s3cret-value"), "{e}");
        assert!(Thresholds::from_pairs(&pairs(&[("AO_HLTH_PLUGIN_DIRS", "plugins")])).unwrap_err().contains("absolute"));
    }

    #[test]
    fn env_file_reads_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("hlth.env");
        std::fs::write(&p, "# c\nexport AO_HLTH_DISK_WARN_PCT=30\nAO_HLTH_LOAD_WARN=\"3\"\n\n").unwrap();
        let m = read_env_file(&p);
        assert_eq!(m.get("AO_HLTH_DISK_WARN_PCT").unwrap(), "30");
        assert_eq!(m.get("AO_HLTH_LOAD_WARN").unwrap(), "3");
        assert!(read_env_file(&d.path().join("none")).is_empty());
    }

    #[test]
    fn config_parses_and_refuses() {
        let c = Config::parse("node: ao01\npeers: [ao02, ao03=10.0.0.3:7900]\nceph: {}\nformations: [{name: default}, {name: apps, pooler: '127.0.0.1:6433'}]\nkeycloak: {urls: ['ao01=http://ao01:9000']}\nidra: {}\n").unwrap();
        assert_eq!(c.idra, Some(Idra::default()));
        assert_eq!(c.node_name(), "ao01");
        assert_eq!(c.peer_list(), vec![("ao02".to_string(), "ao02:7899".to_string()), ("ao03".to_string(), "10.0.0.3:7900".to_string())]);
        assert!(c.ceph.is_some());
        assert!(Config::parse("daos: {pools: [p]}\n").is_ok(), "a retired storage block in an older node file is ignored");
        assert_eq!(c.formations.len(), 2);
        assert!(c.node_adapter.enabled && c.node_adapter.disks == ["/", "/home", "/dat"]);
        // negatives
        assert!(Config::parse("nonsense: 1\n").is_err(), "an unknown key is refused");
        assert!(Config::parse("probes: [{kind: ping, component: x, target: y}]\n").unwrap_err().contains("ping"));
        // the network kinds: icmp and dns cheap, grpc with the requests; a record type nobody knows refused
        let n = Config::parse("probes: [{kind: icmp, component: net, target: ao02}, {kind: dns, component: dns, target: ao.example.org, record: aaaa, dnssec: true}, {kind: grpc, component: g, target: 'h:50051', service: x}]\n").unwrap();
        assert_eq!(n.probes.iter().map(PlainProbe::cost).collect::<Vec<_>>(), [Cost::Cheap, Cost::Cheap, Cost::Request]);
        assert!(Config::parse("probes: [{kind: dns, component: d, target: x, record: BOGUS}]\n").unwrap_err().contains("BOGUS"));
        assert!(Config::parse("formations: [{name: ''}]\n").is_err());
        // downtimes: declared, refused when they end before they start
        let d = Config::parse("downtimes: [{id: patch, checks: 'node:*', node: ao01, from: '2026-12-20T22:00:00Z', to: '2026-12-21T00:00:00Z', every: weekly}]\n").unwrap();
        assert_eq!(d.downtimes.len(), 1);
        assert!(d.maintenance.moni, "moni's windows are read by default");
        assert!(Config::parse("downtimes: [{id: x, from: '2026-12-21T00:00:00Z', to: '2026-12-20T00:00:00Z'}]\n").unwrap_err().contains("not after"));
        assert_eq!(Config::parse("dependencies: [{child: 'pg-*:*', parent: 'ceph:health'}]\n").unwrap().dependencies.len(), 1);
        assert!(Config::parse("dependencies: [{child: 'x', parent: 'ceph'}]\n").unwrap_err().contains("no check key"));
        assert!(Config::parse("tokens: [{name: c, url: u, env_file: e, token_var: T, auth: magic}]\n").is_err());
        assert_eq!(Config::load(Path::new("/nonexistent/hlth.yaml")).unwrap(), Config::default());
    }

    #[test]
    fn the_settings_catalogue_declares_every_threshold() {
        let cat: serde_yaml::Value = serde_yaml::from_str(include_str!("../../specs/configs/settings.yaml")).unwrap();
        let declared: Vec<(String, String)> = cat["settings"].as_sequence().unwrap().iter().map(|s| (s["env"].as_str().unwrap().to_string(), s["key"].as_str().unwrap().to_string())).collect();
        let ours: Vec<(String, String)> = SETTINGS.iter().map(|(e, k)| (e.to_string(), k.to_string())).collect();
        assert_eq!(declared, ours);
        // every declared default is the code's default
        let pairs: BTreeMap<String, String> = cat["settings"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|s| {
                let env = s["env"].as_str().unwrap().to_string();
                let v = if TEXT_SETTINGS.contains(&env.as_str()) {
                    s["default"].as_str().expect("a text setting's default is text").to_string()
                } else if BOOL_SETTINGS.contains(&env.as_str()) {
                    s["default"].as_bool().expect("a yes-or-no setting's default is true or false").to_string()
                } else {
                    format!("{}", s["default"].as_i64().unwrap())
                };
                (env, v)
            })
            .collect();
        assert_eq!(Thresholds::from_pairs(&pairs).unwrap(), Thresholds::default());
    }

    #[test]
    fn a_retired_variable_is_read_by_no_reader() {
        // old-spelling: the retired names in hlth.env and the environment give nothing
        let file: BTreeMap<String, String> = [("AO_HLTH_MEM_WARN_PCT", "15"), ("AO_HLTH_MEMORY_FAIL_PCT", "6"), ("AO_HLTH_MEM_FAIL_PCT", "1")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let env = |k: &str| (k == "AO_HLTH_SILENT_INTERVALS").then(|| "4".to_string());
        let p = Thresholds::pairs_from(&file, &env);
        assert_eq!(p.get("AO_HLTH_MEMORY_FAIL_PCT").map(String::as_str), Some("6"));
        assert!(!p.contains_key("AO_HLTH_MEMORY_WARN_PCT"), "the retired name gives no value");
        assert!(!p.contains_key("AO_HLTH_PEER_SILENT_INTERVALS"));
        assert!(!p.contains_key("AO_HLTH_MEM_WARN_PCT"));
    }

    #[test]
    fn the_settings_are_the_catalogue_variables() {
        let cat: serde_yaml::Value = serde_yaml::from_str(include_str!("../../specs/configs/settings.yaml")).unwrap();
        let mut by_env = BTreeMap::new();
        for s in cat["settings"].as_sequence().unwrap() {
            let key = s["key"].as_str().unwrap();
            if let Some(e) = s["env"].as_str().map(String::from).or_else(|| fndn_prim::envname::setting_env(key)) {
                by_env.insert(e, key.to_string());
            }
            assert!(!s["env_legacy"].is_mapping(), "{:?}: a former name no reader takes", s["key"]);
        }
        for (name, key) in SETTINGS {
            assert_eq!(by_env.get(*name).map(String::as_str), Some(*key), "{name}");
        }
    }

    #[test]
    fn the_shipped_example_parses() {
        let c = Config::parse(include_str!("../../specs/example/hlth.yaml")).unwrap();
        assert_eq!(c.formations.len(), 2);
        assert!(!c.journeys.login.enabled, "the journey is off by default");
        assert!(Config::parse("journeys: {login: {enabled: true}}\n").is_err(), "an enabled journey needs its url");
        assert_eq!(c.journeys.list.len(), 1, "the example declares a journey");
        assert!(Config::parse("journeys: {list: [{name: a, steps: [{url: 'https://x/'}]}, {name: a, steps: [{url: 'https://y/'}]}]}\n").unwrap_err().contains("taken"));
    }

    #[test]
    fn named_splits() {
        assert_eq!(named("kc1=http://a:9000/health", ""), ("kc1".into(), "http://a:9000/health".into()));
        assert_eq!(named("http://ao02.lan:9000/x", ""), ("ao02".into(), "http://ao02.lan:9000/x".into()));
        assert_eq!(named("ao03", ":7899"), ("ao03".into(), "ao03:7899".into()));
    }
}
