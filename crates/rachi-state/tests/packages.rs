//! The modules and packages of a snapshot, from files only.

use rachi_host::FakeHost;
use rachi_module::enabled::Scope;
use rachi_paths::{SystemPaths, UserPaths};
use rachi_state::{BackendPackages, EnabledModule, SystemState, collect};

fn system() -> SystemPaths {
    SystemPaths::new("/fake-root")
}

fn user() -> UserPaths {
    UserPaths::from_lookup(|name| (name == "HOME").then(|| "/fake-home".into())).unwrap()
}

fn flatpak_manifest() -> &'static str {
    "id = \"flatpak\"\nkind = \"pkg\"\ncontract = 1\n"
}

fn state_of(host: &FakeHost, user: Option<&UserPaths>) -> SystemState {
    collect(&mut host.clone(), &system(), user)
}

fn gap_parts(state: &SystemState) -> Vec<&str> {
    let known = ["modules", "packages"];
    state
        .unavailable
        .iter()
        .map(|gap| gap.part.as_str())
        .filter(|part| known.contains(part))
        .collect()
}

fn backend(id: &str, wanted: usize, applied: usize) -> BackendPackages {
    BackendPackages {
        backend: rachi_pkg_core::types::BackendId::new(id).unwrap(),
        wanted,
        applied,
    }
}

#[test]
fn nothing_enabled_and_nothing_wanted_is_two_empty_parts_and_no_gap() {
    let state = state_of(&FakeHost::new(), Some(&user()));
    assert_eq!(state.modules.as_ref().unwrap().enabled, []);
    assert_eq!(state.packages.as_ref().unwrap().backends, []);
    assert_eq!(gap_parts(&state), Vec::<&str>::new());
}

#[test]
fn enabled_modules_say_whose_list_they_are_in_and_their_contract() {
    let host = FakeHost::new()
        .with_file(
            system().modules_config(),
            "schema = 1\nenabled = [\"fs.btrfs\"]\n",
        )
        .with_file(
            user().modules_config(),
            "schema = 1\nenabled = [\"pkg.flatpak\", \"pkg.gone\"]\n",
        )
        .with_file(
            system().modules_dir().join("pkg/flatpak.toml"),
            flatpak_manifest(),
        );
    let modules = state_of(&host, Some(&user())).modules.unwrap();
    let module = |address: &str, scope, contract| EnabledModule {
        address: address.to_owned(),
        scope,
        contract,
    };
    assert_eq!(
        modules.enabled,
        [
            module("fs.btrfs", Scope::System, None),
            module("pkg.flatpak", Scope::User, Some(1)),
            module("pkg.gone", Scope::User, None),
        ]
    );
}

#[test]
fn packages_are_counted_per_backend_as_wanted_and_as_applied() {
    let host = FakeHost::new()
        .with_file(
            user().packages_manifest(),
            "[pacman]\npackages = [\"git\", \"htop\"]\n[flatpak]\npackages = [\"org.example.App\"]\n",
        )
        .with_file(
            user().packages_applied(),
            "[pacman.git]\n[pacman.vim]\n[box.dev]\n",
        );
    let packages = state_of(&host, Some(&user())).packages.unwrap();
    assert_eq!(
        packages.backends,
        [
            backend("pacman", 2, 2),
            backend("flatpak", 1, 0),
            backend("box", 0, 1)
        ]
    );
}

#[test]
fn an_unreadable_manifest_is_a_gap_with_its_reason_and_modules_still_come() {
    let host = FakeHost::new().with_file(user().packages_manifest(), "[pacman\n");
    let state = state_of(&host, Some(&user()));
    assert_eq!(state.packages, None);
    assert!(state.modules.is_some());
    assert_eq!(gap_parts(&state), ["packages"]);
}

#[test]
fn without_a_home_neither_part_can_be_learned_and_both_say_so() {
    let state = state_of(&FakeHost::new(), None);
    assert_eq!((&state.modules, &state.packages), (&None, &None));
    assert_eq!(gap_parts(&state), ["modules", "packages"]);
}

#[test]
fn only_files_are_asked() {
    let host = FakeHost::new();
    let _ = state_of(&host, Some(&user()));
    assert_eq!(host.transcript(), Vec::<String>::new());
}
