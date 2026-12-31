use super::*;

const CAT: &str = include_str!("../../../specs/test/cli/fixtures/providers/home/prvd/specs/catalogs/providers.yaml");
const GRID: &str = include_str!("../../../specs/test/cli/fixtures/providers/moni-grid.json");

fn cat() -> Catalogue {
    Catalogue::parse(CAT)
}

fn inst(id: &str, url: &str) -> Instance {
    Instance { id: id.into(), provider: id.split('/').next().unwrap().into(), title: id.into(), class: "itsm".into(), url: url.into(), source: "test".into(), ..Default::default() }
}

#[test]
fn scopes_parse_and_sort_checks() {
    assert_eq!(Scope::parse("ao").unwrap(), Some(Scope::Ao));
    assert_eq!(Scope::parse("provider").unwrap(), Some(Scope::Provider));
    assert_eq!(Scope::parse("all").unwrap(), None);
    assert_eq!(Scope::parse("").unwrap(), None);
    // negative: a scope nobody knows
    assert!(Scope::parse("estate").unwrap_err().contains("none of ao, provider, all"));
    let p = Check::new(COMPONENT, "reach", Status::Fail, "port", "x").about("servicenow/prod");
    let s = Check::new(SOURCES, "moni", Status::Pass, "command", "x");
    let a = Check::new("ceph", "quorum", Status::Pass, "quorum", "x");
    assert_eq!((Scope::of(&p), Scope::of(&s), Scope::of(&a)), (Scope::Provider, Scope::Provider, Scope::Ao));
    assert_eq!(of_scope(&[p, s, a.clone()], Scope::Ao), vec![a]);
}

#[test]
fn the_catalogue_names_class_and_subclass() {
    let c = cat();
    assert_eq!(c.classes.first().map(|x| x.key.as_str()), Some("workflow"));
    let k = c.provider_of("kubernetes", "").unwrap();
    assert_eq!((k.class.as_str(), k.subclass.as_str()), ("container", "orchestrator"));
    assert_eq!(c.subclass_title("container", "orchestrator"), "Container orchestrators");
    assert_eq!(c.class_title("itsm"), "ITSM and CMDB");
    // negative: a type no provider names, a broken catalogue
    assert!(c.provider_of("vault", "").is_none());
    assert_eq!(c.class_title(OTHER), "Other", "the catalogue's own title");
    assert_eq!(Catalogue::default().class_title(OTHER), "Other providers");
    assert!(Catalogue::parse("classes: [").classes.is_empty());
    assert!(c.rank("workflow") < c.rank("itsm") && c.rank("nonesuch") > c.rank("other"));
}

#[test]
fn endpoints_read() {
    assert_eq!(endpoint_of("https://acme.service-now.com/x"), Some(("acme.service-now.com:443".into(), true)));
    assert_eq!(endpoint_of("http://127.0.0.1:8080"), Some(("127.0.0.1:8080".into(), false)));
    assert_eq!(endpoint_of("acme.service-now.com"), Some(("acme.service-now.com:443".into(), true)));
    assert_eq!(endpoint_of("vbr1:9419"), Some(("vbr1:9419".into(), false)));
    assert_eq!(endpoint_of("https://u@h:8443/"), Some(("h:8443".into(), true)));
    // negative: nothing configured
    assert_eq!(endpoint_of("  "), None);
    assert_eq!(endpoint_of("https://"), None);
}

#[test]
fn a_connection_becomes_a_provider() {
    let c = cat();
    let i = from_connection("servicenow", "prod", "instance_url: acme.service-now.com\nuser: r\npassword_file: /s/pw\n", Path::new("/x/prod.yaml"), &c).unwrap();
    assert_eq!((i.id.as_str(), i.provider.as_str(), i.class.as_str()), ("servicenow/prod", "servicenow", "itsm"));
    assert_eq!(i.secrets, vec![SecretRef { field: "password".into(), reference: "file:/s/pw".into() }]);
    assert_eq!(i.endpoint().unwrap().0, "acme.service-now.com:443");
    let v = from_connection("veeam", "vbr1", "host: vbr1\nport: 9419\nuser: u\npassword_env: VEEAM_PW\n", Path::new("/x"), &c).unwrap();
    assert_eq!((v.url.as_str(), v.class.as_str(), v.subclass.as_str()), ("vbr1:9419", "backup", "software"));
    assert_eq!(v.secrets[0].reference, "env:VEEAM_PW");
    let o = from_connection("vault", "main", "address: https://vault:8200\ntoken_ref: vault:x/y#z\n", Path::new("/x"), &c).unwrap();
    assert_eq!((o.class.as_str(), o.provider.as_str()), (OTHER, "vault"), "a type the catalogue does not know stands in other");
    // negative: not YAML, not a mapping
    // the authority's certificate is public (mode 0644): no secret of it, or the login is called red for ever
    let k = from_connection("keycloak", "main", "base_url: https://sso\nca_file: /etc/pki/ca.crt\nclient_secret_file: /s/kc\n", Path::new("/x"), &c).unwrap();
    assert_eq!(k.secrets.iter().map(|s| s.field.as_str()).collect::<Vec<_>>(), ["client_secret"]);
    assert!(from_connection("x", "y", "a: [", Path::new("/x"), &c).is_err());
    assert!(from_connection("x", "y", "- a\n", Path::new("/x"), &c).unwrap_err().contains("not a mapping"));
}

#[test]
fn the_registry_of_an_installation() {
    let d = tempfile::tempdir().unwrap();
    let h = d.path();
    std::fs::create_dir_all(h.join("prvd/specs/catalogs")).unwrap();
    std::fs::write(h.join("prvd/specs/catalogs/providers.yaml"), CAT).unwrap();
    for (p, t) in [("config/connections/servicenow/prod.yaml", "instance_url: a.service-now.com\n"), ("config/prot/connections/veeam/vbr1.yaml", "host: vbr1\n"), ("config/prot/connections/servicenow/prod.yaml", "instance_url: shadowed\n"), ("config/connections/sap/bad.yaml", "a: [")] {
        std::fs::create_dir_all(h.join(p).parent().unwrap()).unwrap();
        std::fs::write(h.join(p), t).unwrap();
    }
    let cfg = ProvidersCfg { list: vec![Declared { id: "own/thing".into(), class: "network".into(), url: "sw1:22".into(), ..Default::default() }, Declared { id: "servicenow/prod".into(), assets: vec!["itsm#prod".into()], ..Default::default() }], ..Default::default() };
    let r = registry(&cfg, h);
    let ids: Vec<&str> = r.instances.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["veeam/vbr1", "own/thing", "servicenow/prod", "servicenow/prod@prot"], "in the catalogue's class order: backup, network, itsm");
    assert_eq!(r.get("servicenow/prod").unwrap().url, "a.service-now.com", "the shared connection first");
    assert_eq!(r.get("servicenow/prod@prot").unwrap().url, "shadowed", "the family's own of the same name: the one prot really uses, probed too");
    assert_eq!(r.get("servicenow/prod").unwrap().assets, vec!["itsm#prod"], "a declaration overrides by id");
    assert!(r.problems.iter().any(|p| p.contains("bad.yaml")), "{:?}", r.problems);
    assert_eq!(registry_check(&r).status, Status::Warn, "a connection file that does not read");
    // negative: no catalogue, connections off
    let r = registry(&ProvidersCfg { connections: false, catalogue: "/nonexistent/c.yaml".into(), ..Default::default() }, h);
    assert!(r.instances.is_empty());
    assert!(r.catalogue_problem.as_deref().unwrap().contains("class other"));
    assert_eq!(registry_check(&r).status, Status::Warn, "a missing catalogue is warn");
    assert!(probe_all(&ProvidersCfg { connections: false, ..Default::default() }, h, &Thresholds::default(), Utc::now()).is_empty(), "nothing registered, nothing reported");
}

#[test]
fn the_login_call() {
    let mut i = inst("servicenow/prod", "acme.service-now.com");
    i.user = "r".into();
    i.secrets = vec![SecretRef { field: "password".into(), reference: "file:/pw".into() }];
    let (url, auth, user, secret) = login_call(&i).unwrap();
    assert_eq!((url.as_str(), auth.as_str(), user.as_str(), secret.as_str()), ("https://acme.service-now.com/api/now/table/sys_properties?sysparm_limit=1", "basic", "r", "file:/pw"));
    let mut g = inst("obsv-api/grafana", "http://g:3000/");
    g.secrets = vec![SecretRef { field: "token".into(), reference: "env:T".into() }];
    assert_eq!(login_call(&g).unwrap().1, "bearer");
    g.login = Some(Login { path: "/api/health".into(), auth: "header:X-Key".into(), ..Default::default() });
    assert_eq!(login_call(&g).unwrap().0, "http://g:3000/api/health");
    let mut v = inst("veeam/vbr1", "vbr1:9419");
    v.user = "u".into();
    v.secrets = vec![SecretRef { field: "password".into(), reference: "env:P".into() }];
    assert_eq!(login_call(&v).unwrap().0, "http://vbr1:9419", "a host:port that is no TLS port is called over http");
    // negative: no secret, no endpoint, auth none
    assert!(login_call(&inst("veeam/vbr1", "vbr1:9419")).is_none());
    assert!(login_call(&inst("servicenow/x", "")).is_none());
    g.login = Some(Login { auth: "none".into(), ..Default::default() });
    assert!(login_call(&g).is_none());
    assert!(ProvidersCfg { list: vec![Declared { id: "a".into(), login: Some(Login { auth: "digest".into(), ..Default::default() }), ..Default::default() }], ..Default::default() }.check().is_err());
    assert!(ProvidersCfg { list: vec![Declared::default()], ..Default::default() }.check().is_err());
}

#[test]
fn secrets_resolve_or_say_why() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("pw");
    std::fs::write(&f, "s3cret\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(secret_value(&format!("file:{}", f.display())).unwrap(), "s3cret");
    // negative: absent file, unset variable, no reference at all, a file others may read
    assert!(secret_value("file:/nonexistent/pw").is_err());
    assert!(secret_value("env:HLTH_TEST_NEVER_SET_X").unwrap_err().contains("not set"));
    assert!(secret_value("plain").unwrap_err().contains("a reference"));
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(secret_value(&format!("file:{}", f.display())).unwrap_err().contains("chmod 600"));
}

#[test]
fn reach_status() {
    let i = inst("servicenow/prod", "https://a:443");
    assert_eq!(reach_check(&i, Some(Ok(Duration::from_millis(3)))).status, Status::Pass);
    // negative: refused, no endpoint
    let f = reach_check(&i, Some(Err("connection refused".into())));
    assert_eq!((f.status, f.key().as_str()), (Status::Fail, "servicenow/prod/provider:reach"));
    assert!(f.output.contains("cannot be reached"));
    assert_eq!(reach_check(&inst("x/y", ""), None).status, Status::Warn);
}

#[test]
fn login_status() {
    let i = inst("servicenow/prod", "https://a");
    assert_eq!(login_check(&i, "u", Some(200), None).status, Status::Pass);
    assert_eq!(login_check(&i, "u", Some(302), None).status, Status::Pass);
    // negative: refused, no answer, undecided
    assert_eq!(login_check(&i, "u", Some(401), None).status, Status::Fail);
    assert_eq!(login_check(&i, "u", Some(403), None).status, Status::Fail);
    assert_eq!(login_check(&i, "u", None, Some("timeout")).status, Status::Fail);
    assert_eq!(login_check(&i, "u", Some(500), None).status, Status::Warn);
    let mut s = inst("veeam/vbr1", "vbr1:1");
    assert_eq!(secrets_check(&s, &[]).status, Status::Pass, "no credentials, nothing to log in with");
    s.secrets = vec![SecretRef { field: "password".into(), reference: "env:X".into() }];
    assert_eq!(secrets_check(&s, &[]).status, Status::Pass);
    assert_eq!(secrets_check(&s, &["password: not set".into()]).status, Status::Fail);
}

#[test]
fn moni_words() {
    assert_eq!(moni_status("ok"), Status::Pass);
    assert_eq!(moni_status("info"), Status::Pass);
    // negative: a problem, no data
    assert_eq!(moni_status("critical"), Status::Fail);
    assert_eq!(moni_status("warning"), Status::Warn);
    assert_eq!(moni_status("unknown"), Status::Warn);
    assert!(parse_grid("{}").is_err());
    assert!(parse_grid("nope").is_err());
}

#[test]
fn signal_and_assets_from_moni() {
    let g = parse_grid(GRID).unwrap();
    let mut graf = inst("obsv-api/grafana", "http://127.0.0.1:1");
    graf.class = "monitoring".into();
    let a = assets_of(&graf, &g);
    assert_eq!(a.iter().map(|x| x.asset.as_str()).collect::<Vec<_>>(), vec!["obsv#grafana"], "by the connection's name");
    let s = signal_check(&graf, &a).unwrap();
    assert_eq!(s.status, Status::Fail, "its own health reading is critical");
    assert!(s.output.contains("obsv.health.state"), "{}", s.output);
    assert_eq!(assets_check(&graf, &a).unwrap().status, Status::Pass, "the health trigger is the signal, not an asset problem");
    let v = inst("veeam/vbr1", "127.0.0.1:1");
    let a = assets_of(&v, &g);
    assert_eq!(a.len(), 2, "vbr1 and vbr1-proxy");
    let ac = assets_check(&v, &a).unwrap();
    assert_eq!(ac.status, Status::Warn);
    assert!(ac.output.contains("bkp#vbr1 warning") && ac.output.contains("1 ok"), "{}", ac.output);
    assert!(signal_check(&v, &a).is_none(), "no health reading, no signal check");
    let mut sn = inst("servicenow/prod", "https://x");
    sn.assets = vec!["itsm#prod".into()];
    let a = assets_of(&sn, &g);
    assert_eq!(signal_check(&sn, &a).unwrap().status, Status::Pass, "api.up is a signal");
    // negative: no assets, an unknown asset
    assert!(assets_check(&inst("none/zz", ""), &[]).is_none());
    let mut pg = inst("x/pg-apps", "");
    pg.assets = vec!["db#pg-apps".into()];
    assert_eq!(assets_check(&pg, &assets_of(&pg, &g)).unwrap().status, Status::Warn, "unknown is no pass");
}

#[test]
fn the_provider_tree() {
    let c = cat();
    let mut r = Registry { catalogue: c, ..Default::default() };
    let mut k = inst("slurm/hpc1", "hpc1:6817");
    k.class = "workload".into();
    k.subclass = "hpc-batch".into();
    let mut v = inst("veeam/vbr1", "vbr1:9419");
    v.class = "backup".into();
    v.subclass = "software".into();
    r.instances = vec![k.clone(), v.clone(), inst("servicenow/prod", "https://s")];
    let checks = vec![
        reach_check(&k, Some(Err("refused".into()))),
        reach_check(&v, Some(Ok(Duration::from_millis(1)))),
        Check::new(COMPONENT, "assets", Status::Pass, "reading", "m").about("slurm/hpc1").output("moni: all ok"),
        Check::new(COMPONENT, "assets", Status::Warn, "reading", "m").about("veeam/vbr1").output("1 warning"),
        Check::new(COMPONENT, "reach", Status::Pass, "port", "x").about("ghost/one"),
        Check::new(SOURCES, "moni", Status::Pass, "command", "m"),
        Check::new("ceph", "quorum", Status::Fail, "quorum", "q"),
    ];
    let t = rollup(&r, &checks);
    assert_eq!(t.status, Status::Fail, "an unreachable provider fails although moni says ok");
    assert_eq!(t.reason.as_deref(), Some("slurm/hpc1/provider:reach"));
    let names: Vec<&str> = t.children.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, vec!["workload", "backup", "itsm", "other", "sources"], "the catalogue's class order, other last, the sources beside");
    let wl = &t.children[0];
    assert_eq!((wl.children[0].name.as_str(), wl.children[0].title.as_str()), ("workload/hpc-batch", "HPC and batch schedulers"));
    assert_eq!(wl.children[0].children[0].status, Status::Fail);
    assert_eq!(t.children[1].status, Status::Warn);
    assert_eq!(t.children[2].children[0].output, "not probed yet", "a registered provider not probed yet is shown");
    assert_eq!(t.children[3].children[0].name, "ghost/one", "a check of a provider no longer registered is not lost");
    let path: Vec<&str> = path_of(&t, "veeam/vbr1/provider:assets").iter().map(|n| n.name.as_str()).collect();
    assert_eq!(path, vec!["providers", "backup", "backup/software", "veeam/vbr1"]);
    // the AO scope's checks never enter the provider tree
    assert!(!format!("{t:?}").contains("ceph"));
    // an accepted failure decides nothing
    let mut acc = reach_check(&k, Some(Err("refused".into())));
    acc.accepted = Some(Default::default());
    assert_eq!(rollup(&r, &[acc]).status, Status::Pass);
    // negative: nothing registered, nothing reported
    assert_eq!(rollup(&Registry::default(), &[]).status, Status::Pass);
    assert_eq!(class_of(&r, "nobody/here").0, OTHER);
}

#[test]
fn a_probe_against_nothing_fails_reach_and_login() {
    let dead = crate::testnet::dead_port();
    let mut i = inst("servicenow/prod", &format!("http://{dead}"));
    i.user = "u".into();
    i.secrets = vec![SecretRef { field: "password".into(), reference: "env:HLTH_TEST_PW_SET".into() }];
    std::env::set_var("HLTH_TEST_PW_SET", "pw");
    let cs = probe(&i, Some(&[]), &Thresholds::default(), Utc::now());
    let by: BTreeMap<&str, Status> = cs.iter().map(|c| (c.check.as_str(), c.status)).collect();
    assert_eq!(by["reach"], Status::Fail);
    assert_eq!(by["login"], Status::Fail, "AO cannot log in to what it cannot reach");
    assert!(!by.contains_key("tls"), "no TLS on plain http");
}

/// The secret reader and the connection lookup this module had before the
/// fleet's resolution path and prvd's resolver.
mod legacy {
    use crate::exec;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    pub fn read_secret(reference: &str, limit: Duration) -> Result<String, String> {
        if let Some(n) = reference.strip_prefix("env:") {
            return std::env::var(n).ok().filter(|v| !v.is_empty()).ok_or_else(|| format!("the environment variable {n} is not set"));
        }
        if let Some(p) = reference.strip_prefix("file:") {
            return std::fs::read_to_string(p).map(|s| s.trim_end_matches(['\n', '\r']).to_string()).map_err(|e| format!("{p}: {e}"));
        }
        if reference.starts_with("vault:") {
            let bin = std::env::var("AO_PRVD_BIN").ok().filter(|b| !b.is_empty()).unwrap_or_else(|| "aoex-prvd".into());
            let o = exec::run(&[bin, "read".into(), "secret".into(), reference.into()], None, limit);
            return if o.ok() { Ok(o.stdout.trim_end_matches(['\n', '\r']).to_string()) } else { Err(format!("{reference}: {}", o.why())) };
        }
        Err(format!("`{reference}` is no secret reference (env: · file: · vault:)"))
    }
    pub fn connection_files(home: &Path) -> Vec<(String, String, PathBuf)> {
        let mut roots = vec![std::env::var_os("AO_CONNECTIONS_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join("config/connections"))];
        if let Ok(rd) = std::fs::read_dir(home.join("config")) {
            let mut fams: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("connections")).filter(|p| p.is_dir() && !p.ends_with("config/connections")).collect();
            fams.sort();
            roots.extend(fams);
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for r in roots {
            let Ok(types) = std::fs::read_dir(&r) else { continue };
            let mut types: Vec<PathBuf> = types.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            types.sort();
            for t in types {
                let Some(tn) = t.file_name().and_then(|n| n.to_str()).map(String::from) else { continue };
                let Ok(files) = std::fs::read_dir(&t) else { continue };
                let mut files: Vec<PathBuf> = files.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml")).collect();
                files.sort();
                for f in files {
                    let Some(n) = f.file_stem().and_then(|n| n.to_str()).map(String::from) else { continue };
                    if seen.insert(format!("{tn}/{n}")) {
                        out.push((tn.clone(), n, f));
                    }
                }
            }
        }
        out
    }
}

/// The old reader and the fleet's resolution differ only by the expected
/// divergences (fndn-prim fixtures/expected-divergences.tsv): safe://
/// resolves (against a stub of safe's resolver), vault: through safe.
#[test]
fn the_secret_resolution_differs_only_by_its_expected_divergences() {
    use fndn_prim::fixtures::{assert_divergences, RefWorld};
    let w = RefWorld::new();
    std::env::set_var("AO_PRVD_BIN", "/nonexistent/aoex-prvd");
    let file_rule = "a file read without the secret-file rule";
    assert_divergences(
        "secret-ref",
        "hlth providers.rs read_secret",
        &w.cases(),
        |r| legacy::read_secret(r, Duration::from_secs(5)).ok(),
        |r| secret_value(r).ok(),
        &[
            (w.get("file-two-line-ends"), "every trailing"),
            (w.get("file-644"), file_rule),
            (w.get("file-symlink"), file_rule),
            (w.get("file-dotdot"), file_rule),
            (w.get("vault"), "vault: through aoex-prvd read secret (hlth) or refused"),
            (w.get("safe"), "safe:// refused"),
        ],
    );
    assert!(w.calls().contains("--family hlth --reason a provider's read-only login"), "{}", w.calls());
}

/// The old connection lookup and prvd's resolver differ only by the
/// expected divergence (C#8): a family's own connection that shadows a
/// shared one is probed too.
#[test]
fn the_connection_lookup_differs_only_by_its_expected_divergences() {
    use fndn_prim::fixtures::divergence;
    let d = tempfile::tempdir().unwrap();
    let h = d.path();
    for (p, t) in [("config/connections/servicenow/prod.yaml", "a: 1\n"), ("config/prot/connections/veeam/vbr1.yaml", "a: 1\n"), ("config/prot/connections/servicenow/prod.yaml", "a: 1\n"), ("config/migr/connections/sap/s4.yml", "a: 1\n"), ("config/connections/sap/bad.yaml", "a: ["), ("config/connections/sap/notes.txt", "x"), ("config/hlth/hlth.yaml", "x: 1\n")] {
        std::fs::create_dir_all(h.join(p).parent().unwrap()).unwrap();
        std::fs::write(h.join(p), t).unwrap();
    }
    let ids = |v: Vec<(String, String, PathBuf)>| -> BTreeSet<String> { v.into_iter().map(|(t, n, _)| format!("{t}/{n}")).collect() };
    let (old, new) = (ids(legacy::connection_files(h)), ids(connection_files(h)));
    let added: Vec<&String> = new.difference(&old).collect();
    assert!(old.is_subset(&new), "{old:?} ⊄ {new:?}");
    assert_eq!(added, vec!["servicenow/prod@prot"]);
    assert!(divergence("connections", "hlth providers.rs connection_files", "shadows a shared one").is_some(), "the row of this divergence");
}
