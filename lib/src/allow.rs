//! KNOWN AND ACCEPTED: one declared list per estate
//! (`$AO_HOME/config/hlth/allow.yaml`) of failures that are expected — each
//! with the component, the check (a glob: `failed-unit:pmlogger_farm*`),
//! the reason, the owner and a review date. A covered check is shown with
//! its reason and not counted; an entry past its review date covers
//! nothing and is a finding of its own (`allow:<component>/<check>`, warn),
//! so a real failure is never lost in noise. Without a file the shipped
//! list applies (the nodes' pmlogger_farm and yggdrasil).

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::check::{Accepted, Check};
use crate::status::Status;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub component: String,
    /// the check's name; `*` and `?` glob
    pub check: String,
    pub reason: String,
    pub owner: String,
    /// YYYY-MM-DD
    pub review: String,
    /// the node it holds for (empty: every node)
    #[serde(default)]
    pub node: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowList {
    #[serde(default)]
    pub accepted: Vec<Entry>,
}

/// THE SHIPPED LIST: what fails on every RHEL 10 node and is accepted.
pub const SHIPPED: &str = include_str!("../../specs/configs/allow.yaml");

impl AllowList {
    pub fn parse(text: &str) -> Result<AllowList, String> {
        let a: AllowList = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
        for e in &a.accepted {
            if e.component.trim().is_empty() || e.check.trim().is_empty() {
                return Err("an entry without a component or a check".into());
            }
            if e.reason.trim().is_empty() || e.owner.trim().is_empty() {
                return Err(format!("{}/{}: an accepted failure needs a reason and an owner", e.component, e.check));
            }
            NaiveDate::parse_from_str(e.review.trim(), "%Y-%m-%d").map_err(|_| format!("{}/{}: review `{}` is no date (YYYY-MM-DD)", e.component, e.check, e.review))?;
        }
        Ok(a)
    }

    /// The estate's list, else the shipped one.
    pub fn load(path: &Path) -> Result<AllowList, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => AllowList::parse(&t).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => AllowList::parse(SHIPPED),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Mark the covered checks accepted; return the findings of the
    /// expired entries.
    pub fn apply(&self, checks: &mut [Check], node: &str, today: NaiveDate) -> Vec<Check> {
        let mut findings = Vec::new();
        for e in &self.accepted {
            let review = NaiveDate::parse_from_str(e.review.trim(), "%Y-%m-%d").unwrap_or(NaiveDate::MIN);
            if review < today {
                findings.push(
                    Check::new("hlth", &format!("allow:{}/{}", e.component, e.check), Status::Warn, "allow-list", "config/hlth/allow.yaml")
                        .output(format!("the accepted failure {}/{} (owner {}) was due for review on {} — it covers nothing until reviewed: {}", e.component, e.check, e.owner, e.review, e.reason)),
                );
                continue;
            }
            for c in checks.iter_mut() {
                let about = if c.about.is_empty() { node } else { c.about.as_str() };
                if c.status != Status::Pass && c.component == e.component && glob(&e.check, &c.check) && (e.node.is_empty() || e.node == about) {
                    c.accepted = Some(Accepted { reason: e.reason.clone(), owner: e.owner.clone(), review: e.review.clone() });
                }
            }
        }
        findings
    }
}

/// `*` any run, `?` one character.
pub fn glob(pattern: &str, s: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), s.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn the_shipped_list_accepts_the_known_units() {
        let a = AllowList::parse(SHIPPED).unwrap();
        assert!(a.accepted.iter().any(|e| e.check.contains("pmlogger_farm")));
        assert!(a.accepted.iter().any(|e| e.check.contains("yggdrasil")));
        let mut checks = vec![
            Check::new("node", "failed-unit:pmlogger_farm.service", Status::Fail, "unit", "u"),
            Check::new("node", "failed-unit:yggdrasil.service", Status::Fail, "unit", "u"),
            Check::new("node", "failed-unit:ceph-abc@mon.ao02.service", Status::Fail, "unit", "u"),
        ];
        let f = a.apply(&mut checks, "ao01", day("2026-11-25"));
        assert!(f.is_empty());
        assert!(checks[0].accepted.is_some() && checks[1].accepted.is_some());
        assert!(checks[2].accepted.is_none(), "a real failure is never accepted by accident");
        assert_eq!(crate::check::rollup(&checks).0, Status::Fail);
    }

    #[test]
    fn an_expired_entry_is_a_finding() {
        let a = AllowList::parse("accepted:\n- {component: node, check: 'failed-unit:x*', reason: r, owner: ops, review: '2026-01-01'}\n").unwrap();
        let mut checks = vec![Check::new("node", "failed-unit:x.service", Status::Fail, "unit", "u")];
        let f = a.apply(&mut checks, "ao01", day("2026-11-25"));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].status, Status::Warn);
        assert!(checks[0].accepted.is_none(), "an expired entry covers nothing");
    }

    #[test]
    fn node_scoped_entries() {
        let a = AllowList::parse("accepted:\n- {component: node, check: 'disk:/dat', reason: r, owner: o, review: '2099-01-01', node: ao03}\n").unwrap();
        let mut checks = vec![Check::new("node", "disk:/dat", Status::Warn, "disk", "/dat").about("ao01"), Check::new("node", "disk:/dat", Status::Warn, "disk", "/dat").about("ao03")];
        a.apply(&mut checks, "ao01", day("2026-11-25"));
        assert!(checks[0].accepted.is_none() && checks[1].accepted.is_some());
    }

    #[test]
    fn refuses_entries_without_reason_owner_or_date() {
        assert!(AllowList::parse("accepted:\n- {component: n, check: c, reason: '', owner: o, review: '2099-01-01'}\n").is_err());
        assert!(AllowList::parse("accepted:\n- {component: n, check: c, reason: r, owner: '', review: '2099-01-01'}\n").is_err());
        assert!(AllowList::parse("accepted:\n- {component: n, check: c, reason: r, owner: o, review: soon}\n").is_err());
        assert!(AllowList::parse("accepted:\n- {component: '', check: c, reason: r, owner: o, review: '2099-01-01'}\n").is_err());
        assert!(AllowList::parse("other: 1\n").is_err());
    }

    #[test]
    fn globs() {
        assert!(glob("failed-unit:pmlogger_farm*", "failed-unit:pmlogger_farm.service"));
        assert!(glob("a?c", "abc"));
        assert!(!glob("a?c", "abbc"));
        assert!(!glob("disk:/", "disk:/home"));
    }
}
