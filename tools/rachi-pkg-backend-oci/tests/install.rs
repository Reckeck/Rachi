//! Installing: the command transcript, the file, and every way to fail.

mod common;

use common::{backend, file_of, fixture, job, modelled, service, transcript};
use rachi_host::{FakeHost, Output};
use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::types::{Phase, TxCtx};
use std::sync::atomic::AtomicBool;

const POSTGRES: &str = "docker.io/library/postgres:17";

#[test]
fn an_installation_runs_these_commands_in_this_order() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    insta::assert_snapshot!(transcript(&host));
    assert!(model.is_active("postgres"));
}

#[test]
fn the_quadlet_file_is_this() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let text = String::from_utf8(host.file(file_of("postgres")).unwrap()).unwrap();
    insta::assert_snapshot!(text);
}

#[test]
fn an_image_that_is_stored_is_not_pulled() {
    let (host, model) = modelled();
    model.store("localhost/rachi-test/hello:1", "id-9");
    backend(&host)
        .install(
            &[service("hello", "localhost/rachi-test/hello:1")],
            &mut job(),
        )
        .unwrap();
    assert!(!transcript(&host).contains("pull"), "{}", transcript(&host));
}

#[test]
fn what_is_installed_already_changes_nothing() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    let package = [service("postgres", POSTGRES)];
    oci.install(&package, &mut job()).unwrap();
    let before = host.transcript();
    oci.install(&package, &mut job()).unwrap();
    assert_eq!(host.transcript(), before);
}

#[test]
fn another_image_under_the_name_replaces_the_file_and_restarts() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.offer("docker.io/library/postgres:18", "id-2");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let mark = host.transcript().len();
    oci.install(
        &[service("postgres", "docker.io/library/postgres:18")],
        &mut job(),
    )
    .unwrap();
    insta::assert_snapshot!(host.transcript()[mark..].join("\n"));
}

#[test]
fn a_failed_replacement_puts_the_old_file_back() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.offer("docker.io/library/postgres:18", "id-2");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let old = host.file(file_of("postgres")).unwrap();
    model.refuse_start("postgres.service");
    let error = oci
        .install(
            &[service("postgres", "docker.io/library/postgres:18")],
            &mut job(),
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], true, "{error}");
    assert_eq!(host.file(file_of("postgres")).unwrap(), old);
}

#[test]
fn an_unknown_image_stops_before_a_file_is_written() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.reply(
        "env LC_ALL=C podman pull nothing/here:1",
        Output::failed(125, fixture("run-missing-pull-never.stderr")),
    );
    let mut oci = backend(&host);
    let error = oci
        .install(
            &[
                service("postgres", POSTGRES),
                service("ghost", "nothing/here:1"),
            ],
            &mut job(),
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.details()["package"], "ghost");
    assert_eq!(host.file(file_of("postgres")), None);
    assert!(
        !transcript(&host).contains("write"),
        "{}",
        transcript(&host)
    );
}

#[test]
fn no_network_is_told_as_such_and_leaves_nothing() {
    let (host, model) = modelled();
    model.go_offline();
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .starts_with("no network"),
        "{error}"
    );
    assert_eq!(host.file(file_of("postgres")), None);
}

#[test]
fn no_space_is_told_as_such() {
    let (host, model) = modelled();
    model.reply("env LC_ALL=C podman image exists", Output::failed(1, ""));
    model.reply(
        "env LC_ALL=C podman pull",
        Output::failed(
            125,
            "Error: copying blob: write /x: no space left on device\n",
        ),
    );
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .starts_with("no space left"),
        "{error}"
    );
}

#[test]
fn another_failure_passes_on_the_last_lines_of_stderr() {
    let (host, model) = modelled();
    model.reply("env LC_ALL=C podman image exists", Output::failed(1, ""));
    model.reply(
        "env LC_ALL=C podman pull",
        Output::failed(125, "one\ntwo\nthree\nfour\nfive\n"),
    );
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    let reason = error.details()["reason"].as_str().unwrap().to_owned();
    assert!(reason.ends_with("three | four | five"), "{reason}");
    assert!(!reason.contains("one"), "{reason}");
}

#[test]
fn a_pull_that_leaves_no_image_is_no_success() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.reply("env LC_ALL=C podman image exists", Output::failed(1, ""));
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("still not in the storage"),
        "{error}"
    );
    assert_eq!(host.file(file_of("postgres")), None);
}

#[test]
fn a_start_that_fails_takes_the_file_back() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.refuse_start("postgres.service");
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert_eq!(error.details()["changed"], false);
    assert_eq!(host.file(file_of("postgres")), None);
    insta::assert_snapshot!(transcript(&host));
}

#[test]
fn a_start_with_exit_zero_that_is_not_active_is_a_failure() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.reply(
        "env LC_ALL=C systemctl --user --no-ask-password --no-pager start",
        Output::ok(""),
    );
    model.reply(
        "env LC_ALL=C systemctl --user --no-ask-password --no-pager is-active",
        Output::failed(3, "inactive\n"),
    );
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("not active"),
        "{error}"
    );
    assert_eq!(host.file(file_of("postgres")), None);
}

#[test]
fn a_unit_systemd_does_not_know_is_a_failure() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.reply(
        "env LC_ALL=C systemctl --user --no-ask-password --no-pager show",
        Output::ok("not-found\n"),
    );
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("does not know"),
        "{error}"
    );
    assert_eq!(host.file(file_of("postgres")), None);
}

#[test]
fn a_package_after_a_failed_one_undoes_the_earlier_ones_of_the_call() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.offer("docker.io/library/redis:8", "id-3");
    model.refuse_start("redis.service");
    let error = backend(&host)
        .install(
            &[
                service("postgres", POSTGRES),
                service("redis", "docker.io/library/redis:8"),
            ],
            &mut job(),
        )
        .unwrap_err();
    assert_eq!(error.details()["changed"], false);
    assert_eq!(host.file(file_of("postgres")), None);
    assert!(!model.is_active("postgres"));
}

#[test]
fn what_cannot_be_put_back_is_named() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.refuse_start("postgres.service");
    host.fail_on("remove:");
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("left behind: postgres"),
        "{error}"
    );
}

#[test]
fn a_file_a_person_wrote_is_never_overwritten() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let theirs = fixture("rachi-hello.container");
    let host = host.with_file(file_of("postgres"), theirs.clone());
    let error = backend(&host)
        .install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("a person wrote it"),
        "{error}"
    );
    assert_eq!(host.file(file_of("postgres")).unwrap(), theirs.into_bytes());
    assert!(host.transcript().is_empty(), "{:?}", host.transcript());
}

#[test]
fn a_dry_run_changes_nothing_and_finds_the_unknown_image() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(
        &[service("postgres", POSTGRES)],
        &mut Job::new(TxCtx::dry_run()),
    )
    .unwrap();
    let error = oci
        .install(
            &[service("ghost", "nothing/here:1")],
            &mut Job::new(TxCtx::dry_run()),
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert!(host.transcript().is_empty());
}

#[test]
fn a_cancelled_call_is_an_error_and_changes_nothing() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let cancelled = AtomicBool::new(true);
    let error = backend(&host)
        .install(
            &[service("postgres", POSTGRES)],
            &mut job().with_cancel(&cancelled),
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert!(host.transcript().is_empty());
}

#[test]
fn progress_names_the_phases() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut seen = Vec::new();
    backend(&host)
        .install(
            &[service("postgres", POSTGRES)],
            &mut job().with_progress(&mut |progress| seen.push(progress.phase)),
        )
        .unwrap();
    assert_eq!(
        seen,
        [
            Phase::Resolve,
            Phase::Download,
            Phase::Install,
            Phase::Configure
        ]
    );
}

#[test]
fn root_is_refused() {
    let host = FakeHost::new();
    let error = rachi_pkg_backend_oci::OciBackend::new(host, common::dir())
        .err()
        .unwrap();
    assert_eq!(error.id(), "pkg.failed");
    assert!(error.message().contains("never as root"));
}
