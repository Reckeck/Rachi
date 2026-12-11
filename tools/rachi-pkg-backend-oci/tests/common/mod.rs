//! A model of the machine for the tests: `podman` and `systemctl --user` as
//! far as the backend uses them, over a [`FakeHost`]. The texts of the
//! failures that the experiment recorded are in `tests/fixtures`.

#![allow(dead_code)]

mod model;

use std::path::PathBuf;

use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_oci::OciBackend;
use rachi_pkg_core::backend::Job;
use rachi_pkg_core::types::{BackendId, PkgRef, TxCtx};

pub use model::Model;

pub const DIR: &str = "/home/test/.config/containers/systemd";

pub fn dir() -> PathBuf {
    PathBuf::from(DIR)
}

pub fn file_of(name: &str) -> PathBuf {
    dir().join(format!("{name}.container"))
}

pub fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn backend(host: &FakeHost) -> OciBackend<FakeHost> {
    host.set_effective_uid(1000);
    OciBackend::new(host.clone(), dir()).expect("a user may run it")
}

pub fn id() -> BackendId {
    BackendId::new("oci").unwrap()
}

/// A service as the manifest says it: `[[oci]] name = …, image = …, quadlet = true`.
pub fn service(name: &str, image: &str) -> PkgRef {
    PkgRef::new(id(), name)
        .at(image)
        .with_setting("quadlet", true)
}

pub fn job<'call>() -> Job<'call> {
    Job::new(TxCtx::outside())
}

pub fn modelled() -> (FakeHost, Model) {
    let host = FakeHost::new();
    let model = Model::on(&host);
    (host, model)
}

pub fn transcript(host: &FakeHost) -> String {
    host.transcript().join("\n")
}

pub fn failed(status: i32, text: &str) -> Output {
    Output::failed(status, text)
}
