//! THE LOGIN JOURNEY — a synthetic end-to-end check: the probe account logs
//! in through the public entry (HAProxy → Pomerium → Keycloak) and opens
//! the GUI, the way a person does, from outside the components. It fails
//! when any hop refuses or the whole walk takes longer than its limit
//! (10 s), and names the hop. Off by default (`journeys.login.enabled`).
//!
//! The walk is fndn-http's (`Session`: followed redirects, the effective
//! URL, a cookie jar in memory): no child process, no file. The password is
//! read from its file for the POST only and goes to the login form's host
//! alone — never argv, never a check's output; a redirect continues as a GET
//! without it. https, or http to a loopback address (the fleet's HTTP
//! rule): a password is not sent in the clear. Read-only towards the
//! estate: a login and a GET — no object is written.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fndn_http::{Request, Session, TlsOpts, Transport, Url};

use crate::check::Check;
use crate::config::LoginJourney;
use crate::status::Status;

/// What the journey calls itself.
pub const USER_AGENT: &str = "aoex-hlth journey";
/// A page of the walk is read up to this size.
pub const MAX_PAGE: u64 = 4 << 20;

/// The Keycloak login form's action (`<form id="kc-form-login" … action="…">`),
/// HTML entities undone.
pub fn form_action(html: &str) -> Option<String> {
    let i = html.find("kc-form-login").or_else(|| html.find("<form"))?;
    let start = html[..i].rfind("<form").unwrap_or(i);
    let tag_end = start + html[start..].find('>')?;
    let tag = &html[start..tag_end];
    let a = tag.find("action=\"")? + "action=\"".len();
    let rest = &tag[a..];
    let action = &rest[..rest.find('"')?];
    Some(action.replace("&amp;", "&"))
}

fn origin(url: &str) -> String {
    let after = url.split_once("://").unwrap_or(("", url));
    format!("{}://{}", after.0, after.1.split('/').next().unwrap_or(""))
}

/// The verdict over the walk's two answers (pure; tested).
/// `entry`: the GET of the entry (the login page, after the redirects);
/// `after`: the POST of the form (the GUI, after the redirects).
pub fn verdict(j: &LoginJourney, entry: &(String, Option<u16>, String), after: Option<&(String, Option<u16>, String)>, elapsed: Duration, limit: Duration) -> (Status, String) {
    let (body, code, eff) = entry;
    let Some(code) = code else {
        return (Status::Fail, format!("the public entry {} does not answer (HAProxy)", j.url));
    };
    if *code >= 500 {
        return (Status::Fail, format!("the entry answers HTTP {code} at {eff} (HAProxy or Pomerium)"));
    }
    if form_action(body).is_none() {
        return (Status::Fail, format!("no Keycloak login form at {eff} (HTTP {code}) — Pomerium did not lead to the login"));
    }
    let Some((gbody, gcode, geff)) = after else {
        return (Status::Fail, "the login form could not be sent".into());
    };
    let Some(gcode) = gcode else {
        return (Status::Fail, "Keycloak does not answer the login".into());
    };
    if form_action(gbody).is_some() && gbody.contains("kc-form-login") {
        return (Status::Fail, format!("Keycloak refused the login of account {} (HTTP {gcode})", account(j)));
    }
    if !(200..300).contains(gcode) || origin(geff) != origin(&j.url) {
        return (Status::Fail, format!("after the login the GUI did not open: HTTP {gcode} at {geff}"));
    }
    let expect = if j.expect.is_empty() { "<title>" } else { &j.expect };
    if !gbody.contains(expect) {
        return (Status::Fail, format!("the GUI page at {geff} lacks `{expect}`"));
    }
    if elapsed > limit {
        return (Status::Fail, format!("the login took {:.1} s (limit {} s)", elapsed.as_secs_f64(), limit.as_secs()));
    }
    (Status::Pass, format!("account {} logged in through {} and opened the GUI in {:.1} s", account(j), j.url, elapsed.as_secs_f64()))
}

fn account(j: &LoginJourney) -> &str {
    if j.account.is_empty() {
        "probe"
    } else {
        &j.account
    }
}

/// One answer of the walk: what the verdict reads — (body, HTTP code, the
/// effective URL as a check may show it: secrets of its query out) —, the
/// effective URL itself, and why there is no answer.
type Answer = ((String, Option<u16>, String), Option<Url>, Option<String>);

fn ask(session: &Session<'_>, req: Result<Request, fndn_http::Error>, j: &LoginJourney, limit: Duration) -> Answer {
    let sent = req.and_then(|r| {
        let r = r.header("User-Agent", USER_AGENT).timeout(limit).max_response(MAX_PAGE);
        let r = if j.ca_file.is_empty() { r } else { r.tls(TlsOpts { ca_file: Some(PathBuf::from(&j.ca_file)), ..TlsOpts::default() }) };
        session.send(r)
    });
    match sent {
        Ok(w) => ((w.response.text(), Some(w.response.status), w.shown_url()), Some(w.url), None),
        Err(e) => ((String::new(), None, String::new()), None, Some(e.to_string())),
    }
}

/// Walk it (the process's HTTP client).
pub fn login(j: &LoginJourney, home: &Path) -> Check {
    login_over(fndn_http::Http::blocking(), j, home)
}

/// Walk it over a transport (a test's).
pub fn login_over(transport: &dyn Transport, j: &LoginJourney, home: &Path) -> Check {
    let limit = Duration::from_secs(j.limit_s.unwrap_or(10).max(1));
    let pw_path: PathBuf = home.join(if j.password_file.is_empty() { "config/hlth/probe.password" } else { &j.password_file });
    let mk = |s: Status, o: String| Check::new("journey", "login", s, "journey", &j.url).output(o);
    let password = match std::fs::read_to_string(&pw_path) {
        Ok(p) => p.trim_end_matches(['\n', '\r']).to_string(),
        Err(e) => return mk(Status::Fail, format!("the probe account's password file $AO_HOME/{} is not readable: {}", pw_path.strip_prefix(home).unwrap_or(&pw_path).display(), e.kind())),
    };
    // one jar for the walk: the login's cookies lead back into the GUI
    let session = Session::new(transport);
    let start = Instant::now();
    let (entry, page, why) = ask(&session, Request::get(&j.url), j, limit);
    let after = form_action(&entry.0).map(|action| {
        // the form's action, read against the page it stands on
        let target = page.as_ref().and_then(|p| p.join(&action).ok()).map(|u| u.to_string()).unwrap_or(action);
        let form = [("username", account(j)), ("password", password.as_str()), ("credentialId", "")];
        ask(&session, Request::post(&target).map(|r| r.form(&form)), j, limit)
    });
    let elapsed = start.elapsed();
    let (after, why_after) = match after {
        Some((a, _, w)) => (Some(a), w),
        None => (None, None),
    };
    let (s, out) = verdict(j, &entry, after.as_ref(), elapsed, limit);
    // the transport's own word where a hop gave no answer (redacted by fndn-http)
    let silent = entry.1.is_none() || after.as_ref().is_some_and(|a| a.1.is_none());
    let out = match why.or(why_after) {
        Some(w) if silent => format!("{out} — {w}"),
        _ => out,
    };
    mk(s, out).value((elapsed.as_millis() as u64) as f64 / 1000.0, "s")
}

#[cfg(test)]
mod tests {
    use super::*;

    const KC: &str = r#"<html><form id="kc-form-login" onsubmit="x" action="https://ao.lan/realms/ao/login-actions/authenticate?session_code=a&amp;execution=b" method="post"><input name="username"></form></html>"#;

    fn j() -> LoginJourney {
        LoginJourney { enabled: true, url: "https://ao.lan/".into(), ..Default::default() }
    }
    fn ans(body: &str, code: Option<u16>, eff: &str) -> (String, Option<u16>, String) {
        (body.into(), code, eff.into())
    }

    #[test]
    fn the_form_action_is_found() {
        assert_eq!(form_action(KC).unwrap(), "https://ao.lan/realms/ao/login-actions/authenticate?session_code=a&execution=b");
        assert!(form_action("<html>no form</html>").is_none());
    }

    #[test]
    fn verdicts_name_the_hop() {
        let ten = Duration::from_secs(10);
        let ok = verdict(&j(), &ans(KC, Some(200), "https://kc.lan/realms/ao/protocol/openid-connect/auth"), Some(&ans("<title>AO</title>", Some(200), "https://ao.lan/")), Duration::from_secs(2), ten);
        assert_eq!(ok.0, Status::Pass, "{}", ok.1);
        // negatives, one per hop
        assert!(verdict(&j(), &ans("", None, ""), None, Duration::ZERO, ten).1.contains("HAProxy"));
        assert!(verdict(&j(), &ans("bad gateway", Some(502), "https://ao.lan/"), None, Duration::ZERO, ten).1.contains("502"));
        assert!(verdict(&j(), &ans("<html>hi</html>", Some(200), "https://ao.lan/"), None, Duration::ZERO, ten).1.contains("Pomerium"));
        let refused = verdict(&j(), &ans(KC, Some(200), "https://kc/"), Some(&ans(KC, Some(200), "https://kc/")), Duration::ZERO, ten);
        assert_eq!(refused.0, Status::Fail);
        assert!(refused.1.contains("refused the login"));
        assert!(verdict(&j(), &ans(KC, Some(200), "https://kc/"), Some(&ans("x", Some(403), "https://ao.lan/")), Duration::ZERO, ten).1.contains("did not open"));
        assert!(verdict(&j(), &ans(KC, Some(200), "https://kc/"), Some(&ans("x", Some(200), "https://ao.lan/")), Duration::ZERO, ten).1.contains("lacks"));
        let slow = verdict(&j(), &ans(KC, Some(200), "https://kc/"), Some(&ans("<title>", Some(200), "https://ao.lan/")), Duration::from_secs(12), ten);
        assert!(slow.0 == Status::Fail && slow.1.contains("took"));
    }

    #[test]
    fn no_password_no_walk() {
        let d = tempfile::tempdir().unwrap();
        let m = fndn_http::Mock::new();
        let c = login_over(&m, &j(), d.path());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("password file"));
        assert!(m.seen().is_empty(), "nothing is asked without the password");
    }

    const PW: &str = "s3cret&p w";

    fn home() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("config/hlth")).unwrap();
        std::fs::write(d.path().join("config/hlth/probe.password"), format!("{PW}\n")).unwrap();
        d
    }

    /// The entry's answers: Pomerium's redirect to Keycloak, Keycloak's form.
    fn to_the_form(m: &fndn_http::Mock) {
        m.answer_with(302, &[("Location", "https://kc.lan/realms/ao/protocol/openid-connect/auth?client_id=gui"), ("Set-Cookie", "_csrf=c1; Path=/; Secure")], "");
        m.answer_with(200, &[("Set-Cookie", "AUTH_SESSION_ID=s1; Path=/realms/ao/; Secure; HttpOnly")], KC.replace("https://ao.lan/realms", "/realms"));
    }

    #[test]
    fn the_walk_logs_in_and_opens_the_gui() {
        let (d, m) = (home(), fndn_http::Mock::new());
        to_the_form(&m);
        m.answer_with(302, &[("Location", "https://ao.lan/oauth2/callback?code=c0de"), ("Set-Cookie", "KEYCLOAK_IDENTITY=id; Path=/realms/ao/; Secure")], "");
        m.answer_with(302, &[("Location", "/"), ("Set-Cookie", "_pomerium=tok; Path=/; Secure")], "");
        m.answer(200, "<html><title>AO</title></html>");
        let c = login_over(&m, &j(), d.path());
        assert_eq!(c.status, Status::Pass, "{}", c.output);
        assert!(c.output.contains("account probe logged in through https://ao.lan/"), "{}", c.output);
        let seen = m.seen();
        assert_eq!(seen.iter().map(|s| (s.method.as_str(), s.url.as_str())).collect::<Vec<_>>(), vec![
            ("GET", "https://ao.lan/"),
            ("GET", "https://kc.lan/realms/ao/protocol/openid-connect/auth?client_id=gui"),
            // the form's relative action, read against Keycloak's page
            ("POST", "https://kc.lan/realms/ao/login-actions/authenticate?session_code=a&execution=b"),
            ("GET", "https://ao.lan/oauth2/callback?code=c0de"),
            ("GET", "https://ao.lan/"),
        ]);
        assert_eq!(seen[2].body, b"username=probe&password=s3cret%26p+w&credentialId=", "the form, url-encoded");
        assert_eq!(seen[2].header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(seen[2].header("cookie"), Some("AUTH_SESSION_ID=s1"), "Keycloak's session cookie goes back to Keycloak");
        assert_eq!(seen[3].header("cookie"), Some("_csrf=c1"));
        assert_eq!(seen[4].header("cookie"), Some("_csrf=c1; _pomerium=tok"), "the login's cookie opens the GUI");
        assert!(seen.iter().all(|s| s.header("user-agent") == Some(USER_AGENT)));
        // the password went to the form's host, in the body, once
        let carries = |s: &fndn_http::Seen| String::from_utf8_lossy(&s.body).contains("s3cret") || s.url.contains("s3cret") || s.headers.iter().any(|(_, v)| v.contains("s3cret"));
        assert_eq!(seen.iter().filter(|s| carries(s)).map(|s| s.url.as_str()).collect::<Vec<_>>(), vec![seen[2].url.as_str()]);
        assert!(!c.output.contains("s3cret") && !format!("{c:?}").contains("s3cret"));
    }

    #[test]
    fn the_walk_names_the_hop_that_refuses() {
        let d = home();
        // the entry does not answer
        let m = fndn_http::Mock::new();
        m.fail(fndn_http::Error::Connect { method: fndn_http::Method::Get, url: "https://ao.lan/".into(), why: "connection refused".into() });
        let c = login_over(&m, &j(), d.path());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("HAProxy") && c.output.contains("connection refused"), "{}", c.output);
        assert_eq!(m.seen().len(), 1, "no form, no POST");
        // Keycloak answers the form again
        let m = fndn_http::Mock::new();
        to_the_form(&m);
        m.answer(200, KC);
        let c = login_over(&m, &j(), d.path());
        assert!(c.status == Status::Fail && c.output.contains("refused the login of account probe"), "{}", c.output);
        // Keycloak does not answer the POST
        let m = fndn_http::Mock::new();
        to_the_form(&m);
        m.fail(fndn_http::Error::Timeout { method: fndn_http::Method::Post, url: "https://kc.lan/realms/ao/login-actions/authenticate".into(), after: Duration::from_secs(10) });
        let c = login_over(&m, &j(), d.path());
        assert!(c.output.contains("Keycloak does not answer the login") && c.output.contains("no answer within 10 s"), "{}", c.output);
        // the login ends somewhere else than the GUI
        let m = fndn_http::Mock::new();
        to_the_form(&m);
        m.answer(403, "forbidden");
        let c = login_over(&m, &j(), d.path());
        assert!(c.output.contains("did not open: HTTP 403 at https://kc.lan/"), "{}", c.output);
        // a password is not sent in the clear: plain http on a remote host is refused before anything is asked
        let m = fndn_http::Mock::new();
        let c = login_over(&m, &LoginJourney { url: "http://ao.lan/".into(), ..j() }, d.path());
        assert!(c.status == Status::Fail && c.output.contains("http is refused"), "{}", c.output);
        assert!(m.seen().is_empty());
    }
}
