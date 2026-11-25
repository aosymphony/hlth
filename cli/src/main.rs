//! `aoex hlth` — THE HEALTH OF THE AO PLATFORM (family hlth).
//!
//! - `aoex hlth status [--url URL] [--node] [--json]` — the estate's
//!   health as the agent sees it: estate → node → component → check, each
//!   with its status, reason and since when (the agent's `/health/merged`;
//!   `--node` its own `/health`); without an agent the state it left.
//! - `aoex hlth check [--class C] [--component C] [--json]` — the probes
//!   run now, here, once: no hold, no events, nothing written.
//! - `aoex hlth explain [--check KEY] [--url URL] [--json]` — a fail walked
//!   down to the probe and its output (default: the estate's reason).
//! - `aoex hlth serve [--listen ADDR] [--once]` — the agent itself (unit
//!   ao-hlth): the probe loop and the health+json answers.
//!
//! Exit (status, check): 0 pass · 1 warn · 2 fail · 3 no answer.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use hlth_lib::agent::{self, Agent, State};
use hlth_lib::allow::AllowList;
use hlth_lib::check::{rollup, Answer, Check};
use hlth_lib::config::{Config, Cost, Roots, Thresholds, DEFAULT_PORT};
use hlth_lib::{exec, model, Status};
use serde_json::{json, Value};

/// The family's message catalog (HLTH<NNNN><severity>).
const MESSAGES: &str = include_str!("../../specs/msgs/messages.yaml");

/// The health of the AO platform: an agent on every node runs independent
/// probes and adapters (node, Ceph, DAOS, the PostgreSQL formations,
/// Keycloak, Pomerium + HAProxy, Wiki.js, the GUI daemons, certificates,
/// secrets, backups, tokens), holds every check against flapping, checks
/// the other nodes and raises each change through ntfr to Alertmanager.
/// `status` shows the estate, `check` probes now, `explain` walks a fail
/// down to its probe, `serve` is the agent.
#[derive(Parser)]
#[command(name = "aoex-hlth", bin_name = "aoex hlth", version, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Top,
}

#[derive(Clone, Copy, ValueEnum)]
enum Class {
    All,
    Cheap,
    Request,
    Hourly,
}

#[derive(Subcommand)]
enum Top {
    /// The estate's health: estate → offer → service → node → check.
    ///
    /// Read from the agent (`/health/merged`: this node's checks and the
    /// last answer of every other node's agent) and rolled up through the
    /// model derived from this installation's declarations (each service's
    /// rule; an offer as healthy as its worst service; the deciding check
    /// named at every level); the allow-list's accepted failures listed
    /// with their reasons. `--node`: this node's own `/health`, node →
    /// component → check. Without an agent answering, the state the agent left in
    /// `$AO_DATA/hlth/state.json` (said on stderr). Exit 0 pass, 1 warn,
    /// 2 fail, 3 no answer and no state.
    #[command(after_long_help = "Examples:\n  aoex hlth status\n  aoex hlth status --node --json\n  aoex hlth status --url http://ao02:7899")]
    Status {
        /// The agent (`http://<host>:<port>`).
        #[arg(long, value_name = "URL", default_value_t = format!("http://127.0.0.1:{DEFAULT_PORT}"))]
        url: String,
        /// This node's answer only (node → component → check), not the estate.
        #[arg(long)]
        node: bool,
        /// The health+json answer instead of the tree.
        #[arg(long)]
        json: bool,
    },
    /// Run the probes now, here, once — no hold, no events, nothing written.
    ///
    /// The estate's configuration (`$AO_HOME/config/hlth/hlth.yaml`; none:
    /// the node and the secrets inventory) and thresholds (`hlth.env`, the
    /// cfgs settings hlth.*); the allow-list applied. `--class` picks the
    /// probes by cost (cheap: units, disks, ports, quorum, secrets;
    /// request: Keycloak, Pomerium, Wiki.js, GUI daemons; hourly:
    /// certificates, backups, tokens). Exit 0 pass, 1 warn, 2 fail, 3 the
    /// configuration does not hold.
    #[command(after_long_help = "Examples:\n  aoex hlth check\n  aoex hlth check --class cheap --component ceph\n  aoex hlth check --class hourly --json")]
    Check {
        /// The probes by cost: all | cheap | request | hourly.
        #[arg(long, value_enum, value_name = "CLASS", default_value = "all")]
        class: Class,
        /// Only this component's checks (`node`, `ceph`, `pg-apps`, …); empty = all.
        #[arg(long, value_name = "COMPONENT", default_value = "")]
        component: String,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// The health+json answer instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// Walk a fail down to the probe and its output.
    ///
    /// From the estate's status to the node, the component and the check
    /// that decided it, then the probe (kind and target), the measured
    /// value, the output, the probe's raw answer, since when, the hold and
    /// the allow-list. `--check` names a check (`ao02/ceph:quorum`,
    /// `ceph:quorum`), a component (`ceph`) or a node (`ao02`): every
    /// non-pass check it matches is explained (all it matches when none
    /// fails). Exit 0, 3 when nothing matches or nothing answers.
    #[command(after_long_help = "Examples:\n  aoex hlth explain\n  aoex hlth explain --check ceph:quorum\n  aoex hlth explain --check ao02 --json")]
    Explain {
        /// The check, component or node to explain; empty = the estate's reason.
        #[arg(long, value_name = "CHECK", default_value = "")]
        check: String,
        /// The agent (`http://<host>:<port>`).
        #[arg(long, value_name = "URL", default_value_t = format!("http://127.0.0.1:{DEFAULT_PORT}"))]
        url: String,
        /// JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// The health agent: the probe loop and the health+json answers.
    ///
    /// Runs the probes by cost (60 s / 5 min / 1 h), holds each check
    /// (2 runs to fail, 3 to recover), applies the allow-list, raises a
    /// change through ntfr, keeps the state in `$AO_DATA/hlth/state.json`,
    /// polls the other nodes' agents, and answers GET /health/live,
    /// /health/ready, /health, /health/merged (/healthz = live). `--once`:
    /// every class once, the answer printed, no listener.
    #[command(after_long_help = "Examples:\n  aoex hlth serve\n  aoex hlth serve --listen 127.0.0.1:7899\n  aoex hlth serve --once --json")]
    Serve {
        /// The address to listen on; empty = the configuration's `listen` (default 0.0.0.0:7899).
        #[arg(long, value_name = "LISTEN", default_value = "")]
        listen: String,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// Every class once, then exit (no listener).
        #[arg(long)]
        once: bool,
        /// With --once: the health+json answer instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// Write the man pages (`aoex-hlth.1`, `aoex-hlth-<verb>.1`).
    #[command(hide = true)]
    GenMan {
        #[arg(long, default_value = "cli/man")]
        out: PathBuf,
    },
    /// Dump the CLI surface spec (`specs/run/cli/cli.yaml`).
    #[command(hide = true, name = "gen-specs-cli")]
    GenSpecsCli {
        #[arg(long, default_value = "specs/run/cli/cli.yaml")]
        out: PathBuf,
    },
}

/// A failure: its exit code and its catalog message.
struct Fail(u8, String);

/// The catalog's text of message `n`, `{name}` filled from `args`.
fn msg(n: u32, args: &[(&str, &str)]) -> String {
    let cat: Value = serde_yaml::from_str(MESSAGES).unwrap_or(Value::Null);
    let m = &cat["messages"][n.to_string()];
    let sev = m["severity"].as_str().unwrap_or("E");
    let mut text = m["text"].as_str().unwrap_or("(no text)").to_string();
    for (k, v) in args {
        text = text.replace(&format!("{{{k}}}"), v);
    }
    format!("HLTH{n:04}{sev} {text}")
}

fn release() -> String {
    std::env::var("AO_RELEASE").ok().filter(|r| !r.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn main() -> ExitCode {
    command_spec::release_main!();
    let cli = command_spec::clap_bridge::parse_with_policy::<Cli>();
    match run(cli) {
        Ok(code) => code,
        Err(Fail(code, m)) => {
            eprintln!("{m}");
            ExitCode::from(code)
        }
    }
}

fn exit_of(s: Status) -> ExitCode {
    ExitCode::from(match s {
        Status::Pass => 0,
        Status::Warn => 1,
        Status::Fail => 2,
    })
}

fn load(config: &str) -> Result<(Roots, Config, Thresholds, AllowList), Fail> {
    let roots = Roots::from_env();
    let path = if config.trim().is_empty() { roots.config_file() } else { PathBuf::from(config.trim()) };
    let cfg = Config::load(&path).map_err(|e| Fail(3, msg(1001, &[("reason", &e)])))?;
    let t = Thresholds::load(&roots.home).map_err(|e| Fail(3, msg(1002, &[("reason", &e)])))?;
    let allow = AllowList::load(&roots.allow_file()).map_err(|e| Fail(3, msg(1003, &[("reason", &e)])))?;
    Ok((roots, cfg, t, allow))
}

fn run(cli: Cli) -> Result<ExitCode, Fail> {
    match cli.command {
        Top::Status { url, node, json } => {
            let a = fetch(&url, node)?;
            if node {
                if json {
                    println!("{}", serde_json::to_string_pretty(&a.to_health_json(&release())).unwrap_or_default());
                } else {
                    println!("{}", tree(&a));
                }
                return Ok(exit_of(a.status));
            }
            let m = model_here();
            let r = model::rollup(&m, &a.checks);
            if json {
                println!("{}", serde_json::to_string_pretty(&json!({"status": r.estate.status.word(), "rollup": r, "checks": a.to_health_json(&release())["checks"]})).unwrap_or_default());
            } else {
                println!("{}", model_tree(&r, &a));
            }
            Ok(exit_of(r.estate.status))
        }
        Top::Check { class, component, config, json } => {
            let (roots, cfg, t, allow) = load(&config)?;
            let classes: Vec<Cost> = match class {
                Class::All => vec![Cost::Cheap, Cost::Request, Cost::Hourly],
                Class::Cheap => vec![Cost::Cheap],
                Class::Request => vec![Cost::Request],
                Class::Hourly => vec![Cost::Hourly],
            };
            let before = State::load(&State::path(&roots)).map(|s| s.secrets_present).unwrap_or_default();
            let node = cfg.node_name();
            let mut checks: Vec<Check> = Vec::new();
            for c in classes {
                checks.extend(agent::probe_class(c, &cfg, &t, &roots, &before));
                checks.extend(agent::remote_probes(&cfg, &t, c));
            }
            let comp = component.trim();
            if !comp.is_empty() {
                checks.retain(|c| c.component == comp);
                if checks.is_empty() {
                    return Err(Fail(3, msg(1004, &[("component", comp)])));
                }
            }
            for c in checks.iter_mut() {
                c.node = node.clone();
            }
            let findings = allow.apply(&mut checks, &node, chrono::Utc::now().date_naive());
            checks.extend(findings);
            let a = Answer::of(&format!("hlth@{node}"), chrono::Utc::now(), checks);
            if json {
                println!("{}", serde_json::to_string_pretty(&a.to_health_json(&release())).unwrap_or_default());
            } else {
                println!("{}", tree(&a));
            }
            Ok(exit_of(a.status))
        }
        Top::Explain { check, url, json } => {
            let a = fetch(&url, false)?;
            let r = explain(&a, &model_here(), check.trim()).ok_or_else(|| Fail(3, msg(1005, &[("check", if check.trim().is_empty() { "(the estate's reason)" } else { check.trim() })])))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r.0).unwrap_or_default());
            } else {
                println!("{}", r.1);
            }
            Ok(ExitCode::SUCCESS)
        }
        Top::Serve { listen, config, once, json } => {
            let (roots, cfg, t, allow) = load(&config)?;
            let addr = if listen.trim().is_empty() { cfg.listen_addr() } else { listen.trim().to_string() };
            let a = Agent::new(roots, cfg, t.clone(), allow, &release());
            if once {
                let ans = a.once();
                if json {
                    println!("{}", serde_json::to_string_pretty(&ans.to_health_json(&release())).unwrap_or_default());
                } else {
                    println!("{}", tree(&ans));
                }
                return Ok(exit_of(ans.status));
            }
            let l = std::net::TcpListener::bind(&addr).map_err(|e| Fail(3, msg(1006, &[("listen", &addr), ("reason", &e.to_string())])))?;
            eprintln!("{}", msg(1007, &[("listen", &addr), ("node", &a.cfg.node_name())]));
            let (st, r) = (a.state.clone(), release());
            std::thread::spawn(move || agent::serve_http(l, st, t, r));
            a.run_forever();
            Ok(ExitCode::SUCCESS)
        }
        Top::GenMan { out } => gen_man(&out).map(|_| ExitCode::SUCCESS).map_err(|e| Fail(2, e)),
        Top::GenSpecsCli { out } => gen_specs_cli(&out).map(|_| ExitCode::SUCCESS).map_err(|e| Fail(2, e)),
    }
}

/// The agent's answer, else the state it left (said on stderr).
fn fetch(url: &str, node_only: bool) -> Result<Answer, Fail> {
    let path = if node_only { "/health" } else { "/health/merged" };
    let full = format!("{}{path}", url.trim_end_matches('/'));
    let h = exec::get(&full, Duration::from_secs(10), None);
    if h.error.is_none() && matches!(h.code, Some(200) | Some(503)) {
        if let Some(a) = serde_json::from_str::<Value>(&h.body).ok().and_then(|v| Answer::from_health_json(&v)) {
            return Ok(a);
        }
    }
    let why = h.error.clone().unwrap_or_else(|| format!("HTTP {}", h.code.unwrap_or(0)));
    let roots = Roots::from_env();
    let p = State::path(&roots);
    match State::load(&p) {
        Some(st) => {
            eprintln!("{}", msg(1008, &[("url", &full), ("reason", &why), ("state", &p.display().to_string())]));
            Ok(if node_only { st.answer() } else { st.merged() })
        }
        None => Err(Fail(3, msg(1009, &[("url", &full), ("reason", &why), ("state", &p.display().to_string())]))),
    }
}

/// The roll-up model of this installation (derived from its declarations).
fn model_here() -> model::Model {
    let roots = Roots::from_env();
    let cfg = Config::load(&roots.config_file()).unwrap_or_default();
    model::derive_installed(&cfg, &roots.home)
}

/// THE MODEL TREE: estate → offer → service → node → check (the checks
/// shown where a service is not pass).
fn model_tree(r: &model::Rollup, a: &Answer) -> String {
    let line = |l: &model::Level| match &l.reason {
        Some(k) => format!("{} — {k}: {}", l.status, l.output),
        None => l.status.word().to_string(),
    };
    let mut out = format!("estate {}", line(&r.estate));
    let by: std::collections::BTreeMap<&str, &model::Level> = r.services.iter().map(|s| (s.name.as_str(), s)).collect();
    for o in &r.offers {
        out.push_str(&format!("\n  offer {} ({}) {}", o.name, o.name.as_str().eq(&o.title).then(String::new).unwrap_or_else(|| o.title.clone()), line(o)).replace(" () ", " "));
        for (sname, _) in &o.parts {
            let Some(s) = by.get(sname.as_str()) else { continue };
            if s.checks.is_empty() {
                continue;
            }
            out.push_str(&format!("\n    service {} [{}] {}", s.name, s.rule, s.status));
            if s.status == Status::Pass {
                continue;
            }
            for (n, ns) in &s.parts {
                out.push_str(&format!("\n      node {n} {ns}"));
                for c in a.checks.iter().filter(|c| s.checks.contains(&c.key()) && &node_of(c) == n && (c.status != Status::Pass)) {
                    let mark = if c.accepted.is_some() { " (accepted)" } else { "" };
                    out.push_str(&format!("\n        {:<4} {}:{}{mark}  {}{}", c.status.word(), c.component, c.check, c.output, since(c)));
                }
            }
        }
    }
    let acc: Vec<&Check> = a.checks.iter().filter(|c| c.accepted.is_some()).collect();
    if !acc.is_empty() {
        out.push_str("\n  accepted (known, not counted)");
        for c in acc {
            let x = c.accepted.as_ref().unwrap();
            out.push_str(&format!("\n    {} {}  {} — owner {}, review {}", c.status.word(), c.key(), x.reason, x.owner, x.review));
        }
    }
    out
}

fn node_of(c: &Check) -> String {
    if !c.about.is_empty() {
        c.about.clone()
    } else if !c.node.is_empty() {
        c.node.clone()
    } else {
        "this node".into()
    }
}

fn since(c: &Check) -> String {
    c.since.map(|s| format!("  since {}", s.format("%Y-%m-%d %H:%M"))).unwrap_or_default()
}

/// THE TREE: estate → node → component → check.
fn tree(a: &Answer) -> String {
    let mut out = format!("{} {}", a.service, a.status);
    if let Some(r) = &a.reason {
        let o = a.checks.iter().find(|c| &c.key() == r || c.key().ends_with(&format!("/{r}"))).map(|c| c.output.clone()).unwrap_or_default();
        out.push_str(&format!(" — {r}: {o}"));
    }
    let mut nodes: Vec<String> = a.checks.iter().map(node_of).collect();
    nodes.sort();
    nodes.dedup();
    for n in nodes {
        let of_node: Vec<&Check> = a.checks.iter().filter(|c| node_of(c) == n).collect();
        let (ns, _) = rollup(&of_node.iter().map(|c| (*c).clone()).collect::<Vec<_>>());
        out.push_str(&format!("\n  {n} {ns}"));
        let mut comps: Vec<&str> = of_node.iter().map(|c| c.component.as_str()).collect();
        comps.sort();
        comps.dedup();
        for comp in comps {
            let cs: Vec<Check> = of_node.iter().filter(|c| c.component == comp).map(|c| (*c).clone()).collect();
            out.push_str(&format!("\n    {comp} {}", rollup(&cs).0));
            for c in &cs {
                let mark = if c.accepted.is_some() { " (accepted)" } else { "" };
                out.push_str(&format!("\n      {:<4} {}{mark}  {}{}", c.status.word(), c.check, c.output, since(c)));
                if let Some(acc) = &c.accepted {
                    out.push_str(&format!("\n           accepted: {} — owner {}, review {}", acc.reason, acc.owner, acc.review));
                }
            }
        }
    }
    out
}

/// THE WALK: the checks `target` names (default the estate's reason),
/// each from the estate down to its probe.
fn explain(a: &Answer, m: &model::Model, target: &str) -> Option<(Value, String)> {
    let r = model::rollup(m, &a.checks);
    let matches = |c: &Check| -> bool {
        if target.is_empty() {
            return r.estate.reason.as_deref().or(a.reason.as_deref()).is_some_and(|x| c.key() == x);
        }
        let k = c.key();
        k == target || k.ends_with(&format!("/{target}")) || format!("{}:{}", c.component, c.check) == target || c.component == target || node_of(c) == target
    };
    let hits: Vec<&Check> = a.checks.iter().filter(|c| matches(c)).collect();
    if hits.is_empty() {
        if target.is_empty() && r.estate.status == Status::Pass {
            return Some((json!({"status": "pass", "explained": []}), format!("{} pass — nothing to explain", a.service)));
        }
        return None;
    }
    let bad: Vec<&Check> = hits.iter().copied().filter(|c| c.status != Status::Pass).collect();
    let chosen = if bad.is_empty() { hits } else { bad };
    let mut text = format!("estate {}{}", r.estate.status, r.estate.reason.as_ref().map(|x| format!(" — decided by {x}")).unwrap_or_default());
    let mut js = Vec::new();
    for c in chosen {
        let node = node_of(c);
        let node_checks: Vec<Check> = a.checks.iter().filter(|x| node_of(x) == node).cloned().collect();
        let comp_checks: Vec<Check> = node_checks.iter().filter(|x| x.component == c.component).cloned().collect();
        let (ns, nr) = rollup(&node_checks);
        let (cs, _) = rollup(&comp_checks);
        let sname = model::service_of(m, c).to_string();
        let svc = r.services.iter().find(|s| s.name == sname);
        let offers: Vec<&model::Level> = r.offers.iter().filter(|o| o.parts.iter().any(|(p, _)| p == &sname)).collect();
        for o in &offers {
            text.push_str(&format!("\n  offer {}: {}{}", o.title, o.status, o.reason.as_ref().map(|x| format!(" (by {x})")).unwrap_or_default()));
        }
        if let Some(sv) = svc {
            let members: Vec<String> = sv.parts.iter().map(|(n, s)| format!("{n} {s}")).collect();
            text.push_str(&format!("\n   service {} [rule {}]: {} — members: {}", sv.name, sv.rule, sv.status, members.join(", ")));
        }
        text.push_str(&format!("\n  node {node}: {ns}{}", nr.map(|r| format!(" (by {r})")).unwrap_or_default()));
        text.push_str(&format!("\n    component {}: {cs}", c.component));
        text.push_str(&format!("\n      check {}: {}{}", c.check, c.status, since(c)));
        if let Some(m) = c.measured {
            text.push_str(&format!("\n        measured now: {m} (held — the status changes after it holds: 2 runs to get worse, 3 to recover)"));
        }
        text.push_str(&format!("\n        probe: {} {}", c.probe.kind, c.probe.target));
        if !c.node.is_empty() && c.node != node {
            text.push_str(&format!("\n        measured from: {}", c.node));
        }
        if let Some(v) = &c.value {
            text.push_str(&format!("\n        value: {v} {}", c.unit));
        }
        text.push_str(&format!("\n        output: {}", c.output));
        if !c.detail.is_empty() {
            text.push_str("\n        the probe's answer:");
            for l in c.detail.lines() {
                text.push_str(&format!("\n          {l}"));
            }
        }
        text.push_str(&format!("\n        at: {}", c.time.format("%Y-%m-%d %H:%M:%S UTC")));
        if let Some(acc) = &c.accepted {
            text.push_str(&format!("\n        accepted: {} — owner {}, review {} (not counted)", acc.reason, acc.owner, acc.review));
        }
        js.push(json!({"estate": r.estate.status.word(), "offers": offers.iter().map(|o| json!({"offer": o.name, "status": o.status.word()})).collect::<Vec<_>>(), "service": svc.map(|s| json!({"name": s.name, "rule": s.rule, "status": s.status.word()})), "node": node, "node_status": ns.word(), "component": c.component, "component_status": cs.word(), "check": c}));
    }
    Some((json!({"status": r.estate.status.word(), "reason": r.estate.reason, "explained": js}), text))
}

fn gen_specs_cli(out: &Path) -> Result<(), String> {
    use clap::CommandFactory;
    let cmd = command_spec::clap_bridge::with_policy(Cli::command(), "hlth");
    let spec = command_spec::clap_bridge::dump(&cmd, "hlth", "aoex-hlth", false);
    let head = "\
# `hlth` — CLI surface spec: the valid commands at every level (a
# level's children live under its `commands:` wrapper) and every
# parameter (help/type/default/env/possible values).
# Generated by the binary's gen-specs-cli verb from the live clap tree —
# the Rust source stays the single definition. Regenerate after any CLI
# surface change (like gen-man).
";
    let yaml = spec.to_spec_yaml().map_err(|e| e.to_string())?;
    let yaml = command_spec::stamp_kind_markers(&yaml, &[], &[]);
    if let Some(parent) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(out, format!("{head}{yaml}")).map_err(|e| e.to_string())?;
    println!("wrote {}", out.display());
    Ok(())
}

fn gen_man(out: &Path) -> Result<(), String> {
    use clap::CommandFactory;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    fn write(cmd: &clap::Command, name: &str, out: &Path) -> Result<(), String> {
        let mut buf = Vec::new();
        clap_mangen::Man::new(cmd.clone().name(name.to_string())).render(&mut buf).map_err(|e| e.to_string())?;
        std::fs::write(out.join(format!("{name}.1")), buf).map_err(|e| e.to_string())?;
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            write(sub, &format!("{name}-{}", sub.get_name()), out)?;
        }
        Ok(())
    }
    write(&command_spec::clap_bridge::with_policy(Cli::command(), "hlth"), "aoex-hlth", out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> Answer {
        let mut q = Check::new("ceph", "quorum", Status::Warn, "quorum", "ceph quorum_status").value(2, "monitors").output("2 of 3 monitors in quorum — out: ao02").about("ao01");
        q.node = "ao01".into();
        let d = Check::new("node", "disk:/", Status::Pass, "disk", "/").output("40 % free").about("ao01");
        let mut u = Check::new("node", "failed-unit:pmlogger_farm.service", Status::Fail, "unit", "pmlogger_farm.service").output("failed").about("ao02");
        u.accepted = Some(hlth_lib::check::Accepted { reason: "known".into(), owner: "aoops".into(), review: "2027-05-31".into() });
        Answer::of("hlth@estate", chrono::Utc::now(), vec![q, d, u])
    }

    #[test]
    fn status_tree_shows_estate_node_component_check() {
        let t = tree(&answer());
        assert!(t.starts_with("hlth@estate warn — ao01/ceph:quorum: 2 of 3"), "{t}");
        assert!(t.contains("\n  ao01 warn\n    ceph warn\n      warn quorum"), "{t}");
        assert!(t.contains("\n  ao02 pass"), "an accepted failure is not counted: {t}");
        assert!(t.contains("accepted: known — owner aoops"), "{t}");
    }

    fn m() -> model::Model {
        model::derive(&Config::parse("ceph: {}\n").unwrap(), &[], None, None, &[])
    }

    #[test]
    fn status_model_tree_walks_offer_service_node() {
        let a = answer();
        let r = model::rollup(&m(), &a.checks);
        let t = model_tree(&r, &a);
        assert!(t.starts_with("estate warn — ao01/ceph:quorum"), "{t}");
        assert!(t.contains("offer platform (AO platform) warn"), "{t}");
        assert!(t.contains("service ceph [worst] warn\n      node ao01 warn\n        warn ceph:quorum"), "{t}");
        assert!(t.contains("accepted (known, not counted)"), "{t}");
    }

    #[test]
    fn explain_walks_to_the_probe() {
        let (js, text) = explain(&answer(), &m(), "").unwrap();
        assert!(text.contains("decided by ao01/ceph:quorum"), "{text}");
        assert!(text.contains("probe: quorum ceph quorum_status"), "{text}");
        assert!(text.contains("value: 2 monitors"), "{text}");
        assert_eq!(js["explained"][0]["component"], "ceph");
        assert!(text.contains("offer AO platform: warn") && text.contains("service ceph [rule worst]: warn"), "{text}");
        let (_, by_comp) = explain(&answer(), &m(), "ceph").unwrap();
        assert!(by_comp.contains("check quorum: warn"));
        let (_, by_node) = explain(&answer(), &m(), "ao02").unwrap();
        assert!(by_node.contains("accepted: known"));
        // negative: nothing of that name
        assert!(explain(&answer(), &m(), "nothing-here").is_none());
        // a passing estate explains nothing, said so
        let ok = Answer::of("hlth@estate", chrono::Utc::now(), vec![Check::new("node", "disk:/", Status::Pass, "disk", "/")]);
        assert!(explain(&ok, &m(), "").unwrap().1.contains("nothing to explain"));
    }

    #[test]
    fn serve_once_probes_every_class_and_leaves_its_state() {
        let d = tempfile::tempdir().unwrap();
        let roots = Roots { home: d.path().join("home"), data: d.path().join("data") };
        let cfg = Config::parse("node: n1\nnode_adapter: {enabled: false}\nsecrets: {enabled: false}\nprobes: [{kind: port, component: svc, target: '127.0.0.1:9', check: dead}]\n").unwrap();
        let mut a = Agent::new(roots.clone(), cfg, Thresholds::default(), AllowList::default(), "t");
        a.notify = false;
        let ans = a.once();
        assert_eq!(ans.status, Status::Fail);
        assert_eq!(ans.reason.as_deref(), Some("svc:dead"));
        let st = State::load(&State::path(&roots)).unwrap();
        assert_eq!(st.last_run.len(), 3, "every class ran once");
    }

    #[test]
    fn exit_codes_follow_the_status() {
        assert_eq!(format!("{:?}", exit_of(Status::Pass)), format!("{:?}", ExitCode::from(0)));
        assert_eq!(format!("{:?}", exit_of(Status::Warn)), format!("{:?}", ExitCode::from(1)));
        assert_eq!(format!("{:?}", exit_of(Status::Fail)), format!("{:?}", ExitCode::from(2)));
    }

    #[test]
    fn the_catalog_has_every_message_the_command_emits() {
        for n in [1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009] {
            assert!(!msg(n, &[]).contains("(no text)"), "HLTH{n}");
        }
        assert!(msg(1004, &[("component", "ceph")]).starts_with("HLTH1004E "));
    }
}
