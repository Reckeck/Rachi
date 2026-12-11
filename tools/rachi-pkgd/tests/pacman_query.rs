//! The parsers and builders of `pacman::query` over what a real pacman 7.1
//! printed (`tests/fixtures/pacman`, copied from the experiment E2 unchanged)
//! and over text made by hand.

use std::fs;
use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_host::Output;
use rachi_pkgd::pacman::query::{self, check_name};

/// The recording `<name>.stdout` and `<name>.stderr`; a missing file is an
/// empty stream, as the experiment stored it.
fn recorded(name: &str, status: i32) -> Output {
    let stream = |extension: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pacman")
            .join(format!("{name}.{extension}"));
        fs::read(path).unwrap_or_default()
    };
    Output {
        status,
        stdout: stream("stdout"),
        stderr: stream("stderr"),
    }
}

fn typed(status: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        status,
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

fn envelope(error: &AgentError) -> serde_json::Value {
    serde_json::to_value(error.envelope()).expect("an envelope is JSON")
}

#[test]
fn explicit_and_foreign_names() {
    let explicit = query::parse_names(&recorded("Qqe", 0)).unwrap();
    let foreign = query::parse_names(&recorded("Qqm", 0)).unwrap();
    insta::assert_debug_snapshot!((explicit, foreign));
}

#[test]
fn installed_packages() {
    insta::assert_debug_snapshot!(query::parse_installed(&recorded("Q", 0)).unwrap());
}

#[test]
fn installed_info_of_two_packages() {
    insta::assert_debug_snapshot!(query::parse_installed_info(&recorded("Qi-two", 0)).unwrap());
}

#[test]
fn sync_info_has_the_repository_as_origin() {
    insta::assert_debug_snapshot!(query::parse_sync_info(&recorded("Si-b", 0)).unwrap());
}

#[test]
fn search_marks_the_installed() {
    insta::assert_debug_snapshot!(query::parse_search(&recorded("Ss-installed", 0)).unwrap());
}

#[test]
fn updates() {
    insta::assert_debug_snapshot!(query::parse_updates(&recorded("Qu-after-Sy", 0)).unwrap());
}

#[test]
fn plans_count_what_is_left_to_download() {
    let install = query::parse_plan(&recorded("S-print-b-as-user", 0)).unwrap();
    let upgrade = query::parse_plan(&recorded("priv-Su-print-as-user", 0)).unwrap();
    let removal = query::parse_removal_plan(&recorded("Rs-print-b", 0)).unwrap();
    insta::assert_debug_snapshot!((install, upgrade, removal));
}

#[test]
fn an_empty_plan_is_exit_0_and_nothing_printed() {
    assert!(query::parse_plan(&typed(0, "", "")).unwrap().is_empty());
}

#[test]
fn damaged_database_entries() {
    let damaged = query::parse_database_check(&recorded("kill9-Dk", 1)).unwrap();
    insta::assert_debug_snapshot!(damaged);
    let clean = query::parse_database_check(&recorded("kill9-repaired-Dk", 0)).unwrap();
    assert!(clean.is_empty());
}

#[test]
fn an_ignored_package_is_not_an_update() {
    let text = "a 1.0-1 -> 2.0-1 [ignored]\nb 1.0-1 -> 2.0-1\n";
    let updates = query::parse_updates(&typed(0, text, "")).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].name, "b");
    assert!(query::parse_updates(&typed(0, "a 1 -> 2 [other]\n", "")).is_err());
}

#[test]
fn dependency_lines_of_the_database_check() {
    let text = "error: missing 'x' dependency for 'y'\nerror: 'x' conflicts with 'y'\nerror: odd\n";
    let problems = query::parse_database_check(&typed(1, "", text)).unwrap();
    insta::assert_debug_snapshot!(problems);
}

#[test]
fn a_private_database_path_cannot_be_an_option() {
    assert!(query::private_refresh_command("-x").is_err());
    assert!(query::upgradable_command(Some("")).is_err());
}

#[test]
fn an_empty_list_is_exit_1_and_nothing_printed() {
    let nothing = typed(1, "", "");
    assert!(query::parse_names(&nothing).unwrap().is_empty());
    assert!(query::parse_search(&nothing).unwrap().is_empty());
    assert!(query::parse_updates(&nothing).unwrap().is_empty());
}

#[test]
fn exit_1_with_an_error_text_is_an_error() {
    let error = query::parse_updates(&recorded("Qu-no-syncdb", 1)).unwrap_err();
    insta::assert_json_snapshot!(envelope(&error));
    assert!(query::parse_names(&typed(1, "", "error: failed to init\n")).is_err());
}

#[test]
fn an_unknown_name_is_not_found() {
    let installed = query::parse_installed_info(&recorded("Qi-unknown", 1)).unwrap_err();
    let listed = query::parse_installed(&recorded("Q-unknown", 1)).unwrap_err();
    let sync = query::parse_sync_info(&recorded("Si-unknown", 1)).unwrap_err();
    let plan = query::parse_plan(&recorded("S-print-unknown", 1)).unwrap_err();
    insta::assert_json_snapshot!([installed, listed, sync, plan].map(|error| envelope(&error)));
}

#[test]
fn an_unresolvable_dependency_changes_nothing() {
    let missing = query::parse_plan(&recorded("S-print-missing-dep", 1)).unwrap_err();
    let required = query::parse_removal_plan(&recorded("R-print-required", 1)).unwrap_err();
    insta::assert_json_snapshot!([missing, required].map(|error| envelope(&error)));
}

#[test]
fn a_command_killed_by_a_signal_is_a_failure() {
    let error = query::parse_plan(&typed(137, "", "")).unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
}

#[test]
fn text_of_another_shape_is_an_error() {
    let results = [
        query::parse_names(&typed(0, "good\nnot a name\n", "")).map(drop),
        query::parse_installed(&typed(0, "a\n", "")).map(drop),
        query::parse_installed(&typed(0, "a 1.0-1 extra\n", "")).map(drop),
        query::parse_installed(&typed(0, "a  1.0-1\n", "")).map(drop),
        query::parse_installed_info(&typed(0, "", "")).map(drop),
        query::parse_installed_info(&typed(0, "Version : 1\n", "")).map(drop),
        query::parse_installed_info(&typed(
            0,
            "Name : a\nVersion : 1\nInstalled Size : many\n",
            "",
        ))
        .map(drop),
        query::parse_installed_info(&typed(0, "   continuation first\n", "")).map(drop),
        query::parse_search(&typed(0, "repo/a 1.0-1\n", "")).map(drop),
        query::parse_search(&typed(0, "a 1.0-1\n    text\n", "")).map(drop),
        query::parse_updates(&typed(0, "a 1.0 -> \n", "")).map(drop),
        query::parse_updates(&typed(0, "a 1.0 => 2.0\n", "")).map(drop),
        query::parse_plan(&typed(0, "a 1.0-1 repo many\n", "")).map(drop),
        query::parse_plan(&typed(0, ":: Synchronizing package databases...\n", "")).map(drop),
        query::parse_removal_plan(&typed(0, "a\n", "")).map(drop),
        query::parse_database_check(&typed(1, "", "boom\n")).map(drop),
        query::parse_updates(&typed(0, "a 1.0 -> 2.0 extra\n", "")).map(drop),
        query::parse_database_check(&typed(1, "", "")).map(drop),
        query::parse_database_check(&typed(0, "something else\n", "")).map(drop),
    ];
    for (position, result) in results.iter().enumerate() {
        let error = result.as_ref().expect_err(&format!("case {position}"));
        assert_eq!(error.id(), "pkg.failed", "case {position}");
        assert_eq!(error.details()["changed"], false, "case {position}");
    }
}

#[test]
fn sizes_come_back_in_bytes() {
    let text = "Name : a\nVersion : 1\nInstalled Size : 4.50 MiB\n";
    let info = query::parse_installed_info(&typed(0, text, "")).unwrap();
    assert_eq!(info[0].size, Some(4_718_592));
}

#[test]
fn a_wrapped_value_belongs_to_the_line_above() {
    let text = "Name : a\nVersion : 1\nOptional Deps : x: one\n                 y: two\n";
    let info = query::parse_installed_info(&typed(0, text, "")).unwrap();
    assert_eq!(info.len(), 1);
}

#[test]
fn bad_names_are_refused_before_a_command_line_exists() {
    for name in [
        "", "-Rns", "--root", "a b", "a;b", "a/b", "ä", "a\n", "a$(x)",
    ] {
        let error = check_name(name).unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{name:?}");
        assert!(query::installed_info_command(&[name]).is_err(), "{name:?}");
        assert!(
            query::plan_install_command(&["fine", name]).is_err(),
            "{name:?}"
        );
        assert!(query::plan_remove_command(&[name]).is_err(), "{name:?}");
    }
    assert_eq!(check_name("-a").unwrap_err().code() as i32, 2);
    assert!(query::search_command("-x").is_err());
    assert!(query::search_command("").is_err());
    for name in ["lib32-gcc-libs", "c++utils", "@scope.pkg_1", "a+b"] {
        assert_eq!(check_name(name).unwrap(), name);
    }
}

#[test]
fn command_lines() {
    let lines = [
        query::explicit_command(),
        query::foreign_command(),
        query::installed_command(&[]).unwrap(),
        query::installed_command(&["a"]).unwrap(),
        query::installed_info_command(&["a", "b"]).unwrap(),
        query::sync_info_command(&["b"]).unwrap(),
        query::search_command("rust.*").unwrap(),
        query::upgradable_command(None).unwrap(),
        query::plan_install_command(&["a", "b"]).unwrap(),
        query::plan_remove_command(&["a"]).unwrap(),
        query::plan_upgrade_command(None).unwrap(),
        query::database_check_command(),
        query::upgradable_command(Some("/tmp/db")).unwrap(),
        query::plan_upgrade_command(Some("/tmp/db")).unwrap(),
        query::private_refresh_command("/tmp/db").unwrap(),
    ];
    insta::assert_debug_snapshot!(lines);
}
