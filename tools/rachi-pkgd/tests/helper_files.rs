//! The files that install the helper name what the code names.

use std::path::Path;

use rachi_pkgd::helper::service::{ACTION, BUS_NAME};

fn file(name: &str) -> String {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../distributions/arch/packaging/pkg-helper")
        .join(name);
    std::fs::read_to_string(directory).unwrap()
}

fn holds(text: &str, line: &str) {
    assert!(
        text.lines().any(|found| found.trim() == line),
        "no line `{line}` in:\n{text}"
    );
}

#[test]
fn the_bus_starts_the_unit_that_owns_the_name() {
    let activation = file(&format!("{BUS_NAME}.service"));
    holds(&activation, &format!("Name={BUS_NAME}"));
    holds(&activation, "SystemdService=rachi-pkg-helper.service");
    holds(
        &file("rachi-pkg-helper.service"),
        &format!("BusName={BUS_NAME}"),
    );
}

#[test]
fn only_root_owns_the_name_and_anybody_calls_it() {
    let policy = file(&format!("{BUS_NAME}.conf"));
    holds(&policy, &format!(r#"<allow own="{BUS_NAME}"/>"#));
    holds(
        &policy,
        &format!(r#"<allow send_destination="{BUS_NAME}"/>"#),
    );
    assert_eq!(policy.matches("<allow own=").count(), 1);
}

#[test]
fn the_action_is_the_one_the_helper_asks_for_and_shows_the_operation() {
    let policy = file("org.rachi.pkg.policy");
    holds(&policy, &format!(r#"<action id="{ACTION}">"#));
    assert!(policy.contains("$(operation)"));
    assert!(!policy.contains(">yes<"));
}
