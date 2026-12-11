//! The skeleton of `rachi pkg` and `rachi module`: the commands exist, parse
//! their arguments and say that they are not written yet.

mod common;

use common::{Sandbox, catalog};
use rachi_agent::ExitCode;
use rachi_agent::testing::assert_json_error;

#[test]
fn pkg_list_is_deferred_with_code_6() {
    let sandbox = Sandbox::new();
    let output = sandbox.rachi(&["pkg", "list"]);
    assert_eq!(output.status.code(), Some(6));
    let refusal = assert_json_error(&output, &catalog(), "module.deferred");
    assert_eq!(refusal.error.code, ExitCode::Unsupported);
    assert_eq!(refusal.error.details["module"], "pkg.pacman");
}

#[test]
fn the_source_named_by_via_is_the_module_that_is_deferred() {
    let sandbox = Sandbox::new();
    let output = sandbox.rachi(&["pkg", "install", "editor", "--via", "flatpak"]);
    let refusal = assert_json_error(&output, &catalog(), "module.deferred");
    assert_eq!(refusal.error.details["module"], "pkg.flatpak");
}

#[test]
fn a_deferred_command_leaves_the_system_as_it_was() {
    let sandbox = Sandbox::new();
    let before = sandbox.files();
    sandbox.rachi(&["pkg", "sync", "--prune"]);
    sandbox.rachi(&["module", "enable", "pkg.flatpak"]);
    assert_eq!(sandbox.files(), before);
}

#[test]
fn module_disable_names_the_module_it_was_asked_about() {
    let sandbox = Sandbox::new();
    let output = sandbox.rachi(&["module", "disable", "pkg.mise"]);
    let refusal = assert_json_error(&output, &catalog(), "module.deferred");
    assert_eq!(refusal.error.details["module"], "pkg.mise");
}
