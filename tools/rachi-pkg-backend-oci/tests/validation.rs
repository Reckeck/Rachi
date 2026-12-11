//! What comes from outside is refused by name before any command runs.

mod common;

use common::{backend, id, job, service};
use rachi_host::FakeHost;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::types::PkgRef;

fn refused(package: PkgRef) -> String {
    let host = FakeHost::new();
    let error = backend(&host).install(&[package], &mut job()).unwrap_err();
    assert_eq!(error.id(), "input.invalid", "{error}");
    assert!(
        host.transcript().is_empty(),
        "a command ran: {:?}",
        host.transcript()
    );
    error.message().to_owned()
}

#[test]
fn names_that_could_be_options_or_break_a_line_are_refused() {
    for name in [
        "",
        "-rf",
        "--help",
        "a b",
        "a\nb",
        "a/b",
        "../x",
        "a%n",
        "A",
        "x.service",
        "a\"b",
        "a'b",
        "a=b",
        "a\u{0}b",
        &"x".repeat(65),
    ] {
        refused(service(name, "docker.io/library/postgres:17"));
    }
}

#[test]
fn images_that_could_be_options_or_break_a_line_are_refused() {
    for image in [
        "",
        "-v",
        "--privileged",
        "a b",
        "a\nPodmanArgs=--privileged",
        "a\rb",
        "a%n:1",
        "a\"b",
        "a'b",
        "a;b",
        "a$(b)",
        "a`b`",
        "a\\b",
        &format!("a{}", "b".repeat(255)),
    ] {
        refused(service("web", image));
    }
}

#[test]
fn an_unknown_setting_is_refused_by_its_name() {
    let message =
        refused(service("web", "docker.io/library/nginx:1").with_setting("ports", "80:80"));
    assert!(message.contains("`ports`"), "{message}");
    let message = refused(service("web", "docker.io/library/nginx:1").with_setting("volumes", "x"));
    assert!(message.contains("`volumes`"), "{message}");
}

#[test]
fn quadlet_false_is_refused() {
    let mut package = PkgRef::new(id(), "web").at("docker.io/library/nginx:1");
    package.settings.insert("quadlet".to_owned(), false.into());
    refused(package);
}

#[test]
fn a_package_without_an_image_is_refused() {
    refused(PkgRef::new(id(), "web"));
}

#[test]
fn a_name_twice_in_one_call_is_refused() {
    let host = FakeHost::new();
    let package = service("web", "docker.io/library/nginx:1");
    let error = backend(&host)
        .install(&[package.clone(), package], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "input.invalid");
}

#[test]
fn a_remove_and_an_info_check_the_name_too() {
    let host = FakeHost::new();
    let mut oci = backend(&host);
    let bad = PkgRef::new(id(), "--all");
    assert_eq!(
        oci.remove(std::slice::from_ref(&bad), &mut job())
            .unwrap_err()
            .id(),
        "input.invalid"
    );
    assert_eq!(oci.info(&bad).unwrap_err().id(), "input.invalid");
    assert!(host.transcript().is_empty());
}

#[test]
fn the_image_reference_may_be_a_digest_or_have_a_port() {
    let (host, model) = common::modelled();
    for image in [
        "registry.local:5000/team/app:1.2",
        "docker.io/library/nginx@sha256:0123abcd",
    ] {
        model.offer(image, "id");
        backend(&host)
            .install(&[service("web", image)], &mut job())
            .unwrap();
        backend(&host)
            .remove(&[service("web", image)], &mut job())
            .unwrap();
    }
}
