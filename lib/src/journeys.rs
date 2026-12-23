//! DECLARED JOURNEYS — synthetic multi-step checks beyond the login
//! journey (crate::journey): an estate declares a walk of HTTP steps
//! (`journeys.list` in `hlth.yaml`), each with its method, its URL (absolute
//! or relative to the page before), an optional form, the text the answer
//! must contain, the code expected and a time per hop. The walk shares one
//! cookie jar (fndn-http's session: a login's cookie leads on), follows
//! redirects, and is made in the agent — no child process, no file.
//!
//! The verdict names the step: the first step that does not answer, answers
//! another code, or lacks its text = fail; a hop slower than its own limit
//! = warn; the whole walk longer than its limit = fail. The check's value
//! is the walk's time; its detail one line per step (code, ms).
//!
//! A SECRET: `secret_file` (relative to $AO_HOME, read for the walk only)
//! replaces `{secret}` in a form value. A journey that carries one goes
//! over https, or http to a loopback address — never in the clear; one
//! without a secret may read plain http anywhere (a status page on the
//! node network). Never in argv, a check's output or its detail.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fndn_http::{Method, Request, Schemes, Session, TlsOpts, Transport, Url};
use serde::{Deserialize, Serialize};

use crate::check::Check;
use crate::status::Status;

/// ONE DECLARED JOURNEY.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journey {
    /// the check's name (its key `journey:<name>`)
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub steps: Vec<Step>,
    /// the whole walk's limit in seconds (default 30)
    #[serde(default)]
    pub limit_s: Option<u64>,
    /// the file holding the secret `{secret}` stands for (relative to $AO_HOME, 0600)
    #[serde(default)]
    pub secret_file: String,
    /// the CA file of the sites' certificates (default: the system's)
    #[serde(default)]
    pub ca_file: String,
}

/// ONE STEP of a journey.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// how the step is named in the verdict (default `step <n>`)
    #[serde(default)]
    pub name: String,
    /// GET (default), POST, HEAD
    #[serde(default)]
    pub method: String,
    /// absolute, or relative to the page of the step before
    pub url: String,
    /// a form posted (POST): `name: value`; `{secret}` in a value = the journey's secret
    #[serde(default)]
    pub form: std::collections::BTreeMap<String, String>,
    /// text the answer must contain
    #[serde(default)]
    pub expect: String,
    /// the code expected (default: any 2xx)
    #[serde(default)]
    pub status: Option<u16>,
    /// this hop's limit in milliseconds: slower = warn
    #[serde(default)]
    pub limit_ms: Option<u64>,
}

fn yes() -> bool {
    true
}

impl Journey {
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.contains(char::is_whitespace) {
            return Err("a journey needs a name without blanks".into());
        }
        if self.steps.is_empty() {
            return Err(format!("journey {}: no steps", self.name));
        }
        if !self.steps[0].url.starts_with("http://") && !self.steps[0].url.starts_with("https://") {
            return Err(format!("journey {}: the first step needs an absolute URL (http:// or https://)", self.name));
        }
        for (i, s) in self.steps.iter().enumerate() {
            if !matches!(s.method.to_ascii_uppercase().as_str(), "" | "GET" | "POST" | "HEAD") {
                return Err(format!("journey {} step {}: method `{}` is none of GET, POST, HEAD", self.name, i + 1, s.method));
            }
            if !s.form.is_empty() && !s.method.eq_ignore_ascii_case("POST") {
                return Err(format!("journey {} step {}: a form is posted (method POST)", self.name, i + 1));
            }
        }
        if self.uses_secret() && self.secret_file.trim().is_empty() {
            return Err(format!("journey {}: `{{secret}}` in a form without a secret_file", self.name));
        }
        Ok(())
    }

    fn uses_secret(&self) -> bool {
        self.steps.iter().any(|s| s.form.values().any(|v| v.contains("{secret}")))
    }
}

/// What one step saw.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub name: String,
    pub code: Option<u16>,
    pub millis: u128,
    /// the effective URL as a check may show it
    pub url: String,
    pub body: String,
    pub error: Option<String>,
}

/// The verdict over the steps seen (pure; tested): the first broken step
/// fails the walk; a slow hop warns; a slow walk fails.
pub fn verdict(j: &Journey, seen: &[Seen], elapsed: Duration) -> (Status, String) {
    let limit = Duration::from_secs(j.limit_s.unwrap_or(30).max(1));
    let mut slow = Vec::new();
    for (step, s) in j.steps.iter().zip(seen) {
        let Some(code) = s.code else {
            return (Status::Fail, format!("{}: no answer at {} — {}", s.name, if s.url.is_empty() { &step.url } else { &s.url }, s.error.as_deref().unwrap_or("")));
        };
        let ok = match step.status {
            Some(want) => code == want,
            None => (200..300).contains(&code),
        };
        if !ok {
            let want = step.status.map(|w| w.to_string()).unwrap_or_else(|| "2xx".into());
            return (Status::Fail, format!("{}: HTTP {code} at {} (expected {want})", s.name, s.url));
        }
        if !step.expect.is_empty() && !s.body.contains(&step.expect) {
            return (Status::Fail, format!("{}: the answer at {} lacks `{}`", s.name, s.url, step.expect));
        }
        if let Some(l) = step.limit_ms.filter(|l| s.millis > *l as u128) {
            slow.push(format!("{} {} ms (limit {l} ms)", s.name, s.millis));
        }
    }
    if seen.len() < j.steps.len() {
        return (Status::Fail, format!("the walk stopped after {} of {} steps", seen.len(), j.steps.len()));
    }
    if elapsed > limit {
        return (Status::Fail, format!("the walk took {:.1} s (limit {} s)", elapsed.as_secs_f64(), limit.as_secs()));
    }
    if !slow.is_empty() {
        return (Status::Warn, format!("{} steps in {:.1} s; slow: {}", seen.len(), elapsed.as_secs_f64(), slow.join(", ")));
    }
    (Status::Pass, format!("{} steps in {:.1} s", seen.len(), elapsed.as_secs_f64()))
}

/// Walk it (the process's HTTP client).
pub fn walk(j: &Journey, home: &Path) -> Check {
    walk_over(fndn_http::Http::blocking(), j, home)
}

/// Walk it over a transport (a test's).
pub fn walk_over(transport: &dyn Transport, j: &Journey, home: &Path) -> Check {
    let name = j.name.clone();
    let first = j.steps.first().map(|s| s.url.clone()).unwrap_or_default();
    let mk = |s: Status, o: String| Check::new("journey", &name, s, "journey", &first).output(o);
    let secret = if j.uses_secret() {
        let p: PathBuf = home.join(&j.secret_file);
        match std::fs::read_to_string(&p) {
            Ok(s) => Some(s.trim_end_matches(['\n', '\r']).to_string()),
            Err(e) => return mk(Status::Fail, format!("the secret file $AO_HOME/{} is not readable: {}", j.secret_file, e.kind())),
        }
    } else {
        None
    };
    let limit = Duration::from_secs(j.limit_s.unwrap_or(30).max(1));
    let session = Session::new(transport);
    let start = Instant::now();
    let mut seen: Vec<Seen> = Vec::new();
    let mut page: Option<Url> = None;
    for (i, step) in j.steps.iter().enumerate() {
        let sname = if step.name.is_empty() { format!("step {}", i + 1) } else { step.name.clone() };
        let url = page.as_ref().and_then(|p| p.join(&step.url).ok()).map(|u| u.to_string()).unwrap_or_else(|| step.url.clone());
        let method = match step.method.to_ascii_uppercase().as_str() {
            "POST" => Method::Post,
            "HEAD" => Method::Head,
            _ => Method::Get,
        };
        let req = Request::new(method, &url).map(|r| {
            let mut r = r.header("User-Agent", crate::journey::USER_AGENT).timeout(limit).max_response(crate::journey::MAX_PAGE);
            if !step.form.is_empty() {
                let pairs: Vec<(String, String)> = step.form.iter().map(|(k, v)| (k.clone(), match &secret {
                    Some(s) => v.replace("{secret}", s),
                    None => v.clone(),
                })).collect();
                r = r.form(&pairs);
            }
            if !j.ca_file.is_empty() {
                r = r.tls(TlsOpts { ca_file: Some(PathBuf::from(&j.ca_file)), ..TlsOpts::default() });
            }
            if secret.is_none() {
                r = r.schemes(Schemes::Any);
            }
            r
        });
        let t0 = Instant::now();
        let got = req.and_then(|r| session.send(r));
        let millis = t0.elapsed().as_millis();
        match got {
            Ok(w) => {
                seen.push(Seen { name: sname, code: Some(w.response.status), millis, url: w.shown_url(), body: w.response.text(), error: None });
                page = Some(w.url);
            }
            Err(e) => {
                seen.push(Seen { name: sname, code: None, millis, url: String::new(), body: String::new(), error: Some(e.to_string()) });
                break;
            }
        }
        let last = seen.last().expect("pushed");
        let ok_code = match step.status {
            Some(w) => last.code == Some(w),
            None => last.code.is_some_and(|c| (200..300).contains(&c)),
        };
        if !ok_code || (!step.expect.is_empty() && !last.body.contains(&step.expect)) {
            break;
        }
    }
    let elapsed = start.elapsed();
    let (s, out) = verdict(j, &seen, elapsed);
    let detail: Vec<String> = seen.iter().map(|x| format!("{} {} {} ms {}", x.name, x.code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()), x.millis, x.url)).collect();
    let mut c = mk(s, out).value(((elapsed.as_millis() as u64) as f64) / 1000.0, "s").detail(detail.join("\n"));
    if let Some(sec) = &secret {
        // never the secret in what the check says
        c.output = c.output.replace(sec.as_str(), "***");
        c.detail = c.detail.replace(sec.as_str(), "***");
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(yaml: &str) -> Journey {
        let j: Journey = serde_yaml::from_str(yaml).unwrap();
        j.check().unwrap();
        j
    }

    #[test]
    fn declarations_are_checked() {
        assert!(j("{name: shop, steps: [{url: 'https://a/'}]}").enabled);
        let bad = |y: &str| serde_yaml::from_str::<Journey>(y).unwrap().check().unwrap_err();
        assert!(bad("{name: '', steps: [{url: 'https://a/'}]}").contains("name"));
        assert!(bad("{name: x, steps: []}").contains("no steps"));
        assert!(bad("{name: x, steps: [{url: '/rel'}]}").contains("absolute URL"));
        assert!(bad("{name: x, steps: [{url: 'https://a/', method: DELETE}]}").contains("DELETE"));
        assert!(bad("{name: x, steps: [{url: 'https://a/', form: {a: b}}]}").contains("POST"));
        assert!(bad("{name: x, steps: [{url: 'https://a/', method: POST, form: {p: '{secret}'}}]}").contains("secret_file"));
    }

    #[test]
    fn the_walk_names_the_step() {
        let jj = j("{name: shop, steps: [{name: home, url: 'https://a/', expect: Welcome}, {name: cart, url: /cart, status: 200, limit_ms: 1}]}");
        let s = |n: &str, code: Option<u16>, body: &str, ms: u128| Seen { name: n.into(), code, millis: ms, url: format!("https://a/{n}"), body: body.into(), error: None };
        assert_eq!(verdict(&jj, &[s("home", Some(200), "Welcome", 5), s("cart", Some(200), "", 0)], Duration::from_secs(1)).0, Status::Pass);
        // negatives, one per kind
        let (st, o) = verdict(&jj, &[s("home", Some(200), "Hello", 5)], Duration::from_secs(1));
        assert!(st == Status::Fail && o.contains("home: the answer") && o.contains("lacks `Welcome`"), "{o}");
        let (st, o) = verdict(&jj, &[s("home", Some(200), "Welcome", 5), s("cart", Some(302), "", 0)], Duration::from_secs(1));
        assert!(st == Status::Fail && o.contains("cart: HTTP 302") && o.contains("expected 200"), "{o}");
        let (st, o) = verdict(&jj, &[s("home", Some(200), "Welcome", 5), s("cart", Some(200), "", 9)], Duration::from_secs(1));
        assert!(st == Status::Warn && o.contains("slow: cart 9 ms (limit 1 ms)"), "{o}");
        let (st, o) = verdict(&jj, &[s("home", Some(200), "Welcome", 5), s("cart", Some(200), "", 0)], Duration::from_secs(40));
        assert!(st == Status::Fail && o.contains("limit 30 s"), "{o}");
        let none = Seen { error: Some("connection refused".into()), code: None, ..s("home", None, "", 0) };
        assert!(verdict(&jj, &[none], Duration::ZERO).1.contains("home: no answer"));
    }

    #[test]
    fn a_walk_over_a_session() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("config/hlth")).unwrap();
        std::fs::write(d.path().join("config/hlth/shop.secret"), "pa55&w\n").unwrap();
        let jj = j("{name: shop, secret_file: config/hlth/shop.secret, steps: [{name: home, url: 'https://shop.lan/', expect: Welcome}, {name: login, method: POST, url: /login, form: {user: probe, pass: '{secret}'}}, {name: orders, url: /orders, expect: Orders}]}");
        let m = fndn_http::Mock::new();
        m.answer(200, "<h1>Welcome</h1>");
        m.answer_with(302, &[("Location", "/orders"), ("Set-Cookie", "sid=s1; Path=/; Secure")], "");
        m.answer(200, "<h1>Orders</h1>");
        m.answer(200, "<h1>Orders</h1>");
        let c = walk_over(&m, &jj, d.path());
        assert_eq!(c.status, Status::Pass, "{}", c.output);
        assert_eq!(c.key(), "journey:shop");
        let seen = m.seen();
        assert_eq!(seen[1].method, fndn_http::Method::Post);
        assert_eq!(seen[1].url, "https://shop.lan/login", "relative to the page before");
        assert_eq!(seen[1].body, b"pass=pa55%26w&user=probe");
        assert_eq!(seen.last().unwrap().header("cookie"), Some("sid=s1"), "one jar for the walk");
        assert!(!c.output.contains("pa55") && !c.detail.contains("pa55"));
        assert_eq!(c.detail.lines().count(), 3, "{}", c.detail);
        // negative: a secret is not sent in the clear to a remote host
        let clear = j("{name: x, secret_file: config/hlth/shop.secret, steps: [{url: 'http://shop.lan/', method: POST, form: {p: '{secret}'}}]}");
        let m = fndn_http::Mock::new();
        let c = walk_over(&m, &clear, d.path());
        assert_eq!(c.status, Status::Fail, "{}", c.output);
        assert!(m.seen().is_empty(), "nothing asked");
        // negative: no secret file, no walk
        let gone = j("{name: x, secret_file: config/hlth/none, steps: [{url: 'https://shop.lan/', method: POST, form: {p: '{secret}'}}]}");
        let m = fndn_http::Mock::new();
        assert!(walk_over(&m, &gone, d.path()).output.contains("not readable"));
        assert!(m.seen().is_empty());
    }
}
