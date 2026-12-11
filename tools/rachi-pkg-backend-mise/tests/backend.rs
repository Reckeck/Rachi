//! The backend over scripted machines: the commands it runs, in order, and
//! what it says when the tool fails.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_agent::AgentError;
use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_mise::MiseBackend;
use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::types::{Phase, Progress, TxCtx};

mod common;
use common::{
    HELLO, LS_ALL, LS_GLOBAL, LS_INSTALLED, OUTDATED, Scripted, UNINSTALL, UPGRADE, USE,
    configured, empty, hello, on_disk, package, recorded, typed,
};

fn job<'call>() -> Job<'call> {
    Job::new(TxCtx::outside())
}

fn changed(error: &AgentError) -> &serde_json::Value {
    &error.details()["changed"]
}

/// A machine where nothing is installed and `use` answers `answer`.
fn bare(answer: Output) -> Scripted {
    Scripted::new()
        .reply(LS_GLOBAL, empty())
        .reply(LS_INSTALLED, empty())
        .reply(USE, answer)
}

/// The same machine, after the install.
fn installing() -> Scripted {
    Scripted::new()
        .then(LS_GLOBAL, vec![empty(), configured()])
        .then(LS_INSTALLED, vec![empty(), on_disk()])
        .reply(USE, recorded("use-file-url", 0))
}

#[test]
fn root_is_refused() {
    let error = MiseBackend::new(FakeHost::new()).err().expect("refused");
    assert_eq!(error.id(), "input.invalid");
    assert!(error.message().contains("root"), "{}", error.message());
}

#[test]
fn an_install_uses_the_global_configuration_and_checks_the_lists() {
    let machine = installing();
    let mut seen = Vec::new();
    machine
        .backend()
        .install(
            &[hello()],
            &mut job().with_progress(&mut |step| seen.push(step)),
        )
        .unwrap();
    insta::assert_debug_snapshot!(machine.log());
    assert_eq!(
        seen,
        [
            Progress::of(Phase::Resolve),
            Progress::of(Phase::Install).package(HELLO).counted(1, 1),
        ]
    );
}

#[test]
fn a_checksum_goes_into_the_options_of_the_tool() {
    let machine = installing();
    let package = hello().with_setting("checksum", "sha256:00ff");
    machine.backend().install(&[package], &mut job()).unwrap();
    assert!(
        machine.ran(&format!(
            "{USE} http:hello[url={},checksum=sha256:00ff]@1.0.0",
            common::HELLO_URL
        )),
        "{:?}",
        machine.log()
    );
}

#[test]
fn what_is_installed_is_not_installed_again() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, configured())
        .reply(LS_INSTALLED, on_disk());
    machine.backend().install(&[hello()], &mut job()).unwrap();
    assert!(!machine.ran(USE));
}

#[test]
fn a_tool_that_is_configured_but_not_on_the_disk_is_installed() {
    let machine = Scripted::new()
        .then(
            LS_GLOBAL,
            vec![recorded("ls-json-missing", 0), configured()],
        )
        .then(LS_INSTALLED, vec![empty(), on_disk()])
        .reply(USE, recorded("use-again", 0));
    machine.backend().install(&[hello()], &mut job()).unwrap();
    assert!(machine.ran(USE));
}

#[test]
fn a_dry_run_asks_the_tool_for_a_dry_run_and_changes_nothing() {
    let machine = bare(recorded("use-dry-run", 0));
    machine
        .backend()
        .install(&[hello()], &mut Job::new(TxCtx::dry_run()))
        .unwrap();
    assert_eq!(
        machine.log().last().unwrap(),
        &format!(
            "{USE} --dry-run http:hello[url={}]@1.0.0",
            common::HELLO_URL
        )
    );
    assert!(machine.host.transcript().is_empty(), "nothing changed");
}

#[test]
fn a_dry_run_finds_the_mistake_of_a_name() {
    let machine = bare(recorded("use-missing-file", 1));
    let error = machine
        .backend()
        .install(&[package("http:bye")], &mut Job::new(TxCtx::dry_run()))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.details()["package"], "http:bye");
}

fn failing(output: Output) -> AgentError {
    bare(output)
        .backend()
        .install(&[hello()], &mut job())
        .unwrap_err()
}

#[test]
fn a_missing_archive_and_a_missing_version_are_not_found() {
    for name in ["use-missing-file", "use-latest"] {
        let error = failing(recorded(name, 1));
        assert_eq!(error.id(), "pkg.not_found", "{name}");
        assert_eq!(error.details()["package"], HELLO);
    }
}

#[test]
fn no_network_is_told() {
    let error = failing(recorded("use-registry-tool-offline", 1));
    assert_eq!(error.id(), "pkg.failed");
    assert!(
        error.message().contains("no network"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn no_space_is_told() {
    let error = failing(typed(
        1,
        "",
        "mise ERROR Failed to install http:hello@1.0.0: No space left on device\n",
    ));
    assert!(
        error.message().contains("no space left"),
        "{}",
        error.message()
    );
}

#[test]
fn other_failures_pass_on_the_last_lines_of_the_tool() {
    let error = failing(recorded("use-with-checksum-bad", 1));
    assert_eq!(error.id(), "pkg.failed");
    assert!(
        error.message().contains("Checksum mismatch"),
        "{}",
        error.message()
    );
    assert!(
        error.message().contains("Expected: sha256:0000"),
        "{}",
        error.message()
    );
    let error = failing(recorded("use-no-url", 1));
    assert!(
        error.message().contains("requires 'url'"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn an_exit_code_of_zero_without_the_change_is_no_success() {
    let error = failing(recorded("use-file-url", 0));
    assert!(
        error.message().contains("exited with 0"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn what_was_changed_before_a_failure_is_said() {
    let machine = Scripted::new()
        .then(LS_GLOBAL, vec![empty(), configured()])
        .then(LS_INSTALLED, vec![empty(), on_disk()])
        .reply(USE, recorded("use-with-checksum-bad", 1));
    let error = machine
        .backend()
        .install(&[hello()], &mut job())
        .unwrap_err();
    assert_eq!(changed(&error), true);
    let message = error.message();
    assert!(
        message.contains("http:hello@1.0.0 is on the disk"),
        "{message}"
    );
}

#[test]
fn a_cancel_before_the_start_runs_nothing() {
    let machine = bare(recorded("use-file-url", 0));
    let cancelled = AtomicBool::new(true);
    let error = machine
        .backend()
        .install(&[hello()], &mut job().with_cancel(&cancelled))
        .unwrap_err();
    assert!(error.message().contains("cancelled"), "{}", error.message());
    assert_eq!(changed(&error), false);
    assert!(!machine.ran(USE));
}

#[test]
fn a_cancel_during_the_run_is_an_error_even_with_exit_zero() {
    let machine = installing();
    let cancelled = AtomicBool::new(false);
    let mut stop = |step: Progress| {
        if step.phase == Phase::Install {
            cancelled.store(true, Ordering::SeqCst);
        }
    };
    let error = machine
        .backend()
        .install(
            &[hello()],
            &mut job().with_progress(&mut stop).with_cancel(&cancelled),
        )
        .unwrap_err();
    assert!(error.message().contains("cancelled"), "{}", error.message());
    assert_eq!(changed(&error), true);
}

#[test]
fn a_change_of_version_takes_the_old_one_off_the_disk() {
    let machine = Scripted::new()
        .then(
            LS_GLOBAL,
            vec![configured(), recorded("ls-json-two-installed", 0)],
        )
        .reply(LS_INSTALLED, on_disk())
        .reply(LS_ALL, recorded("ls-json-two-installed", 0))
        .reply(USE, recorded("use-file-url", 0))
        .reply(UNINSTALL, recorded("uninstall-old", 0));
    let newer = package(HELLO)
        .at("1.1.0")
        .with_setting("url", "file:///w/mise/hello-1.1.0.tar.gz");
    machine.backend().install(&[newer], &mut job()).unwrap();
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn an_old_version_somebody_else_requests_stays() {
    let other = r#"{"http:hello":[{"version":"1.0.0","requested_version":"1.0.0","installed":true,"active":false,"source":{"type":"mise.toml","path":"/work/project/mise.toml"}}]}"#;
    let machine = Scripted::new()
        .then(
            LS_GLOBAL,
            vec![configured(), recorded("ls-json-two-installed", 0)],
        )
        .reply(LS_INSTALLED, on_disk())
        .reply(LS_ALL, typed(0, other, ""))
        .reply(USE, recorded("use-file-url", 0));
    let newer = package(HELLO)
        .at("1.1.0")
        .with_setting("url", "file:///w/mise/hello-1.1.0.tar.gz");
    machine.backend().install(&[newer], &mut job()).unwrap();
    assert!(!machine.ran(UNINSTALL));
}

#[test]
fn a_removal_leaves_the_configuration_then_the_versions_it_held() {
    let machine = Scripted::new()
        .then(LS_GLOBAL, vec![configured(), empty()])
        .then(LS_INSTALLED, vec![on_disk(), empty()])
        .reply(LS_ALL, empty())
        .reply(USE, recorded("use-remove", 0))
        .reply(UNINSTALL, recorded("uninstall-old", 0));
    let mut seen = Vec::new();
    machine
        .backend()
        .remove(
            &[package(HELLO)],
            &mut job().with_progress(&mut |step| seen.push(step)),
        )
        .unwrap();
    insta::assert_debug_snapshot!(machine.log());
    assert!(!machine.ran(&format!("{UNINSTALL} --all")));
    assert_eq!(
        seen[0],
        Progress::of(Phase::Remove).package(HELLO).counted(0, 1)
    );
}

#[test]
fn a_version_another_configuration_requests_survives() {
    let other = r#"{"http:hello":[{"version":"1.0.0","requested_version":"1.0.0","installed":true,"active":true,"source":{"type":"mise.toml","path":"/work/project/mise.toml"}}]}"#;
    let machine = Scripted::new()
        .then(LS_GLOBAL, vec![configured(), empty()])
        .reply(LS_INSTALLED, on_disk())
        .reply(LS_ALL, typed(0, other, ""))
        .reply(USE, recorded("use-remove", 0));
    machine
        .backend()
        .remove(&[package(HELLO)], &mut job())
        .unwrap();
    assert!(machine.ran(USE));
    assert!(!machine.ran(UNINSTALL));
}

#[test]
fn a_tool_only_on_the_disk_or_only_in_another_configuration_is_left_alone() {
    let other = r#"{"http:hello":[{"version":"1.0.0","requested_version":"1.0.0","installed":true,"active":true,"source":{"type":"mise.toml","path":"/work/project/mise.toml"}}]}"#;
    let machine = Scripted::new()
        .reply(LS_GLOBAL, empty())
        .reply(LS_INSTALLED, recorded("ls-installed-after-remove", 0))
        .reply(LS_ALL, typed(0, other, ""));
    machine
        .backend()
        .remove(&[package(HELLO)], &mut job())
        .unwrap();
    assert!(!machine.ran(USE) && !machine.ran(UNINSTALL));
}

#[test]
fn removing_twice_is_a_no_op_the_second_time() {
    let machine = Scripted::new()
        .then(LS_GLOBAL, vec![configured(), empty(), empty(), empty()])
        .reply(LS_INSTALLED, on_disk())
        .reply(LS_ALL, empty())
        .reply(USE, recorded("use-remove", 0))
        .reply(UNINSTALL, recorded("uninstall-old", 0));
    let mut backend = machine.backend();
    backend.remove(&[package(HELLO)], &mut job()).unwrap();
    let ran = machine.log().len();
    backend.remove(&[package(HELLO)], &mut job()).unwrap();
    let again = machine.log()[ran..].to_vec();
    assert!(again.iter().all(|line| line.contains(" ls ")), "{again:?}");
}

#[test]
fn a_removal_that_the_list_does_not_show_is_no_success() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, configured())
        .reply(LS_INSTALLED, on_disk())
        .reply(LS_ALL, empty())
        .reply(USE, recorded("use-remove", 0))
        .reply(UNINSTALL, recorded("uninstall-old", 0));
    let error = machine
        .backend()
        .remove(&[package(HELLO)], &mut job())
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("still in the global configuration"),
        "{}",
        error.message()
    );
}

fn registry_jq() -> Output {
    typed(
        0,
        r#"{"jq":[{"version":"1.7.1","requested_version":"latest","installed":true,"active":true}]}"#,
        "",
    )
}

#[test]
fn an_update_upgrades_what_is_outdated_and_checks_it() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, registry_jq())
        .reply(LS_INSTALLED, registry_jq())
        .then(OUTDATED, vec![recorded("outdated-registry", 0), empty()])
        .reply(UPGRADE, recorded("use-file-url", 0));
    machine.backend().update(&mut job()).unwrap();
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn an_update_that_leaves_one_outdated_is_no_success() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, registry_jq())
        .reply(LS_INSTALLED, registry_jq())
        .reply(OUTDATED, recorded("outdated-registry", 0))
        .reply(UPGRADE, recorded("use-file-url", 0));
    let error = machine.backend().update(&mut job()).unwrap_err();
    assert!(
        error.message().contains("still has a newer version"),
        "{}",
        error.message()
    );
}

#[test]
fn the_http_backend_never_has_updates() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, configured())
        .reply(OUTDATED, recorded("outdated-json", 0));
    let mut backend = machine.backend();
    assert_eq!(backend.list_updates().unwrap(), Vec::new());
    backend.update(&mut job()).unwrap();
    assert!(!machine.ran(UPGRADE));
}

#[test]
fn updates_are_the_outdated_tools_of_the_global_configuration() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, registry_jq())
        .reply(OUTDATED, recorded("outdated-registry", 0));
    insta::assert_debug_snapshot!(machine.backend().list_updates().unwrap());
    let elsewhere = Scripted::new()
        .reply(LS_GLOBAL, empty())
        .reply(OUTDATED, recorded("outdated-registry", 0));
    assert_eq!(elsewhere.backend().list_updates().unwrap(), Vec::new());
}

#[test]
fn an_installed_tool_is_listed_with_its_request() {
    let machine = Scripted::new().reply(LS_GLOBAL, configured());
    insta::assert_debug_snapshot!(machine.backend().list_installed().unwrap());
}

#[test]
fn info_of_a_configured_unknown_and_unconfigured_tool() {
    let machine = Scripted::new()
        .then(LS_GLOBAL, vec![configured(), empty(), empty()])
        .then(
            "env LC_ALL=C MISE_YES=1 mise ls-remote",
            vec![
                recorded("ls-remote", 0),
                typed(
                    1,
                    "",
                    "mise ERROR nothing not found in mise tool registry\n",
                ),
            ],
        );
    let mut backend = machine.backend();
    let known = backend.info(&package(HELLO)).unwrap();
    assert!(known.installed);
    assert_eq!(known.requested.as_deref(), Some("1.0.0"));
    let offered = backend.info(&package(HELLO)).unwrap();
    assert!(!offered.installed);
    let error = backend.info(&package("nothing")).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
}

#[test]
fn a_search_is_refused_by_capabilities() {
    let error = Scripted::new().backend().search("jq").unwrap_err();
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.details()["module"], "pkg.mise");
}

#[test]
fn a_value_that_could_be_an_option_or_break_the_argument_is_refused_before_anything_runs() {
    let machine = Scripted::new()
        .reply(LS_GLOBAL, empty())
        .reply(LS_INSTALLED, empty());
    let mut backend = machine.backend();
    let refused = |package: rachi_pkg_core::types::PkgRef, backend: &mut MiseBackend<FakeHost>| {
        let error = backend
            .install(std::slice::from_ref(&package), &mut job())
            .unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{package:?}");
        let error = backend
            .remove(std::slice::from_ref(&package), &mut job())
            .unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{package:?}");
        assert!(backend.info(&package).is_err());
    };
    for name in [
        "-x", "--global", "a b", "a[b]", "a,b", "a@1", "", ".hidden", "a=b",
    ] {
        refused(package(name), &mut backend);
    }
    for version in ["-1", "1@2", "a b", "", "1,2"] {
        refused(package("node").at(version), &mut backend);
    }
    for url in [
        "ftp://host/x",
        "file:///a,b",
        "file:///a]b",
        "-evil",
        "file:///a\nb",
        "",
    ] {
        refused(package("http:x").with_setting("url", url), &mut backend);
    }
    for checksum in ["sha256:zz", "00ff", "-sha:00", ""] {
        refused(
            package("http:x").with_setting("checksum", checksum),
            &mut backend,
        );
    }
    refused(package("http:x").with_setting("url", 7), &mut backend);
    refused(
        package("http:x").with_setting("remote", "flathub"),
        &mut backend,
    );
    assert_eq!(machine.log(), Vec::<String>::new());
}
