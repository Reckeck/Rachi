//! Removing: the transcript, the data that stays, the file of a person.

mod common;

use common::{backend, file_of, fixture, job, modelled, service, transcript};
use rachi_host::Output;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::types::PkgRef;

const POSTGRES: &str = "docker.io/library/postgres:17";

fn named(name: &str) -> PkgRef {
    PkgRef::new(common::id(), name)
}

#[test]
fn a_removal_runs_these_commands_in_this_order() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let mark = host.transcript().len();
    oci.remove(&[named("postgres")], &mut job()).unwrap();
    insta::assert_snapshot!(host.transcript()[mark..].join("\n"));
    assert_eq!(host.file(file_of("postgres")), None);
    assert!(!model.has_image(POSTGRES));
    assert!(!model.is_active("postgres"));
}

#[test]
fn removing_what_is_absent_changes_nothing() {
    let (host, _model) = modelled();
    backend(&host)
        .remove(&[named("postgres")], &mut job())
        .unwrap();
    assert!(host.transcript().is_empty());
}

#[test]
fn a_file_a_person_wrote_is_never_removed() {
    let (host, _model) = modelled();
    let theirs = fixture("rachi-hello.container");
    let host = host.with_file(file_of("hello"), theirs.clone());
    let error = backend(&host)
        .remove(&[named("hello")], &mut job())
        .unwrap_err();
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("a person wrote it"),
        "{error}"
    );
    assert_eq!(host.file(file_of("hello")).unwrap(), theirs.into_bytes());
    assert!(host.transcript().is_empty());
}

#[test]
fn the_volumes_of_the_file_are_named_and_never_removed() {
    let (host, _model) = modelled();
    let text = format!(
        "{}\n[Container]\nImage={POSTGRES}\nVolume=pgdata:/pgdata:Z\nVolume=/srv/backup:/backup\n",
        rachi_pkg_backend_oci::MARK
    );
    let host = host.with_file(file_of("postgres"), text);
    let kept = backend(&host)
        .remove_reporting(&[named("postgres")], &mut job())
        .unwrap();
    let kept: Vec<_> = kept
        .volumes
        .iter()
        .map(|entry| entry.volume.as_str())
        .collect();
    assert_eq!(kept, ["pgdata", "/srv/backup"]);
    assert!(
        !transcript(&host).contains("volume"),
        "{}",
        transcript(&host)
    );
}

#[test]
fn an_image_another_file_uses_stays() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(
        &[service("one", POSTGRES), service("two", POSTGRES)],
        &mut job(),
    )
    .unwrap();
    oci.remove(&[named("one")], &mut job()).unwrap();
    assert!(model.has_image(POSTGRES));
    oci.remove(&[named("two")], &mut job()).unwrap();
    assert!(!model.has_image(POSTGRES));
}

#[test]
fn a_service_that_does_not_stop_keeps_its_file() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    model.reply(
        "env LC_ALL=C systemctl --user --no-ask-password --no-pager stop",
        Output::failed(1, "busy\n"),
    );
    model.reply(
        "env LC_ALL=C systemctl --user --no-ask-password --no-pager is-active",
        Output::ok("active\n"),
    );
    let error = oci.remove(&[named("postgres")], &mut job()).unwrap_err();
    assert_eq!(error.details()["changed"], false);
    assert!(host.file(file_of("postgres")).is_some());
}

#[test]
fn an_image_that_cannot_be_removed_is_a_failure_that_says_the_file_is_gone() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    model.reply(
        "env LC_ALL=C podman rmi",
        Output::failed(2, "Error: image is in use by a container\n"),
    );
    let error = oci.remove(&[named("postgres")], &mut job()).unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert_eq!(host.file(file_of("postgres")), None);
}

#[test]
fn a_dry_run_removes_nothing() {
    use rachi_pkg_core::backend::Job;
    use rachi_pkg_core::types::TxCtx;
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let mark = host.transcript().len();
    oci.remove(&[named("postgres")], &mut Job::new(TxCtx::dry_run()))
        .unwrap();
    assert_eq!(host.transcript().len(), mark);
}

#[test]
fn an_image_this_backend_did_not_pull_stays_and_the_answer_names_it() {
    let (host, model) = modelled();
    model.store(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let left = oci
        .remove_reporting(&[named("postgres")], &mut job())
        .unwrap();
    assert_eq!(left.images, [POSTGRES]);
    assert!(model.has_image(POSTGRES));
    assert!(!transcript(&host).contains("rmi"), "{}", transcript(&host));
}

#[test]
fn the_named_volumes_of_an_image_survive_a_removal() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.declare_volumes(POSTGRES, &["/pgdata"]);
    let mut oci = backend(&host);
    oci.install(&[service("postgres", POSTGRES)], &mut job())
        .unwrap();
    let left = oci
        .remove_reporting(&[named("postgres")], &mut job())
        .unwrap();
    assert_eq!(left.volumes.len(), 1);
    assert_eq!(
        left.volumes[0].volume,
        rachi_pkg_backend_oci::volume_name("postgres", "/pgdata")
    );
    assert!(
        !transcript(&host).contains("volume"),
        "{}",
        transcript(&host)
    );
}
