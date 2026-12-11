//! The backend over scripted machines: the commands it runs, in order, and
//! what it says when the tool fails.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_host::FakeHost;
use rachi_pkg_backend_flatpak::FlatpakBackend;
use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::types::{Phase, Progress, TxCtx};

mod common;
use common::{HELLO, Scripted, both, nothing, only_hello, recorded, remote_setting, typed};

const REMOTES: &str = "env LC_ALL=C flatpak remotes";
const REMOTE_LS: &str = "env LC_ALL=C flatpak remote-ls";
const INSTALL: &str = "env LC_ALL=C flatpak install";
const UNINSTALL: &str = "env LC_ALL=C flatpak uninstall";
const UPDATE: &str = "env LC_ALL=C flatpak update";

fn job<'call>() -> Job<'call> {
    Job::new(TxCtx::outside())
}

fn offering() -> Scripted {
    Scripted::new()
        .reply(REMOTES, recorded("remotes", 0))
        .reply(REMOTE_LS, recorded("remote-ls", 0))
}

fn changed(error: &rachi_agent::AgentError) -> &serde_json::Value {
    &error.details()["changed"]
}

#[test]
fn root_is_refused() {
    let host = FakeHost::new();
    let error = FlatpakBackend::new(host).err().expect("root is refused");
    assert_eq!(error.id(), "input.invalid");
    assert!(error.message().contains("root"), "{}", error.message());
}

#[test]
fn an_install_resolves_installs_and_checks_the_list() {
    let machine = offering()
        .reply(INSTALL, recorded("install", 0))
        .lists(vec![nothing(), only_hello()]);
    let mut seen = Vec::new();
    machine
        .backend()
        .install(
            &[remote_setting(HELLO).at("1")],
            &mut job().with_progress(&mut |step| seen.push(step)),
        )
        .unwrap();
    insta::assert_debug_snapshot!(machine.log());
    assert_eq!(
        seen,
        [
            Progress::of(Phase::Resolve),
            Progress::of(Phase::Install).package("org.rachi.test.Platform"),
            Progress::of(Phase::Install).package("org.rachi.test.Hello"),
        ]
    );
}

#[test]
fn what_is_installed_is_not_installed_again() {
    let machine = offering().lists(vec![only_hello()]);
    machine
        .backend()
        .install(&[remote_setting(HELLO)], &mut job())
        .unwrap();
    assert!(!machine.log().iter().any(|line| line.starts_with(INSTALL)));
}

#[test]
fn a_dry_run_resolves_and_changes_nothing() {
    let machine = offering().lists(vec![nothing()]);
    let mut dry = Job::new(TxCtx::dry_run());
    machine
        .backend()
        .install(&[remote_setting(HELLO)], &mut dry)
        .unwrap();
    let error = machine
        .backend()
        .install(&[remote_setting("org.rachi.test.Nothing")], &mut dry)
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert!(!machine.log().iter().any(|line| line.starts_with(INSTALL)));
}

#[test]
fn an_unknown_name_stops_the_whole_call_before_a_change() {
    let machine = offering().lists(vec![nothing()]);
    let error = machine
        .backend()
        .install(
            &[
                remote_setting(HELLO),
                remote_setting("org.rachi.test.Nothing"),
            ],
            &mut job(),
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.details()["package"], "org.rachi.test.Nothing");
    assert!(!machine.log().iter().any(|line| line.starts_with(INSTALL)));
}

#[test]
fn a_remote_that_is_not_configured_says_how_to_add_it() {
    let machine = Scripted::new()
        .reply(REMOTES, recorded("remotes", 0))
        .lists(vec![nothing()]);
    let error = machine
        .backend()
        .install(&[common::package(HELLO)], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    let message = error.message();
    assert!(message.contains("`flathub` is not configured"), "{message}");
    assert!(message.contains("flatpak remote-add --user"), "{message}");
    assert!(
        !machine.log().iter().any(|line| line.contains("remote-add")),
        "the backend adds nothing by itself"
    );
}

#[test]
fn an_exit_code_of_zero_without_the_change_is_no_success() {
    let machine = offering()
        .reply(INSTALL, recorded("install", 0))
        .lists(vec![nothing()]);
    let error = machine
        .backend()
        .install(&[remote_setting(HELLO)], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert!(
        error.message().contains("exited with 0"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

fn failing_install(
    output: rachi_host::Output,
    after: rachi_host::Output,
) -> rachi_agent::AgentError {
    let machine = offering()
        .reply(INSTALL, output)
        .lists(vec![nothing(), after]);
    machine
        .backend()
        .install(&[remote_setting(HELLO)], &mut job())
        .unwrap_err()
}

#[test]
fn a_failure_with_no_network_is_told() {
    let error = failing_install(
        typed(
            1,
            "",
            "error: Unable to load summary from remote rachi-test: Could not resolve host\n",
        ),
        nothing(),
    );
    assert!(
        error.message().contains("no network"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn a_failure_with_no_space_is_told() {
    let error = failing_install(
        typed(
            1,
            "",
            "error: Failed to install org.rachi.test.Hello: No space left on device\n",
        ),
        nothing(),
    );
    assert!(
        error.message().contains("no space left"),
        "{}",
        error.message()
    );
}

#[test]
fn a_missing_runtime_passes_on_the_last_lines_of_the_tool() {
    let error = failing_install(recorded("install-runtime-missing", 1), nothing());
    assert_eq!(error.id(), "pkg.failed");
    assert!(
        error.message().contains("requires the runtime"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn what_was_changed_before_a_failure_is_said() {
    let error = failing_install(typed(1, "", "error: something broke\n"), both());
    assert_eq!(changed(&error), true);
    let message = error.message();
    assert!(message.contains("left behind"), "{message}");
    assert!(
        message.contains("org.rachi.test.Platform//1 was added"),
        "{message}"
    );
}

#[test]
fn a_cancel_before_the_start_runs_nothing() {
    let machine = offering().lists(vec![nothing()]);
    let cancelled = AtomicBool::new(true);
    let error = machine
        .backend()
        .install(&[remote_setting(HELLO)], &mut job().with_cancel(&cancelled))
        .unwrap_err();
    assert!(error.message().contains("cancelled"), "{}", error.message());
    assert_eq!(changed(&error), false);
    assert!(!machine.log().iter().any(|line| line.starts_with(INSTALL)));
}

#[test]
fn a_cancel_during_the_run_is_an_error_even_with_exit_zero() {
    let machine = offering()
        .reply(INSTALL, recorded("install", 0))
        .lists(vec![nothing(), both()]);
    let cancelled = AtomicBool::new(false);
    let mut stop = |_step: Progress| cancelled.store(true, Ordering::SeqCst);
    let error = machine
        .backend()
        .install(
            &[remote_setting(HELLO)],
            &mut job().with_progress(&mut stop).with_cancel(&cancelled),
        )
        .unwrap_err();
    assert!(error.message().contains("cancelled"), "{}", error.message());
    assert_eq!(changed(&error), true);
}

#[test]
fn a_removal_uninstalls_then_takes_the_unused_runtimes() {
    let machine = Scripted::new()
        .reply(UNINSTALL, recorded("uninstall", 0))
        .lists(vec![both(), nothing()]);
    machine
        .backend()
        .remove(&[common::package(HELLO)], &mut job())
        .unwrap();
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn removing_what_is_absent_runs_nothing_that_changes() {
    let machine = Scripted::new().lists(vec![nothing()]);
    machine
        .backend()
        .remove(&[common::package(HELLO)], &mut job())
        .unwrap();
    assert!(!machine.log().iter().any(|line| line.starts_with(UNINSTALL)));
}

#[test]
fn a_failed_removal_says_what_the_tool_said() {
    let machine = Scripted::new()
        .reply(UNINSTALL, typed(1, "", "error: runtime in use\n"))
        .lists(vec![both()]);
    let error = machine
        .backend()
        .remove(&[common::package(HELLO)], &mut job())
        .unwrap_err();
    assert!(
        error.message().contains("runtime in use"),
        "{}",
        error.message()
    );
    assert_eq!(changed(&error), false);
}

#[test]
fn an_update_runs_and_then_nothing_is_offered() {
    let machine = Scripted::new()
        .reply(UPDATE, recorded("update", 0))
        .reply("env LC_ALL=C flatpak remote-ls --user --updates", nothing())
        .lists(vec![only_hello()]);
    machine.backend().update(&mut job()).unwrap();
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn an_update_that_leaves_one_offered_is_no_success() {
    let machine = Scripted::new()
        .reply(UPDATE, recorded("update", 0))
        .reply(
            "env LC_ALL=C flatpak remote-ls --user --updates",
            recorded("remote-ls-updates", 0),
        )
        .lists(vec![only_hello()]);
    let error = machine.backend().update(&mut job()).unwrap_err();
    assert!(
        error.message().contains("newer version"),
        "{}",
        error.message()
    );
}

#[test]
fn updates_are_asked_of_the_remotes_of_installed_applications_only() {
    let machine = Scripted::new()
        .reply(
            "env LC_ALL=C flatpak remote-ls --user --updates",
            recorded("remote-ls-updates", 0),
        )
        .lists(vec![only_hello()]);
    let updates = machine.backend().list_updates().unwrap();
    insta::assert_debug_snapshot!(updates);
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn an_installed_application_is_listed_with_its_branch_as_requested() {
    let machine = Scripted::new().lists(vec![both()]);
    let listed = machine.backend().list_installed().unwrap();
    insta::assert_debug_snapshot!(listed);
}

#[test]
fn info_reads_the_size_of_an_installed_application() {
    let machine = Scripted::new()
        .reply("env LC_ALL=C flatpak info", recorded("info", 0))
        .lists(vec![both()]);
    let info = machine.backend().info(&common::package(HELLO)).unwrap();
    assert!(info.installed);
    assert_eq!(info.size, Some(1500));
    assert_eq!(info.requested.as_deref(), Some("1"));
}

#[test]
fn info_of_what_is_offered_or_unknown() {
    let machine = offering().lists(vec![nothing()]);
    let offered = machine.backend().info(&remote_setting(HELLO)).unwrap();
    assert!(!offered.installed);
    let error = machine
        .backend()
        .info(&remote_setting("org.rachi.test.Nothing"))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
}

#[test]
fn a_search_with_no_hit_is_empty() {
    let machine = Scripted::new().reply("env LC_ALL=C flatpak search", recorded("search", 0));
    assert_eq!(machine.backend().search("hello").unwrap(), Vec::new());
    insta::assert_debug_snapshot!(machine.log());
}

#[test]
fn a_value_that_could_be_an_option_is_refused_before_anything_runs() {
    let machine = Scripted::new().lists(vec![nothing()]);
    let mut backend = machine.backend();
    let bad_names = [
        "-evil",
        "--user",
        "org.a.B --user",
        "",
        "noDot",
        ".hidden.x",
    ];
    for name in bad_names {
        let error = backend
            .install(&[common::package(name)], &mut job())
            .unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{name}");
        let error = backend
            .remove(&[common::package(name)], &mut job())
            .unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{name}");
        assert!(backend.info(&common::package(name)).is_err());
    }
    for version in ["-x", "a b", ""] {
        let package = common::package(HELLO).at(version);
        assert_eq!(
            backend.install(&[package], &mut job()).unwrap_err().id(),
            "input.invalid",
            "{version}"
        );
    }
    for remote in ["-r", "a/b", ""] {
        let package = common::package(HELLO).with_setting("remote", remote);
        assert_eq!(
            backend.install(&[package], &mut job()).unwrap_err().id(),
            "input.invalid",
            "{remote}"
        );
    }
    let package = common::package(HELLO).with_setting("branch", "stable");
    let error = backend.install(&[package], &mut job()).unwrap_err();
    assert_eq!(error.id(), "input.invalid");
    assert!(error.message().contains("`branch`"), "{}", error.message());
    let package = common::package(HELLO).with_setting("remote", 7);
    assert!(backend.install(&[package], &mut job()).is_err());
    for text in ["-q", "", "two\nlines"] {
        assert_eq!(backend.search(text).unwrap_err().id(), "input.invalid");
    }
    assert_eq!(machine.log(), Vec::<String>::new());
}
