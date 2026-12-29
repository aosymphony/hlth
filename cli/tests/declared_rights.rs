//! The rights the family's commands declare, asked by the binary: the right to run
//! commands does not start, stop or restart a service of the estate.
#![cfg(unix)]

#[test]
fn every_declared_right_is_asked() {
    command_spec::access_test::declared_rights_are_asked(env!("CARGO_BIN_EXE_aoex-hlth"), concat!(env!("CARGO_MANIFEST_DIR"), "/../specs/run/cli/cli.yaml"));
}
