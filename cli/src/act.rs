//! `start | stop | restart service`: which nodes, in which order, what is said and
//! recorded. What a node does and what it refuses is hlth-lib's (`service_act`).

use crate::{agents, load, msg, plane, ActArgs, RunsArg, Fail, Output, MESSAGES};
use hlth_lib::check::Answer;
use hlth_lib::service_act::{self as sa, Act, Ask, Done, Runs};
use hlth_lib::service_groups as sg;
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::Duration;

/// How long a node's agent may take to look at itself.
const LOOK: Duration = Duration::from_secs(10);

/// Who asks: the account the access check named; for a call another node handed
/// over, the one it names.
fn caller() -> String {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    // (a proven account before all: the variables are what the caller says)
    let proven = command_spec::access::checked_caller().filter(|(_, via)| via == "session" || via == "service").map(|c| c.0);
    let handed = env(sa::FORWARDED_ENV).map(|n| format!("{} ({n})", env(sa::BY_ENV).unwrap_or_else(|| "?".into())));
    proven.or(handed).or_else(|| env("AO_BY")).or_else(|| command_spec::access::checked_caller().map(|c| c.0)).or_else(|| env("USER")).or_else(system_user).unwrap_or_else(|| "?".into())
}

/// The operating system's name of the account, where no variable says it (a unit, a container).
fn system_user() -> Option<String> {
    let o = hlth_lib::exec::run(&hlth_lib::exec::argv(&["id", "-un"]), None, LOOK);
    Some(o.stdout.trim().to_string()).filter(|n| o.ok() && !n.is_empty())
}

/// The message on stderr and in the journal: the journal is the audit trail.
fn say(command: &str, n: u16, params: &[(&str, &str)]) {
    let h = msgh_lib::Handler::from_env("hlth").unwrap_or_else(|_| msgh_lib::Handler::with_sinks("hlth", vec![Box::new(msgh_lib::StderrSink)]));
    let mut h = h.with_command(command);
    if let Ok(cat) = msgh_lib::Catalog::from_yaml(MESSAGES) {
        h = h.with_catalog(cat);
    }
    if h.emitc(n, params).is_err() {
        eprintln!("{}", msg(n.into(), params));
    }
}

pub fn run(act: Act, a: ActArgs, runs: RunsArg) -> Result<ExitCode, Fail> {
    let no = |why: String| Fail(2, msg(1016, &[("act", act.word()), ("reason", &why)]));
    let (roots, cfg, t, _) = load(&a.config)?;
    let cat = sg::catalogue().map_err(&no)?;
    let me = cfg.node_name();
    let service = a.service.trim().to_string();
    let dry = a.dry_run || command_spec::dry_run::latched();
    let ask = Ask { act, service: service.clone(), by: caller(), person: command_spec::access::checked_caller().filter(|(_, via)| via == "session").map(|c| c.0), reason: a.reason.trim().to_string(), warned: a.confirm_warning, dry, runs: runs.into(), wait: Duration::from_secs(a.timeout) };
    let nodes = agents(&cfg, &roots);
    let handed_over = std::env::var(sa::FORWARDED_ENV).is_ok_and(|v| !v.trim().is_empty());
    let node = a.node.trim();
    if handed_over && node != me {
        return Err(no(format!("another node may ask this one only for itself ({me})")));
    }
    let which: Vec<String> = match node {
        "" => vec![me.clone()],
        "all" => {
            let asked = sg::ask_now(&nodes, LOOK);
            let l = sa::nodes_of(&asked, &service);
            if l.is_empty() {
                return Err(no(format!("no node says that it has a service {service}")));
            }
            let entry = asked.values().flatten().find_map(|x| sa::entry(&cat, &x.groups, &service));
            if let Some(why) = entry.and_then(|e| sa::refusal_all(&e, act)) {
                return Err(no(format!("{service}: {why}")));
            }
            if !dry && act.takes_down() && a.confirm_service.trim() != service {
                return Err(no(format!("every node is meant ({}): say its name once more, --confirm-service {service}", l.join(", "))));
            }
            l
        }
        n if nodes.contains_key(n) => vec![n.into()],
        n => return Err(no(format!("the estate has no node {n}; its nodes: {}", nodes.keys().cloned().collect::<Vec<_>>().join(", ")))),
    };
    let command = format!("{} service", act.word());
    let mut done: Vec<Done> = Vec::new();
    if !dry {
        // (said before: the service may be the one this command runs under)
        say(&command, 1017, &[("act", act.word()), ("service", &service), ("node", &which.join(", ")), ("by", &ask.by), ("reason", if ask.reason.is_empty() { "-" } else { &ask.reason })]);
    }
    for n in &which {
        let on = |ask: &Ask| if *n == me { here(&cat, &roots, &cfg, &t, &nodes, ask) } else { sa::hand_over(&plane(&cfg, &roots), &me, n, ask) };
        // THE RUNS WAITED FOR OR ENDED: the service is stopped first, so nothing new starts.
        // Broken off, it stays stopped and its runs go on.
        let mut d = if dry || ask.runs == Runs::Keep {
            on(&ask)
        } else {
            let mut d = on(&Ask { act: Act::Stop, runs: if ask.runs == Runs::Wait { Runs::Keep } else { ask.runs }, ..ask.clone() });
            let alone = !(d.well() && ask.runs == Runs::Wait) || quiet(&on, &ask, &mut d);
            if !alone {
                d.detail = "somebody started it again: its runs are no longer waited for".into();
            }
            if d.well() && alone && act == Act::Restart {
                let up = on(&Ask { act: Act::Start, runs: Runs::Keep, ..ask.clone() });
                (d.result, d.detail) = (up.result, up.detail);
            }
            d
        };
        if !dry {
            let why = if ask.reason.is_empty() { String::new() } else { format!(" ({})", ask.reason) };
            let p = [("act", act.word()), ("service", service.as_str()), ("node", n.as_str()), ("by", ask.by.as_str()), ("detail", d.detail.as_str()), ("why", why.as_str())];
            say(&command, match d.result.as_str() { "done" => 1013, "refused" => 1014, _ => 1015 }, &p);
        }
        let well = d.well();
        if act == Act::Stop && which.len() > 1 && !d.means.is_empty() {
            d.means = sa::alone(act).into();
        }
        done.push(d);
        // (the next node is touched only when this one is back; a stop goes on, what is refused is refused)
        if !well && act == Act::Restart && !dry {
            break;
        }
    }
    for n in which.iter().skip(done.len()) {
        done.push(Done::of(n, "left", "not touched: the node before it did not come back"));
    }
    match a.output {
        Output::Json => println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "service": service, "act": act.word(), "dry_run": dry, "nodes": done })).unwrap_or_default()),
        Output::Text => {
            for d in &done {
                println!("{service} on {}: {}: {}", d.node, d.result, d.detail);
                for (k, v) in [("what stops with it", &d.means), ("workflow runs", &d.runs), ("read this first", &d.warning), ("systemd stops too", &d.along.join(", "))] {
                    if !v.is_empty() {
                        println!("  {k}: {v}");
                    }
                }
            }
        }
    }
    Ok(ExitCode::from(if done.iter().all(Done::well) { 0 } else if done.iter().all(|d| d.result == "refused") { 2 } else { 1 }))
}

/// WAIT UNTIL THE LAST WORKFLOW RUN of the stopped service has ended; no time limit,
/// what is waited for is said every minute. false: somebody started the service meanwhile.
fn quiet(on: &dyn Fn(&Ask) -> Done, ask: &Ask, d: &mut Done) -> bool {
    let look = Ask { act: Act::Stop, dry: true, runs: Runs::Keep, ..ask.clone() };
    let mut said: Option<std::time::Instant> = None;
    while d.runs_on != Some(0) {
        if said.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            eprintln!("waiting: {}", d.runs);
            said = Some(std::time::Instant::now());
        }
        std::thread::sleep(Duration::from_secs(5));
        let now = on(&look);
        if now.starting {
            return false;
        }
        // (an answer that is missing once is asked for again)
        d.runs = if now.runs.is_empty() { format!("node {}: {}", d.node, now.detail) } else { now.runs };
        d.runs_on = now.runs_on;
    }
    true
}

/// The services of this node that a person took down (none where nobody can say).
pub fn stopped_here(roots: &hlth_lib::config::Roots, cfg: &hlth_lib::config::Config, t: &hlth_lib::config::Thresholds) -> Vec<sa::Stopped> {
    if !["moni/stopped", "hlth/acts"].iter().any(|d| roots.data.join(d).read_dir().is_ok_and(|mut l| l.next().is_some())) {
        return Vec::new();
    }
    let look = sg::Look::at(&roots.home, &roots.data, Duration::from_secs(t.probe_timeout_s));
    let Some(mut g) = sg::catalogue().ok().and_then(|c| sg::here(&c, &look).ok()) else { return Vec::new() };
    sa::note(&roots.data, &mut g, chrono::Utc::now());
    sa::stopped(&hlth_lib::service_groups::NodeAnswer { node: cfg.node_name(), groups: g, ..Default::default() })
}

fn here(cat: &[sg::Entry], roots: &hlth_lib::config::Roots, cfg: &hlth_lib::config::Config, t: &hlth_lib::config::Thresholds, nodes: &BTreeMap<String, String>, ask: &Ask) -> Done {
    let me = cfg.node_name();
    let mut others = nodes.clone();
    let own = others.remove(&me).unwrap_or_default();
    let world = sa::World {
        me: &me,
        here: &|| {
            let mut g = sg::here(cat, &sg::Look::at(&roots.home, &roots.data, Duration::from_secs(t.probe_timeout_s)))?;
            sa::note(&roots.data, &mut g, chrono::Utc::now());
            Ok(g)
        },
        others: &|| sg::ask_now(&others, LOOK),
        health: &|c| {
            let h = hlth_lib::exec::get(&format!("http://{own}/health/merged"), LOOK, None);
            let a = serde_json::from_str::<serde_json::Value>(&h.body).ok().and_then(|v| Answer::from_health_json(&v))?;
            sa::health_of(&a.checks, c)
        },
    };
    let handed = std::env::var(sa::FORWARDED_ENV).is_ok_and(|v| !v.trim().is_empty());
    sa::run(cat, &sa::Place { vouched: handed, ..sa::Place::new(&roots.data) }, &world, ask)
}
