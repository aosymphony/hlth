//! THE LOGIN JOURNEY — a synthetic end-to-end check: the probe account logs
//! in through the public entry (HAProxy → Pomerium → Keycloak) and opens
//! the GUI, the way a person does, from outside the components. It fails
//! when any hop refuses or the whole walk takes longer than its limit
//! (10 s), and names the hop. Off by default (`journeys.login.enabled`).
//!
//! The password is read from its file for the POST only and handed to curl
//! on stdin (never argv, never a check's output); the cookie jar lives in a
//! private temporary directory removed afterwards. Read-only towards the
//! estate: a login and a GET — no object is written.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::check::Check;
use crate::config::LoginJourney;
use crate::exec;
use crate::status::Status;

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

/// curl's `-w` trailer: `\n<code> <effective url>`.
pub fn split_trailer(out: &str) -> (String, Option<u16>, String) {
    let (body, trailer) = out.rsplit_once('\n').unwrap_or(("", out));
    let mut w = trailer.splitn(2, ' ');
    let code = w.next().and_then(|c| c.trim().parse().ok()).filter(|c: &u16| *c != 0);
    (body.to_string(), code, w.next().unwrap_or("").trim().to_string())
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

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Walk it.
pub fn login(j: &LoginJourney, home: &Path) -> Check {
    let limit = Duration::from_secs(j.limit_s.unwrap_or(10));
    let pw_path: PathBuf = home.join(if j.password_file.is_empty() { "config/hlth/probe.password" } else { &j.password_file });
    let mk = |s: Status, o: String| Check::new("journey", "login", s, "journey", &j.url).output(o);
    let password = match std::fs::read_to_string(&pw_path) {
        Ok(p) => p.trim_end_matches(['\n', '\r']).to_string(),
        Err(e) => return mk(Status::Fail, format!("the probe account's password file $AO_HOME/{} is not readable: {}", pw_path.strip_prefix(home).unwrap_or(&pw_path).display(), e.kind())),
    };
    let dir = std::env::temp_dir().join(format!("hlth-journey-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let jar = dir.join("jar");
    let secs = limit.as_secs().max(1).to_string();
    let base = |extra: &[&str]| {
        let mut a = exec::argv(&["curl", "-sS", "-L", "--max-time", &secs, "-c", jar.to_str().unwrap_or(""), "-b", jar.to_str().unwrap_or(""), "-A", "aoex-hlth journey", "-w", "\n%{http_code} %{url_effective}"]);
        if !j.ca_file.is_empty() {
            a.extend(exec::argv(&["--cacert", &j.ca_file]));
        }
        a.extend(exec::argv(extra));
        a
    };
    let start = Instant::now();
    let o = exec::run(&base(&[&j.url]), None, limit + Duration::from_secs(2));
    let entry = split_trailer(&o.stdout);
    let after = form_action(&entry.0).map(|action| {
        let cfg = format!("data-urlencode = \"username={}\"\ndata-urlencode = \"password={}\"\ndata = \"credentialId=\"\n", esc(account(j)), esc(&password));
        let p = exec::run(&base(&["-K", "-", &action]), Some(cfg.as_bytes()), limit + Duration::from_secs(2));
        split_trailer(&p.stdout)
    });
    let elapsed = start.elapsed();
    let _ = std::fs::remove_dir_all(&dir);
    let (s, out) = verdict(j, &entry, after.as_ref(), elapsed, limit);
    let out = if entry.1.is_none() && !o.ok() { format!("{out} — {}", o.why()) } else { out };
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
    fn trailers_split() {
        assert_eq!(split_trailer("body\n200 https://x/"), ("body".into(), Some(200), "https://x/".into()));
        assert_eq!(split_trailer("\n000 "), ("".into(), None, "".into()));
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
        let c = login(&j(), d.path());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("password file"));
    }
}
