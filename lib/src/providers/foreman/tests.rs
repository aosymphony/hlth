//! The Foreman/Katello adapter over recorded answers (Foreman 3.x, Katello
//! 4.x): every status function positive and negative, the round, the
//! roll-up proxy → server → "orcharhino <name>" and explain's path.

use super::*;
use crate::providers::{path_of, rollup, Registry};

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-25T12:00:00Z").unwrap().with_timezone(&Utc)
}

fn inst() -> Instance {
    Instance { id: "katello/prod".into(), provider: "katello".into(), title: "orcharhino prod".into(), class: "other".into(), url: "https://sat.example.com".into(), flavour: "orcharhino".into(), source: "test".into(), ..Default::default() }
}

macro_rules! fx {
    ($side:literal, $name:literal) => {
        include_str!(concat!("../../../../specs/test/cli/fixtures/foreman/", $side, "/", $name, ".json"))
    };
}

fn recorded(negative: bool) -> Recorded {
    let mut answers = BTreeMap::new();
    macro_rules! add {
        ($($n:literal),*) => {$(
            answers.insert($n.to_string(), if negative { fx!("negative", $n) } else { fx!("positive", $n) }.to_string());
        )*};
    }
    add!("api-status", "api-ping", "pulp-api-v3-status", "rhsm-status", "tasks-paused", "tasks-running", "tasks-error", "katello-api-organizations", "katello-api-organizations-1-subscriptions", "api-smart_proxies", "katello-api-capsules-1-content-sync", "katello-api-capsules-2-content-sync");
    let mut certs = BTreeMap::new();
    certs.insert("sat.example.com:9090".to_string(), "notAfter=Nov 25 12:00:00 2027 GMT".to_string());
    certs.insert("capsule1.example.com:9090".to_string(), if negative { "notAfter=Nov 30 12:00:00 2026 GMT" } else { "notAfter=Nov 25 12:00:00 2027 GMT" }.to_string());
    let reachable = vec!["sat.example.com:9090".to_string(), "capsule1.example.com:9090".to_string()];
    Recorded { answers, reachable, certs }
}

fn http(body: &str) -> exec::Http {
    exec::Http { code: Some(200), body: body.into(), ..Default::default() }
}

fn by<'a>(cs: &'a [Check], name: &str) -> &'a Check {
    cs.iter().find(|c| c.check == name).unwrap_or_else(|| panic!("no check {name} in {:?}", cs.iter().map(|c| &c.check).collect::<Vec<_>>()))
}

#[test]
fn the_types_and_titles() {
    assert!(is_type("katello") && is_type("orcharhino") && is_type("satellite") && is_type("foreman"));
    assert!(!is_type("servicenow"));
    assert!(applies(&inst()));
    assert_eq!(product_title("orcharhino"), "orcharhino");
    assert_eq!(product_title("Satellite"), "Red Hat Satellite");
    // negative: no flavour, an unknown one
    assert_eq!(product_title(""), "Foreman");
    assert_eq!(product_title("nonesuch"), "Foreman");
    let mut other = inst();
    other.id = "servicenow/prod".into();
    other.provider = "servicenow".into();
    assert!(!applies(&other));
}

#[test]
fn request_keys() {
    assert_eq!(key_of("/api/status"), "api-status");
    assert_eq!(key_of("/pulp/api/v3/status/"), "pulp-api-v3-status");
    assert_eq!(key_of(TASKS_PAUSED), "tasks-paused");
    assert_eq!(key_of(TASKS_RUNNING), "tasks-running");
    assert_eq!(key_of(TASKS_ERROR), "tasks-error");
    assert_eq!(key_of("/katello/api/capsules/2/content/sync"), "katello-api-capsules-2-content-sync");
    assert_eq!(key_of("https://capsule1.example.com/pulp/api/v3/status/"), "capsule1.example.com-pulp-api-v3-status");
}

#[test]
fn times_read() {
    assert_eq!(time_of(&Value::from("2026-11-25 10:00:00 UTC")).unwrap().to_rfc3339(), "2026-11-25T10:00:00+00:00");
    assert!(time_of(&Value::from("2026-11-25T10:00:00.000Z")).is_some());
    assert!(time_of(&Value::from("2026-11-25 10:00:00 +0100")).is_some());
    // negatives
    assert!(time_of(&Value::from("yesterday")).is_none());
    assert!(time_of(&Value::Null).is_none());
}

#[test]
fn status_function() {
    let i = inst();
    let c = status_check(&i, &http(fx!("positive", "api-status")));
    assert_eq!(c.status, Status::Pass);
    assert!(c.output.contains("3.12.1"), "{}", c.output);
    // negatives: result not ok, a refusal, no answer, no JSON
    assert_eq!(status_check(&i, &http(fx!("negative", "api-status"))).status, Status::Fail);
    assert_eq!(status_check(&i, &exec::Http { code: Some(401), ..Default::default() }).status, Status::Fail);
    assert_eq!(status_check(&i, &exec::Http { error: Some("refused".into()), ..Default::default() }).status, Status::Fail);
    assert_eq!(status_check(&i, &http("<html>")).status, Status::Fail);
}

#[test]
fn ping_function() {
    let i = inst();
    let p = ping_checks(&i, &http(fx!("positive", "api-ping")));
    assert!(p.iter().all(|c| c.status == Status::Pass), "{p:#?}");
    for s in ["ping:database", "ping:cache", "ping:candlepin", "ping:candlepin_auth", "ping:foreman_tasks", "ping:katello_events", "ping:pulp3", "ping:pulp3_content"] {
        by(&p, s);
    }
    assert_eq!(by(&p, "ping:candlepin").value, Some(Value::from(23u64)));
    // negatives: the database inactive, pulp3 FAIL with its message, an empty service, nothing named, no answer
    let n = ping_checks(&i, &http(fx!("negative", "api-ping")));
    assert_eq!(by(&n, "ping:database").status, Status::Fail);
    let pulp = by(&n, "ping:pulp3");
    assert_eq!(pulp.status, Status::Fail);
    assert!(pulp.output.contains("Connection refused"), "{}", pulp.output);
    assert_eq!(by(&n, "ping:candlepin_auth").status, Status::Fail);
    assert_eq!(ping_word("ok"), Status::Pass);
    assert_eq!(ping_word("FAIL"), Status::Fail);
    assert_eq!(ping_word("starting"), Status::Warn);
    let empty = ping_checks(&i, &http(r#"{"katello":{"services":{"katello_agent":{}}}}"#));
    assert_eq!(by(&empty, "ping:katello_agent").status, Status::Warn);
    assert_eq!(by(&ping_checks(&i, &http("{}")), "ping").status, Status::Warn);
    assert_eq!(by(&ping_checks(&i, &exec::Http { code: Some(503), ..Default::default() }), "ping").status, Status::Warn);
}

#[test]
fn pulp_function() {
    let i = inst();
    let t = Thresholds::default();
    let p = pulp_checks(&i, "", &http(fx!("positive", "pulp-api-v3-status")), &t);
    assert!(p.iter().all(|c| c.status == Status::Pass), "{p:#?}");
    assert_eq!(by(&p, "pulp:workers").value, Some(Value::from(2u64)));
    assert_eq!(by(&p, "pulp:storage").value, Some(Value::from(55.0)));
    // negatives: no worker, no content app, database and redis gone, 4 % free
    let n = pulp_checks(&i, "", &http(fx!("negative", "pulp-api-v3-status")), &t);
    assert_eq!(by(&n, "pulp:workers").status, Status::Fail);
    assert_eq!(by(&n, "pulp:content-apps").status, Status::Fail);
    assert_eq!(by(&n, "pulp:database").status, Status::Fail);
    assert_eq!(by(&n, "pulp:redis").status, Status::Warn, "redis is optional to Pulp");
    assert_eq!(by(&n, "pulp:storage").status, Status::Fail);
    // a status without redis (not configured): no redis check; without the lists: warn
    let bare = pulp_checks(&i, "", &http(r#"{"database_connection":{"connected":true}}"#), &t);
    assert!(bare.iter().all(|c| c.check != "pulp:redis"));
    assert_eq!(by(&bare, "pulp:workers").status, Status::Warn);
    assert_eq!(by(&pulp_checks(&i, "", &exec::Http { error: Some("x".into()), ..Default::default() }, &t), "pulp").status, Status::Warn);
}

#[test]
fn candlepin_function() {
    let i = inst();
    assert_eq!(candlepin_check(&i, "/rhsm/status", &http(fx!("positive", "rhsm-status"))).status, Status::Pass);
    // negatives: SUSPEND with its reason, result false, no answer
    let n = candlepin_check(&i, "/rhsm/status", &http(fx!("negative", "rhsm-status")));
    assert_eq!(n.status, Status::Fail);
    assert!(n.output.contains("SUSPEND") && n.output.contains("QPID_CONNECTION_LOST"), "{}", n.output);
    assert_eq!(candlepin_check(&i, "/rhsm/status", &http(r#"{"result":false}"#)).status, Status::Fail);
    assert_eq!(candlepin_check(&i, "/rhsm/status", &exec::Http { code: Some(404), ..Default::default() }).status, Status::Fail);
}

#[test]
fn task_functions() {
    let i = inst();
    let t = Thresholds::default();
    assert_eq!(tasks_paused_check(&i, &http(fx!("positive", "tasks-paused")), &t).status, Status::Pass);
    assert_eq!(tasks_running_check(&i, &http(fx!("positive", "tasks-running")), &t, now()).status, Status::Pass);
    let e = tasks_error_checks(&i, &http(fx!("positive", "tasks-error")), &t, now());
    assert!(e.iter().all(|c| c.status == Status::Pass), "an error 5 days old is not in the 24 h: {e:#?}");
    // negatives: six paused = fail (five the default), one paused = warn, a publish 11 h running = warn,
    // five sync errors in 24 h = fail, one other error = warn
    let p = tasks_paused_check(&i, &http(fx!("negative", "tasks-paused")), &t);
    assert_eq!((p.status, p.value.clone()), (Status::Fail, Some(Value::from(6u64))));
    let one = r#"{"subtotal":1,"results":[{"id":"x","label":"Actions::Katello::Repository::Sync","state":"paused"}]}"#;
    assert_eq!(tasks_paused_check(&i, &http(one), &t).status, Status::Warn);
    let r = tasks_running_check(&i, &http(fx!("negative", "tasks-running")), &t, now());
    assert_eq!(r.status, Status::Warn);
    assert!(r.output.contains("ContentView::Publish") && r.output.contains("11.0 h"), "{}", r.output);
    let n = tasks_error_checks(&i, &http(fx!("negative", "tasks-error")), &t, now());
    assert_eq!(by(&n, "tasks:content-errors").status, Status::Fail);
    assert_eq!(by(&n, "tasks:content-errors").value, Some(Value::from(5u64)));
    assert_eq!(by(&n, "tasks:errors").status, Status::Warn);
    assert_eq!(by(&n, "tasks:errors").value, Some(Value::from(6u64)));
    let mut lax = t.clone();
    lax.fm_task_errors_fail = 10;
    assert_eq!(by(&tasks_error_checks(&i, &http(fx!("negative", "tasks-error")), &lax, now()), "tasks:content-errors").status, Status::Warn);
    // no answer: warn, never pass
    let none = exec::Http { code: Some(403), ..Default::default() };
    assert_eq!(tasks_paused_check(&i, &none, &t).status, Status::Warn);
    assert_eq!(tasks_running_check(&i, &none, &t, now()).status, Status::Warn);
    assert_eq!(by(&tasks_error_checks(&i, &none, &t, now()), "tasks:errors").status, Status::Warn);
}

#[test]
fn manifest_function() {
    let i = inst();
    let t = Thresholds::default();
    let c = manifest_check(&i, "ACME", "1", &http(fx!("positive", "katello-api-organizations-1-subscriptions")), &t, now());
    assert_eq!(c.status, Status::Pass, "the custom product ending 2026-12-01 is not the manifest's: {}", c.output);
    assert!(c.output.contains("2027-06-30"), "{}", c.output);
    // negatives: ending in 4 days = fail, in 20 days = warn, no manifest = warn (said), no answer = warn
    let n = manifest_check(&i, "ACME", "1", &http(fx!("negative", "katello-api-organizations-1-subscriptions")), &t, now());
    assert_eq!((n.status, n.value.clone()), (Status::Fail, Some(Value::from(4i64))));
    let warn = r#"{"results":[{"name":"RHEL","end_date":"2026-12-15 00:00:00 UTC","upstream_pool_id":"p"}]}"#;
    assert_eq!(manifest_check(&i, "ACME", "1", &http(warn), &t, now()).status, Status::Warn);
    let none = manifest_check(&i, "ACME", "1", &http(r#"{"results":[]}"#), &t, now());
    assert!(none.status == Status::Warn && none.output.contains("no manifest"), "no manifest = warn: {}", none.output);
    assert_eq!(manifest_check(&i, "ACME", "1", &exec::Http { error: Some("x".into()), ..Default::default() }, &t, now()).status, Status::Warn);
}

#[test]
fn proxy_functions() {
    let i = inst();
    let t = Thresholds::default();
    let (c, ps) = proxies_check(&i, &http(fx!("positive", "api-smart_proxies")));
    assert_eq!((c.status, ps.len()), (Status::Pass, 2));
    assert!(ps[1].content() && ps[1].features.contains(&"Dynflow".to_string()));
    assert_eq!(proxy_features_check(&i, &ps[0]).status, Status::Pass);
    assert_eq!(proxy_sync_check(&i, &ps[1], &http(fx!("positive", "katello-api-capsules-2-content-sync")), &t, now()).status, Status::Pass);
    // negatives: no features, the last sync failed, never synced, synced 5 days ago, a sync running, no list
    let bare = Proxy { id: "3".into(), name: "p3".into(), url: "https://p3:9090".into(), features: vec![] };
    assert!(!bare.content());
    assert_eq!(proxy_features_check(&i, &bare).status, Status::Warn);
    let f = proxy_sync_check(&i, &ps[1], &http(fx!("negative", "katello-api-capsules-2-content-sync")), &t, now());
    assert_eq!(f.status, Status::Fail);
    assert!(f.output.contains("capsule1.example.com") && f.output.contains("1 failed"), "{}", f.output);
    assert_eq!(proxy_sync_check(&i, &ps[1], &http(r#"{"last_sync_time":null,"active_sync_tasks":[],"last_failed_sync_tasks":[]}"#), &t, now()).status, Status::Warn);
    assert_eq!(proxy_sync_check(&i, &ps[1], &http(r#"{"last_sync_time":"2026-11-20 12:00:00 UTC","active_sync_tasks":[],"last_failed_sync_tasks":[]}"#), &t, now()).status, Status::Warn);
    assert_eq!(proxy_sync_check(&i, &ps[1], &http(r#"{"last_sync_time":"2026-11-20 12:00:00 UTC","active_sync_tasks":[{"id":"a"}],"last_failed_sync_tasks":[]}"#), &t, now()).status, Status::Pass);
    assert_eq!(proxies_check(&i, &exec::Http { code: Some(403), ..Default::default() }).0.status, Status::Warn);
    assert_eq!(proxy_of("proxy:capsule1.example.com:sync"), Some("capsule1.example.com"));
    assert_eq!(proxy_of("pulp:workers"), None);
}

#[test]
fn the_round_over_recorded_answers_both_ways() {
    let i = inst();
    let t = Thresholds::default();
    let good = checks(&i, &recorded(false), &t, now());
    let bad: Vec<&Check> = good.iter().filter(|c| c.status != Status::Pass).collect();
    assert!(bad.is_empty(), "a healthy server: {bad:#?}");
    for name in ["status", "candlepin", "tasks:paused", "manifest:ACME", "proxies", "proxy:capsule1.example.com:tls", "proxy:capsule1.example.com:sync", "proxy:sat.example.com:reach"] {
        by(&good, name);
    }
    assert!(good.iter().all(|c| c.component == COMPONENT && c.about == "katello/prod"));
    let n = checks(&i, &recorded(true), &t, now());
    for (name, want) in [("status", Status::Fail), ("ping:database", Status::Fail), ("pulp:workers", Status::Fail), ("candlepin", Status::Fail), ("tasks:paused", Status::Fail), ("tasks:long-running", Status::Warn), ("tasks:content-errors", Status::Fail), ("manifest:ACME", Status::Fail), ("proxy:capsule1.example.com:sync", Status::Fail), ("proxy:capsule1.example.com:tls", Status::Fail), ("proxy:sat.example.com:sync", Status::Pass)] {
        assert_eq!(by(&n, name).status, want, "{name}: {}", by(&n, name).output);
    }
    // an organization the connection does not name is not checked
    let mut only = inst();
    only.organizations = vec!["OTHER".into()];
    assert!(checks(&only, &recorded(false), &t, now()).iter().all(|c| !c.check.starts_with("manifest:")));
    // a proxy that cannot be reached: reach fails, no certificate is asked
    let mut r = recorded(false);
    r.reachable.retain(|h| !h.starts_with("capsule1"));
    let cs = checks(&i, &r, &t, now());
    assert_eq!(by(&cs, "proxy:capsule1.example.com:reach").status, Status::Fail);
    assert!(cs.iter().all(|c| c.check != "proxy:capsule1.example.com:tls"));
}

#[test]
fn the_rollup_carries_the_proxys_reason_up_and_explain_walks_down() {
    let i = inst();
    let t = Thresholds::default();
    let r = Registry { instances: vec![i.clone()], ..Default::default() };
    // a healthy server, one capsule's sync failed
    let mut cs = checks(&i, &recorded(false), &t, now());
    let bad = checks(&i, &recorded(true), &t, now());
    let sync = bad.iter().find(|c| c.check == "proxy:capsule1.example.com:sync").unwrap().clone();
    cs.retain(|c| c.check != sync.check);
    cs.push(sync.clone());
    let root = rollup(&r, &cs);
    assert_eq!(root.status, Status::Fail);
    assert_eq!(root.reason.as_deref(), Some(sync.key().as_str()), "the reason travels up unchanged");
    let prov = &root.children[0].children[0];
    assert_eq!((prov.level.as_str(), prov.title.as_str()), ("provider", "orcharhino prod"));
    let srv = &prov.children[0];
    assert_eq!((srv.level.as_str(), srv.status), ("server", Status::Fail));
    assert_eq!(srv.title, "server sat.example.com");
    let proxy = srv.children.iter().find(|n| n.name.ends_with("proxy:capsule1.example.com")).unwrap();
    assert_eq!((proxy.level.as_str(), proxy.status), ("proxy", Status::Fail));
    assert!(srv.children.iter().any(|n| n.name.ends_with("proxy:sat.example.com") && n.status == Status::Pass));
    // explain: provider › server › proxy › the check
    let path: Vec<&str> = path_of(&root, &sync.key()).iter().map(|n| n.level.as_str()).collect();
    assert_eq!(path, vec!["providers", "class", "provider", "server", "proxy"]);
    // a server check outranks a proxy's of the same status
    let mut both = cs.clone();
    let st = bad.iter().find(|c| c.check == "status").unwrap().clone();
    both.retain(|c| c.check != "status");
    both.push(st.clone());
    let root2 = rollup(&r, &both);
    assert_eq!(root2.reason.as_deref(), Some(st.key().as_str()));
    let path2: Vec<&str> = path_of(&root2, &st.key()).iter().map(|n| n.level.as_str()).collect();
    assert_eq!(path2, vec!["providers", "class", "provider", "server"]);
    // all well: pass, no reason
    let ok = rollup(&r, &checks(&i, &recorded(false), &t, now()));
    assert_eq!((ok.status, ok.reason.clone()), (Status::Pass, None));
}

#[test]
fn the_connection_names_the_product() {
    let c = crate::providers::Catalogue::default();
    let i = crate::providers::from_connection("katello", "prod", "url: https://sat.example.com\nflavour: orcharhino\nuser: ao-health\npassword_file: /s/pw\norganizations: [ACME]\nca_file: /etc/pki/katello.crt\n", std::path::Path::new("/x/prod.yaml"), &c).unwrap();
    assert_eq!(i.title, "orcharhino prod");
    assert_eq!(i.organizations, vec!["ACME".to_string()]);
    assert_eq!(i.ca_file, "/etc/pki/katello.crt");
    let (url, auth, user, secret) = login_call(&i).unwrap();
    assert_eq!((url.as_str(), auth.as_str(), user.as_str(), secret.as_str()), ("https://sat.example.com/api/status", "basic", "ao-health", "file:/s/pw"));
    // negatives: no flavour = Foreman; no secret = no login call (the adapter says so)
    let f = crate::providers::from_connection("katello", "lab", "url: https://f.example\n", std::path::Path::new("/x/lab.yaml"), &c).unwrap();
    assert_eq!(f.title, "Foreman lab");
    assert!(login_call(&f).is_none());
    let p = probe(&f, &Thresholds::default(), now());
    assert_eq!((p.len(), p[0].status), (1, Status::Fail));
    assert!(p[0].output.contains("no read-only credential"));
}

#[test]
fn every_field_read_names_its_source() {
    for path in ["/api/status", "/api/ping", "/pulp/api/v3/status/", "/rhsm/status", "/foreman_tasks/api/tasks", "/katello/api/organizations", "/api/smart_proxies", "/katello/api/capsules/:id/content/sync"] {
        assert!(SOURCES.iter().any(|(p, s)| *p == path && !s.is_empty()), "{path}");
    }
}

/// THE LIVE ANSWERS of a Foreman 5.0.1 + Katello 5.0.1 lab (read-only user):
/// the verdicts the lab gave.
fn live() -> Recorded {
    let mut answers = BTreeMap::new();
    macro_rules! add {
        ($($n:literal),*) => {$(
            answers.insert($n.to_string(), fx!("live", $n).to_string());
        )*};
    }
    add!("api-status", "api-ping", "pulp-api-v3-status", "rhsm-status", "tasks-paused", "tasks-running", "tasks-error", "katello-api-organizations", "katello-api-organizations-1-subscriptions", "api-smart_proxies", "katello-api-capsules-1-content-sync");
    let mut certs = BTreeMap::new();
    certs.insert("foreman.lab.aomation.internal:9090".to_string(), "notAfter=Nov 25 13:30:00 2027 GMT".to_string());
    Recorded { answers, reachable: vec!["foreman.lab.aomation.internal:9090".into()], certs }
}

#[test]
fn the_round_over_the_labs_real_answers() {
    let i = inst();
    let t = Thresholds::default();
    let now = DateTime::parse_from_rfc3339("2026-11-25T13:45:00Z").unwrap().with_timezone(&Utc);
    let cs = checks(&i, &live(), &t, now);
    let px = "proxy:foreman.lab.aomation.internal";
    for (name, want) in [
        ("status", Status::Pass), ("ping:database", Status::Pass), ("ping:cache", Status::Pass), ("ping:candlepin", Status::Pass),
        ("ping:candlepin_auth", Status::Pass), ("ping:foreman_tasks", Status::Pass), ("ping:katello_events", Status::Pass),
        ("ping:pulp3", Status::Pass), ("ping:pulp3_content", Status::Pass), ("pulp:workers", Status::Pass), ("pulp:content-apps", Status::Pass),
        ("pulp:database", Status::Pass), ("pulp:redis", Status::Pass), ("pulp:storage", Status::Pass), ("candlepin", Status::Pass),
        ("tasks:paused", Status::Pass), ("tasks:long-running", Status::Pass), ("tasks:errors", Status::Warn), ("tasks:content-errors", Status::Warn),
        ("manifest:AO_Lab", Status::Warn), ("proxies", Status::Pass),
    ] {
        assert_eq!(by(&cs, name).status, want, "{name}: {}", by(&cs, name).output);
    }
    assert!(by(&cs, "status").output.contains("5.0.1"));
    assert_eq!(by(&cs, "pulp:workers").value, Some(Value::from(8u64)));
    assert!(by(&cs, "tasks:content-errors").output.contains("Actions::Katello::Repository::Sync"));
    assert!(by(&cs, "manifest:AO_Lab").output.contains("organization AO_Lab has no manifest"), "{}", by(&cs, "manifest:AO_Lab").output);
    assert_eq!(by(&cs, "manifest:AO_Lab").probe.target, "/katello/api/organizations/1/subscriptions");
    let sync = by(&cs, &format!("{px}:sync"));
    assert_eq!(sync.status, Status::Pass, "the server's own proxy does not mirror: not applicable — {}", sync.output);
    assert!(sync.output.contains("does not mirror"));
    assert_eq!(by(&cs, &format!("{px}:features")).status, Status::Pass);
    // the roll-up: warn, decided by a server check, the proxy passes
    let r = Registry { instances: vec![i.clone()], ..Default::default() };
    let root = rollup(&r, &cs);
    assert_eq!(root.status, Status::Warn);
    let srv = &root.children[0].children[0].children[0];
    assert_eq!((srv.level.as_str(), srv.children[0].status), ("server", Status::Pass));
}

#[test]
fn a_capsule_sync_refused_for_another_reason_is_no_pass() {
    let i = inst();
    let p = Proxy { id: "1".into(), name: "c".into(), url: "https://c:9090".into(), features: vec!["Pulpcore".into()] };
    let h = exec::Http { code: Some(500), body: r#"{"message":"undefined method"}"#.into(), ..Default::default() };
    assert_eq!(proxy_sync_check(&i, &p, &h, &Thresholds::default(), now()).status, Status::Warn);
    assert!(not_a_mirror(fx!("live", "katello-api-capsules-1-content-sync")));
}
