//! The binary before its commands exist: every one of them is known and deferred.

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
fn tx_list_answers_with_the_deferred_envelope() {
    assert_deferred(&["tx", "list", "--json"], "rachi.tx");
}

#[test]
fn every_command_is_known_and_deferred() {
    let cases: &[(&[&str], &str)] = &[
        (&["state"], "rachi.state"),
        (&["doctor"], "rachi.doctor"),
        (&["doctor", "--fix", "--dry-run"], "rachi.doctor"),
        (&["tx", "begin", "--who", "agent", "--dry-run"], "rachi.tx"),
        (&["tx", "commit"], "rachi.tx"),
        (&["tx", "rollback"], "rachi.tx"),
        (&["tx", "rollback", "some-id"], "rachi.tx"),
        (
            &["config", "get", "snapshots.snapboot.home"],
            "rachi.config",
        ),
        (
            &[
                "config",
                "set",
                "snapshots.snapboot.home",
                "true",
                "--dry-run",
            ],
            "rachi.config",
        ),
        (&["config", "validate"], "rachi.config"),
        (&["config", "diff"], "rachi.config"),
        (&["config", "reset", "--dry-run"], "rachi.config"),
        (&["schema", "errors"], "rachi.schema"),
        (&["schema", "state"], "rachi.state"),
        (&["schema", "doctor"], "rachi.doctor"),
        (&["schema", "tx"], "rachi.tx"),
        (&["schema", "config"], "rachi.config"),
    ];
    for (arguments, module) in cases {
        let mut with_json = arguments.to_vec();
        with_json.push("--json");
        assert_deferred(&with_json, module);
    }
}

#[test]
fn without_json_the_error_goes_to_stderr_with_the_same_code() {
    let output = run(&["tx", "list"]);
    assert_eq!(output.status.code(), Some(6));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("[module.deferred]"));
}
