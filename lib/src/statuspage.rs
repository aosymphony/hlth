//! THE STATUS PAGE — a read-only page of the estate's health for people
//! who need the answer "is it working" and nothing more (Gatus' and
//! Statuspage's audience): the offers by their titles, each operational ·
//! degraded · outage, planned maintenance said, the time of the answer.
//!
//! NO INTERNAL NAMES: no node, no check key, no probe target, no output
//! text — only the offers' titles from the capability catalogue and the
//! page's own title. AO health only (scope `ao`): provider health names
//! the estate's customers' and suppliers' systems and stays off the page.
//!
//! OFF BY DEFAULT (`status_page.enabled` in `hlth.yaml`): the agent answers
//! `/status` (HTML, no script, refreshing itself every 60 s) and
//! `/status.json` from the roll-up model once it is switched on; off, both
//! answer 404. The agent's port is on the node network; whether the page is
//! shown beyond it (through the public entry, without sign-in) is the
//! estate's decision, not the agent's.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::check::Check;
use crate::model::Rollup;
use crate::status::Status;

/// `status_page:` of hlth.yaml.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusPageCfg {
    /// answer /status and /status.json (default off)
    #[serde(default)]
    pub enabled: bool,
    /// the page's title (default `Status`)
    #[serde(default)]
    pub title: String,
}

/// One offer as the page shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// operational · degraded · outage
    pub state: String,
    /// a scheduled downtime covers some of its checks now
    pub maintenance: bool,
}

/// THE PAGE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub title: String,
    pub state: String,
    pub updated: DateTime<Utc>,
    pub offers: Vec<Entry>,
}

/// A status in the page's words.
pub fn state(s: Status) -> &'static str {
    match s {
        Status::Pass => "operational",
        Status::Warn => "degraded",
        Status::Fail => "outage",
    }
}

/// The page of a roll-up (AO health's) and the checks it was made of.
pub fn page(cfg: &StatusPageCfg, r: &Rollup, checks: &[Check], now: DateTime<Utc>) -> Page {
    let in_downtime: std::collections::BTreeSet<String> = checks.iter().filter(|c| c.downtime.is_some()).map(Check::key).collect();
    let offers = r
        .offers
        .iter()
        .map(|o| {
            let services: Vec<&crate::model::Level> = r.services.iter().filter(|s| o.parts.iter().any(|(n, _)| n == &s.name)).collect();
            let maintenance = services.iter().any(|s| s.checks.iter().any(|k| in_downtime.contains(k)));
            Entry { name: if o.title.is_empty() { o.name.clone() } else { o.title.clone() }, state: state(o.status).into(), maintenance }
        })
        .collect();
    Page { title: if cfg.title.trim().is_empty() { "Status".into() } else { cfg.title.trim().into() }, state: state(r.estate.status).into(), updated: now, offers }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// The page as HTML: no script, no external resource, refreshing every 60 s.
pub fn html(p: &Page) -> String {
    let colour = |s: &str| match s {
        "operational" => "#1a7f37",
        "degraded" => "#9a6700",
        _ => "#cf222e",
    };
    let headline = match p.state.as_str() {
        "operational" => "All systems operational",
        "degraded" => "Some systems are degraded",
        _ => "Some systems are down",
    };
    let mut rows = String::new();
    for o in &p.offers {
        let m = if o.maintenance { " <span class=\"m\">planned maintenance</span>" } else { "" };
        rows.push_str(&format!("<tr><td>{}</td><td style=\"color:{}\">{}</td><td>{m}</td></tr>\n", esc(&o.name), colour(&o.state), esc(&o.state)));
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"60\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{t}</title>\n<style>body{{font-family:sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem}}h2{{color:{c}}}table{{width:100%;border-collapse:collapse}}td{{padding:.5rem;border-bottom:1px solid #ddd}}.m{{color:#555;font-size:.9em}}footer{{color:#666;font-size:.85em;margin-top:1rem}}</style></head>\n<body><h1>{t}</h1><h2>{h}</h2>\n<table>\n{rows}</table>\n<footer>Updated {u}</footer></body></html>\n",
        t = esc(&p.title),
        c = colour(&p.state),
        h = headline,
        u = p.updated.format("%Y-%m-%d %H:%M UTC"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Level;

    fn level(name: &str, title: &str, s: Status, parts: &[&str], checks: &[&str]) -> Level {
        Level { name: name.into(), title: title.into(), status: s, reason: Some("ao02/ceph:quorum".into()), output: "secret-ish ao02 detail".into(), parts: parts.iter().map(|p| (p.to_string(), s)).collect(), rule: String::new(), checks: checks.iter().map(|c| c.to_string()).collect() }
    }

    fn rollup() -> Rollup {
        Rollup {
            estate: level("estate", "the estate", Status::Warn, &[], &[]),
            offers: vec![level("platform", "AO platform", Status::Pass, &["nodes"], &[]), level("observability", "Observability <beta>", Status::Warn, &["ceph"], &[])],
            services: vec![level("nodes", "", Status::Pass, &["ao01"], &["ao01/node:disk:/"]), level("ceph", "", Status::Warn, &["ao02"], &["ao02/ceph:quorum"])],
        }
    }

    #[test]
    fn the_page_shows_offers_and_no_internal_names() {
        let mut down = Check::new("node", "disk:/", Status::Fail, "disk", "/").about("ao01");
        down.downtime = Some(crate::downtime::Downtime { id: "patch".into(), source: "hlth".into(), until: None, comment: String::new() });
        let now = DateTime::parse_from_rfc3339("2026-12-23T10:00:00Z").unwrap().with_timezone(&Utc);
        let p = page(&StatusPageCfg { enabled: true, title: String::new() }, &rollup(), &[down], now);
        assert_eq!((p.title.as_str(), p.state.as_str()), ("Status", "degraded"));
        assert_eq!(p.offers[0], Entry { name: "AO platform".into(), state: "operational".into(), maintenance: true });
        assert_eq!(p.offers[1].state, "degraded");
        let h = html(&p);
        assert!(h.contains("Some systems are degraded") && h.contains("planned maintenance") && h.contains("Updated 2026-12-23 10:00 UTC"), "{h}");
        assert!(h.contains("Observability &lt;beta&gt;"), "escaped");
        // negatives: no node, no check key, no output text, no script
        let json = serde_json::to_string(&p).unwrap();
        for leak in ["ao01", "ao02", "ceph:quorum", "disk:/", "secret-ish", "<script"] {
            assert!(!h.contains(leak) && !json.contains(leak), "{leak} on the page");
        }
        assert_eq!(state(Status::Fail), "outage");
    }
}
