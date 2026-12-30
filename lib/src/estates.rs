//! SEVERAL ESTATES IN ONE VIEW — `aoex hlth list estates`: each estate
//! `hlth.yaml` names under `estates`, asked for its status page's JSON
//! ([`crate::statuspage`], `/status.json`), all at once.
//!
//! Read only, and only what the other estate shows of itself: its offers by
//! their titles, no node and no check. An estate that does not answer, or
//! answers something else, is NOT KNOWN with the reason, never up and never
//! down.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::exec;
use crate::statuspage::Page;
use crate::status::Status;

/// `estates:` of hlth.yaml.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EstateCfg {
    pub name: String,
    /// the address in front of its status page (`https://…`; `/status.json` is added)
    pub url: String,
    /// a CA bundle verified against instead of the system's store
    #[serde(default)]
    pub ca_file: String,
    /// where its front door wants a bearer token: the env file (relative to $AO_HOME)
    #[serde(default)]
    pub env_file: String,
    /// the variable holding it (`<VAR>`, or `<VAR>_ref=safe://…`)
    #[serde(default)]
    pub token_var: String,
}

/// One estate as it was found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub name: String,
    pub url: String,
    /// operational · degraded · outage · not known
    pub state: String,
    /// why it is not known
    #[serde(skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<Page>,
}

pub const NOT_KNOWN: &str = "not known";

/// The address asked.
pub fn address(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.ends_with(".json") {
        u.to_string()
    } else {
        format!("{}/status.json", u.trim_end_matches("/status"))
    }
}

/// What an answer says of the estate.
pub fn judged(e: &EstateCfg, h: &exec::Http) -> Row {
    let row = |state: &str, why: String, page| Row { name: e.name.clone(), url: address(&e.url), state: state.into(), why, page };
    if let Some(x) = &h.error {
        return row(NOT_KNOWN, format!("no answer: {x}"), None);
    }
    match (h.code, serde_json::from_str::<Page>(&h.body)) {
        (Some(200), Ok(p)) if ["operational", "degraded", "outage"].contains(&p.state.as_str()) => row(&p.state.clone(), String::new(), Some(p)),
        (Some(200), _) => row(NOT_KNOWN, "the answer is no status page of AO".into(), None),
        (Some(404), _) => row(NOT_KNOWN, "HTTP 404: its status page is off (status_page.enabled in its hlth.yaml) or somewhere else".into(), None),
        (c, _) => row(NOT_KNOWN, format!("HTTP {}", c.unwrap_or(0)), None),
    }
}

/// The credential of an estate, read for the call only.
fn auth(e: &EstateCfg, home: &Path) -> Result<fndn_http::Auth, String> {
    if e.env_file.trim().is_empty() {
        return Ok(fndn_http::Auth::None);
    }
    let env = crate::config::read_env_file(&home.join(&e.env_file));
    crate::probes::token_secret(&env, &e.token_var, &|r: &str| {
        command_spec::safe_ref::resolve(r, "hlth", &format!("the estate {}", e.name)).and_then(|v| v.text().map(str::to_string).ok_or_else(|| format!("{r}: the token is no text")))
    })
    .map(fndn_http::Auth::bearer)
    .map_err(|why| format!("{why} in $AO_HOME/{}", e.env_file))
}

/// EVERY ESTATE ASKED, all at once, in the order of the file.
pub fn ask(all: &[EstateCfg], home: &Path, limit: Duration) -> Vec<Row> {
    std::thread::scope(|s| {
        let asked: Vec<_> = all
            .iter()
            .map(|e| {
                s.spawn(move || {
                    let h = match auth(e, home) {
                        Ok(auth) => exec::get(&address(&e.url), limit, Some(&exec::Call { auth, ca_file: Some(e.ca_file.clone()) })),
                        Err(why) => return Row { name: e.name.clone(), url: address(&e.url), state: NOT_KNOWN.into(), why, page: None },
                    };
                    judged(e, &h)
                })
            })
            .collect();
        asked.into_iter().zip(all).map(|(t, e)| t.join().unwrap_or_else(|_| Row { name: e.name.clone(), url: address(&e.url), state: NOT_KNOWN.into(), why: "it could not be asked".into(), page: None })).collect()
    })
}

/// The worst of them; one that is not known counts as a warning.
pub fn worst(rows: &[Row]) -> Status {
    rows.iter().map(|r| match r.state.as_str() { "operational" => Status::Pass, "outage" => Status::Fail, _ => Status::Warn }).max().unwrap_or(Status::Pass)
}

/// The table, and under it the offers that do not run.
pub fn text(rows: &[Row]) -> String {
    let w = |f: &dyn Fn(&Row) -> usize, least: usize| rows.iter().map(f).max().unwrap_or(0).max(least);
    let (n, s) = (w(&|r| r.name.chars().count(), 6), w(&|r| r.state.chars().count(), 5));
    let mut o = vec![format!("{:<n$}  {:<s$}  OFFERS", "ESTATE", "STATE")];
    for r in rows {
        let offers = match &r.page {
            None => r.why.clone(),
            Some(p) => {
                let bad: Vec<String> = p.offers.iter().filter(|x| x.state != "operational").map(|x| format!("{} {}{}", x.name, x.state, if x.maintenance { " (planned maintenance)" } else { "" })).collect();
                if bad.is_empty() { format!("{} operational", p.offers.len()) } else { bad.join(", ") }
            }
        };
        o.push(format!("{:<n$}  {:<s$}  {offers}", r.name, r.state));
    }
    o.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, url: &str) -> EstateCfg {
        EstateCfg { name: name.into(), url: url.into(), ..Default::default() }
    }

    fn page(state: &str) -> String {
        serde_json::json!({"title": "S", "state": state, "updated": "2026-01-01T00:00:00Z", "offers": [{"name": "Backup", "state": state, "maintenance": false}, {"name": "Runs", "state": "operational", "maintenance": false}]}).to_string()
    }

    fn got(code: u16, body: &str) -> exec::Http {
        exec::Http { code: Some(code), body: body.into(), error: None, millis: 1 }
    }

    #[test]
    fn the_address_is_the_page_in_json() {
        for u in ["https://a.example.org", "https://a.example.org/", "https://a.example.org/status", "https://a.example.org/status.json"] {
            assert_eq!(address(u), "https://a.example.org/status.json");
        }
    }

    // tests: list estates
    #[test]
    fn only_a_page_says_that_an_estate_runs() {
        let x = e("berlin", "https://a.example.org");
        assert_eq!(judged(&x, &got(200, &page("outage"))).state, "outage");
        for (h, why) in [(got(200, "<html>sign in</html>"), "no status page"), (got(200, &page("fine")), "no status page"), (got(404, ""), "is off"), (got(502, ""), "HTTP 502"), (exec::Http { error: Some("refused".into()), ..Default::default() }, "no answer: refused")] {
            let r = judged(&x, &h);
            assert_eq!(r.state, NOT_KNOWN);
            assert!(r.why.contains(why), "{}", r.why);
        }
    }

    // tests: list estates
    #[test]
    fn all_are_asked_and_one_that_is_silent_hides_no_other() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let here = format!("http://{}", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0u8; 2048]);
            let b = page("degraded");
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{b}", b.len()).as_bytes()).unwrap();
        });
        let mut locked = e("locked", &here);
        locked.env_file = "config/none.env".into();
        locked.token_var = "T".into();
        let all = [e("dead", &format!("http://{}", crate::testnet::dead_port())), locked, e("here", &here)];
        let rows = ask(&all, Path::new("/nowhere"), Duration::from_secs(5));
        t.join().unwrap();
        assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.state.as_str())).collect::<Vec<_>>(), [("dead", NOT_KNOWN), ("locked", NOT_KNOWN), ("here", "degraded")]);
        assert!(rows[1].why.contains("T not set"), "{}", rows[1].why);
        assert_eq!(worst(&rows), Status::Warn);
        assert_eq!(worst(&[]), Status::Pass);
        let text = text(&rows);
        assert!(text.contains("here    degraded   Backup degraded") && text.starts_with("ESTATE  STATE"), "{text}");
    }
}
