//! THE HEALTH MODEL AND THE ROLL-UP: check → component → service → offer →
//! estate, a declared rule at each service, rules not averages.
//!
//! - A SERVICE holds the checks its patterns name (`keycloak:ready:*`,
//!   `ceph:*`) and declares its rule over its members (the nodes or
//!   instances its checks are about): `worst` (default) — as bad as its
//!   worst member; `members` — any one of N down = warn, none ready = fail;
//!   `quorum` — every member = pass, a majority one loss from stopping =
//!   warn, no majority = fail.
//! - An OFFER is as healthy as the worst service it needs.
//! - The ESTATE is as healthy as its worst offer.
//! - The reason travels up: every level names the check that decided it.
//!
//! THE MODEL IS DERIVED, NOT HAND-KEPT ([`derive`]): the platform services
//! from the adapters the estate switched on (hlth.yaml); a service per
//! installed family (the install stamp `$AO_HOME/<family>/.install-stamp`) holding
//! its GUI daemon's check and the checks of the node secrets its family
//! reads (the node-secrets inventory); the offers from the capability
//! catalogue (`ao/specs/catalogs/capabilities.yaml`: an offer's families),
//! each also needing the platform's login path, and the families' platform
//! substrates from the substrate usage (`ao/specs/deploy/substrate-usage.yaml`).
//! A new family appears in the model by being deployed. A check no service
//! names joins the service `other` of the offer `platform` — nothing is lost.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::allow::glob;
use crate::check::Check;
use crate::config::Config;
use crate::status::{self, Status};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    #[default]
    Worst,
    Members,
    Quorum,
}

impl Rule {
    pub fn word(self) -> &'static str {
        match self {
            Rule::Worst => "worst",
            Rule::Members => "members",
            Rule::Quorum => "quorum",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub title: String,
    /// `<component>:<check>` globs
    pub checks: Vec<String>,
    #[serde(default)]
    pub rule: Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub services: Vec<Service>,
    pub offers: Vec<Offer>,
    /// where each part came from (the declarations read)
    #[serde(default)]
    pub derived_from: Vec<String>,
}

fn svc(name: &str, title: &str, checks: &[&str], rule: Rule) -> Service {
    Service { name: name.into(), title: title.into(), checks: checks.iter().map(|s| s.to_string()).collect(), rule }
}

/// The platform services every estate has or switches on.
pub fn platform_services(cfg: &Config) -> Vec<Service> {
    let mut s = vec![
        svc("nodes", "the nodes (disks, memory, load, units, time)", &["node:*"], Rule::Worst),
        svc("health-agents", "the health agents of the nodes", &["hlth:*"], Rule::Worst),
        svc("secrets", "the node secrets inventory", &["secrets:inventory"], Rule::Worst),
        svc("estate-files", "the estate-wide files, the same on every node", &["estate:*"], Rule::Worst),
    ];
    if cfg.ceph.is_some() {
        s.push(svc("ceph", "Ceph (health, monitors, OSDs)", &["ceph:*"], Rule::Worst));
    }
    for f in &cfg.formations {
        let title = if f.name == "default" { "the login database (formation default)".to_string() } else { format!("the database formation {}", f.name) };
        s.push(Service { name: format!("pg-{}", f.name), title, checks: vec![format!("pg-{}:*", f.name)], rule: Rule::Worst });
    }
    if cfg.keycloak.is_some() {
        s.push(svc("keycloak", "Keycloak (login)", &["keycloak:ready:*"], Rule::Members));
    }
    if cfg.pomerium.is_some() {
        s.push(svc("pomerium", "Pomerium (the access proxy)", &["pomerium:entry:*"], Rule::Members));
    }
    if cfg.haproxy.is_some() {
        s.push(svc("haproxy", "HAProxy (the public entry)", &["haproxy:*"], Rule::Worst));
    }
    if cfg.wikijs.is_some() {
        s.push(svc("wikijs", "Wiki.js (the wiki)", &["wikijs:page:*"], Rule::Members));
    }
    if !cfg.certificates.is_empty() {
        s.push(svc("certificates", "certificates (TLS endpoints, database links)", &["certificates:*"], Rule::Worst));
    }
    if !cfg.backups.is_empty() {
        s.push(svc("backups", "backups (age of the newest per store)", &["backups:*"], Rule::Worst));
    }
    if !cfg.tokens.is_empty() {
        s.push(svc("tokens", "tokens of external services", &["tokens:*"], Rule::Worst));
    }
    if cfg.gui.is_some() {
        s.push(svc("gui-estate", "the GUI estate supervisor", &["gui:estate"], Rule::Worst));
    }
    if cfg.engines.is_some() {
        s.push(svc("engines", "the workflow and workload engines", &["engines:*"], Rule::Worst));
    }
    if cfg.standing.wfen || cfg.standing.moni {
        s.push(svc("standing", "the standing runs (standing workflows, the monitoring watch)", &["standing:*"], Rule::Worst));
    }
    if cfg.journeys.login.enabled {
        s.push(svc("login-journey", "the login journey (HAProxy → Pomerium → Keycloak → GUI)", &["journey:login*"], Rule::Worst));
    }
    s
}

/// The installed families: the fleet's one rule (command-spec over
/// `fndn_prim::place` — the install stamp `$AO_HOME/<f>/.install-stamp`,
/// `ao` always); none where nothing is installed (a development checkout).
fn installed_here(home: &Path) -> Vec<String> {
    command_spec::rights::installed_families(home).unwrap_or_default()
}

/// The offers of the capability catalogue: (id, name, families).
pub fn parse_offers(text: &str) -> Vec<(String, String, Vec<String>)> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).unwrap_or(serde_yaml::Value::Null);
    v.get("offers")
        .and_then(|o| o.as_sequence())
        .map(|s| {
            s.iter()
                .filter_map(|o| {
                    let id = o.get("id")?.as_str()?.to_string();
                    let name = o.get("name").and_then(|n| n.as_str()).unwrap_or(&id).to_string();
                    let fams = o.get("families").and_then(|f| f.as_sequence()).map(|f| f.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                    Some((id, name, fams))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The platform substrates a family stands on (substrate usage): family → [substrate].
pub fn parse_usage(text: &str) -> BTreeMap<String, Vec<String>> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).unwrap_or(serde_yaml::Value::Null);
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in v.get("substrates").and_then(|s| s.as_sequence()).cloned().unwrap_or_default() {
        let Some(sub) = s.get("family").and_then(|f| f.as_str()) else { continue };
        for k in ["suites", "products", "substrates", "commons", "utilities"] {
            for u in s.get(k).and_then(|x| x.as_sequence()).cloned().unwrap_or_default() {
                if let Some(f) = u.get("family").and_then(|f| f.as_str()) {
                    out.entry(f.to_string()).or_default().push(sub.to_string());
                }
            }
        }
    }
    out
}

/// THE DERIVATION (see the module doc). `secret_families`: inventory id →
/// family (the node-secrets inventory).
pub fn derive(cfg: &Config, families: &[String], offers_yaml: Option<&str>, usage_yaml: Option<&str>, secret_families: &[(String, String)]) -> Model {
    let mut m = Model { services: platform_services(cfg), ..Default::default() };
    m.derived_from.push("hlth.yaml (the adapters switched on)".into());
    let usage = usage_yaml.map(parse_usage).unwrap_or_default();
    if usage_yaml.is_some() {
        m.derived_from.push("ao/specs/deploy/substrate-usage.yaml".into());
    }
    if !secret_families.is_empty() {
        m.derived_from.push("ao/specs/install/node-secrets.yaml".into());
    }
    m.derived_from.push("the installed families ($AO_HOME/<family>/.install-stamp)".into());
    let have: BTreeSet<String> = m.services.iter().map(|s| s.name.clone()).collect();
    // the login path every offer needs, where the estate runs it
    let login: Vec<String> = ["nodes", "health-agents", "secrets", "pg-default", "keycloak", "pomerium", "haproxy", "certificates", "gui-estate", "engines", "login-journey"].iter().filter(|s| have.contains(**s)).map(|s| s.to_string()).collect();
    for f in families {
        let mut checks = vec![format!("gui:daemon:{f}")];
        for (id, fam) in secret_families {
            if fam == f {
                checks.push(format!("secrets:secret:{id}"));
            }
        }
        m.services.push(Service { name: format!("family:{f}"), title: format!("the family {f} (its GUI daemon, its node secrets)"), checks, rule: Rule::Worst });
    }
    let fam_set: BTreeSet<&String> = families.iter().collect();
    let mut offered: BTreeSet<String> = BTreeSet::new();
    if let Some(y) = offers_yaml {
        m.derived_from.push("ao/specs/catalogs/capabilities.yaml (the offers)".into());
        for (id, name, fams) in parse_offers(y) {
            let present: Vec<&String> = fams.iter().filter(|f| fam_set.contains(f)).collect();
            if present.is_empty() {
                continue;
            }
            let mut services = login.clone();
            for f in &present {
                // a family once in its offer: present itself and a substrate
                // of another (ntfr under moni) was listed twice
                let own = format!("family:{f}");
                if !services.contains(&own) {
                    services.push(own);
                }
                offered.insert(f.to_string());
                // the platform substrates the family stands on, where installed
                for sub in usage.get(*f).cloned().unwrap_or_default() {
                    let s = format!("family:{sub}");
                    if fam_set.contains(&sub) && !services.contains(&s) {
                        services.push(s);
                    }
                }
            }
            m.offers.push(Offer { id, name, services });
        }
    }
    // the platform: every platform service and the families no offer names
    let mut platform: Vec<String> = m.services.iter().filter(|s| !s.name.starts_with("family:")).map(|s| s.name.clone()).collect();
    platform.extend(families.iter().filter(|f| !offered.contains(*f)).map(|f| format!("family:{f}")));
    // …AND THE CATALOG'S OWN `platform` OFFER IS THIS ONE (user 2026-11-26,
    // "some windows are in a loop"): capabilities.yaml lists the platform as
    // an offer too, and the model named `platform` twice — the GUI's Health
    // window refused the duplicate and failed to open. Its families join the
    // one platform offer.
    if let Some(i) = m.offers.iter().position(|o| o.id == "platform") {
        for s in m.offers.remove(i).services {
            if !platform.contains(&s) {
                platform.push(s);
            }
        }
    }
    platform.push("other".into());
    m.services.push(svc("other", "checks no service names", &[], Rule::Worst));
    m.offers.insert(0, Offer { id: "platform".into(), name: "AO platform".into(), services: platform });
    m
}

/// The model of an installed estate (`$AO_HOME`).
pub fn derive_installed(cfg: &Config, home: &Path) -> Model {
    let read = |rel: &str| std::fs::read_to_string(home.join(rel)).ok();
    let offers = read("ao/specs/catalogs/capabilities.yaml");
    let usage = read("ao/specs/deploy/substrate-usage.yaml");
    let secrets: Vec<(String, String)> = crate::probes::inventory_path(&cfg.secrets.inventory, home)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| crate::probes::parse_inventory(&t).ok())
        .map(|v| v.into_iter().map(|e| (e.id, e.family)).collect())
        .unwrap_or_default();
    derive(cfg, &installed_here(home), offers.as_deref(), usage.as_deref(), &secrets)
}

// ── the roll-up ───────────────────────────────────────────────────────

/// One level's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub name: String,
    pub title: String,
    pub status: Status,
    /// the check that decided it (its key)
    pub reason: Option<String>,
    /// the reason's words
    pub output: String,
    /// the parts below: services of an offer, members (nodes) of a service
    pub parts: Vec<(String, Status)>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rollup {
    pub estate: Level,
    pub offers: Vec<Level>,
    pub services: Vec<Level>,
}

fn member(c: &Check) -> String {
    if !c.about.is_empty() {
        c.about.clone()
    } else {
        c.node.clone()
    }
}

/// The worst counted check of a set: (status, key, output).
fn worst_of<'a>(cs: impl Iterator<Item = &'a Check>) -> (Status, Option<String>, String) {
    let mut best: Option<&Check> = None;
    for c in cs.filter(|c| c.counted()) {
        if best.is_none_or(|b| (c.status, std::cmp::Reverse(c.key())) > (b.status, std::cmp::Reverse(b.key()))) {
            best = Some(c);
        }
    }
    match best {
        Some(c) if c.status != Status::Pass => (c.status, Some(c.key()), c.output.clone()),
        _ => (Status::Pass, None, String::new()),
    }
}

/// THE SERVICE RULE over its checks.
pub fn service_level(s: &Service, checks: &[&Check]) -> Level {
    let mut by_member: BTreeMap<String, Vec<&Check>> = BTreeMap::new();
    for c in checks {
        by_member.entry(member(c)).or_default().push(c);
    }
    let parts: Vec<(String, Status)> = by_member.iter().map(|(m, cs)| (m.clone(), worst_of(cs.iter().copied()).0)).collect();
    let (worst, reason, mut output) = worst_of(checks.iter().copied());
    if checks.is_empty() {
        // nothing failed because nothing was looked at: said, not passed over
        output = "not measured: no check of it ran".into();
    }
    let total = parts.len();
    let ready = parts.iter().filter(|(_, s)| *s == Status::Pass).count();
    let status = if checks.is_empty() {
        Status::Pass
    } else {
        match s.rule {
            Rule::Worst => worst,
            Rule::Members => status::members(ready, total),
            Rule::Quorum => status::quorum(ready, total),
        }
    };
    let output = match s.rule {
        Rule::Worst => output,
        _ if checks.is_empty() => output,
        _ if status == Status::Pass => String::new(),
        r => format!("{ready} of {total} {} ({}) — {output}", if r == Rule::Members { "ready" } else { "voting" }, r.word()),
    };
    Level { name: s.name.clone(), title: s.title.clone(), status, reason: if status == Status::Pass { None } else { reason }, output, parts, rule: s.rule.word().into(), checks: checks.iter().map(|c| c.key()).collect() }
}

/// Which service holds a check: the first whose patterns match it
/// (platform services first, then the families'), else `other`.
pub fn service_of<'a>(m: &'a Model, c: &Check) -> &'a str {
    let k = format!("{}:{}", c.component, c.check);
    m.services.iter().find(|s| s.checks.iter().any(|p| glob(p, &k))).map(|s| s.name.as_str()).unwrap_or("other")
}

/// THE ROLL-UP of an answer's checks through the model.
pub fn rollup(m: &Model, checks: &[Check]) -> Rollup {
    let mut held: BTreeMap<&str, Vec<&Check>> = BTreeMap::new();
    for c in checks {
        held.entry(service_of(m, c)).or_default().push(c);
    }
    let services: Vec<Level> = m.services.iter().map(|s| service_level(s, held.get(s.name.as_str()).map(|v| v.as_slice()).unwrap_or(&[]))).collect();
    let by: BTreeMap<&str, &Level> = services.iter().map(|l| (l.name.as_str(), l)).collect();
    let offers: Vec<Level> = m
        .offers
        .iter()
        .map(|o| {
            let parts: Vec<(String, Status)> = o.services.iter().filter_map(|s| by.get(s.as_str()).map(|l| (s.clone(), l.status))).collect();
            let worst = parts.iter().map(|(_, s)| *s).max().unwrap_or(Status::Pass);
            let decider = o.services.iter().filter_map(|s| by.get(s.as_str())).filter(|l| l.status == worst && worst != Status::Pass).min_by_key(|l| l.reason.clone());
            Level {
                name: o.id.clone(),
                title: o.name.clone(),
                status: worst,
                reason: decider.and_then(|l| l.reason.clone()),
                output: decider.map(|l| format!("service {}: {}", l.name, l.output)).unwrap_or_default(),
                parts,
                rule: "worst service".into(),
                checks: Vec::new(),
            }
        })
        .collect();
    let worst = offers.iter().map(|o| o.status).max().unwrap_or(Status::Pass);
    let decider = offers.iter().filter(|o| o.status == worst && worst != Status::Pass).min_by_key(|o| o.reason.clone());
    let estate = Level {
        name: "estate".into(),
        title: "the estate".into(),
        status: worst,
        reason: decider.and_then(|o| o.reason.clone()),
        output: decider.map(|o| format!("offer {}: {}", o.name, o.output)).unwrap_or_default(),
        parts: offers.iter().map(|o| (o.name.clone(), o.status)).collect(),
        rule: "worst offer".into(),
        checks: Vec::new(),
    };
    Rollup { estate, offers, services }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::parse("ceph: {}\nkeycloak: {urls: [a=http://a, b=http://b, c=http://c]}\nformations: [{name: default}]\n").unwrap()
    }
    fn c(comp: &str, check: &str, s: Status, about: &str) -> Check {
        Check::new(comp, check, s, "x", "t").about(about).output(format!("{comp} {check} {s}"))
    }
    const OFFERS: &str = "offers:\n- id: observability\n  name: Observability\n  families: [mobs, moni, obsv, ntfr]\n- id: nothing-here\n  name: Nope\n  families: [zzzz]\n";
    const USAGE: &str = "substrates:\n- family: ntfr\n  products:\n  - {family: moni, plane: rust}\n";

    fn model() -> Model {
        derive(&cfg(), &["moni".into(), "ntfr".into(), "docu".into()], Some(OFFERS), Some(USAGE), &[("docu-confluence".into(), "docu".into())])
    }

    #[test]
    fn the_model_is_derived() {
        let m = model();
        let names: Vec<&str> = m.services.iter().map(|s| s.name.as_str()).collect();
        for s in ["nodes", "ceph", "pg-default", "keycloak", "family:moni", "family:ntfr", "family:docu", "other"] {
            assert!(names.contains(&s), "{s} in {names:?}");
        }
        let obs = m.offers.iter().find(|o| o.id == "observability").unwrap();
        assert!(obs.services.contains(&"family:moni".to_string()) && obs.services.contains(&"keycloak".to_string()));
        assert!(!m.offers.iter().any(|o| o.id == "nothing-here"), "an offer with no installed family is left out");
        let platform = &m.offers[0];
        assert_eq!(platform.id, "platform");
        assert!(platform.services.contains(&"family:docu".to_string()), "a family no offer names is the platform's");
        let docs = m.services.iter().find(|s| s.name == "family:docu").unwrap();
        assert!(docs.checks.contains(&"secrets:secret:docu-confluence".to_string()), "the family's node secrets are its own");
        assert_eq!(parse_usage(USAGE)["moni"], vec!["ntfr"]);
    }

    // the catalog names the platform as an offer, and a family is present and
    // a substrate of another in one offer: each once (the GUI's keyed rows)
    #[test]
    fn an_offer_and_its_services_once() {
        let offers = format!("{OFFERS}- id: platform\n  name: AO Platform\n  families: [ntfr, docu]\n");
        let m = derive(&cfg(), &["moni".into(), "ntfr".into(), "docu".into()], Some(&offers), Some(USAGE), &[]);
        let ids: Vec<&str> = m.offers.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids.iter().filter(|i| **i == "platform").count(), 1, "{ids:?}");
        for o in &m.offers {
            let mut seen = BTreeSet::new();
            for s in &o.services {
                assert!(seen.insert(s), "{} twice in {}: {:?}", s, o.id, o.services);
            }
        }
        let platform = &m.offers[0];
        assert!(platform.services.contains(&"family:ntfr".to_string()) && platform.services.contains(&"family:docu".to_string()));
        assert_eq!(platform.services.last().map(String::as_str), Some("other"));
    }

    #[test]
    fn the_rules() {
        let kc = Service { name: "keycloak".into(), title: String::new(), checks: vec!["keycloak:ready:*".into()], rule: Rule::Members };
        let a = c("keycloak", "ready:a", Status::Pass, "a");
        let b = c("keycloak", "ready:b", Status::Fail, "b");
        let cc = c("keycloak", "ready:c", Status::Pass, "c");
        assert_eq!(service_level(&kc, &[&a, &b, &cc]).status, Status::Warn, "any one of three down");
        let b2 = c("keycloak", "ready:a", Status::Fail, "a");
        let c2 = c("keycloak", "ready:c", Status::Fail, "c");
        let none = service_level(&kc, &[&b2, &b, &c2]);
        assert_eq!(none.status, Status::Fail, "none ready");
        assert!(none.output.contains("0 of 3 ready"), "{}", none.output);
        let q = Service { rule: Rule::Quorum, ..kc.clone() };
        assert_eq!(service_level(&q, &[&a, &b, &cc]).status, Status::Warn, "2 of 3: one loss from stopping");
        assert_eq!(service_level(&q, &[&a, &b, &c2]).status, Status::Fail);
        let w = Service { rule: Rule::Worst, ..kc };
        assert_eq!(service_level(&w, &[&a, &b, &cc]).status, Status::Fail);
        assert_eq!(service_level(&w, &[]).status, Status::Pass, "nothing deployed, nothing broken");
        for r in [Rule::Worst, Rule::Members, Rule::Quorum] {
            let s = Service { rule: r, ..w.clone() };
            assert!(service_level(&s, &[]).output.starts_with("not measured"), "{} says that nobody looked", r.word());
        }
    }

    #[test]
    fn the_reason_travels_up() {
        let m = model();
        let checks = vec![c("node", "disk:/", Status::Pass, "ao01"), c("ceph", "quorum", Status::Warn, "ao01"), c("gui", "daemon:moni", Status::Pass, "ao01"), c("weird", "thing", Status::Pass, "ao01")];
        let r = rollup(&m, &checks);
        assert_eq!(r.estate.status, Status::Warn);
        assert_eq!(r.estate.reason.as_deref(), Some("ao01/ceph:quorum"));
        assert!(r.estate.output.contains("service ceph"), "{}", r.estate.output);
        let obs = r.offers.iter().find(|o| o.name == "observability").unwrap();
        assert_eq!(obs.status, Status::Pass, "ceph is not an offer's need unless it is on its path");
        let other = r.services.iter().find(|s| s.name == "other").unwrap();
        assert_eq!(other.checks, vec!["ao01/weird:thing"], "nothing is lost");
        // a family's GUI daemon down takes its offer down
        let checks = vec![c("gui", "daemon:moni", Status::Fail, "ao01")];
        let r = rollup(&m, &checks);
        let obs = r.offers.iter().find(|o| o.name == "observability").unwrap();
        assert_eq!((obs.status, obs.reason.as_deref()), (Status::Fail, Some("ao01/gui:daemon:moni")));
        // an accepted failure decides nothing
        let mut u = c("node", "failed-unit:x", Status::Fail, "ao01");
        u.accepted = Some(Default::default());
        assert_eq!(rollup(&m, &[u]).estate.status, Status::Pass);
    }

    #[test]
    fn installed_families_are_the_install_stamps() {
        let d = tempfile::tempdir().unwrap();
        for f in ["moni/bin", "ntfr/bin", "config", "share/man", "work/bin"] {
            std::fs::create_dir_all(d.path().join(f)).unwrap();
        }
        assert!(installed_here(d.path()).is_empty(), "no stamp: nothing installed (a development checkout)");
        for f in ["moni", "ntfr", "ao"] {
            std::fs::create_dir_all(d.path().join(f)).unwrap();
            std::fs::write(d.path().join(f).join(".install-stamp"), "commit=test\n").unwrap();
        }
        // `ao` is a family too (the old `<f>/bin`, exactly four letters, lost
        // it); `work/bin` is no family without its stamp
        assert_eq!(installed_here(d.path()), vec!["ao", "moni", "ntfr"]);
        assert!(installed_here(Path::new("/nonexistent")).is_empty());
        assert!(parse_offers("garbage: [").is_empty());
    }

    /// THE OLD RULE (`$AO_HOME/<f>/bin`, exactly four letters), kept for the
    /// differential test of the migration.
    fn legacy_installed_families(home: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(home)
            .map(|rd| rd.flatten().filter(|e| e.path().join("bin").is_dir()).filter_map(|e| e.file_name().to_str().map(String::from)).filter(|n| n.len() == 4 && n.chars().all(|c| c.is_ascii_lowercase())).collect())
            .unwrap_or_default();
        out.sort();
        out
    }

    /// OLD VERSUS NEW on generated layouts: every difference is an expected
    /// divergence — a family counts by its install stamp, not by a `bin/`
    /// subtree (a stamped family without `bin/` is now seen, a `bin/` left
    /// without its stamp is not); `ao` and names of 2, 3, 5 or 6 letters or
    /// with digits are families (the old rule took exactly four letters).
    #[test]
    fn differential_old_and_new_installed_rule() {
        let pool = ["ao", "moni", "ntfr", "work", "vvft", "abc", "wfen2", "prvd"];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut differed = 0;
        for case in 0..300 {
            let d = tempfile::tempdir().unwrap();
            let mut stamped = BTreeSet::new();
            let mut bin = BTreeSet::new();
            for f in pool {
                if next() % 2 == 0 {
                    std::fs::create_dir_all(d.path().join(f).join("bin")).unwrap();
                    bin.insert(f.to_string());
                }
                if next() % 2 == 0 {
                    std::fs::create_dir_all(d.path().join(f)).unwrap();
                    std::fs::write(d.path().join(f).join(".install-stamp"), "").unwrap();
                    stamped.insert(f.to_string());
                }
            }
            let (old, new) = (legacy_installed_families(d.path()), installed_here(d.path()));
            if old == new {
                continue;
            }
            differed += 1;
            for f in old.iter().filter(|f| !new.contains(f)) {
                assert!(!stamped.contains(f), "case {case}: stamped {f} dropped: {old:?} → {new:?}");
            }
            for f in new.iter().filter(|f| !old.contains(f)) {
                let four = f.len() == 4 && f.chars().all(|c| c.is_ascii_lowercase());
                assert!(f == "ao" || (stamped.contains(f) && (!bin.contains(f) || !four)), "case {case}: {f} added: {old:?} → {new:?}");
            }
        }
        assert!(differed > 0);
    }
}
