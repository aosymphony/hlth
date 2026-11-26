//! THE ESTATE-WIDE FILES — the same on every node or drifted (op/ao
//! `specs/install/estate-sync.yaml`, the declaration `fleet/nodes/estate-sync.py`
//! checks and copies by).
//!
//! - **The digest.** Every entry of class `estate` and kind `config` is
//!   digested on this node (the component `estate`, the check
//!   `digest:<id>`, its observed value the digest): the files of its
//!   pattern, comment and blank lines of a configuration file left out, its
//!   `part` alone where it names one. A secret is never digested here — its
//!   comparison is the operator's (`estate-sync.py check`).
//! - **The drift.** After the peers answered, each digest is compared with
//!   the same check of every peer: a difference is a WARN `drift:<id>`
//!   naming the nodes that differ and the command that copies; the same
//!   everywhere is a PASS. A peer that does not report the digest (an older
//!   agent, the entry not installed there) is left out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::agent::PeerSeen;
use crate::check::Check;
use crate::status::Status;

/// The component of the estate checks.
pub const COMPONENT: &str = "estate";

/// One entry of the declaration this agent digests.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub root: String,
    pub path: String,
    pub part: String,
}

/// The entries of the declaration that are estate-wide configuration
/// (class `estate`, kind `config`).
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let entries = v.get("entries").and_then(|e| e.as_sequence()).ok_or("no `entries`")?;
    let s = |e: &serde_yaml::Value, k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut out = Vec::new();
    for e in entries {
        if s(e, "id").is_empty() || s(e, "path").is_empty() {
            return Err("an entry without an id or a path".into());
        }
        let kind = if s(e, "kind").is_empty() { "config".to_string() } else { s(e, "kind") };
        if s(e, "class") != "estate" || kind != "config" {
            continue;
        }
        let root = if s(e, "root").is_empty() { "home".to_string() } else { s(e, "root") };
        out.push(Entry { id: s(e, "id"), root, path: s(e, "path"), part: s(e, "part") });
    }
    Ok(out)
}

/// Where the declaration is: the configured path, else the installed ao
/// family's copy.
pub fn inventory_path(configured: &str, home: &Path) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        return Some(PathBuf::from(configured.trim()));
    }
    Some(home.join("ao/specs/install/estate-sync.yaml")).filter(|p| p.is_file())
}

/// FNV-1a, 64 bits: a digest to compare by, not a seal (no secret is digested).
pub fn fnv(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

const COMMENTED: [&str; 6] = [".yaml", ".yml", ".toml", ".env", ".conf", ".map"];

/// A configuration file without its comment and blank lines; any other as it is.
pub fn normalized(text: &str, path: &str) -> String {
    if !COMMENTED.iter().any(|x| path.ends_with(x)) {
        return text.to_string();
    }
    text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n")
}

/// The text without the generated block `# >>> <block>` … `# <<< <block>`.
pub fn strip_block(text: &str, block: &str) -> String {
    let (start, end) = (format!("# >>> {block}"), format!("# <<< {block}"));
    let mut out = String::new();
    let mut inside = false;
    for l in text.split_inclusive('\n') {
        if !inside && l.starts_with(&start) {
            inside = true;
            out.push_str("\0BLOCK\0\n");
            continue;
        }
        if inside {
            if l.starts_with(&end) {
                inside = false;
            }
            continue;
        }
        out.push_str(l);
    }
    out
}

/// The compared bytes of one file of an entry.
pub fn part_of(text: &str, part: &str, path: &str) -> String {
    let (how, name) = part.split_once(':').unwrap_or(("", ""));
    match how {
        "strip" => normalized(&strip_block(text, name), path),
        "json" => serde_json::from_str::<serde_json::Value>(text).ok().and_then(|v| v.get(name).cloned()).map(|v| v.to_string()).unwrap_or_else(|| "NONE".into()),
        "toml" => toml_table(text, name),
        _ => normalized(text, path),
    }
}

/// The lines of one table of a TOML file (`[name]` up to the next table),
/// comments and blank lines left out — compared as text.
fn toml_table(text: &str, name: &str) -> String {
    let head = format!("[{name}]");
    let mut inside = false;
    let mut out = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            inside = t == head;
            continue;
        }
        if inside && !t.is_empty() && !t.starts_with('#') {
            out.push(t.to_string());
        }
    }
    if out.is_empty() {
        "NONE".into()
    } else {
        out.join("\n")
    }
}

/// THIS NODE'S DIGESTS: one check per entry.
pub fn digests(entries: &[Entry], home: &Path, data: &Path, plane: &Path) -> Vec<Check> {
    let mut out = Vec::new();
    for e in entries {
        let (root, label) = match e.root.as_str() {
            "data" => (data, "$AO_DATA"),
            "plane" => (plane, "the estate store"),
            _ => (home, "$AO_HOME"),
        };
        let files = crate::probes::expand(root, &e.path);
        let mut buf = Vec::new();
        let mut n = 0u64;
        for f in files.iter().filter(|f| f.is_file()) {
            let rel = f.strip_prefix(root).unwrap_or(f).display().to_string();
            let Ok(text) = std::fs::read_to_string(f) else { continue };
            buf.extend_from_slice(rel.as_bytes());
            buf.push(0);
            buf.extend_from_slice(part_of(&text, &e.part, &rel).as_bytes());
            buf.push(0);
            n += 1;
        }
        let d = if n == 0 { "absent".to_string() } else { fnv(&buf) };
        let target = format!("{label}/{}", e.path);
        out.push(
            Check::new(COMPONENT, &format!("digest:{}", e.id), Status::Pass, "digest", &target)
                .value(d.clone(), "digest")
                .output(format!("{}: {d} ({n} file(s){})", e.id, if e.part.is_empty() { String::new() } else { format!(", part {}", e.part) })),
        );
    }
    out
}

/// THE DRIFT: this node's digests against every peer's.
pub fn drift(own: &[Check], peers: &BTreeMap<String, PeerSeen>) -> Vec<Check> {
    let mut out = Vec::new();
    for c in own.iter().filter(|c| c.component == COMPONENT && c.check.starts_with("digest:")) {
        let id = c.check.trim_start_matches("digest:");
        let mine = c.value.as_ref().and_then(|v| v.as_str()).unwrap_or("");
        let mut same = Vec::new();
        let mut differ = Vec::new();
        for (peer, seen) in peers {
            let Some(a) = &seen.answer else { continue };
            let theirs = a.checks.iter().find(|x| x.component == COMPONENT && x.check == c.check && (x.about.is_empty() || x.about == *peer)).and_then(|x| x.value.as_ref()).and_then(|v| v.as_str()).map(str::to_string);
            match theirs {
                Some(t) if t == mine => same.push(peer.clone()),
                Some(t) => differ.push(format!("{peer} {t}")),
                None => {}
            }
        }
        if same.is_empty() && differ.is_empty() {
            continue;
        }
        let k = Check::new(COMPONENT, &format!("drift:{id}"), if differ.is_empty() { Status::Pass } else { Status::Warn }, "digest", &c.probe.target);
        out.push(if differ.is_empty() {
            k.output(format!("{id}: the same on {} as here ({mine})", same.join(", ")))
        } else {
            k.value(differ.len() as u64, "nodes").output(format!(
                "{id} differs: here {mine}, {} — the estate-wide copy drifted (fleet/nodes/estate-sync.py check; apply --from <the node that is right>)",
                differ.join(", ")
            ))
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Answer;
    use chrono::Utc;

    const DECL: &str = "entries:\n\
- {id: ports, class: estate, root: data, path: ao/fgui-ports.map, kind: config}\n\
- {id: rules, class: estate, path: config/moni/rules.yaml, part: 'strip:estate-obs', kind: config}\n\
- {id: policy, class: estate, root: data, path: ao/users.toml, part: 'toml:policy', kind: config}\n\
- {id: keys, class: estate, path: config/ai/keys.env, kind: secret}\n\
- {id: own, class: node, path: config/hlth/hlth.yaml, kind: config}\n";

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn node(d: &Path, ports: &str, block: &str, policy: &str) -> Vec<Check> {
        let (h, a) = (d.join("home"), d.join("data"));
        write(&a, "ao/fgui-ports.map", ports);
        write(&h, "config/moni/rules.yaml", &format!("# head\n- id: storage\n# >>> estate-obs\n{block}\n# <<< estate-obs\n"));
        write(&a, "ao/users.toml", &format!("[policy]\nfactors = {policy}\n[users.someone]\nhash = \"x{block}\"\n"));
        write(&h, "config/ai/keys.env", "KEY=secret\n");
        digests(&parse(DECL).unwrap(), &h, &a, &d.join("plane"))
    }

    fn peer(name: &str, checks: Vec<Check>) -> (String, PeerSeen) {
        let checks = checks.into_iter().map(|c| c.about(name)).collect();
        (name.to_string(), PeerSeen { answer: Some(Answer::of(&format!("hlth@{name}"), Utc::now(), checks)), ..Default::default() })
    }

    #[test]
    fn only_estate_configuration_is_digested_never_a_secret() {
        let e = parse(DECL).unwrap();
        assert_eq!(e.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["ports", "rules", "policy"]);
    }

    #[test]
    fn node_blocks_and_accounts_are_no_drift_a_port_is() {
        let (a, b, c) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mine = node(a.path(), "ao 7820\nprot 7862\n", "- id: estate-host-ao01", "2");
        let same = node(b.path(), "# a comment\nao 7820\nprot 7862\n", "- id: estate-host-ao02", "2");
        let other = node(c.path(), "ao 7820\nprot 7833\n", "- id: estate-host-ao03", "2");
        let peers: BTreeMap<String, PeerSeen> = [peer("ao02", same), peer("ao03", other)].into_iter().collect();
        let d = drift(&mine, &peers);
        let by = |id: &str| d.iter().find(|c| c.check == format!("drift:{id}")).unwrap().clone();
        assert_eq!(by("ports").status, Status::Warn);
        assert!(by("ports").output.contains("ao03") && !by("ports").output.contains("ao02 "), "{}", by("ports").output);
        assert_eq!(by("rules").status, Status::Pass, "the generated block is each node's own");
        assert_eq!(by("policy").status, Status::Pass, "the accounts are each node's own, the policy is not");
    }

    #[test]
    fn a_peer_without_the_digest_is_left_out() {
        let a = tempfile::tempdir().unwrap();
        let mine = node(a.path(), "ao 7820\n", "-", "2");
        let peers: BTreeMap<String, PeerSeen> = [peer("ao02", vec![]), ("ao03".to_string(), PeerSeen::default())].into_iter().collect();
        assert!(drift(&mine, &peers).is_empty());
    }

    #[test]
    fn an_absent_file_is_a_digest_too() {
        let d = tempfile::tempdir().unwrap();
        let c = digests(&parse(DECL).unwrap(), &d.path().join("h"), &d.path().join("d"), &d.path().join("p"));
        assert!(c.iter().all(|c| c.value.as_ref().and_then(|v| v.as_str()) == Some("absent")));
    }
}
