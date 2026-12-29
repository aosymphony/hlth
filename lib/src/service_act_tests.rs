//! (every program is a stand-in in the test's own folder: no service of this host is asked or touched)
use super::*;
use crate::service_groups::{catalogue, Together};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;

fn h(name: &str) -> Here {
    Here { name: name.into(), together: Together::Active, units: 1, running: 1, state: "active (running)".into(), enabled: true, since: String::new(), of: String::new(), leads: None, addresses: BTreeMap::new(), helper: false, by_hand: None, started: None, ids: vec![format!("{name}.service")] }
}
fn node(n: &str, groups: Vec<Here>) -> (String, Result<NodeAnswer, String>) {
    (n.into(), Ok(NodeAnswer { node: n.into(), time: String::new(), format: crate::service_groups::FORMAT, now: true, groups }))
}
fn hand() -> ByHand {
    ByHand { act: "stop".into(), by: "anna".into(), at: "2026-01-01T00:00:00Z".into(), reason: "a new disk".into() }
}
fn why(service: &str, asked: &[(String, Result<NodeAnswer, String>)], healthy: Option<Status>, votes: Votes) -> Option<String> {
    let cat = catalogue().unwrap();
    let asked: Asked = asked.iter().cloned().collect();
    let groups: Vec<Here> = asked.values().flatten().flat_map(|a| a.groups.clone()).collect();
    refusal(&Facts { entry: &entry(&cat, &groups, service).unwrap(), me: "n1", asked: &asked, healthy, votes })
}

#[test]
fn a_majority_must_be_left_and_not_known_is_no() {
    let (up, down) = (|n: &str| node(n, vec![h("keycloak")]), |n: &str| node(n, vec![Here { running: 0, ..h("keycloak") }]));
    assert_eq!(why("keycloak", &[up("n1"), up("n2"), up("n3")], None, Votes::Keeps), None);
    let says = |l: &[(String, Result<NodeAnswer, String>)]| why("keycloak", l, None, Votes::Keeps).unwrap_or_default();
    assert!(says(&[up("n1"), up("n2"), down("n3")]).starts_with("1 of 3 nodes would be left"));
    assert!(says(&[up("n1"), up("n2")]).starts_with("1 of 2"));
    assert!(says(&[up("n1")]).starts_with("0 of 1"));
    // silent, or an answer of its last pass (an older agent)
    assert!(says(&[up("n1"), up("n2"), ("n3".into(), Err("silent".into()))]).contains("not known: n3"));
    let mut old = up("n3");
    old.1.as_mut().unwrap().now = false;
    assert!(says(&[up("n1"), up("n2"), old]).contains("not known: n3"));
    // somebody takes it down on n3 at this moment
    assert!(says(&[up("n1"), up("n2"), node("n3", vec![Here { by_hand: Some(hand()), ..h("keycloak") }])]).starts_with("1 of 3"));
    // a node that does not have it is no member; one where it is down already may record its stop
    assert_eq!(why("keycloak", &[up("n1"), up("n2"), up("n3"), node("n4", vec![])], None, Votes::Keeps), None);
    assert_eq!(why("keycloak", &[down("n1"), up("n2"), down("n3")], None, Votes::Keeps), None);
}

#[test]
fn the_last_one_the_health_of_ceph_the_vote_and_the_monitor_have_their_say() {
    let three = |s: &str| ["n1", "n2", "n3"].map(|n| node(n, vec![h(s)])).to_vec();
    assert_eq!(why("pomerium", &[node("n1", vec![h("pomerium")]), node("n2", vec![h("pomerium")])], None, Votes::Keeps), None);
    assert!(why("pomerium", &[node("n1", vec![h("pomerium")]), node("n2", vec![])], None, Votes::Keeps).unwrap().contains("nobody would serve"));
    assert_eq!(why("wikijs", &[node("n1", vec![h("wikijs")])], None, Votes::Keeps), None, "nothing is asked of it");
    for (healthy, w) in [(None, "is not known"), (Some(Status::Warn), "not healthy now"), (Some(Status::Fail), "not healthy now")] {
        assert!(why("ceph-osd", &three("ceph-osd"), healthy, Votes::Keeps).unwrap().contains(w));
    }
    assert_eq!(why("ceph-osd", &three("ceph-osd"), Some(Status::Pass), Votes::Keeps), None);
    assert!(why("openbao", &three("openbao"), None, Votes::Loses("2 of 3".into())).unwrap().contains("lose the majority: 2 of 3"));
    assert!(why("openbao", &three("openbao"), None, Votes::NotKnown("sealed".into())).unwrap().contains("nobody can say"));
    // a primary, and nobody who decides a takeover
    let pg = |mon: bool| vec![node("n1", vec![Here { leads: Some(true), helper: mon, ..h("aopg2") }]), node("n2", vec![Here { leads: Some(false), ..h("aopg2") }])];
    assert!(why("aopg2", &pg(false), None, Votes::Keeps).unwrap().contains("nobody could take over"));
    assert_eq!(why("aopg2", &pg(true), None, Votes::Keeps), None);
}

#[test]
fn every_node_at_once_only_where_nothing_must_go_on() {
    let cat = catalogue().unwrap();
    let e = |n: &str| cat.iter().find(|e| e.name == n).unwrap();
    assert_eq!(["wikijs", "mail"].map(|n| refusal_all(e(n), Act::Stop)), [None, None]);
    for n in ["keycloak", "openbao", "ceph", "pomerium", "guip", "pgha-*"] {
        assert!(refusal_all(e(n), Act::Stop).is_some(), "{n}");
        assert_eq!(refusal_all(e(n), Act::Start), None);
    }
    assert!(refusal_all(e("keycloak"), Act::Restart).is_some() && refusal_all(e("pomerium"), Act::Restart).is_none());
}

/// A node with units of its own: a folder per unit's state, a log of what was done.
struct Lab(tempfile::TempDir, String);
impl Lab {
    fn new(units: &[&str], own_line: bool) -> Lab {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().display().to_string();
        for x in ["bin", "state", "data", "etc"] {
            std::fs::create_dir_all(d.path().join(x)).unwrap();
        }
        for u in units {
            std::fs::write(d.path().join("state").join(u), "active 1").unwrap();
        }
        let line = if own_line { format!("ConditionPathExists=!{t}/data/moni/stopped/%n+%H") } else { "Description=x".into() };
        // (systemd's own rule: a start finds the door closed while the mark is there and the unit asks for it)
        let l = Lab(d, t.clone());
        l.program("systemctl", &format!(
            r#"a=$1; shift; args=(); for x in "$@"; do case $x in --|-p|--no-block|ActiveState*|RequiredBy*|KillMode|ControlGroup|--value|--kill-whom=all|-s) ;; *) args+=("$x");; esac; done
all="$* "; S={t}/state
case $a in
show) for u in "${{args[@]}}"; do read -r s i < $S/$u; if [[ $all == *KillMode* ]]; then cat {t}/killmode; elif [[ $all == *ControlGroup* ]]; then echo; elif [[ $all == *RequiredBy* ]]; then cat {t}/along-$u 2>/dev/null; echo; else printf 'ActiveState=%s\nInvocationID=%s\n\n' "$s" "$i"; fi; done;;
cat) echo '[Unit]'; echo '{line}'; cat {t}/etc/${{args[0]}}.d/*.conf 2>/dev/null;;
*) echo "$a ${{args[*]}}" >> {t}/log; for u in "${{args[@]}}"; do read -r s i < $S/$u
 case $a in kill) grep -q "${{args[0]}}" {t}/ends && : > {t}/groups/system.slice/ao-wfen.service/sub/cgroup.procs;; stop) [ -e {t}/stuck ] || echo "inactive $i" > $S/$u;; start|restart) m={t}/data/moni/stopped/$u+$(cat /proc/sys/kernel/hostname)
  [ -e "$m" ] || echo "$([ -e {t}/broken ] && echo failed || echo active) $((i+1))" > $S/$u;; esac; done;;
esac; exit 0"#
        ));
        l.program("aoex", "echo '{\"answer\":\"yes\",\"reason\":\"\"}'");
        l
    }
    fn program(&self, name: &str, text: &str) {
        let p = self.0.path().join("bin").join(name);
        std::fs::write(&p, format!("#!/bin/bash\n{text}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn place(&self) -> Place {
        let at = |x: &str| self.0.path().join(x);
        Place { data: at("data"), etc: at("etc"), systemctl: at("bin/systemctl").display().to_string(), sudo: vec![], aoex: at("bin/aoex").display().to_string(), groups: at("groups"), vouched: false, pause: Duration::from_millis(5) }
    }
    fn state(&self, unit: &str) -> String {
        std::fs::read_to_string(self.0.path().join("state").join(unit)).unwrap().split(' ').next().unwrap().trim().into()
    }
    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(format!("{}/log", self.1)).unwrap_or_default().lines().map(String::from).collect()
    }
    fn mark(&self, unit: &str) -> PathBuf {
        mark_of(&self.0.path().join("data"), unit, &host())
    }
    /// what the agent would say: the unit's state, the record
    fn here(&self, service: &str, units: &[&str]) -> Vec<Here> {
        let up = units.iter().filter(|u| self.state(u) == "active").count();
        let mut g = vec![Here { units: units.len(), running: up, ids: units.iter().map(|u| u.to_string()).collect(), ..h(service) }];
        note(&self.0.path().join("data"), &mut g, Utc::now());
        g
    }
    fn go(&self, act: Act, service: &str, units: &[&str], others: &dyn Fn() -> Asked, more: impl Fn(&mut Ask)) -> Done {
        let mut a = Ask { act, service: service.into(), by: "anna".into(), person: None, reason: "a new disk".into(), warned: false, dry: false, runs: Runs::Keep, wait: Duration::from_millis(200) };
        more(&mut a);
        run(&catalogue().unwrap(), &self.place(), &World { me: "n1", here: &|| Ok(self.here(service, units)), others, health: &|_| None }, &a)
    }
}

const W: [&str; 1] = ["wikijs-node.service"];

#[test]
fn a_stop_lasts_until_somebody_starts_it() {
    let l = Lab::new(&W, false);
    let d = l.go(Act::Stop, "wikijs", &W, &Asked::new, |_| ());
    assert_eq!((d.result.as_str(), l.state(W[0]).as_str()), ("done", "inactive"), "{d:?}");
    assert_eq!(d.means, alone(Act::Stop), "no other node has it");
    // who, when and why: read by the agent, and by moni, which knows the mark
    let by = l.here("wikijs", &W)[0].by_hand.clone().unwrap();
    assert_eq!((by.act.as_str(), by.by.as_str(), by.reason.as_str()), ("stop", "anna", "a new disk"));
    assert_eq!(by.words(), "stopped by anna: a new disk");
    assert_eq!(marked(&l.place().data), W);
    // the unit did not ask for the mark: it does now, so a start by anybody else finds the door closed
    let add = std::fs::read_to_string(l.place().addition(W[0])).unwrap();
    assert!(add.contains(&format!("\nConditionPathExists=!{}/data/moni/stopped/%n+%H\n", l.1)), "{add}");
    l.place().ctl(&["start"], &W.map(String::from)).unwrap();
    assert_eq!(l.state(W[0]), "inactive");
    let d = l.go(Act::Start, "wikijs", &W, &Asked::new, |a| a.reason.clear());
    assert_eq!((d.result.as_str(), l.state(W[0]).as_str()), ("done", "active"), "{d:?}");
    assert!(!l.mark(W[0]).exists() && !l.place().addition(W[0]).exists());
    assert_eq!(l.log(), ["daemon-reload ", &format!("stop {}", W[0]), &format!("start {}", W[0]), "daemon-reload ", &format!("reset-failed {}", W[0]), &format!("start {}", W[0])]);
}

#[test]
fn an_engine_asks_for_the_mark_itself_and_gets_no_addition() {
    let l = Lab::new(&["ao-wlen.service"], true);
    assert_eq!(l.go(Act::Stop, "wlen", &["ao-wlen.service"], &Asked::new, |_| ()).result, "done");
    assert!(l.mark("ao-wlen.service").exists() && !l.place().addition("ao-wlen.service").exists());
    assert_eq!(l.log(), ["stop ao-wlen.service"]);
}

#[test]
fn the_workflow_runs_are_said_and_go_on_unless_they_are_ended() {
    let u = ["ao-wfen.service"];
    let l = Lab::new(&u, true);
    l.program("aoex", &format!(r#"case "$2 $3" in "list history") [ -e {0}/noruns ] && exit 1; [ -e {0}/ended ] && echo '[]' || echo '[{{"run_id":"r1","workflow":"nightly","since":"10:00"}}]';; "stop run") echo "$*" >> {0}/log; touch {0}/ended;; esac"#, l.1));
    let mode = |m: &str| std::fs::write(format!("{}/killmode", l.1), format!("{m}\n")).unwrap();
    let ask = |r: Runs, dry: bool| l.go(Act::Stop, "wfen", &u, &Asked::new, |a| (a.runs, a.dry) = (r, dry));
    mode("process");
    let d = ask(Runs::Keep, true);
    assert_eq!((d.runs.as_str(), d.runs_on), ("1 workflow run(s) go on on node n1 and are not ended by this: r1 (nightly, since 10:00). Nothing new starts until the service is started again.", Some(1)));
    // a unit that takes its runs with it says so
    mode("control-group");
    assert!(ask(Runs::Keep, true).runs.contains("are ended by this: r1"));
    mode("process");
    assert!(ask(Runs::End, true).runs.contains("are ended by this: r1") && l.log().is_empty());
    // what is not known is said, and nothing is ended or waited for on it
    std::fs::write(format!("{}/noruns", l.1), "").unwrap();
    assert!(ask(Runs::Keep, true).runs.contains("cannot be read"));
    assert_eq!([Runs::Wait, Runs::End].map(|r| ask(r, false).result), ["refused", "refused"]);
    std::fs::remove_file(format!("{}/noruns", l.1)).unwrap();
    assert_eq!(ask(Runs::End, false).result, "done");
    assert_eq!(l.log(), ["stop ao-wfen.service", "wfen stop run --run-id r1 --reason a new disk"], "the service first: nothing new starts");
    // what left its run and is in the unit's group still: ended too, gently first
    let group = l.0.path().join("groups/system.slice/ao-wfen.service/sub");
    std::fs::create_dir_all(&group).unwrap();
    let again = |ends: &str, r: Runs| {
        std::fs::write(group.join("cgroup.procs"), "4194305\n").unwrap();
        std::fs::write(format!("{}/ends", l.1), ends).unwrap();
        std::fs::write(format!("{}/log", l.1), "").unwrap();
        let d = ask(r, false);
        (d.result, d.detail, l.log())
    };
    let kill = |s: &str| format!("kill {s} ao-wfen.service");
    assert_eq!(again("TERM", Runs::End).2, ["stop ao-wfen.service".to_string(), kill("TERM")]);
    let (r, _, log) = again("KILL", Runs::End);
    assert_eq!((r.as_str(), log), ("done", vec!["stop ao-wfen.service".to_string(), kill("TERM"), kill("KILL")]));
    let (r, why, _) = again("neither", Runs::End);
    assert!(r == "late" && why.contains("not ended: 1 process(es) of ao-wfen.service"), "{why}");
    // with keep, and where systemd ends them itself, nobody is touched
    assert_eq!(again("TERM", Runs::Keep).2, ["stop ao-wfen.service"]);
    mode("control-group");
    assert_eq!(again("TERM", Runs::End).2, ["stop ao-wfen.service"]);
    mode("process");
    std::fs::write(group.join("cgroup.procs"), "").unwrap();
    assert_eq!(ask(Runs::Keep, true).runs, "No workflow run goes on on node n1.");
    assert!(Lab::new(&W, false).go(Act::Stop, "wikijs", &W, &Asked::new, |a| a.runs = Runs::End).detail.contains("starts none"));
    let many: Vec<Run> = (0..12).map(|i| Run { run_id: format!("r{i}"), workflow: "w".into(), since: "t".into() }).collect();
    let t = runs_text("n1", &many, false);
    assert!(t.starts_with("12 workflow run(s)") && t.contains("r9 (w, since t), and 2 more: aoex wfen list history.") && !t.contains("r10 "), "{t}");
}

#[test]
fn a_dry_run_a_missing_reason_and_an_unread_warning_change_nothing() {
    let l = Lab::new(&["kc-pooler.service", W[0]], false);
    let p = ["kc-pooler.service"];
    let d = l.go(Act::Stop, "kc-pooler", &p, &Asked::new, |a| (a.dry, a.reason) = (true, String::new()));
    assert!(d.result == "would" && d.warning.contains("Keycloak on this node loses its database") && !d.means.is_empty(), "{d:?}");
    assert!(l.go(Act::Stop, "kc-pooler", &p, &Asked::new, |_| ()).detail.contains("--confirm-warning"));
    assert!(l.go(Act::Restart, "wikijs", &W, &Asked::new, |a| a.reason = " ".into()).detail.contains("--reason"));
    assert!(l.go(Act::Stop, "wikijs3", &W, &Asked::new, |a| a.service = "openbao".into()).detail.contains("has no service openbao"));
    assert!(l.log().is_empty() && !l.mark(p[0]).exists() && !l.mark(W[0]).exists());
    assert_eq!(l.go(Act::Stop, "kc-pooler", &p, &Asked::new, |a| a.warned = true).result, "done");
}

#[test]
fn of_two_persons_at_once_one_gives_up() {
    let l = Lab::new(&["kc-node.service"], false);
    let u = ["kc-node.service"];
    let asked = Cell::new(0);
    // when this node looks again, somebody began on n2
    let others = || -> Asked {
        asked.set(asked.get() + 1);
        assert_eq!(l.mark(u[0]).exists(), asked.get() > 1, "it is written down before the others are asked again");
        [node("n2", vec![Here { by_hand: (asked.get() > 1).then(hand), ..h("keycloak") }]), node("n3", vec![h("keycloak")])].into()
    };
    let d = l.go(Act::Stop, "keycloak", &u, &others, |_| ());
    assert!(d.result == "refused" && d.detail.starts_with("1 of 3"), "{d:?}");
    assert!(l.log().is_empty() && !l.mark(u[0]).exists() && l.state(u[0]) == "active");
}

#[test]
fn a_restart_is_seen_by_the_others_and_leaves_no_record() {
    let l = Lab::new(&["kc-node.service"], false);
    let u = ["kc-node.service"];
    let seen = RefCell::new(Vec::new());
    let others = || -> Asked {
        seen.borrow_mut().push(l.here("keycloak", &u)[0].by_hand.clone().map(|h| h.words()));
        [node("n2", vec![h("keycloak")]), node("n3", vec![h("keycloak")])].into()
    };
    let d = l.go(Act::Restart, "keycloak", &u, &others, |_| ());
    assert_eq!((d.result.as_str(), l.state(u[0]).as_str()), ("done", "active"), "{d:?}");
    assert_eq!(*seen.borrow(), [None, Some("being restarted by anna: a new disk".to_string())]);
    assert!(l.here("keycloak", &u)[0].by_hand.is_none());
    // one that does not come back is told, and is no stop by hand
    std::fs::write(format!("{}/broken", l.1), "").unwrap();
    let d = l.go(Act::Restart, "keycloak", &u, &others, |_| ());
    assert!(d.result == "late" && d.detail.contains("failed") && l.here("keycloak", &u)[0].by_hand.is_none(), "{d:?}");
}

#[test]
fn what_systemd_stops_with_it_starts_with_it() {
    let l = Lab::new(&["apps-pg.service", "app.service", "off.service"], false);
    std::fs::write(format!("{}/along-apps-pg.service", l.1), "app.service off.service multi-user.target").unwrap();
    std::fs::write(format!("{}/state/off.service", l.1), "inactive 1").unwrap();
    let two = || -> Asked { [node("n2", vec![h("aopg2")])].into() };
    let d = l.go(Act::Stop, "aopg2", &["apps-pg.service"], &two, |_| ());
    assert!(d.means != alone(Act::Stop) && !d.means.is_empty(), "the catalogue's sentence: {}", d.means);
    assert_eq!((d.result.as_str(), d.along), ("done", vec!["app.service".to_string()]));
    l.go(Act::Start, "aopg2", &["apps-pg.service"], &two, |_| ());
    assert_eq!(l.log().last().unwrap(), "start app.service");
}

#[test]
fn one_that_does_not_stop_is_told_and_its_record_stays() {
    let l = Lab::new(&W, false);
    std::fs::write(format!("{}/stuck", l.1), "").unwrap();
    let d = l.go(Act::Stop, "wikijs", &W, &Asked::new, |_| ());
    assert!(d.result == "late" && d.detail.contains("still active") && l.mark(W[0]).exists(), "{d:?}");
}

#[test]
fn its_checks_say_who_stopped_it_and_alert_nobody() {
    let s = stopped(&NodeAnswer { node: "n1".into(), groups: vec![Here { by_hand: Some(hand()), ids: vec!["kc-node.service".into()], ..h("keycloak") }, h("wikijs")], ..Default::default() });
    assert_eq!(s.len(), 1);
    let c = |comp: &str, check: &str, st: Status, target: &str, about: &str| Check::new(comp, check, st, "request", target).about(about);
    let is = |c: &Check, node: &str| covering(&s, c, node).is_some();
    let ready = c("keycloak", "ready:n1", Status::Fail, "http://n1", "n1");
    assert!(is(&ready, "n1") && is(&ready, "n2"));
    let words = crate::downtime::words(&covering(&s, &ready, "n2").unwrap());
    assert_eq!(words, "keycloak on n1 stopped by anna: a new disk, since 2026-01-01T00:00:00Z");
    assert!(is(&c("node", "failed-unit:kc-node.service", Status::Fail, "kc-node.service", ""), "n1"));
    // the rule over all nodes: "2 of 3" is this stop, nobody ready is more
    assert!(is(&c("keycloak", "ready", Status::Warn, "keycloak", ""), "n2"));
    assert!(!is(&c("keycloak", "ready", Status::Fail, "keycloak", ""), "n2"));
    // another node, another service
    assert!(!is(&c("keycloak", "ready:n2", Status::Fail, "http://n2", "n2"), "n1"));
    assert!(!is(&c("wikijs", "up", Status::Fail, "http://n1", "n1"), "n1"));
    assert!(!is(&c("node", "failed-unit:kc-node.service", Status::Fail, "kc-node.service", ""), "n2"));
}

#[test]
fn another_node_is_handed_the_same_command_for_itself_alone() {
    let a = Ask { act: Act::Stop, service: "wikijs".into(), by: "anna".into(), person: None, reason: "a new disk".into(), warned: true, dry: false, runs: Runs::Keep, wait: Duration::from_secs(60) };
    assert_eq!(argv(&a, "n2")[..8], exec::argv(&["stop", "service", "--service", "wikijs", "--node", "n2", "--reason", "a new disk"]));
    let d = tempfile::tempdir().unwrap();
    let said = |more: &str| {
        std::fs::create_dir_all(d.path().join("nodes")).unwrap();
        std::fs::write(d.path().join("nodes/n2.yaml"), format!("node: n2\n{more}")).unwrap();
        hand_over(d.path(), "n1", "n2", &a)
    };
    assert!(hand_over(d.path(), "n1", "n2", &a).detail.contains("has no n2"));
    assert!(said("").detail.contains("names no address"));
    assert_eq!(said("api: http://127.0.0.1:9\n").result, "unreached");
}
