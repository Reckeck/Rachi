//! A command line the parser refuses is invalid input like any other.

use std::process::Command;

use rachi_agent::ErrorCatalog;
use rachi_agent::testing::assert_json_error;

#[test]
fn a_line_the_parser_refuses_is_invalid_input_in_the_form_that_was_asked_for() {
    let binary = env!("CARGO_BIN_EXE_rachi-install");
    let asked = Command::new(binary)
        .args(["--json", "--no-such-flag"])
        .output()
        .expect("rachi-install starts");
    assert_eq!(asked.status.code(), Some(2));
    assert_json_error(&asked, &ErrorCatalog::core(), "input.invalid");

    let plain = Command::new(binary)
        .arg("--no-such-flag")
        .output()
        .expect("rachi-install starts");
    assert_eq!(plain.status.code(), Some(2));
    assert!(plain.stdout.is_empty());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("--no-such-flag"));

    let help = Command::new(binary)
        .arg("--help")
        .output()
        .expect("rachi-install starts");
    assert_eq!(help.status.code(), Some(0));
}
