//! DEPENDENCIES THAT SUPPRESS: a check whose parent fails is shown
//! "unreachable through <parent>" — not counted, its alert held — so one
//! cause pages once (the parent), not once per child (Icinga's and
//! Checkmk's parent/child, Zabbix's trigger dependencies).
//!
//! The parents:
//!
//! - DERIVED, always: a check about a peer node depends on that peer's
//!   agent (`<peer>/hlth:agent:<peer>`: a silent agent = the node is gone);
//!   a provider's check depends on its reach (`<provider>/provider:reach`:
//!   no TCP handshake, no login, no TLS, no signal worth paging for);
//! - DECLARED in `hlth.yaml`: `dependencies: [{child, parent}]` — `child` a
//!   glob over the check's key (`<component>:<check>`, `<about>/<component>:<check>`
//!   for a check about another node), `parent` the key of the check it
//!   depends on (`ceph:quorum`, `pg-default:primary`).
//!
//! Only a parent that FAILS suppresses (a warn is degraded but serving);
//! a child that passes is never marked. A child that is still failing when
//! its parent recovers is raised then (the agent's suppression,
//! crate::agent).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::allow::glob;
use crate::check::Check;
use crate::status::Status;

/// ONE DECLARED DEPENDENCY.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// the children: a glob over the check's key
    pub child: String,
    /// the parent's key
    pub parent: String,
}

impl Dependency {
    pub fn check(&self) -> Result<(), String> {
        if self.child.trim().is_empty() || self.parent.trim().is_empty() {
            return Err("a dependency needs a child and a parent".into());
        }
        if !self.parent.contains(':') || self.parent.contains('*') {
            return Err(format!("dependency {}: the parent `{}` is no check key (<component>:<check>)", self.child, self.parent));
        }
        Ok(())
    }
}

/// The parents of a check, derived first, then the declared ones.
pub fn parents(c: &Check, node: &str, declared: &[Dependency]) -> Vec<String> {
    let mut out = Vec::new();
    let key = c.key();
    if !c.about.is_empty() && c.about != node && !(c.component == "hlth" && c.check.starts_with("agent:")) && c.component != crate::providers::COMPONENT {
        out.push(format!("{0}/hlth:agent:{0}", c.about));
    }
    if c.component == crate::providers::COMPONENT && c.check != "reach" && !c.about.is_empty() {
        out.push(format!("{}/{}:reach", c.about, crate::providers::COMPONENT));
    }
    for d in declared {
        if glob(d.child.trim(), &key) && d.parent.trim() != key {
            out.push(d.parent.trim().to_string());
        }
    }
    out
}

/// The failing parent a check is unreachable through, by the parents'
/// held statuses (`status`: key → status); none for a passing check.
pub fn failing_parent(c: &Check, node: &str, declared: &[Dependency], status: &BTreeMap<String, Status>) -> Option<String> {
    if c.status == Status::Pass {
        return None;
    }
    parents(c, node, declared).into_iter().find(|p| status.get(p) == Some(&Status::Fail))
}

/// The words a suppressed check shows.
pub fn words(parent: &str) -> String {
    format!("unreachable through {parent}")
}

/// Mark every check of an answer whose parent fails in it (the merged view,
/// `aoex hlth check`): the parents' statuses are the answer's own.
pub fn mark(checks: &mut [Check], node: &str, declared: &[Dependency]) {
    let status: BTreeMap<String, Status> = checks.iter().map(|c| (c.key(), c.status)).collect();
    for c in checks.iter_mut() {
        if c.unreachable.is_none() {
            c.unreachable = failing_parent(c, node, declared, &status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(pairs: &[(&str, Status)]) -> BTreeMap<String, Status> {
        pairs.iter().map(|(k, s)| (k.to_string(), *s)).collect()
    }

    #[test]
    fn derived_parents() {
        let remote = Check::new("svc", "up", Status::Fail, "port", "ao02:1").about("ao02");
        assert_eq!(parents(&remote, "ao01", &[]), ["ao02/hlth:agent:ao02"]);
        let agent = Check::new("hlth", "agent:ao02", Status::Fail, "agent", "x").about("ao02");
        assert!(parents(&agent, "ao01", &[]).is_empty(), "the agent check is the parent itself");
        let login = Check::new(crate::providers::COMPONENT, "login", Status::Fail, "request", "x").about("sap/PRD");
        assert_eq!(parents(&login, "ao01", &[]), ["sap/PRD/provider:reach"]);
        let reach = Check::new(crate::providers::COMPONENT, "reach", Status::Fail, "port", "x").about("sap/PRD");
        assert!(parents(&reach, "ao01", &[]).is_empty());
        let own = Check::new("node", "load", Status::Warn, "x", "y");
        assert!(parents(&own, "ao01", &[]).is_empty(), "this node's own checks have no derived parent");
    }

    #[test]
    fn a_failing_parent_suppresses_a_failing_child() {
        let deps = vec![Dependency { child: "pg-*:standbys".into(), parent: "ceph:health".into() }];
        let child = Check::new("pg-default", "standbys", Status::Warn, "x", "y");
        assert_eq!(failing_parent(&child, "ao01", &deps, &st(&[("ceph:health", Status::Fail)])).as_deref(), Some("ceph:health"));
        assert_eq!(words("ceph:health"), "unreachable through ceph:health");
        // negatives: a parent that only warns, a child that passes, no such parent, another child
        assert!(failing_parent(&child, "ao01", &deps, &st(&[("ceph:health", Status::Warn)])).is_none());
        let ok = Check::new("pg-default", "standbys", Status::Pass, "x", "y");
        assert!(failing_parent(&ok, "ao01", &deps, &st(&[("ceph:health", Status::Fail)])).is_none());
        assert!(failing_parent(&child, "ao01", &deps, &st(&[])).is_none());
        let other = Check::new("pg-default", "primary", Status::Fail, "x", "y");
        assert!(failing_parent(&other, "ao01", &deps, &st(&[("ceph:health", Status::Fail)])).is_none());
        // a check never depends on itself
        let selfdep = vec![Dependency { child: "*".into(), parent: "ceph:health".into() }];
        let p = Check::new("ceph", "health", Status::Fail, "x", "y");
        assert!(failing_parent(&p, "ao01", &selfdep, &st(&[("ceph:health", Status::Fail)])).is_none());
    }

    #[test]
    fn the_declaration_is_checked() {
        assert!(Dependency { child: "a:*".into(), parent: "ceph:health".into() }.check().is_ok());
        assert!(Dependency { child: "".into(), parent: "ceph:health".into() }.check().is_err());
        assert!(Dependency { child: "a".into(), parent: "ceph".into() }.check().unwrap_err().contains("no check key"));
        assert!(Dependency { child: "a".into(), parent: "ceph:*".into() }.check().is_err());
    }

    #[test]
    fn an_answer_is_marked_by_its_own_parents() {
        let mut cs = vec![
            Check::new("hlth", "agent:ao02", Status::Fail, "agent", "x").about("ao02"),
            Check::new("ceph", "quorum", Status::Fail, "quorum", "q").about("ao02"),
            Check::new("ceph", "quorum", Status::Fail, "quorum", "q").about("ao03"),
        ];
        mark(&mut cs, "ao01", &[]);
        assert_eq!(cs[1].unreachable.as_deref(), Some("ao02/hlth:agent:ao02"));
        assert!(cs[0].unreachable.is_none() && cs[2].unreachable.is_none());
        assert_eq!(crate::check::rollup(&cs).1.as_deref(), Some("ao02/hlth:agent:ao02"), "the parent decides, the child is not counted");
    }
}
