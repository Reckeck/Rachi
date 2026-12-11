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

const SYSTEM_LIST: &str = "etc/rachi/modules.toml";
const SYSTEM_BEFORE: &str = "# the machine's own\nschema = 1\nenabled = [\"fs.btrfs\"]\n";
const USER_BEFORE: &str = "schema = 1\n# mine\nenabled = [\"pkg.box\"]\n";

fn user_list(sandbox: &Sandbox) -> Option<String> {
    std::fs::read_to_string(sandbox.home().join(".config/rachi/modules.toml")).ok()
}

fn system_list(sandbox: &Sandbox) -> String {
    String::from_utf8(sandbox.files()[&sandbox.root().join(SYSTEM_LIST)].clone()).unwrap()
}

fn changeable_modules(sandbox: &Sandbox) {
    manifest(sandbox, "fs", "btrfs", "");
    manifest(sandbox, "shell", "fish", "");
    manifest(sandbox, "pkg", "box", "");
    manifest(sandbox, "pkg", "oci", "conflicts = [\"pkg.box\"]\n");
    manifest(sandbox, "pkg", "flatpak", "");
    manifest(sandbox, "pkg", "mise", "requires = [\"pkg.flatpak\"]\n");
    sandbox.put(SYSTEM_LIST, SYSTEM_BEFORE);
    sandbox.write_user_modules(USER_BEFORE);
}

fn untouched_lists(sandbox: &Sandbox) {
    assert_eq!(system_list(sandbox), SYSTEM_BEFORE);
    assert_eq!(user_list(sandbox).as_deref(), Some(USER_BEFORE));
}

#[test]
fn a_user_module_is_enabled_without_root_with_what_it_requires() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    sandbox.write_user_modules("schema = 1\n# mine\nenabled = []\n");
    let before = sandbox.files();
    let done = assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "enable", "pkg.mise"]),
        ExitCode::Ok,
    );
    insta::assert_json_snapshot!("enable_user_module", done);
    assert_eq!(
        user_list(&sandbox).unwrap(),
        "schema = 1\n# mine\nenabled = [\"pkg.flatpak\", \"pkg.mise\"]\n"
    );
    assert_eq!(sandbox.files(), before, "the system was not touched");
}

#[test]
fn the_text_says_what_changed_and_what_was_brought_in() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let output = sandbox.command(USER_UID, &["module", "enable", "pkg.mise"]);
    let text = plain(&{ output }.output().unwrap());
    insta::assert_snapshot!("enable_user_module_text", text);
}

#[test]
fn a_dry_run_prints_the_plan_and_writes_nothing() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let before = sandbox.files();
    let planned = assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "enable", "pkg.mise", "--dry-run"]),
        ExitCode::Ok,
    );
    assert_eq!(planned["dry_run"], true);
    assert_eq!(planned["plan"]["steps"].as_array().unwrap().len(), 2);
    insta::assert_json_snapshot!("enable_dry_run", planned);
    let text = plain(
        &sandbox
            .command(USER_UID, &["module", "enable", "pkg.mise", "--dry-run"])
            .output()
            .unwrap(),
    );
    insta::assert_snapshot!("enable_dry_run_text", text);
    assert_eq!(sandbox.files(), before);
    assert_eq!(user_list(&sandbox).as_deref(), Some(USER_BEFORE));
}

#[test]
fn enabling_twice_changes_nothing_the_second_time() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    sandbox.rachi_as(USER_UID, &["module", "enable", "pkg.flatpak"]);
    let after_first = user_list(&sandbox);
    let again = assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "enable", "pkg.flatpak"]),
        ExitCode::Ok,
    );
    assert_eq!(again["plan"]["steps"], serde_json::json!([]));
    assert_eq!(user_list(&sandbox), after_first);
    let text = plain(
        &sandbox
            .command(USER_UID, &["module", "enable", "pkg.flatpak"])
            .output()
            .unwrap(),
    );
    assert_eq!(text, "pkg.flatpak is enabled already\n");
}

#[test]
fn a_user_module_is_disabled_and_its_neighbours_stay() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.flatpak\", \"pkg.box\"]\n");
    let done = assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "disable", "pkg.flatpak"]),
        ExitCode::Ok,
    );
    insta::assert_json_snapshot!("disable_user_module", done);
    assert_eq!(
        user_list(&sandbox).unwrap(),
        "schema = 1\nenabled = [ \"pkg.box\"]\n"
    );
    let again = assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "disable", "pkg.flatpak"]),
        ExitCode::Ok,
    );
    assert_eq!(again["plan"]["steps"], serde_json::json!([]));
}

#[test]
fn a_system_module_without_root_is_auth_required_and_nothing_is_written() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    for arguments in [
        &["module", "enable", "shell.fish"][..],
        &["module", "enable", "shell.fish", "--dry-run"],
        &["module", "disable", "fs.btrfs"],
    ] {
        let code = if arguments[1] == "disable" {
            "module.protected"
        } else {
            "auth.required"
        };
        let refusal = assert_json_error(&sandbox.rachi_as(USER_UID, arguments), &catalog(), code);
        if code == "auth.required" {
            assert_eq!(refusal.error.code, ExitCode::AuthRequired);
            assert_eq!(refusal.error.details["action"], "org.rachi.module.manage");
            assert!(refusal.error.message.contains("as root"));
        }
        untouched_lists(&sandbox);
    }
}

#[test]
fn a_system_module_is_enabled_by_root_and_the_file_keeps_its_comments() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let done = assert_json_ok(
        &sandbox.rachi(&["module", "enable", "shell.fish"]),
        ExitCode::Ok,
    );
    insta::assert_json_snapshot!("enable_system_module", done);
    assert_eq!(
        system_list(&sandbox),
        "# the machine's own\nschema = 1\nenabled = [\"fs.btrfs\", \"shell.fish\"]\n"
    );
    assert_eq!(user_list(&sandbox).as_deref(), Some(USER_BEFORE));
    let disabled = assert_json_ok(
        &sandbox.rachi(&["module", "disable", "shell.fish"]),
        ExitCode::Ok,
    );
    assert_eq!(disabled["plan"]["steps"][0]["scope"], "system");
    assert_eq!(system_list(&sandbox), SYSTEM_BEFORE);
}

#[test]
fn a_system_dry_run_by_root_writes_nothing() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let before = sandbox.files();
    let planned = assert_json_ok(
        &sandbox.rachi(&["module", "enable", "shell.fish", "--dry-run"]),
        ExitCode::Ok,
    );
    assert_eq!(planned["dry_run"], true);
    assert_eq!(sandbox.files(), before);
}

#[test]
fn a_system_change_joins_the_open_transaction() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    assert_json_ok(&sandbox.rachi(&["tx", "begin"]), ExitCode::Ok);
    assert_json_ok(
        &sandbox.rachi(&["module", "enable", "shell.fish"]),
        ExitCode::Ok,
    );
    let state = std::fs::read_to_string(sandbox.state_file()).unwrap();
    assert!(state.contains("etc/rachi/modules.toml"), "{state}");
}

#[test]
fn a_user_change_does_not_touch_the_transaction() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    assert_json_ok(&sandbox.rachi(&["tx", "begin"]), ExitCode::Ok);
    let before = std::fs::read(sandbox.state_file()).unwrap();
    assert_json_ok(
        &sandbox.rachi_as(USER_UID, &["module", "enable", "pkg.flatpak"]),
        ExitCode::Ok,
    );
    assert_eq!(std::fs::read(sandbox.state_file()).unwrap(), before);
}

#[test]
fn a_system_change_is_refused_when_a_transaction_was_left_by_another_boot() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    assert_json_ok(&sandbox.rachi(&["tx", "begin"]), ExitCode::Ok);
    sandbox.reboot();
    assert_json_error(
        &sandbox.rachi(&["module", "enable", "shell.fish"]),
        &catalog(),
        "tx.open",
    );
    assert_eq!(system_list(&sandbox), SYSTEM_BEFORE);
}

#[test]
fn root_does_not_change_the_user_s_list_and_is_told_to_drop_sudo() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    for arguments in [
        &["module", "enable", "pkg.flatpak"][..],
        &["module", "enable", "pkg.flatpak", "--dry-run"],
        &["module", "disable", "pkg.box"],
    ] {
        let refusal = assert_json_error(&sandbox.rachi(arguments), &catalog(), "input.invalid");
        assert_eq!(refusal.error.code, ExitCode::InvalidInput);
        assert!(refusal.error.message.contains("without sudo"));
        untouched_lists(&sandbox);
    }
}

#[test]
fn root_is_not_refused_when_there_is_nothing_to_change() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    assert_json_ok(
        &sandbox.rachi(&["module", "enable", "pkg.box"]),
        ExitCode::Ok,
    );
}

#[test]
fn a_user_module_without_a_home_cannot_be_enabled() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let mut command = sandbox.command(USER_UID, &["module", "enable", "pkg.flatpak", "--json"]);
    command.env_remove("HOME").env_remove("XDG_CONFIG_HOME");
    let refusal = assert_json_error(&command.output().unwrap(), &catalog(), "internal.error");
    assert_eq!(refusal.error.code, ExitCode::Failure);
    assert!(refusal.error.message.contains("HOME"));
    assert_eq!(system_list(&sandbox), SYSTEM_BEFORE);
}

#[test]
fn what_the_plan_refuses_is_passed_on_as_it_is() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let cases: [(&[&str], &str, ExitCode); 5] = [
        (
            &["module", "enable", "pkg.nothing"],
            "module.not_installed",
            ExitCode::InvalidInput,
        ),
        (
            &["module", "enable", "pkg.oci"],
            "module.conflict",
            ExitCode::Failure,
        ),
        (
            &["module", "disable", "pkg.nothing"],
            "module.not_installed",
            ExitCode::InvalidInput,
        ),
        (
            &["module", "enable", "pkg"],
            "input.invalid",
            ExitCode::InvalidInput,
        ),
        (
            &["module", "disable", "../etc"],
            "input.invalid",
            ExitCode::InvalidInput,
        ),
    ];
    for (arguments, id, code) in cases {
        let refusal = assert_json_error(&sandbox.rachi_as(USER_UID, arguments), &catalog(), id);
        assert_eq!(refusal.error.code, code, "{arguments:?}");
    }
    untouched_lists(&sandbox);
}

#[test]
fn a_module_that_others_require_and_a_protected_one_stay() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.flatpak\", \"pkg.mise\"]\n");
    let required = assert_json_error(
        &sandbox.rachi_as(USER_UID, &["module", "disable", "pkg.flatpak"]),
        &catalog(),
        "module.required_by",
    );
    assert_eq!(required.error.details["required_by"][0], "pkg.mise");
    let protected = assert_json_error(
        &sandbox.rachi(&["module", "disable", "fs.btrfs"]),
        &catalog(),
        "module.protected",
    );
    assert_eq!(protected.error.code, ExitCode::Failure);
    assert_eq!(system_list(&sandbox), SYSTEM_BEFORE);
}

#[test]
fn a_dry_run_gives_the_refusals_of_the_real_command() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.flatpak\", \"pkg.mise\"]\n");
    assert_json_error(
        &sandbox.rachi_as(USER_UID, &["module", "disable", "pkg.flatpak", "--dry-run"]),
        &catalog(),
        "module.required_by",
    );
}

#[test]
fn the_output_of_a_change_does_not_name_the_user_s_home() {
    let sandbox = Sandbox::new();
    changeable_modules(&sandbox);
    let home = sandbox.home().display().to_string();
    let json = String::from_utf8(
        sandbox
            .rachi_as(USER_UID, &["module", "enable", "pkg.mise"])
            .stdout,
    )
    .unwrap();
    assert!(!json.contains(&home));
}
