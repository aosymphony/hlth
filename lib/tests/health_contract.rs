//! THE HEALTH CONTRACT OF THE AGENT (ao-fndn docs/health-contract.md): the
//! agent's server is started on a loopback port and asked the three
//! endpoints — live and ready from its fndn_health registry (and failing,
//! 503, when the loop stopped or no pass completed), `/health` the node's
//! answer in the health family's model, the further paths beside them.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use fndn_health::checks::http_get;
use hlth_lib::agent::{serve_http, State};
use hlth_lib::check::Check;
use hlth_lib::config::{Cost, Thresholds};
use hlth_lib::status::Status;

fn served(st: State) -> (String, Arc<Mutex<State>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let state = Arc::new(Mutex::new(st));
    let s = state.clone();
    std::thread::spawn(move || serve_http(l, s, Thresholds::default(), "1.2.3".into()));
    (base, state)
}

fn get(base: &str, path: &str) -> (u16, serde_json::Value) {
    let a = http_get(&format!("{base}{path}"), Duration::from_secs(10)).unwrap();
    (a.code, serde_json::from_str(&a.body).unwrap_or_else(|e| panic!("{path}: no JSON ({e}): {}", a.body)))
}

#[test]
fn the_agent_answers_the_three_endpoints() {
    let (base, state) = served(State { node: "n1".into(), ..Default::default() });
    // warming up: live, not ready
    let (code, live) = get(&base, "/health/live");
    assert_eq!((code, live["status"].as_str(), live["serviceId"].as_str(), live["releaseId"].as_str()), (200, Some("pass"), Some("hlth@n1"), Some("1.2.3")), "{live}");
    assert_eq!(live["checks"]["probe-loop:tick"][0]["probe"], "process", "{live}");
    let (code, ready) = get(&base, "/health/ready");
    assert_eq!((code, ready["status"].as_str()), (503, Some("fail")), "{ready}");
    assert!(ready["output"].as_str().unwrap().contains("warming up"), "{ready}");
    // the first pass is done
    {
        let mut st = state.lock().unwrap();
        st.tick = Some(Utc::now());
        st.last_run.insert(Cost::Cheap, Utc::now());
        st.checks.insert("svc:up".into(), (Cost::Cheap, Check::new("svc", "up", Status::Pass, "port", "127.0.0.1:1")));
    }
    let (code, ready) = get(&base, "/health/ready");
    assert_eq!((code, ready["status"].as_str()), (200, Some("pass")), "{ready}");
    assert_eq!(ready["checks"]["probe-loop:firstPass"][0]["status"], "pass", "{ready}");
    // the node's answer stays the health family's (the peers read it)
    let (code, full) = get(&base, "/health");
    assert_eq!((code, full["serviceId"].as_str()), (200, Some("hlth@n1")), "{full}");
    assert_eq!(full["checks"]["svc:up"][0]["status"], "pass", "{full}");
    assert!(full["checks"].get("probe-loop:tick").is_none(), "the node's answer holds the node's checks: {full}");
    let (code, merged) = get(&base, "/health/merged");
    assert_eq!((code, merged["serviceId"].as_str()), (200, Some("hlth@estate")), "{merged}");
    assert_eq!(get(&base, "/healthz").0, 200);
    assert_eq!(get(&base, "/health/check?key=svc:up").0, 200);
    assert_eq!(get(&base, "/nope").0, 404);
}

#[test]
fn a_stopped_loop_is_not_live_and_a_failing_check_fails_the_node_s_answer() {
    let mut st = State { node: "n1".into(), tick: Some(Utc::now() - chrono::Duration::seconds(100_000)), ..Default::default() };
    st.last_run.insert(Cost::Cheap, Utc::now() - chrono::Duration::seconds(100_000));
    st.checks.insert("node:disk:/".into(), (Cost::Cheap, Check::new("node", "disk:/", Status::Fail, "disk", "/").output("5 % free")));
    let (base, _state) = served(st);
    let (code, live) = get(&base, "/health/live");
    assert_eq!((code, live["status"].as_str()), (503, Some("fail")), "{live}");
    assert!(live["output"].as_str().unwrap().contains("has not ticked"), "{live}");
    assert_eq!(get(&base, "/healthz").0, 503, "/healthz is /health/live");
    let (code, full) = get(&base, "/health");
    assert_eq!((code, full["status"].as_str()), (503, Some("fail")), "{full}");
}
