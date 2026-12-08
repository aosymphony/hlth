//! OLD VS NEW: the gui check's account-store reader (hlth's own line reader
//! of `users.toml`, kept here only as the old side) against user's read-only
//! check (`usrl_lib::account_check::check_store_file`) the check runs now.
//!
//! Same: the records without a password and without a provider link (the
//! old reader's only finding), the record and link counts.
//! Expected divergences (the new side is user's whole rule, as `aoex usrm
//! check accounts`): a password that is no PHC string, a provider link
//! without its record, a link to a provider the identity file lacks; a
//! store that does not parse is an error (the old reader guessed from the
//! lines; a record op/usrm did not write — without `totp` — is one); `AO_USERS_FILE`
//! names the store (the old path was fixed).

use std::path::Path;

/// A store as op/usrm writes it: a local account with a PHC password, a
/// record a provider proves, a service account, a link to a namespaced name.
pub(crate) const CLEAN: &str = "[policy]\nfactors = 2\n\n[[users]]\nname = \"aoemg\"\npassword = \"$pbkdf2-sha256$i=600000,l=32$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g\"\ntotp = \"SEED\"\n\n[[users]]\nname = \"anna\"\npassword = \"\"\ntotp = \"\"\n\n[[users]]\nname = \"pkmg/olga\"\npassword = \"\"\ntotp = \"\"\n\n[[services]]\nname = \"probe\"\nkey = \"k\"\n\n[external.anna]\nprovider = \"kc\"\n\n[external.\"pkmg/olga\"]\nprovider = \"kc\"\n";

/// THE OLD SIDE: the reader the gui check had (a line reader of the form
/// op/usrm writes, no TOML library) — person records (name, has a password)
/// and the names its `[external.<name>]` tables link.
fn old_parse_account_store(text: &str) -> (Vec<(String, bool)>, Vec<String>) {
    let unquote = |s: &str| s.trim().trim_matches('"').to_string();
    let (mut users, mut linked) = (Vec::new(), Vec::new());
    let mut in_user = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_user = l == "[[users]]";
            if in_user {
                users.push((String::new(), false));
            } else if let Some(k) = l.strip_prefix("[external.").and_then(|r| r.strip_suffix(']')) {
                linked.push(unquote(k));
            }
            continue;
        }
        if !in_user {
            continue;
        }
        if let (Some((k, v)), Some(u)) = (l.split_once('='), users.last_mut()) {
            match k.trim() {
                "name" => u.0 = unquote(v),
                "password" => u.1 = !unquote(v).is_empty(),
                _ => {}
            }
        }
    }
    (users, linked)
}

/// The old finding: the names without a password and without a link.
fn old_unusable(text: &str) -> (Vec<String>, usize) {
    let (users, linked) = old_parse_account_store(text);
    let mut bad: Vec<String> = users.iter().filter(|(n, pw)| !pw && !linked.contains(n)).map(|(n, _)| n.clone()).collect();
    bad.sort();
    (bad, users.len())
}

fn new_check(dir: &Path, text: &str) -> usrl_lib::account_check::AccountCheck {
    let f = dir.join("users.toml");
    std::fs::write(&f, text).unwrap();
    usrl_lib::account_check::check_store_file(&f, &dir.join("identity.yaml")).expect("a store").expect("it parses")
}

fn new_kind(c: &usrl_lib::account_check::AccountCheck, kind: &str) -> Vec<String> {
    let mut v: Vec<String> = c.findings.iter().filter(|f| f.finding == kind).map(|f| f.account.clone()).collect();
    v.sort();
    v
}

#[test]
fn the_records_without_a_credential_are_the_same() {
    let d = tempfile::tempdir().unwrap();
    let copied = format!("{CLEAN}\n[[users]]\nname = \"bs29\"\npassword = \"\"\ntotp = \"\"\ngroups = [\"kc:/ao-users\"]\n\n[[users]]\nname = \"anja\"\npassword = \"\"\ntotp = \"\"\n");
    for text in [CLEAN.to_string(), copied] {
        let (old, n) = old_unusable(&text);
        let c = new_check(d.path(), &text);
        assert_eq!(new_kind(&c, "no-credential"), old, "{text}");
        assert_eq!(c.accounts, n);
        assert_eq!(c.findings.len(), old.len(), "nothing but the old finding on these stores");
        assert_eq!(c.linked, 2);
    }
}

#[test]
fn the_expected_divergences() {
    let d = tempfile::tempdir().unwrap();
    // a password that is no PHC string: the old reader saw a password
    let garbled = format!("{CLEAN}\n[[users]]\nname = \"garbled\"\npassword = \"not-a-phc\"\ntotp = \"\"\n");
    assert!(old_unusable(&garbled).0.is_empty());
    assert_eq!(new_kind(&new_check(d.path(), &garbled), "unreadable-password"), vec!["garbled"]);
    // a link without its record: the old reader did not look
    let ghost = format!("{CLEAN}\n[external.ghost]\nprovider = \"kc\"\n");
    assert!(old_unusable(&ghost).0.is_empty());
    assert_eq!(new_kind(&new_check(d.path(), &ghost), "link-without-record"), vec!["ghost"]);
    // a provider the identity file lacks (only with an identity file)
    std::fs::write(d.path().join("identity.yaml"), "providers:\n  - name: other\n    kind: keycloak\n    base_url: https://kc.example\n    realm: ao\n    client_id: ao-fleet\n    public_client: true\n").unwrap();
    let c = new_check(d.path(), CLEAN);
    assert_eq!(new_kind(&c, "unknown-provider"), vec!["anna", "pkmg/olga"]);
    assert!(old_unusable(CLEAN).0.is_empty());
    std::fs::remove_file(d.path().join("identity.yaml")).unwrap();
    // a store that does not parse: an error now (the old reader guessed)
    let f = d.path().join("users.toml");
    std::fs::write(&f, "[[users]]\nname = \"x\"\npassword = \n").unwrap();
    // (a record without its totp field is no store user reads either: an error, as user's own loader)
    assert!(usrl_lib::account_check::check_store_file(&f, &d.path().join("identity.yaml")).unwrap().is_err());
    assert_eq!(old_unusable("[[users]]\nname = \"x\"\npassword = \n").0, vec!["x"]);
}
