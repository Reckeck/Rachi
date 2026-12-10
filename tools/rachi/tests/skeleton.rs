//! The commands that are declared and not written yet: each is known and deferred.

use std::process::{Command, Output};

use rachi_agent::ErrorCatalog;
use rachi_agent::testing::assert_json_error;

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rachi"))
        .args(arguments)
        .output()
        .expect("rachi starts")
}

fn assert_deferred(arguments: &[&str], module: &str) {
    let envelope = assert_json_error(&run(arguments), &ErrorCatalog::core(), "module.deferred");
    assert_eq!(envelope.error.code.as_u8(), 6, "{arguments:?}");
    assert_eq!(envelope.error.details["module"], module, "{arguments:?}");
}

#[test]
fn every_unwritten_command_is_known_and_deferred() {
    let cases: &[(&[&str], &str)] = &[
        (&["doctor"], "rachi.doctor"),
        (&["doctor", "--fix", "--dry-run"], "rachi.doctor"),
        (&["schema", "doctor"], "rachi.doctor"),
    ];
    for (arguments, module) in cases {
        let mut with_json = arguments.to_vec();
        with_json.push("--json");
        assert_deferred(&with_json, module);
    }
}
