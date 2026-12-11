//! The two `modules.toml`: read, edited in place, written atomically.

mod common;

use common::{system, user};
use rachi_host::FakeHost;
use rachi_module::enabled::{Enabled, ModulesFile, SCHEMA, Scope};
use rachi_module::manifest::Kind;

fn path() -> std::path::PathBuf {
    system().modules_config()
}

fn read(host: &mut FakeHost) -> ModulesFile {
    ModulesFile::read(host, &path()).unwrap()
}

#[test]
fn a_missing_file_is_an_empty_list() {
    let mut host = FakeHost::new();
    let file = read(&mut host);
    assert!(file.modules().is_empty());
    assert_eq!(host.transcript(), Vec::<String>::new());
}

#[test]
fn the_kinds_are_divided_between_the_lists() {
    assert_eq!(Scope::of(Kind::Pkg), Scope::User);
    for kind in [Kind::Wm, Kind::Fs, Kind::Locale, Kind::Hw, Kind::Shell] {
        assert_eq!(Scope::of(kind), Scope::System);
    }
}

#[test]
fn adding_to_a_missing_file_writes_the_schema_and_the_list() {
    let mut host = FakeHost::new();
    let mut file = read(&mut host);
    assert!(file.add("wm.niri"));
    assert!(!file.add("wm.niri"));
    file.write(&mut host).unwrap();
    let written = String::from_utf8(host.file(path()).unwrap()).unwrap();
    assert_eq!(
        written,
        format!("schema = {SCHEMA}\nenabled = [\"wm.niri\"]\n")
    );
    assert_eq!(host.tree().mode(&path()), Some(0o644));
    assert_eq!(read(&mut host).modules(), ["wm.niri"]);
}

#[test]
fn comments_and_unknown_keys_survive_an_edit() {
    let text = "# kept by hand\nschema = 1\nfuture = { a = 1 } # also kept\n\n# the list\nenabled = [\"pkg.mise\", \"pkg.box\"] # trailing\n\n[extra]\nkey = \"value\"\n";
    let mut host = FakeHost::new().with_file(path(), text);
    let mut file = read(&mut host);
    assert!(file.add("pkg.flatpak"));
    assert!(file.remove("pkg.mise"));
    file.write(&mut host).unwrap();
    let written = String::from_utf8(host.file(path()).unwrap()).unwrap();
    assert!(written.contains("# kept by hand"));
    assert!(written.contains("future = { a = 1 } # also kept"));
    assert!(written.contains("# the list"));
    assert!(written.contains("[extra]\nkey = \"value\""));
    assert_eq!(read(&mut host).modules(), ["pkg.box", "pkg.flatpak"]);
}

#[test]
fn removing_what_is_not_there_changes_nothing() {
    let mut host = FakeHost::new().with_file(path(), "schema = 1\nenabled = [\"pkg.box\"]\n");
    let mut file = read(&mut host);
    assert!(!file.remove("pkg.mise"));
    let mut empty = ModulesFile::read(&mut FakeHost::new(), &path()).unwrap();
    assert!(!empty.remove("pkg.mise"));
}

#[test]
fn a_file_without_a_schema_gets_one_when_it_is_edited() {
    let mut host = FakeHost::new().with_file(path(), "enabled = []\n");
    let mut file = read(&mut host);
    file.add("pkg.box");
    file.write(&mut host).unwrap();
    let written = String::from_utf8(host.file(path()).unwrap()).unwrap();
    assert_eq!(written, "enabled = [\"pkg.box\"]\nschema = 1\n");
}

#[test]
fn a_file_that_is_not_valid_is_an_error_with_an_id_and_stays_as_it_is() {
    let cases = [
        ("broken", "enabled = ["),
        ("schema", "schema = 99\n"),
        ("schema type", "schema = \"one\"\n"),
        ("list", "schema = 1\nenabled = \"pkg.box\"\n"),
        ("entries", "schema = 1\nenabled = [1]\n"),
    ];
    for (name, text) in cases {
        let mut host = FakeHost::new().with_file(path(), text);
        let error = ModulesFile::read(&mut host, &path()).unwrap_err();
        assert_eq!(error.id(), "module.config_invalid", "{name}");
        assert_eq!(host.file(path()).unwrap(), text.as_bytes(), "{name}");
        assert!(host.transcript().is_empty(), "{name}");
    }
    let mut host = FakeHost::new().with_file(path(), vec![0xff, 0xfe]);
    assert_eq!(
        ModulesFile::read(&mut host, &path()).unwrap_err().id(),
        "module.config_invalid"
    );
}

#[test]
fn a_failed_write_leaves_the_old_file() {
    let old = "schema = 1\nenabled = [\"pkg.box\"]\n";
    let mut host = FakeHost::new().with_file(path(), old);
    let mut file = read(&mut host);
    file.add("pkg.mise");
    host.fail_on("write:");
    assert!(file.write(&mut host).is_err());
    assert_eq!(host.file(path()).unwrap(), old.as_bytes());
}

#[test]
fn both_lists_are_read_and_merged_without_repeats() {
    let mut host = FakeHost::new()
        .with_file(
            system().modules_config(),
            "schema = 1\nenabled = [\"wm.niri\", \"pkg.box\"]\n",
        )
        .with_file(
            user().modules_config(),
            "schema = 1\nenabled = [\"pkg.box\", \"pkg.mise\"]\n",
        );
    let enabled = Enabled::read(&mut host, &system(), &user()).unwrap();
    assert_eq!(
        enabled.addresses().into_iter().collect::<Vec<_>>(),
        ["pkg.box", "pkg.mise", "wm.niri"]
    );
    assert!(enabled.contains("wm.niri"));
    assert_eq!(enabled.file(Scope::User).path(), user().modules_config());
}

#[test]
fn without_a_user_only_the_system_s_list_is_read() {
    let mut host = FakeHost::new()
        .with_file(
            system().modules_config(),
            "schema = 1\nenabled = [\"wm.niri\"]\n",
        )
        .with_file(
            user().modules_config(),
            "schema = 1\nenabled = [\"pkg.box\"]\n",
        );
    let enabled = Enabled::system_only(&mut host, &system()).unwrap();
    assert_eq!(
        enabled.addresses().into_iter().collect::<Vec<_>>(),
        ["wm.niri"]
    );
    assert!(enabled.file(Scope::User).modules().is_empty());
}

#[test]
fn a_denied_read_is_an_authorisation_error() {
    let mut host = FakeHost::new().with_file(path(), "");
    host.set_root_only(system().config_dir());
    host.set_effective_uid(1000);
    let error = ModulesFile::read(&mut host, &path()).unwrap_err();
    assert_eq!(error.id(), "auth.required");
}
