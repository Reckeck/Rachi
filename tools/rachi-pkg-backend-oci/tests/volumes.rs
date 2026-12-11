//! The volumes an image declares become named volumes of the file.

mod common;

use common::{backend, file_of, job, modelled, service, transcript};
use rachi_host::Output;
use rachi_pkg_backend_oci::{declared_volumes, volume_name};
use rachi_pkg_core::backend::PkgBackend;

const POSTGRES: &str = "docker.io/library/postgres:17";

fn text_of(host: &rachi_host::FakeHost, name: &str) -> String {
    String::from_utf8(host.file(file_of(name)).unwrap()).unwrap()
}

#[test]
fn the_file_of_an_image_with_volumes_is_this() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.declare_volumes(POSTGRES, &["/pgdata", "/docker-entrypoint-initdb.d"]);
    backend(&host)
        .install(&[service("db", POSTGRES)], &mut job())
        .unwrap();
    insta::assert_snapshot!(text_of(&host, "db"));
}

#[test]
fn null_and_an_empty_object_are_no_volumes() {
    assert_eq!(declared_volumes("db", "null\n").unwrap(), []);
    assert_eq!(declared_volumes("db", "{}").unwrap(), []);
}

#[test]
fn names_are_stable_valid_and_never_shared() {
    let one = volume_name("a", "/b-c");
    let other = volume_name("a-b", "/c");
    assert_ne!(one, other);
    assert_ne!(volume_name("a", "/b/c"), volume_name("a", "/b-c"));
    assert_ne!(volume_name("a", "/b_c"), volume_name("a", "/b/c"));
    assert_ne!(volume_name("a", "/x"), volume_name("b", "/x"));
    assert_eq!(volume_name("db", "/data"), volume_name("db", "/data"));
    for name in [one, other, volume_name("db", "/data/x.y+z")] {
        assert!(name.chars().next().unwrap().is_ascii_alphanumeric());
        assert!(
            name.chars()
                .all(|symbol| symbol.is_ascii_alphanumeric() || "_.-".contains(symbol)),
            "{name}"
        );
    }
}

#[test]
fn an_unsafe_declaration_refuses_before_any_file_is_written() {
    for bad in [
        "relative/path",
        "/a b",
        "/a:b",
        "/a%n",
        "/a\"b",
        "/a'b",
        "/a\\\\b",
        "/a/../b",
        "/",
        "/a\\nb",
        "/\\u0001",
        "/caf\\u00e9",
    ] {
        let (host, model) = modelled();
        model.offer(POSTGRES, "id-1");
        let json = format!("{{\"{bad}\":{{}}}}\n");
        model.reply("env LC_ALL=C podman image inspect", Output::ok(json));
        let error = backend(&host)
            .install(&[service("db", POSTGRES)], &mut job())
            .unwrap_err();
        assert_eq!(error.id(), "pkg.failed", "{bad}: {error}");
        assert_eq!(error.details()["changed"], false);
        assert!(
            error.details()["reason"]
                .as_str()
                .unwrap()
                .contains("volume"),
            "{error}"
        );
        assert_eq!(host.file(file_of("db")), None, "{bad}");
        assert!(!transcript(&host).contains("write"), "{bad}");
    }
}

#[test]
fn an_update_rewrites_the_file_for_the_new_declaration() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.declare_volumes(POSTGRES, &["/old", "/kept"]);
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    model.offer(POSTGRES, "id-2");
    model.declare_volumes(POSTGRES, &["/kept", "/new"]);
    let mark = host.transcript().len();
    oci.update(&mut job()).unwrap();
    let text = text_of(&host, "db");
    assert!(!text.contains(&volume_name("db", "/old")), "{text}");
    assert!(
        text.contains(&volume_name("db", "/new")) && text.contains(&volume_name("db", "/kept"))
    );
    insta::assert_snapshot!(host.transcript()[mark..].join("\n"));
}

#[test]
fn a_failed_restart_after_an_update_puts_the_old_file_back() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    model.declare_volumes(POSTGRES, &["/old"]);
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    let old = host.file(file_of("db")).unwrap();
    model.offer(POSTGRES, "id-2");
    model.declare_volumes(POSTGRES, &["/new"]);
    model.refuse_start("db.service");
    let error = oci.update(&mut job()).unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(host.file(file_of("db")).unwrap(), old);
}

#[test]
fn an_update_with_an_unsafe_new_declaration_changes_no_file() {
    let (host, model) = modelled();
    model.offer(POSTGRES, "id-1");
    let mut oci = backend(&host);
    oci.install(&[service("db", POSTGRES)], &mut job()).unwrap();
    let old = host.file(file_of("db")).unwrap();
    model.offer(POSTGRES, "id-2");
    model.declare_volumes(POSTGRES, &["/a b"]);
    assert!(oci.update(&mut job()).is_err());
    assert_eq!(host.file(file_of("db")).unwrap(), old);
}
