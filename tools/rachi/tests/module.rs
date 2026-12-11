//! `rachi module list|info` and `rachi schema modules` through the binary,
//! on a system in a temporary directory.

mod common;

use std::process::Output;

use common::{ROOT_UID, Sandbox, USER_UID, catalog};
use rachi_agent::ExitCode;
use rachi_agent::testing::{assert_json_error, assert_json_ok};
use serde_json::Value;

const MODULES: &str = "usr/share/rachi/modules";

fn manifest(sandbox: &Sandbox, kind: &str, id: &str, extra: &str) {
    sandbox.put(
        &format!("{MODULES}/{kind}/{id}.toml"),
        &format!("id = \"{id}\"\nkind = \"{kind}\"\ncontract = 1\n{extra}"),
    );
}

fn several_modules(sandbox: &Sandbox) {
    manifest(sandbox, "fs", "btrfs", "caps = [\"snapshot.boot\"]\n");
    manifest(
        sandbox,
        "pkg",
        "flatpak",
        "caps = [\"pkg.search\"]\nconflicts = [\"pkg.aur\"]\n",
    );
    manifest(
        sandbox,
        "pkg",
        "aur",
        "caps = [\"pkg.search\", \"pkg.rollback\"]\n",
    );
    manifest(sandbox, "pkg", "mise", "requires = [\"pkg.flatpak\"]\n");
    sandbox.put(
        "etc/rachi/modules.toml",
        "schema = 1\nenabled = [\"fs.btrfs\"]\n",
    );
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.flatpak\"]\n");
}

fn broken_files(sandbox: &Sandbox) {
    manifest(sandbox, "pkg", "aur", "");
    sandbox.put(&format!("{MODULES}/pkg/bad.toml"), "id = [");
    sandbox.put(
        &format!("{MODULES}/pkg/misplaced.toml"),
        "id = \"other\"\nkind = \"pkg\"\ncontract = 1\n",
    );
    sandbox.put(
        &format!("{MODULES}/pkg/odd.toml"),
        "id = \"odd\"\nkind = \"pkg\"\ncontract = 1\ncaps = [\"pkg.nothing\"]\n",
    );
    sandbox.put(&format!("{MODULES}/gaming/eac.toml"), "id = \"eac\"\n");
    sandbox.put(&format!("{MODULES}/README"), "not a module\n");
}

fn enabled_but_missing(sandbox: &Sandbox) {
    manifest(sandbox, "pkg", "aur", "");
    sandbox.put(
        "etc/rachi/modules.toml",
        "schema = 1\nenabled = [\"fs.btrfs\"]\n",
    );
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.aur\", \"pkg.gone\"]\n");
}

fn plain(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn list_json(sandbox: &Sandbox, extra: &[&str]) -> Value {
    let mut arguments = vec!["module", "list"];
    arguments.extend(extra);
    assert_json_ok(&sandbox.rachi(&arguments), ExitCode::Ok)
}

fn addresses(listing: &Value) -> Vec<&str> {
    listing["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|module| module["address"].as_str().unwrap())
        .collect()
}

#[test]
fn an_empty_system_lists_nothing_and_says_so() {
    let sandbox = Sandbox::new();
    insta::assert_json_snapshot!("list_empty", list_json(&sandbox, &[]));
    insta::assert_snapshot!(
        "list_empty_text",
        plain(&sandbox.rachi_plain(&["module", "list"]))
    );
}

#[test]
fn several_modules_are_listed_in_order_with_their_lists() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let listing = list_json(&sandbox, &[]);
    assert_eq!(
        addresses(&listing),
        ["fs.btrfs", "pkg.aur", "pkg.flatpak", "pkg.mise"]
    );
    insta::assert_json_snapshot!("list_several", listing);
    insta::assert_snapshot!(
        "list_several_text",
        plain(&sandbox.rachi_plain(&["module", "list"]))
    );
}

#[test]
fn a_kind_narrows_the_list_and_the_findings() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let listing = list_json(&sandbox, &["--kind", "fs"]);
    assert_eq!(addresses(&listing), ["fs.btrfs"]);
    assert_eq!(listing["findings"], serde_json::json!([]));
    let none = list_json(&sandbox, &["--kind", "wm"]);
    assert_eq!(addresses(&none), Vec::<&str>::new());
}

#[test]
fn a_kind_nobody_knows_is_invalid_input() {
    let sandbox = Sandbox::new();
    let refusal = assert_json_error(
        &sandbox.rachi(&["module", "list", "--kind", "gaming"]),
        &catalog(),
        "input.invalid",
    );
    assert_eq!(refusal.error.code, ExitCode::InvalidInput);
}

#[test]
fn broken_files_are_listed_and_the_rest_is_still_read() {
    let sandbox = Sandbox::new();
    broken_files(&sandbox);
    let listing = list_json(&sandbox, &[]);
    assert_eq!(addresses(&listing), ["pkg.aur", "pkg.odd", "pkg.other"]);
    insta::assert_json_snapshot!("list_broken", listing);
    insta::assert_snapshot!(
        "list_broken_text",
        plain(&sandbox.rachi_plain(&["module", "list"]))
    );
}

#[test]
fn an_enabled_module_that_is_not_installed_is_shown_as_such() {
    let sandbox = Sandbox::new();
    enabled_but_missing(&sandbox);
    let listing = list_json(&sandbox, &[]);
    insta::assert_json_snapshot!("list_missing", listing);
    insta::assert_snapshot!(
        "list_missing_text",
        plain(&sandbox.rachi_plain(&["module", "list"]))
    );
}

#[test]
fn findings_do_not_change_the_exit_code_and_a_normal_user_may_ask() {
    let sandbox = Sandbox::new();
    enabled_but_missing(&sandbox);
    for arguments in [&["module", "list"][..], &["module", "info", "pkg.aur"]] {
        assert_json_ok(&sandbox.rachi_as(USER_UID, arguments), ExitCode::Ok);
    }
}

#[test]
fn without_a_home_only_the_system_s_list_is_read_and_the_output_says_so() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let mut command = sandbox.command(ROOT_UID, &["module", "list"]);
    command.env_remove("HOME").env_remove("XDG_CONFIG_HOME");
    let text = plain(&command.output().unwrap());
    assert!(text.contains("only the system's list"), "{text}");
    assert!(text.contains("fs.btrfs     system"), "{text}");
    assert!(!text.contains("user"), "{text}");

    let mut command = sandbox.command(ROOT_UID, &["module", "list", "--json"]);
    command.env_remove("HOME").env_remove("XDG_CONFIG_HOME");
    let listing = assert_json_ok(&command.output().unwrap(), ExitCode::Ok);
    assert_eq!(listing["user_list_read"], false);
    assert_eq!(listing["modules"][2]["enabled"], false);
}

#[test]
fn the_output_does_not_name_the_user_s_home() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let home = sandbox.home().display().to_string();
    for arguments in [&["module", "list"][..], &["module", "info", "pkg.flatpak"]] {
        let json = String::from_utf8(sandbox.rachi(arguments).stdout).unwrap();
        let text = plain(&sandbox.rachi_plain(arguments));
        assert!(
            !json.contains(&home) && !text.contains(&home),
            "{arguments:?}"
        );
    }
}

#[test]
fn info_gives_the_manifest_where_it_is_enabled_and_its_neighbours() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let info = assert_json_ok(
        &sandbox.rachi(&["module", "info", "pkg.flatpak"]),
        ExitCode::Ok,
    );
    assert_eq!(info["enabled_in"], serde_json::json!(["user"]));
    assert_eq!(info["required_by"], serde_json::json!(["pkg.mise"]));
    assert_eq!(info["conflicts_with"], serde_json::json!(["pkg.aur"]));
    insta::assert_json_snapshot!("info_flatpak", info);
    insta::assert_snapshot!(
        "info_flatpak_text",
        plain(&sandbox.rachi_plain(&["module", "info", "pkg.flatpak"]))
    );
}

#[test]
fn info_names_what_conflicts_from_the_other_side_too() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let info = assert_json_ok(&sandbox.rachi(&["module", "info", "pkg.aur"]), ExitCode::Ok);
    assert_eq!(info["conflicts_with"], serde_json::json!(["pkg.flatpak"]));
    assert_eq!(info["enabled"], false);
}

#[test]
fn info_carries_the_findings_of_the_module() {
    let sandbox = Sandbox::new();
    enabled_but_missing(&sandbox);
    manifest(&sandbox, "pkg", "mise", "requires = [\"pkg.flatpak\"]\n");
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.mise\"]\n");
    let info = assert_json_ok(
        &sandbox.rachi(&["module", "info", "pkg.mise"]),
        ExitCode::Ok,
    );
    insta::assert_json_snapshot!("info_with_findings", info);
    insta::assert_snapshot!(
        "info_with_findings_text",
        plain(&sandbox.rachi_plain(&["module", "info", "pkg.mise"]))
    );
}

#[test]
fn an_unknown_module_is_not_installed_and_code_2() {
    let sandbox = Sandbox::new();
    several_modules(&sandbox);
    let refusal = assert_json_error(
        &sandbox.rachi(&["module", "info", "pkg.nothing"]),
        &catalog(),
        "module.not_installed",
    );
    assert_eq!(refusal.error.code, ExitCode::InvalidInput);
    assert_eq!(refusal.error.details["module"], "pkg.nothing");
    let plain = sandbox.rachi_plain(&["module", "info", "pkg.nothing"]);
    assert_eq!(plain.status.code(), Some(2));
}

#[test]
fn an_enabled_module_that_is_not_installed_has_no_info() {
    let sandbox = Sandbox::new();
    enabled_but_missing(&sandbox);
    assert_json_error(
        &sandbox.rachi(&["module", "info", "pkg.gone"]),
        &catalog(),
        "module.not_installed",
    );
}

#[test]
fn a_malformed_address_is_invalid_input_and_code_2() {
    let sandbox = Sandbox::new();
    for address in ["flatpak", "pkg.", "gaming.eac", "pkg.Flat Pak", "../etc"] {
        let refusal = assert_json_error(
            &sandbox.rachi(&["module", "info", address]),
            &catalog(),
            "input.invalid",
        );
        assert_eq!(refusal.error.code, ExitCode::InvalidInput, "{address}");
        assert_eq!(refusal.error.details["value"], address);
    }
}

#[test]
fn a_modules_list_nobody_can_read_is_module_config_invalid() {
    let sandbox = Sandbox::new();
    sandbox.put("etc/rachi/modules.toml", "enabled = 3\n");
    let refusal = assert_json_error(
        &sandbox.rachi(&["module", "list"]),
        &catalog(),
        "module.config_invalid",
    );
    assert_eq!(refusal.error.code, ExitCode::ProblemsFound);
}

#[test]
fn schema_modules_is_one_document_with_the_four_schemas() {
    let sandbox = Sandbox::new();
    let schema = assert_json_ok(&sandbox.rachi(&["schema", "modules"]), ExitCode::Ok);
    for part in ["manifest", "commands", "findings", "plan"] {
        assert!(schema.get(part).is_some(), "{part}");
    }
    insta::assert_json_snapshot!("schema_modules", schema);
}

#[test]
fn the_error_catalogue_lists_the_ids_of_the_modules() {
    let sandbox = Sandbox::new();
    let schema = assert_json_ok(&sandbox.rachi(&["schema", "errors"]), ExitCode::Ok);
    let text = schema.to_string();
    for id in [
        "module.not_installed",
        "module.has_findings",
        "module.config_invalid",
    ] {
        assert!(text.contains(id), "{id}");
    }
}
