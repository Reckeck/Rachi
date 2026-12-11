#![allow(dead_code)]

use rachi_host::FakeHost;
use rachi_module::enabled::Enabled;
use rachi_module::registry::Registry;
use rachi_paths::{SystemPaths, UserPaths};

pub fn system() -> SystemPaths {
    SystemPaths::new("/r")
}

pub fn user() -> UserPaths {
    UserPaths::from_lookup(|name| match name {
        "HOME" => Some("/home/test".into()),
        _ => None,
    })
    .unwrap()
}

pub fn manifest_text(kind: &str, id: &str, requires: &[&str], conflicts: &[&str]) -> String {
    let list = |names: &[&str]| format!("{names:?}");
    format!(
        "id = \"{id}\"\nkind = \"{kind}\"\ncontract = 1\nrequires = {}\nconflicts = {}\n",
        list(requires),
        list(conflicts)
    )
}

/// `modules` is `(kind, id, requires, conflicts)`.
pub fn host_with(modules: &[(&str, &str, &[&str], &[&str])]) -> FakeHost {
    let mut host = FakeHost::new();
    for (kind, id, requires, conflicts) in modules {
        host = host.with_file(
            system().modules_dir().join(kind).join(format!("{id}.toml")),
            manifest_text(kind, id, requires, conflicts),
        );
    }
    host
}

pub fn with_enabled(host: FakeHost, system_list: &[&str], user_list: &[&str]) -> FakeHost {
    let file = |names: &[&str]| format!("schema = 1\nenabled = {names:?}\n");
    host.with_file(system().modules_config(), file(system_list))
        .with_file(user().modules_config(), file(user_list))
}

pub fn read_both(host: &mut FakeHost) -> (Registry, Enabled) {
    let registry = Registry::read(host, &system()).unwrap();
    let enabled = Enabled::read(host, &system(), &user()).unwrap();
    (registry, enabled)
}
