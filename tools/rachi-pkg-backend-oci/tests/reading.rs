//! Listing, info, update and the recordings of E4.

mod common;

use common::{backend, file_of, fixture, job, modelled, service, transcript};
use rachi_host::Output;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::types::PkgRef;

const POSTGRES: &str = "docker.io/library/postgres:17";

#[test]
fn the_name_is_the_container_the_version_the_image_with_its_tag_and_requested_the_image_as_written()
{
    let (host, model) = modelled();
    model.offer("postgres", "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("db", "postgres")], &mut job())
        .unwrap();
    let listed = oci.list_installed().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "db");
    assert_eq!(listed[0].version.as_deref(), Some("postgres:latest"));
    assert_eq!(listed[0].requested.as_deref(), Some("postgres"));
    assert!(listed[0].installed);
}

#[test]
fn only_the_files_this_backend_wrote_are_listed() {
    let (host, _model) = modelled();
    let host = host
        .with_file(file_of("hello"), fixture("rachi-hello.container"))
        .with_file(common::dir().join("notes.txt"), "x");
    assert_eq!(backend(&host).list_installed().unwrap(), []);
}

#[test]
fn a_missing_directory_is_an_empty_list() {
    let (host, _model) = modelled();
    assert_eq!(backend(&host).list_installed().unwrap(), []);
}

#[test]
fn info_of_an_installed_service_and_of_what_is_not() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    let info = oci.info(&PkgRef::new(common::id(), "db")).unwrap();
    assert!(info.installed);
    assert_eq!(info.requested.as_deref(), Some(POSTGRES));
    let info = oci.info(&service("other", POSTGRES)).unwrap();
    assert!(!info.installed);
    let error = oci.info(&service("ghost", "nothing/here:1")).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    let error = oci.info(&PkgRef::new(common::id(), "nothing")).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
}

#[test]
fn search_is_refused_by_caps_and_updates_are_never_listed() {
    let (host, _model) = modelled();
    let mut oci = backend(&host);
    assert_eq!(oci.search("x").unwrap_err().id(), "module.unsupported");
    assert_eq!(oci.list_updates().unwrap(), []);
}

#[test]
fn image_ls_of_the_recording_gives_the_id_and_an_equal_id_means_no_restart() {
    let (host, model) = modelled();
    let image = "localhost/rachi-test/hello:1";
    model.store(image, "x");
    let host = host.with_file(
        file_of("hello"),
        format!(
            "{}\n[Container]\nImage={image}\n",
            rachi_pkg_backend_oci::MARK
        ),
    );
    model.reply(
        "env LC_ALL=C podman image ls --format json",
        Output::ok(fixture("image-ls-json.stdout")),
    );
    model.offer(image, "x");
    backend(&host).update(&mut job()).unwrap();
    insta::assert_snapshot!(transcript(&host));
}

#[test]
fn a_new_image_id_under_the_same_tag_restarts_the_service() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    let mark = host.transcript().len();
    model.offer(POSTGRES, "id-2");
    oci.update(&mut job()).unwrap();
    insta::assert_snapshot!(host.transcript()[mark..].join("\n"));
    assert_eq!(model.image_id(POSTGRES).as_deref(), Some("id-2"));
}

#[test]
fn an_update_without_a_network_fails_and_changes_nothing() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    model.go_offline();
    let error = oci.update(&mut job()).unwrap_err();
    assert_eq!(error.details()["changed"], false);
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .starts_with("no network")
    );
}

#[test]
fn an_empty_image_list_is_no_image() {
    let (host, model) = modelled();
    let image = "localhost/rachi-test/hello:1";
    let host = host.with_file(
        file_of("hello"),
        format!(
            "{}\n[Container]\nImage={image}\n",
            rachi_pkg_backend_oci::MARK
        ),
    );
    model.offer(image, "x");
    model.reply(
        "env LC_ALL=C podman image ls --format json",
        Output::ok(fixture("image-ls-empty-json.stdout")),
    );
    backend(&host).update(&mut job()).unwrap();
    assert!(!transcript(&host).contains("restart"));
}

#[test]
fn full_names_follow_the_rules_of_podman() {
    use rachi_pkg_backend_oci::{full_name, with_tag};
    assert_eq!(with_tag("postgres"), "postgres:latest");
    assert_eq!(with_tag("localhost:5000/app"), "localhost:5000/app:latest");
    assert_eq!(with_tag("a/b@sha256:ab"), "a/b@sha256:ab");
    assert_eq!(full_name("postgres:17"), "docker.io/library/postgres:17");
    assert_eq!(
        full_name("docker.io/postgres:17"),
        "docker.io/library/postgres:17"
    );
    assert_eq!(full_name("someone/app"), "docker.io/someone/app:latest");
    assert_eq!(full_name("quay.io/x/y:1"), "quay.io/x/y:1");
    assert_eq!(
        full_name("localhost/rachi-test/hello:1"),
        "localhost/rachi-test/hello:1"
    );
}
