//! PROVIDER HEALTH — the outside systems AO works with, as AO sees them.
//!
//! AO health ([`crate::model`]) answers for AO's own platform. Provider
//! health answers for every provider registered with prvd on this estate:
//! each connection of the estate (`$AO_HOME/config/connections/<type>/<name>.yaml`,
//! a family's own under `$AO_HOME/config/<family>/connections/…`) and the
//! providers `hlth.yaml` declares under `providers.list`, grouped by provider
//! class › subclass › provider (the prvd catalogue `specs/catalogs/providers.yaml`
//! and its classes, `provider-classes.yaml`).
//!
//! Per provider, the checks (component `provider`, about = the provider's
//! id `<type>/<name>`):
//!
//! - `reach` — the endpoint completes the TCP handshake;
//! - `tls` — an https endpoint's certificate (expiry, chain);
//! - `login` — the credentials are accepted: a read-only call with them
//!   (401/403 = fail); a type without a known call: its secret references
//!   resolve;
//! - `signal` — the provider's own health signal: the readings of its
//!   health metrics (`*.health*`, `api.up`) in moni's status grid, written
//!   there by obsv's API collectors;
//! - `assets` — moni's current health state of the provider's assets
//!   (moni monitors the customer assets; provider health only summarises it
//!   per provider, it never re-runs moni's checks).
//!
//! A provider AO cannot reach or log in to fails, whatever moni says. The
//! sources themselves — the registry and moni's grid — are checks of the
//! component `providers` (`registry`, `moni`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check::Check;
use crate::config::{self, Thresholds};
use crate::exec;
use crate::probes;
use crate::status::Status;

/// The component of a provider's checks.
pub const COMPONENT: &str = "provider";
/// The component of the sources' checks (registry, moni's grid).
pub const SOURCES: &str = "providers";

/// THE TWO SCOPES of the health model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// AO's own platform: families, daemons, the services AO runs, nodes, secrets, certificates
    Ao,
    /// the providers registered with prvd: databases, hypervisors, ITSM, clouds, backup products …
    Provider,
}

impl Scope {
    pub fn word(self) -> &'static str {
        match self {
            Scope::Ao => "ao",
            Scope::Provider => "provider",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Scope::Ao => "AO health",
            Scope::Provider => "Provider health",
        }
    }
    /// `ao`, `provider`; `all` (and empty) = None — both.
    pub fn parse(s: &str) -> Result<Option<Scope>, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ao" => Ok(Some(Scope::Ao)),
            "provider" | "providers" => Ok(Some(Scope::Provider)),
            "all" | "" => Ok(None),
            o => Err(format!("scope `{o}` is none of ao, provider, all")),
        }
    }
    /// The scope a check belongs to.
    pub fn of(c: &Check) -> Scope {
        if c.component == COMPONENT || c.component == SOURCES {
            Scope::Provider
        } else {
            Scope::Ao
        }
    }
}

/// The checks of one scope.
pub fn of_scope(checks: &[Check], s: Scope) -> Vec<Check> {
    checks.iter().filter(|c| Scope::of(c) == s).cloned().collect()
}

// ── hlth.yaml: `providers:` ──────────────────────────────────────────

fn yes() -> bool {
    true
}

/// `providers:` in hlth.yaml.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersCfg {
    /// provider health on (default) or off
    #[serde(default = "yes")]
    pub enabled: bool,
    /// the node whose agent probes the providers; empty = every node (the
    /// merged view counts a provider's check once)
    #[serde(default)]
    pub node: String,
    /// the prvd catalogue; empty = `$AO_HOME/prvd/specs/catalogs/providers.yaml`
    #[serde(default)]
    pub catalogue: String,
    /// read the estate's prvd connections (default yes)
    #[serde(default = "yes")]
    pub connections: bool,
    /// moni's status grid
    #[serde(default)]
    pub moni: MoniSource,
    /// providers declared here, or overrides of a connection's (same id)
    #[serde(default)]
    pub list: Vec<Declared>,
}

impl Default for ProvidersCfg {
    fn default() -> Self {
        ProvidersCfg { enabled: true, node: String::new(), catalogue: String::new(), connections: true, moni: MoniSource::default(), list: Vec::new() }
    }
}

/// Where moni's status grid comes from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoniSource {
    /// a file holding `aoex moni list assets --format json` (tests, an export)
    #[serde(default)]
    pub file: String,
    /// the command; empty = `aoex-moni list assets --output json`
    #[serde(default)]
    pub command: Vec<String>,
    /// moni's grid not read: off
    #[serde(default)]
    pub off: bool,
}

/// A provider declared in hlth.yaml (or the override of a connection's).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declared {
    /// `<type>/<name>` (a connection's id overrides it) or a name of its own
    pub id: String,
    /// the prvd provider (`servicenow`, `netapp-ontap`); empty = from the catalogue by the type
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: String,
    /// the provider class and subclass (prvd's keys); empty = the provider's
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub subclass: String,
    /// the endpoint (`https://host[:port][/path]`, `host:port`)
    #[serde(default)]
    pub url: String,
    /// the read-only call with the credentials
    #[serde(default)]
    pub login: Option<Login>,
    /// moni's asset identities of this provider (prefixes: `itsm#prod`, `stor#fas`); empty = by its name and host
    #[serde(default)]
    pub assets: Vec<String>,
    /// verify the certificate against this CA file
    #[serde(default)]
    pub ca_file: String,
}

/// THE LOGIN CALL: GET `url` + `path` with the credential.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    #[serde(default)]
    pub path: String,
    /// basic | bearer | header:<Name> | none
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub user: String,
    /// the secret, one word: `env:NAME` · `file:/path` · `vault:<conn>/<path>#<field>`
    #[serde(default)]
    pub secret: String,
}

impl ProvidersCfg {
    pub fn check(&self) -> Result<(), String> {
        for d in &self.list {
            if d.id.trim().is_empty() {
                return Err("providers.list: an entry without an id".into());
            }
            if let Some(l) = &d.login {
                if !(l.auth.is_empty() || matches!(l.auth.as_str(), "basic" | "bearer" | "none") || l.auth.starts_with("header:")) {
                    return Err(format!("providers.list {}: login.auth `{}` is none of basic, bearer, header:<Name>, none", d.id, l.auth));
                }
            }
        }
        Ok(())
    }
    /// Does this node's agent probe the providers?
    pub fn here(&self, node: &str) -> bool {
        self.enabled && (self.node.trim().is_empty() || self.node.trim() == node)
    }
}

// ── the catalogue: classes and providers ─────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClassInfo {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub subclasses: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,
    pub title: String,
    pub class: String,
    pub subclass: String,
    pub connections: Vec<String>,
}

/// The prvd catalogue, read: classes in their order, providers by id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalogue {
    pub classes: Vec<ClassInfo>,
    pub providers: BTreeMap<String, ProviderInfo>,
}

impl Catalogue {
    pub fn parse(text: &str) -> Catalogue {
        let v: serde_yaml::Value = serde_yaml::from_str(text).unwrap_or(serde_yaml::Value::Null);
        let s = |v: &serde_yaml::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let classes = v
            .get("classes")
            .and_then(|c| c.as_sequence())
            .map(|seq| {
                seq.iter()
                    .map(|c| ClassInfo {
                        key: s(c, "key"),
                        title: s(c, "title"),
                        subclasses: c.get("subclasses").and_then(|x| x.as_sequence()).map(|x| x.iter().map(|sc| (s(sc, "key"), s(sc, "title"))).collect()).unwrap_or_default(),
                    })
                    .filter(|c| !c.key.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let mut providers = BTreeMap::new();
        if let Some(m) = v.get("providers").and_then(|p| p.as_mapping()) {
            for (k, p) in m {
                let Some(id) = k.as_str() else { continue };
                let conns = p.get("connections").and_then(|c| c.as_sequence()).map(|c| c.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                providers.insert(id.to_string(), ProviderInfo { id: id.to_string(), title: s(p, "title"), class: s(p, "class"), subclass: s(p, "subclass"), connections: conns });
            }
        }
        Catalogue { classes, providers }
    }

    /// The provider of a connection type: the one whose parts name it (by
    /// the connection's `provider` field when several do); none = the type.
    pub fn provider_of(&self, ctype: &str, named: &str) -> Option<&ProviderInfo> {
        if !named.is_empty() {
            if let Some(p) = self.providers.get(named) {
                return Some(p);
            }
        }
        let by: Vec<&ProviderInfo> = self.providers.values().filter(|p| p.connections.iter().any(|c| c == ctype)).collect();
        match by.as_slice() {
            [one] => Some(one),
            [] => self.providers.get(ctype),
            many => many.iter().find(|p| p.id == ctype).copied().or(Some(many[0])),
        }
    }

    pub fn class_title(&self, class: &str) -> String {
        self.classes.iter().find(|c| c.key == class).map(|c| c.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| if class == OTHER { "Other providers".into() } else { class.to_string() })
    }

    pub fn subclass_title(&self, class: &str, sub: &str) -> String {
        self.classes.iter().find(|c| c.key == class).and_then(|c| c.subclasses.iter().find(|(k, _)| k == sub)).map(|(_, t)| t.clone()).unwrap_or_else(|| sub.to_string())
    }

    /// The order of the classes (the catalogue's; unknown ones after).
    pub fn rank(&self, class: &str) -> usize {
        self.classes.iter().position(|c| c.key == class).unwrap_or(usize::MAX - 1)
    }
}

/// The class of a provider the catalogue does not know.
pub const OTHER: &str = "other";

// ── the registry: the providers of this estate ───────────────────────

/// Fields that name a file or a reference and hold nothing secret.
const PUBLIC_FILES: &[&str] = &["ca", "ca_cert", "ca_bundle", "tls_ca", "cacert"];

/// A secret's reference, as a connection writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRef {
    pub field: String,
    /// `file:/p` · `env:NAME` · `vault:…`
    pub reference: String,
}

/// ONE PROVIDER OF THE ESTATE.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    /// `<type>/<name>` (a connection) or the declared id
    pub id: String,
    /// prvd's provider id (`servicenow`), else the connection type
    pub provider: String,
    pub title: String,
    pub class: String,
    #[serde(default)]
    pub subclass: String,
    /// the endpoint as configured (may be empty: nothing to reach)
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub secrets: Vec<SecretRef>,
    #[serde(default)]
    pub login: Option<Login>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub ca_file: String,
    /// the product a connection names (`flavour: orcharhino` of a katello connection)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub flavour: String,
    /// the organizations a connection names (Katello: the subscription manifests checked)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub organizations: Vec<String>,
    /// where it was found: `connection <path>` or `hlth.yaml`
    pub source: String,
}

impl Instance {
    /// `(host:port, tls)` of the endpoint, if it has one.
    pub fn endpoint(&self) -> Option<(String, bool)> {
        endpoint_of(&self.url)
    }
    /// The short host of the endpoint.
    pub fn host(&self) -> String {
        self.endpoint().map(|(hp, _)| hp.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or(hp)).unwrap_or_default()
    }
    /// The connection's name (`prod` of `servicenow/prod`).
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or(&self.id)
    }
}

/// `https://h[:p]/x` → (`h:p`, tls); `h:p` → (`h:p`, p == 443); a bare host → https on 443.
pub fn endpoint_of(url: &str) -> Option<(String, bool)> {
    let u = url.trim();
    if u.is_empty() {
        return None;
    }
    let (tls, rest) = match u.split_once("://") {
        Some((s, r)) => (matches!(s, "https" | "ldaps" | "wss" | "grpcs"), r),
        None => (true, u),
    };
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    if hostport.is_empty() {
        return None;
    }
    if hostport.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        let tls = if u.contains("://") { tls } else { hostport.ends_with(":443") || hostport.ends_with(":8443") };
        return Some((hostport.to_string(), tls));
    }
    let port = if tls { 443 } else { 80 };
    Some((format!("{hostport}:{port}"), tls))
}

/// The fields a connection names its endpoint by, in order.
const URL_FIELDS: &[&str] = &["url", "instance_url", "address", "endpoint", "base_url", "api_url", "server", "host"];

/// One connection file → an instance (`type`/`name` from its path).
pub fn from_connection(ctype: &str, name: &str, text: &str, path: &Path, cat: &Catalogue) -> Result<Instance, String> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| format!("{}: {e}", path.display()))?;
    let m = v.as_mapping().ok_or_else(|| format!("{}: not a mapping", path.display()))?;
    let get = |k: &str| m.get(serde_yaml::Value::from(k)).and_then(|x| match x {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let mut url = URL_FIELDS.iter().find_map(|f| get(f)).unwrap_or_default();
    if let (Some(port), false) = (get("port"), url.is_empty()) {
        if endpoint_of(&url).is_some_and(|(hp, _)| !hp.contains(&format!(":{port}"))) && !url.contains("://") && !url.contains(':') {
            url = format!("{url}:{port}");
        }
    }
    let mut secrets = Vec::new();
    for (k, val) in m {
        let (Some(k), Some(val)) = (k.as_str(), val.as_str()) else { continue };
        let r = if let Some(f) = k.strip_suffix("_file") {
            Some((f, format!("file:{val}")))
        } else if let Some(f) = k.strip_suffix("_env") {
            Some((f, format!("env:{val}")))
        } else {
            k.strip_suffix("_ref").map(|f| (f, val.to_string()))
        };
        // the certificate of an authority is public: no secret, and readable by everybody
        if let Some((f, reference)) = r.filter(|(f, _)| !PUBLIC_FILES.contains(f)) {
            secrets.push(SecretRef { field: f.to_string(), reference });
        }
    }
    secrets.sort_by(|a, b| a.field.cmp(&b.field));
    let named = get("provider").unwrap_or_default();
    let p = cat.provider_of(ctype, &named);
    let flavour = get("flavour").unwrap_or_default();
    let organizations: Vec<String> = match m.get(serde_yaml::Value::from("organizations")) {
        Some(serde_yaml::Value::Sequence(v)) => v.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => get("organization").into_iter().collect(),
    };
    let title = if foreman::is_type(ctype) {
        Some(format!("{} {name}", foreman::product_title(&flavour)))
    } else {
        None
    };
    Ok(Instance {
        id: format!("{ctype}/{name}"),
        provider: p.map(|p| p.id.clone()).unwrap_or_else(|| ctype.to_string()),
        title: title.unwrap_or_else(|| p.map(|p| format!("{} {name}", if p.title.is_empty() { &p.id } else { &p.title })).unwrap_or_else(|| format!("{ctype} {name}"))),
        class: p.map(|p| p.class.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| OTHER.into()),
        subclass: p.map(|p| p.subclass.clone()).unwrap_or_default(),
        url,
        user: get("user").or_else(|| get("username")).unwrap_or_default(),
        secrets,
        login: None,
        assets: Vec::new(),
        ca_file: get("ca_file").unwrap_or_default(),
        flavour,
        organizations,
        source: format!("connection {}", path.display()),
    })
}

/// The connection files of the installation, found as the families find
/// them (`prvd_conn::Resolver`): the shared ones (`AO_CONNECTIONS_DIR`, else
/// `$AO_HOME/config/connections`) and those of the types' `legacy_dirs`
/// (prvd's connection types, `$AO_HOME/prvd/specs/connections/<type>.yaml`),
/// then each family's own (`$AO_HOME/config/<family>/connections/<type>/<name>.yaml`).
/// One id once, the shared one first; a family's own connection that
/// shadows a shared one is the connection that family really uses, so it is
/// probed too, as `<type>/<name>@<family>`.
pub fn connection_files(home: &Path) -> Vec<(String, String, PathBuf)> {
    use prvd_conn::{ConnScope, ConnType, Resolver};
    let mut shared = Resolver::new(home, None);
    if let Some(d) = std::env::var_os("AO_CONNECTIONS_DIR").filter(|v| !v.is_empty()) {
        shared.shared = PathBuf::from(d);
    }
    let dirs = |d: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        v.sort();
        v
    };
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(String::from);
    let families: Vec<String> = dirs(&home.join("config")).into_iter().filter(|p| p.join("connections").is_dir() && name(p).as_deref() != Some("connections")).filter_map(|p| name(&p)).collect();
    // the types: prvd's catalogue of connection types (their legacy_dirs), and every type directory found
    let mut types: BTreeMap<String, ConnType> = BTreeMap::new();
    if let Ok(rd) = std::fs::read_dir(home.join("prvd/specs/connections")) {
        for f in rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml")) {
            if let Some(ty) = std::fs::read_to_string(&f).ok().and_then(|t| serde_yaml::from_str::<ConnType>(&t).ok()).filter(|c| !c.ty.is_empty()) {
                types.insert(ty.ty.clone(), ty);
            }
        }
    }
    for d in std::iter::once(shared.shared.clone()).chain(families.iter().map(|f| home.join("config").join(f).join("connections"))) {
        for t in dirs(&d).iter().filter_map(|p| name(p)) {
            types.entry(t.clone()).or_insert_with(|| ConnType { ty: t, ..Default::default() });
        }
    }
    let tys: Vec<&ConnType> = types.values().collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (t, n, _, p) in shared.list(&tys) {
        if seen.insert(format!("{t}/{n}")) {
            out.push((t, n, p));
        }
    }
    for f in &families {
        let mut r = Resolver::new(home, Some(f));
        r.shared = shared.shared.clone();
        for (t, n, scope, p) in r.list(&tys) {
            if scope != ConnScope::Local {
                continue;
            }
            if seen.insert(format!("{t}/{n}")) {
                out.push((t, n, p));
            } else {
                out.push((t, format!("{n}@{f}"), p));
            }
        }
    }
    out
}

/// THE REGISTRY: the estate's providers, and what did not read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    pub instances: Vec<Instance>,
    pub catalogue: Catalogue,
    /// the files read
    pub sources: Vec<String>,
    /// what did not read (a broken connection file)
    pub problems: Vec<String>,
    /// the catalogue not read: every provider stands in the class other
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_problem: Option<String>,
}

impl Registry {
    pub fn get(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }
}

/// Apply a declaration to an instance (an override) or make one of it.
fn apply(d: &Declared, base: Option<Instance>, cat: &Catalogue) -> Instance {
    let mut i = base.unwrap_or_else(|| {
        let p = cat.provider_of(&d.provider, &d.provider);
        Instance {
            id: d.id.clone(),
            provider: if d.provider.is_empty() { d.id.split('/').next().unwrap_or(&d.id).to_string() } else { d.provider.clone() },
            title: d.id.clone(),
            class: p.map(|p| p.class.clone()).unwrap_or_else(|| OTHER.into()),
            subclass: p.map(|p| p.subclass.clone()).unwrap_or_default(),
            source: "hlth.yaml".into(),
            ..Default::default()
        }
    });
    if !d.provider.is_empty() {
        i.provider = d.provider.clone();
        if let Some(p) = cat.providers.get(&d.provider) {
            i.class = p.class.clone();
            i.subclass = p.subclass.clone();
        }
    }
    let set = |dst: &mut String, v: &str| {
        if !v.is_empty() {
            *dst = v.to_string();
        }
    };
    set(&mut i.title, &d.title);
    set(&mut i.class, &d.class);
    set(&mut i.subclass, &d.subclass);
    set(&mut i.url, &d.url);
    set(&mut i.ca_file, &d.ca_file);
    if d.login.is_some() {
        i.login = d.login.clone();
    }
    if !d.assets.is_empty() {
        i.assets = d.assets.clone();
    }
    i
}

/// THE REGISTRY of an installation.
pub fn registry(cfg: &ProvidersCfg, home: &Path) -> Registry {
    let cat_path = if cfg.catalogue.trim().is_empty() { home.join("prvd/specs/catalogs/providers.yaml") } else { PathBuf::from(cfg.catalogue.trim()) };
    let mut r = Registry::default();
    match std::fs::read_to_string(&cat_path) {
        Ok(t) => {
            r.catalogue = Catalogue::parse(&t);
            r.sources.push(cat_path.display().to_string());
        }
        Err(e) => r.catalogue_problem = Some(format!("{}: {e} — every provider stands in the class other", cat_path.display())),
    }
    if cfg.connections {
        for (t, n, p) in connection_files(home) {
            match std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display())).and_then(|text| from_connection(&t, &n, &text, &p, &r.catalogue)) {
                Ok(i) => {
                    r.sources.push(p.display().to_string());
                    r.instances.push(i);
                }
                Err(e) => r.problems.push(e),
            }
        }
    }
    for d in &cfg.list {
        let pos = r.instances.iter().position(|i| i.id == d.id);
        let base = pos.map(|p| r.instances[p].clone());
        let i = apply(d, base, &r.catalogue);
        match pos {
            Some(p) => r.instances[p] = i,
            None => r.instances.push(i),
        }
    }
    r.instances.sort_by(|a, b| (r.catalogue.rank(&a.class), &a.class, &a.subclass, &a.id).cmp(&(r.catalogue.rank(&b.class), &b.class, &b.subclass, &b.id)));
    r
}

// ── the read-only login calls ────────────────────────────────────────

/// The read-only call a connection type is known to answer, with the
/// secret field it takes: (path, auth, secret field).
pub fn known_login(ctype: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match ctype {
        "servicenow" => ("/api/now/table/sys_properties?sysparm_limit=1", "basic", "password"),
        "vault" => ("/v1/auth/token/lookup-self", "header:X-Vault-Token", "token"),
        "gitlab" => ("/api/v4/user", "header:PRIVATE-TOKEN", "token"),
        "kubernetes" => ("/api", "bearer", "token"),
        // Foreman/Katello (orcharhino, Satellite): a user's password or personal access token, basic
        t if foreman::is_type(t) => ("/api/status", "basic", "password"),
        _ => return None,
    })
}

/// The login call of an instance: (url, auth, user, secret reference) —
/// the declared one, the type's known one, else a generic GET of the
/// endpoint with its token (bearer) or user and password (basic).
pub fn login_call(i: &Instance) -> Option<(String, String, String, String)> {
    let base = if i.url.contains("://") {
        i.url.trim_end_matches('/').to_string()
    } else {
        let tls = i.endpoint().is_none_or(|(_, t)| t);
        format!("{}://{}", if tls { "https" } else { "http" }, i.url.trim_end_matches('/'))
    };
    let secret_of = |f: &str| i.secrets.iter().find(|s| s.field == f).map(|s| s.reference.clone());
    if let Some(l) = &i.login {
        if l.auth == "none" {
            return None;
        }
        let secret = if l.secret.is_empty() { secret_of("token").or_else(|| secret_of("password")).unwrap_or_default() } else { l.secret.clone() };
        let user = if l.user.is_empty() { i.user.clone() } else { l.user.clone() };
        return Some((format!("{base}{}", l.path), if l.auth.is_empty() { "bearer".into() } else { l.auth.clone() }, user, secret));
    }
    if i.url.is_empty() {
        return None;
    }
    let ctype = i.id.split('/').next().unwrap_or("");
    if let Some((path, auth, field)) = known_login(ctype) {
        let secret = secret_of(field)?;
        return Some((format!("{base}{path}"), auth.into(), i.user.clone(), secret));
    }
    if let Some(s) = secret_of("token").or_else(|| secret_of("api_key")) {
        return Some((base, "bearer".into(), String::new(), s));
    }
    if let (false, Some(s)) = (i.user.is_empty(), secret_of("password")) {
        return Some((base, "basic".into(), i.user.clone(), s));
    }
    None
}

/// A one-word secret reference resolved into memory (for the call only),
/// through the fleet's one grammar and resolution path (`fndn_prim::secret`,
/// as the family `hlth`): env:NAME · file:/abs/path (mode 0600, no
/// symlink) · vault:<connection>/<path>#<field> · credential:<name> ·
/// safe://<backend>/<path>#<field> (safe's resolver, its policy and audit).
/// A safe:// or vault: reference is resolved once per process (the node
/// agent's rounds do not start safe's resolver again); env: and file: are
/// read at each call (a rotated file counts at once). Never printed.
pub fn secret_value(reference: &str) -> Result<String, String> {
    use fndn_prim::SecretRef;
    let r = SecretRef::parse(reference).map_err(|e| e.to_string())?;
    let why = "a provider's read-only login";
    let text = |s: &fndn_prim::Secret| s.text().map(str::to_string).ok_or_else(|| format!("{}: the secret is no UTF-8 text", r.shown()));
    match r {
        SecretRef::Safe(_) | SecretRef::Vault { .. } => text(&*r.resolve_cached("hlth", why).map_err(|e| e.to_string())?),
        _ => text(&r.resolve("hlth", why).map_err(|e| e.to_string())?),
    }
}

// ── moni's status grid ───────────────────────────────────────────────

/// One trigger of an asset in moni's grid.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GridTrigger {
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub check: Option<String>,
    #[serde(default)]
    pub what: Option<String>,
    #[serde(default)]
    pub value: Option<f64>,
}

/// One asset of moni's grid (`aoex moni list assets --format json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GridAsset {
    pub asset: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub triggers: Vec<GridTrigger>,
}

pub fn parse_grid(text: &str) -> Result<Vec<GridAsset>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let a = v.get("assets").cloned().ok_or("no `assets` in moni's answer")?;
    serde_json::from_value(a).map_err(|e| e.to_string())
}

/// moni's grid now: (assets, the check about reading it).
pub fn read_grid(src: &MoniSource, limit: Duration) -> (Option<Vec<GridAsset>>, Option<Check>) {
    if src.off {
        return (None, None);
    }
    let (target, text) = if !src.file.trim().is_empty() {
        let f = src.file.trim();
        (f.to_string(), std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")))
    } else {
        let argv = if src.command.is_empty() { exec::argv(&["aoex-moni", "list", "assets", "--output", "json"]) } else { src.command.clone() };
        let o = exec::run(&argv, None, limit);
        if o.error.as_deref().is_some_and(|e| e.contains("No such file")) {
            // moni not installed here: no grid, nothing to say
            return (None, None);
        }
        (argv.join(" "), if o.ok() { Ok(o.stdout) } else { Err(o.why()) })
    };
    match text.and_then(|t| parse_grid(&t)) {
        Ok(g) => {
            let c = Check::new(SOURCES, "moni", Status::Pass, "command", &target).value(g.len() as u64, "assets").output(format!("moni's status grid read: {} assets", g.len()));
            (Some(g), Some(c))
        }
        Err(e) => (None, Some(Check::new(SOURCES, "moni", Status::Warn, "command", &target).output(format!("moni's status grid does not read — the providers' assets go unreported: {e}")).unseen(&[&format!("*/{COMPONENT}:signal"), &format!("*/{COMPONENT}:assets")]))),
    }
}

/// A moni state word → a status (`unknown` = warn: no data is no pass).
pub fn moni_status(word: &str) -> Status {
    match word {
        "critical" => Status::Fail,
        "warning" | "unknown" => Status::Warn,
        _ => Status::Pass,
    }
}

/// The assets of an instance: its declared prefixes, else those whose
/// name (after `#`) begins with its connection name or its host.
pub fn assets_of<'a>(i: &Instance, grid: &'a [GridAsset]) -> Vec<&'a GridAsset> {
    if !i.assets.is_empty() {
        return grid.iter().filter(|a| i.assets.iter().any(|p| a.asset.starts_with(p.as_str()))).collect();
    }
    let keys: Vec<String> = [i.name().to_ascii_lowercase(), i.host().split('.').next().unwrap_or("").to_ascii_lowercase()].into_iter().filter(|k| k.len() >= 2).collect();
    grid.iter()
        .filter(|a| {
            let n = a.asset.rsplit('#').next().unwrap_or(&a.asset).to_ascii_lowercase();
            keys.iter().any(|k| n == *k || n.starts_with(&format!("{k}.")) || n.starts_with(&format!("{k}-")) || n.starts_with(&format!("{k}/")) || n.starts_with(&format!("{k}:")))
        })
        .collect()
}

/// A trigger that is the provider's own health signal (obsv's API collector:
/// `<family>.health.state`, `api.up`).
pub fn is_signal(t: &GridTrigger) -> bool {
    let w = format!("{} {}", t.what.as_deref().unwrap_or(""), t.check.as_deref().unwrap_or("")).to_ascii_lowercase();
    w.contains("health") || w.split_whitespace().any(|x| x == "api.up" || x.ends_with(".api.up"))
}

// ── the status functions ─────────────────────────────────────────────

fn ck(i: &Instance, check: &str, s: Status, kind: &str, target: &str) -> Check {
    Check::new(COMPONENT, check, s, kind, target).about(&i.id)
}

/// REACH: the handshake (or why not). No endpoint configured = warn.
pub fn reach_check(i: &Instance, r: Option<Result<Duration, String>>) -> Check {
    let Some((hp, _)) = i.endpoint() else {
        return ck(i, "reach", Status::Warn, "port", "").output(format!("{}: no endpoint configured — nothing to reach", i.id));
    };
    match r {
        Some(Ok(d)) => ck(i, "reach", Status::Pass, "port", &hp).value(d.as_millis() as u64, "ms").output(format!("{hp} answers")),
        // (what was asked over that connection was not asked now)
        Some(Err(e)) => ck(i, "reach", Status::Fail, "port", &hp).output(format!("{} cannot be reached: {e}", i.id)).unseen(&[&format!("{}/{COMPONENT}:*", i.id)]),
        None => ck(i, "reach", Status::Warn, "port", &hp).output("not probed"),
    }
}

/// LOGIN: the HTTP code of the read-only call with the credential.
/// 2xx/3xx = accepted; 401/403 = refused (fail); no answer = fail (AO
/// cannot log in); another code = warn (not decided).
pub fn login_check(i: &Instance, url: &str, code: Option<u16>, error: Option<&str>) -> Check {
    let (s, o) = match (code, error) {
        (Some(c), _) if (200..400).contains(&c) => (Status::Pass, format!("the credentials are accepted (HTTP {c})")),
        (Some(c @ (401 | 403)), _) => (Status::Fail, format!("the credentials are refused (HTTP {c})")),
        (Some(c), _) => (Status::Warn, format!("HTTP {c} — the login is not decided")),
        (None, e) => (Status::Fail, format!("no answer to the login call — {}", e.unwrap_or("no answer"))),
    };
    ck(i, "login", s, "token", url).value(code.unwrap_or(0) as u64, "http").output(format!("{}: {o}", i.id))
}

/// LOGIN without a call: the secret references resolve (none = nothing needed).
pub fn secrets_check(i: &Instance, unreadable: &[String]) -> Check {
    let target = i.secrets.iter().map(|s| format!("{}={}", s.field, s.reference.split(':').next().unwrap_or(""))).collect::<Vec<_>>().join(",");
    if i.secrets.is_empty() {
        return ck(i, "login", Status::Pass, "secret", "").output(format!("{}: no credentials configured — nothing to log in with", i.id));
    }
    if unreadable.is_empty() {
        ck(i, "login", Status::Pass, "secret", &target).output(format!("{}: its secret references resolve (no read-only call known for the type; the login is not tried)", i.id))
    } else {
        ck(i, "login", Status::Fail, "secret", &target).output(format!("{}: a secret does not resolve — {}", i.id, unreadable.join("; ")))
    }
}

/// SIGNAL: the provider's own health readings (worst of them).
pub fn signal_check(i: &Instance, assets: &[&GridAsset]) -> Option<Check> {
    let sig: Vec<(&str, &GridTrigger)> = assets.iter().flat_map(|a| a.triggers.iter().filter(|t| is_signal(t)).map(move |t| (a.asset.as_str(), t))).collect();
    if sig.is_empty() {
        return None;
    }
    let worst = sig.iter().max_by_key(|(_, t)| moni_status(&t.state)).map(|(a, t)| (*a, *t)).unwrap();
    let s = moni_status(&worst.1.state);
    let what = worst.1.what.clone().or(worst.1.check.clone()).unwrap_or_default();
    let mut c = ck(i, "signal", s, "reading", &format!("moni {}", worst.0)).output(format!("{}: its own health — {what} on {} is {}", i.id, worst.0, worst.1.state));
    if let Some(v) = worst.1.value {
        c = c.value(v, "");
    }
    Some(c)
}

/// ASSETS: moni's state of the provider's assets (the signal triggers left out).
pub fn assets_check(i: &Instance, assets: &[&GridAsset]) -> Option<Check> {
    if assets.is_empty() {
        return None;
    }
    let mut by: BTreeMap<Status, Vec<String>> = BTreeMap::new();
    for a in assets {
        let rest: Vec<&GridTrigger> = a.triggers.iter().filter(|t| !is_signal(t)).collect();
        let s = if a.triggers.is_empty() { moni_status(&a.state) } else { Status::worst_of(rest.iter().map(|t| moni_status(&t.state))) };
        let word = if a.triggers.is_empty() { a.state.clone() } else { rest.iter().map(|t| t.state.clone()).max_by_key(|w| moni_status(w)).unwrap_or_else(|| "ok".into()) };
        by.entry(s).or_default().push(format!("{} {word}", a.asset));
    }
    let s = by.keys().max().copied().unwrap_or(Status::Pass);
    let n = assets.len();
    let mut o = format!("{}: moni watches {n} asset{}", i.id, if n == 1 { "" } else { "s" });
    for st in [Status::Fail, Status::Warn] {
        if let Some(v) = by.get(&st) {
            o.push_str(&format!("; {}", v.join(", ")));
        }
    }
    let ok = by.get(&Status::Pass).map(|v| v.len()).unwrap_or(0);
    if ok > 0 {
        o.push_str(&format!("; {ok} ok"));
    }
    Some(ck(i, "assets", s, "reading", "moni list assets").value(n as u64, "assets").output(o))
}

// ── the probes ───────────────────────────────────────────────────────

/// The checks of one provider now.
pub fn probe(i: &Instance, grid: Option<&[GridAsset]>, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let limit = Duration::from_secs(t.probe_timeout_s);
    let mut out = Vec::new();
    let ep = i.endpoint();
    let reach = ep.as_ref().map(|(hp, _)| exec::connect(hp, limit));
    let reached = matches!(reach, Some(Ok(_)));
    out.push(reach_check(i, reach));
    if let (Some((hp, true)), true) = (&ep, reached) {
        let cert = config::Certificate { endpoint: hp.clone(), ca_file: i.ca_file.clone(), ..Default::default() };
        let mut c = probes::certificate(&cert, t, now);
        c.component = COMPONENT.into();
        c.check = "tls".into();
        c.about = i.id.clone();
        out.push(c);
    }
    match login_call(i) {
        Some((url, auth, user, secret)) => match secret_value(&secret) {
            Ok(v) if reached || ep.is_none() => {
                let auth = probes::token_auth(&auth, &v, &user);
                // a provider's own CA (a Katello CA, a private PKI): the login call
                // verifies against it beside the system's store, as the tls check
                // does (found live: without it a self-signed chain is no answer;
                // with it alone a public chain is none)
                let trust = probes::Trust::new(&[&i.ca_file, &t.tls_ca_bundle]);
                if let Some(p) = &trust.problem {
                    out.push(ck(i, "login", Status::Fail, "token", &url).output(format!("{}: not tried — {p}", i.id)));
                } else {
                    let call = exec::Call { auth, ca_file: Some(trust.bundle()) };
                    let h = exec::get(&url, limit, Some(&call));
                    out.push(login_check(i, &url, h.code, h.error.as_deref()));
                }
            }
            Ok(_) => out.push(ck(i, "login", Status::Fail, "token", &url).output(format!("{}: not tried — the endpoint cannot be reached", i.id))),
            Err(e) => out.push(ck(i, "login", Status::Fail, "secret", &secret).output(format!("{}: the credential does not resolve — {e}", i.id))),
        },
        None => {
            let bad: Vec<String> = i.secrets.iter().filter_map(|s| secret_value(&s.reference).err().map(|e| format!("{}: {e}", s.field))).collect();
            out.push(secrets_check(i, &bad));
        }
    }
    // a login that fails says nothing of what is asked after it
    for c in out.iter_mut().filter(|c| c.check == "login" && c.status == Status::Fail) {
        c.unseen = vec![format!("{}/{COMPONENT}:*", i.id)];
    }
    // a product adapter: its own read-only API checks, once AO can log in
    if foreman::applies(i) && out.iter().all(|c| c.check != "login" || c.status != Status::Fail) && reached {
        out.extend(foreman::probe(i, t, now));
    }
    if let Some(g) = grid {
        let a = assets_of(i, g);
        out.extend(signal_check(i, &a));
        out.extend(assets_check(i, &a));
    }
    out
}

/// EVERY PROVIDER now, and the sources' checks. Nothing registered and
/// nothing broken: no check at all (an estate without providers has no
/// provider health to report).
pub fn probe_all(cfg: &ProvidersCfg, home: &Path, t: &Thresholds, now: DateTime<Utc>) -> Vec<Check> {
    let r = registry(cfg, home);
    if r.instances.is_empty() && r.problems.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Check> = vec![registry_check(&r)];
    let (grid, moni) = if r.instances.is_empty() { (None, None) } else { read_grid(&cfg.moni, Duration::from_secs(t.probe_timeout_s.max(10))) };
    out.extend(moni);
    for i in &r.instances {
        out.extend(probe(i, grid.as_deref(), t, now));
    }
    out
}

/// THE REGISTRY CHECK: the providers found; a connection file that does not
/// read or a catalogue that is missing is warn.
pub fn registry_check(r: &Registry) -> Check {
    let mut why: Vec<String> = r.problems.clone();
    why.extend(r.catalogue_problem.clone());
    let s = if why.is_empty() { Status::Pass } else { Status::Warn };
    let n = r.instances.len();
    let o = if why.is_empty() { format!("{n} providers registered") } else { format!("{n} providers registered; not read: {}", why.join("; ")) };
    Check::new(SOURCES, "registry", s, "registry", "prvd connections, hlth.yaml providers.list").value(n as u64, "providers").output(o)
}

// ── the roll-up: class › subclass › provider › check ─────────────────

/// One level of the provider tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// `providers`, a class key, `<class>/<subclass>`, a provider id
    pub name: String,
    pub title: String,
    /// providers · class · subclass · provider
    pub level: String,
    pub status: Status,
    /// the check that decided it
    pub reason: Option<String>,
    pub output: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// a provider's check keys
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// a provider's prvd provider id and endpoint
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
}

pub(crate) fn decide(children: &[Node]) -> (Status, Option<String>, String) {
    let worst = Status::worst_of(children.iter().map(|c| c.status));
    if worst == Status::Pass {
        return (worst, None, String::new());
    }
    let d = children.iter().filter(|c| c.status == worst).min_by_key(|c| c.reason.clone()).unwrap();
    // the deciding check's words travel up unchanged
    (worst, d.reason.clone(), d.output.clone())
}

/// Which check of a provider decides among equals: the root cause first —
/// it cannot be reached, then the login, the certificate, its own health,
/// its assets.
pub(crate) fn rank(check: &str) -> usize {
    ["reach", "login", "tls", "signal", "assets"].iter().position(|c| *c == check).unwrap_or(9)
}

/// THE PROVIDER ROLL-UP: a provider is as healthy as its worst check (an
/// unreachable one fails whatever moni says), a subclass as its worst
/// provider, a class as its worst subclass, the scope as its worst class;
/// the sources' checks stand beside the classes. A provider check not in
/// the registry stands in the class other.
pub fn rollup(r: &Registry, checks: &[Check]) -> Node {
    let mut by: BTreeMap<String, Vec<&Check>> = BTreeMap::new();
    for c in checks.iter().filter(|c| c.component == COMPONENT) {
        by.entry(c.about.clone()).or_default().push(c);
    }
    let mut metas: Vec<Instance> = r.instances.clone();
    for id in by.keys() {
        if r.get(id).is_none() {
            metas.push(Instance { id: id.clone(), provider: id.split('/').next().unwrap_or(id).into(), title: id.clone(), class: OTHER.into(), source: "reported".into(), ..Default::default() });
        }
    }
    // class → subclass → providers
    let mut tree: BTreeMap<(usize, String), BTreeMap<String, Vec<Node>>> = BTreeMap::new();
    for i in &metas {
        let cs: Vec<&Check> = by.get(&i.id).cloned().unwrap_or_default();
        let counted: Vec<&&Check> = cs.iter().filter(|c| c.counted()).collect();
        let worst = Status::worst_of(counted.iter().map(|c| c.status));
        let d = counted.iter().filter(|c| c.status == worst && worst != Status::Pass).min_by_key(|c| (rank(&c.check), c.key()));
        let node = Node {
            name: i.id.clone(),
            title: i.title.clone(),
            level: "provider".into(),
            status: if cs.is_empty() { Status::Pass } else { worst },
            reason: d.map(|c| c.key()),
            output: d.map(|c| c.output.clone()).unwrap_or_else(|| if cs.is_empty() { "not probed yet".into() } else { String::new() }),
            children: Vec::new(),
            checks: cs.iter().map(|c| c.key()).collect(),
            provider: i.provider.clone(),
            endpoint: i.endpoint().map(|(hp, _)| hp).unwrap_or_default(),
        };
        let node = if foreman::applies(i) { foreman::parts(node, &cs) } else { node };
        tree.entry((r.catalogue.rank(&i.class), i.class.clone())).or_default().entry(i.subclass.clone()).or_default().push(node);
    }
    let mut classes = Vec::new();
    for ((_, class), subs) in tree {
        let mut kids = Vec::new();
        for (sub, provs) in subs {
            if sub.is_empty() {
                kids.extend(provs);
                continue;
            }
            let (s, reason, output) = decide(&provs);
            kids.push(Node { name: format!("{class}/{sub}"), title: r.catalogue.subclass_title(&class, &sub), level: "subclass".into(), status: s, reason, output, children: provs, checks: Vec::new(), provider: String::new(), endpoint: String::new() });
        }
        let (s, reason, output) = decide(&kids);
        classes.push(Node { name: class.clone(), title: r.catalogue.class_title(&class), level: "class".into(), status: s, reason, output, children: kids, checks: Vec::new(), provider: String::new(), endpoint: String::new() });
    }
    let sources: Vec<&Check> = checks.iter().filter(|c| c.component == SOURCES).collect();
    if !sources.is_empty() {
        let worst = Status::worst_of(sources.iter().filter(|c| c.counted()).map(|c| c.status));
        let d = sources.iter().filter(|c| c.status == worst && worst != Status::Pass).min_by_key(|c| c.key());
        classes.push(Node { name: "sources".into(), title: "the sources (prvd's registry, moni's grid)".into(), level: "sources".into(), status: worst, reason: d.map(|c| c.key()), output: d.map(|c| c.output.clone()).unwrap_or_default(), children: Vec::new(), checks: sources.iter().map(|c| c.key()).collect(), provider: String::new(), endpoint: String::new() });
    }
    let (s, reason, output) = decide(&classes);
    Node { name: "providers".into(), title: "Provider health".into(), level: "providers".into(), status: s, reason, output, children: classes, checks: Vec::new(), provider: String::new(), endpoint: String::new() }
}

/// The path of a provider check in the tree: class, subclass, provider —
/// and a product's parts below it (orcharhino: server › proxy), the
/// deepest node that holds the check.
pub fn path_of<'a>(root: &'a Node, key: &str) -> Vec<&'a Node> {
    fn walk<'a>(n: &'a Node, key: &str, path: &mut Vec<&'a Node>) -> bool {
        path.push(n);
        for c in &n.children {
            if walk(c, key, path) {
                return true;
            }
        }
        if n.checks.iter().any(|k| k == key) {
            return true;
        }
        path.pop();
        false
    }
    let mut p = Vec::new();
    walk(root, key, &mut p);
    p
}

/// The class key of a provider (for the ledger and the event labels).
pub fn class_of(r: &Registry, id: &str) -> (String, String) {
    r.get(id).map(|i| (i.class.clone(), i.subclass.clone())).unwrap_or_else(|| (OTHER.into(), String::new()))
}

pub mod foreman;

#[cfg(test)]
mod tests;
