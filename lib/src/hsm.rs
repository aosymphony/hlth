//! THE NODE'S HSM — check `hsm` (component `node`): the PKCS#11 token the
//! node's services need (OpenBao's auto-unseal on a Nitrokey HSM 2) is
//! there, carries the expected label (and serial), holds the expected key
//! labels, and its user PIN is neither low nor on its final try nor locked.
//!
//! The facts come from fndn-pkcs11, read WITHOUT a PIN (a check never spends
//! a try). pcscd lets only an active session or root at a card reader, and
//! the agent gets no privilege (NoNewPrivileges, crate::reading): the node
//! kit's root unit `ao-hsm-read` (fleet/nodes/install/hsm-ro.sh) runs the
//! helper `/usr/local/libexec/ao-hsm-read` — `aoex-hlth show hsm --output
//! json` behind the header line — and publishes the answer in
//! `/run/ao-read/ao-hsm-read.out`; the agent reads it (as root: runs the
//! helper itself). The same facts answer `aoex hlth show hsm` and the
//! hardware-visit check (op/ao fleet/nodes/install/hw-visit-check.py).
//!
//! THE RULES (fndn_pkcs11::assess): the module does not answer, the token is
//! not there, another serial, the user PIN on its final try, locked or not
//! initialised, an expected key label missing = fail; the user PIN low (a
//! wrong PIN since the last good login), the SO PIN low/final/locked, two
//! tokens of the label = warn. The helper not installed or its reading old
//! = warn (the token goes unchecked). No `hsm:` block in hlth.yaml = no check.

use std::path::Path;

use fndn_pkcs11::{assess, worst, Expect, Finding, Level, ModuleFacts};
use serde::{Deserialize, Serialize};

use crate::check::Check;
use crate::config::Thresholds;
use crate::status::Status;

pub const HELPER: &str = "/usr/local/libexec/ao-hsm-read";
pub const HEADER: &str = "ao-hsm-read 1";
/// The published reading older than this is not the token's state now (the kit's timer writes it every 2 minutes).
pub const MAX_AGE_S: u64 = 600;

/// `hsm:` of hlth.yaml — what this node expects of its token.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HsmCfg {
    /// the token's label as the module shows it (OpenBao's kit: ao-unseal);
    /// empty = any initialised token
    #[serde(default)]
    pub token_label: String,
    /// the token's serial; empty = any
    #[serde(default)]
    pub serial: String,
    /// the labels of objects that must be on the token, visible without a
    /// login (the public key, a certificate): OpenBao's kit ao-openbao-unseal
    #[serde(default)]
    pub key_labels: Vec<String>,
    /// the helper (default /usr/local/libexec/ao-hsm-read)
    #[serde(default)]
    pub helper: String,
}

impl HsmCfg {
    pub fn expect(&self) -> Expect {
        Expect { token_label: self.token_label.clone(), serial: self.serial.clone(), key_labels: self.key_labels.clone() }
    }
    pub fn helper(&self) -> &str {
        if self.helper.trim().is_empty() {
            HELPER
        } else {
            self.helper.trim()
        }
    }
}

/// What `aoex hlth show hsm --output json` prints (and the helper publishes
/// behind its header line): the facts, the expectation it was judged
/// against, the findings and their worst level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub facts: ModuleFacts,
    #[serde(default)]
    pub expect: Expect,
    #[serde(default)]
    pub findings: Vec<Finding>,
    pub status: Level,
}

pub fn shown(facts: ModuleFacts, expect: Expect) -> Shown {
    let findings = assess(&facts, &expect);
    let status = worst(&findings);
    Shown { facts, expect, findings, status }
}

/// The helper's answer: the header line, then the JSON of [`Shown`]; only
/// its facts are taken (the agent judges them against its own `hsm:`).
pub fn parse(text: &str) -> Result<ModuleFacts, String> {
    let mut lines = text.splitn(2, '\n');
    let head = lines.next().unwrap_or("").trim();
    if head != HEADER {
        return Err(format!("not the helper's answer (first line `{head}`, expected `{HEADER}`)"));
    }
    let body = lines.next().unwrap_or("");
    let s: Shown = serde_json::from_str(body).map_err(|e| format!("the answer's JSON: {e}"))?;
    Ok(s.facts)
}

fn status_of(l: Level) -> Status {
    match l {
        Level::Ok => Status::Pass,
        Level::Warn => Status::Warn,
        Level::Fail => Status::Fail,
    }
}

/// The check from the facts: the worst finding decides; the output names
/// the findings that are not ok (all of them when every one is), the
/// detail lists every finding.
pub fn check(facts: &ModuleFacts, cfg: &HsmCfg) -> Check {
    let findings = assess(facts, &cfg.expect());
    let lvl = worst(&findings);
    let shown: Vec<&Finding> = if lvl == Level::Ok { findings.iter().collect() } else { findings.iter().filter(|f| f.level != Level::Ok).collect() };
    let output = shown.iter().map(|f| f.text.as_str()).collect::<Vec<_>>().join("; ");
    let detail = findings.iter().map(|f| format!("{} {}: {}", f.level.word(), f.check, f.text)).collect::<Vec<_>>().join("\n");
    let target = if cfg.token_label.is_empty() { facts.module.clone() } else { format!("{} token={}", facts.module, cfg.token_label) };
    Check::new("node", "hsm", status_of(lvl), "command", &target).output(output).detail(detail)
}

/// The check on this node: the helper's published answer (crate::reading),
/// judged against `hsm:`.
pub fn hsm(cfg: &HsmCfg, readings: &Path, t: &Thresholds) -> Check {
    let helper = cfg.helper();
    if !Path::new(helper).exists() && !crate::reading::published(readings, helper).exists() {
        return Check::new("node", "hsm", Status::Warn, "command", helper).output(format!("the helper {helper} is not installed — the HSM goes unchecked (fleet/nodes/install/hsm-ro.sh --apply)"));
    }
    let out = match crate::reading::read(helper, readings, std::time::Duration::from_secs(MAX_AGE_S), std::time::Duration::from_secs(t.probe_timeout_s.max(30))) {
        Ok((out, _)) => out,
        Err(why) => return Check::new("node", "hsm", Status::Warn, "command", helper).output(format!("{why} (fleet/nodes/install/hsm-ro.sh --apply)")),
    };
    match parse(&out) {
        Ok(facts) => check(&facts, cfg),
        Err(e) => Check::new("node", "hsm", Status::Warn, "command", helper).output(format!("the helper's answer does not read: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = include_str!("../../specs/test/cli/fixtures/hsm/good.out");
    const LOW: &str = include_str!("../../specs/test/cli/fixtures/hsm/count-low.out");
    const LOCKED: &str = include_str!("../../specs/test/cli/fixtures/hsm/locked.out");
    const NONE: &str = include_str!("../../specs/test/cli/fixtures/hsm/no-token.out");

    fn cfg() -> HsmCfg {
        HsmCfg { token_label: "ao-unseal".into(), key_labels: vec!["ao-openbao-unseal".into()], ..Default::default() }
    }

    #[test]
    fn the_recorded_answers_judge() {
        let c = check(&parse(GOOD).unwrap(), &cfg());
        assert_eq!(c.status, Status::Pass, "{c:?}");
        assert!(c.output.contains("token \"ao-unseal\"") && c.detail.contains("ok key:ao-openbao-unseal"), "{c:?}");
        let c = check(&parse(LOW).unwrap(), &cfg());
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("count low") && !c.output.contains("in slot"), "only the findings that are not ok: {}", c.output);
        let c = check(&parse(LOCKED).unwrap(), &cfg());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("LOCKED"));
        let c = check(&parse(NONE).unwrap(), &cfg());
        assert_eq!(c.status, Status::Fail);
        assert!(c.output.contains("no token \"ao-unseal\""));
    }

    #[test]
    fn a_missing_key_label_fails_and_no_label_takes_any_token() {
        let c = check(&parse(GOOD).unwrap(), &HsmCfg { key_labels: vec!["other".into()], ..cfg() });
        assert_eq!(c.status, Status::Fail);
        let c = check(&parse(GOOD).unwrap(), &HsmCfg::default());
        assert_eq!(c.status, Status::Pass);
    }

    #[test]
    fn answers_that_are_not_the_helpers_are_refused() {
        assert!(parse("{}").unwrap_err().contains("not the helper's answer"));
        assert!(parse("ao-hsm-read 1\nnot json").unwrap_err().contains("JSON"));
    }

    #[test]
    fn the_helper_missing_or_its_reading_old_warns() {
        let d = tempfile::tempdir().unwrap();
        let c = hsm(&HsmCfg { helper: "/nonexistent/ao-hsm-read".into(), ..cfg() }, d.path(), &Thresholds::default());
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("hsm-ro.sh --apply"), "{}", c.output);
        // a fresh published reading is taken without running anything
        std::fs::write(d.path().join("ao-hsm-read.out"), LOW).unwrap();
        let c = hsm(&HsmCfg { helper: "/nonexistent/ao-hsm-read".into(), ..cfg() }, d.path(), &Thresholds::default());
        assert_eq!(c.status, Status::Warn);
        assert!(c.output.contains("count low"), "{}", c.output);
    }

    #[test]
    fn the_shown_answer_round_trips() {
        let s = shown(parse(GOOD).unwrap(), cfg().expect());
        assert_eq!(s.status, Level::Ok);
        let text = format!("{HEADER}\n{}", serde_json::to_string_pretty(&s).unwrap());
        assert_eq!(parse(&text).unwrap(), s.facts);
    }
}
