//! The parsers over the recordings of experiment E3.

use rachi_pkg_backend_mise::failure::{self, Failure};
use rachi_pkg_backend_mise::listing;
use rachi_pkg_backend_mise::progress::done_tool;

mod common;
use common::{recorded, text};

#[test]
fn a_configured_tool_is_read_with_its_request() {
    let tools = listing::parse_tools(&text("ls-json-after-file-url")).unwrap();
    insta::assert_debug_snapshot!(tools);
    assert!(
        listing::parse_tools(&text("ls-json-empty"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_configured_tool_that_is_not_on_the_disk_is_not_installed() {
    let tools = listing::parse_tools(&text("ls-json-missing")).unwrap();
    assert!(!tools["http:hello"][0].installed);
}

#[test]
fn a_version_nobody_requests_has_no_request() {
    let tools = listing::parse_tools(&text("ls-installed-after-remove")).unwrap();
    let entry = &tools["http:hello"][0];
    assert!(entry.installed);
    assert_eq!(entry.requested_version, None);
    assert_eq!(entry.source, None);
}

#[test]
fn outdated_is_empty_for_http_and_has_both_versions_for_a_registry_tool() {
    assert!(
        listing::parse_outdated(&text("outdated-json"))
            .unwrap()
            .is_empty()
    );
    let outdated = listing::parse_outdated(&text("outdated-registry")).unwrap();
    assert_eq!(outdated["jq"].current.as_deref(), Some("1.7.1"));
    assert_eq!(outdated["jq"].latest, "1.8.0");
}

#[test]
fn text_of_another_shape_is_refused() {
    let error = listing::parse_tools("not json").unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
}

#[test]
fn every_recorded_failure_is_told_apart() {
    let kind = |name: &str| failure::kind_of(&recorded(name, 1));
    assert_eq!(kind("use-latest"), Failure::NotFound);
    assert_eq!(kind("use-missing-file"), Failure::NotFound);
    assert_eq!(kind("use-registry-tool-offline"), Failure::NoNetwork);
    assert_eq!(kind("use-no-url"), Failure::Other);
    assert_eq!(kind("use-with-checksum-bad"), Failure::Other);
}

#[test]
fn the_failed_tool_is_the_one_the_error_line_names() {
    let failed = |name: &str| failure::failed_tool(&recorded(name, 1));
    assert_eq!(failed("use-missing-file").as_deref(), Some("http:bye"));
    assert_eq!(failed("use-latest").as_deref(), Some("http:hello"));
    assert_eq!(
        failed("use-registry-tool-offline").as_deref(),
        Some("aqua:jqlang/jq")
    );
}

#[test]
fn the_last_lines_leave_out_the_bar_the_footer_and_the_warnings() {
    insta::assert_snapshot!(
        "checksum",
        failure::last_lines(&recorded("use-with-checksum-bad", 1))
    );
    insta::assert_snapshot!(
        "offline",
        failure::last_lines(&recorded("use-registry-tool-offline", 1))
    );
    insta::assert_snapshot!("no_url", failure::last_lines(&recorded("use-no-url", 1)));
}

#[test]
fn a_finished_tool_is_one_step_and_nothing_else_is() {
    let tools = |name: &str| -> Vec<String> {
        recorded(name, 0)
            .stderr
            .split(|byte| *byte == b'\n')
            .filter_map(|line| done_tool(&String::from_utf8_lossy(line)).map(str::to_owned))
            .collect()
    };
    assert_eq!(tools("use-file-url"), ["http:hello"]);
    assert_eq!(tools("uninstall-all"), ["http:hello"]);
    assert_eq!(tools("use-again"), Vec::<String>::new());
    assert_eq!(tools("use-missing-file"), Vec::<String>::new());
}
