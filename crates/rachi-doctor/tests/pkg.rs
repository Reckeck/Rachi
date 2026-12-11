//! The checks of packages and modules against a model of a system.

use std::path::PathBuf;

use rachi_doctor::checks::{
    BACKEND_INCOMPATIBLE, DB_DAMAGED, DB_LOCKED, GUARD_HOOK_MISSING, GuardHook, MANIFEST_INVALID,
    MODULE_DISABLED_SECTION, PackageDatabase, PackageManifest,
};
use rachi_doctor::{Check, Context, Finding, Severity};
use rachi_host::{FakeHost, Output};
use rachi_paths::{SystemPaths, UserPaths};
use rachi_snap::MemSnapshotFs;

fn system() -> SystemPaths {
    SystemPaths::new(PathBuf::from("/fake-root"))
}

fn user() -> UserPaths {
    UserPaths::from_lookup(|name| (name == "HOME").then(|| "/fake-home".into())).unwrap()
}

fn module_manifest(id: &str, contract: u32, caps: &str) -> String {
    format!("id = \"{id}\"\nkind = \"pkg\"\ncontract = {contract}\ncaps = [{caps}]\n")
}

/// A user who enabled the given modules and has the given manifest.
fn with_modules(enabled: &[&str], manifest: &str) -> FakeHost {
    let list = enabled
        .iter()
        .map(|address| format!("\"{address}\""))
        .collect::<Vec<_>>()
        .join(", ");
    FakeHost::new()
        .with_file(
            user().modules_config(),
            format!("schema = 1\nenabled = [{list}]\n"),
        )
        .with_file(user().packages_manifest(), manifest)
        .with_file(
            system().modules_dir().join("pkg/flatpak.toml"),
            module_manifest("flatpak", 1, "\"pkg.search\""),
        )
}

fn look(check: &dyn Check, host: &FakeHost, with_user: bool) -> Vec<Finding> {
    let (system, user) = (system(), user());
    let fs = MemSnapshotFs::new();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system, &fs).with_user(with_user.then_some(&user));
    check.run(&mut context).expect("the check ran")
}

fn ids(findings: &[Finding]) -> Vec<&'static str> {
    findings.iter().map(|finding| finding.id).collect()
}

const FLATPAK_SECTION: &str = "[flatpak]\npackages = [\"org.example.App\"]\n";

#[test]
fn without_a_home_the_user_files_are_not_looked_at() {
    let host = with_modules(&[], "not toml [");
    assert_eq!(look(&PackageManifest, &host, false), []);
}

#[test]
fn a_manifest_whose_modules_are_enabled_and_fit_is_no_finding() {
    let host = with_modules(
        &["pkg.flatpak"],
        &format!("[pacman]\npackages = [\"git\"]\n{FLATPAK_SECTION}"),
    );
    assert_eq!(look(&PackageManifest, &host, true), []);
}

#[test]
fn no_manifest_and_nothing_enabled_is_no_finding() {
    assert_eq!(look(&PackageManifest, &FakeHost::new(), true), []);
}

#[test]
fn a_manifest_that_is_not_valid_is_critical_and_names_the_file_and_the_reason() {
    let host = with_modules(&[], "[flatpak\n");
    let findings = look(&PackageManifest, &host, true);
    assert_eq!(ids(&findings), [MANIFEST_INVALID]);
    assert_eq!(findings[0].severity, Severity::Critical);
    assert!(
        findings[0].evidence.contains("packages.toml"),
        "{}",
        findings[0].evidence
    );
}

#[test]
fn a_section_that_has_no_shape_is_a_manifest_that_is_not_valid() {
    let host = with_modules(&[], "[flatpak]\nremote = \"x\"\n");
    assert_eq!(
        ids(&look(&PackageManifest, &host, true)),
        [MANIFEST_INVALID]
    );
}

#[test]
fn a_record_of_what_was_applied_that_is_not_valid_is_critical_and_names_the_file() {
    let host = with_modules(&[], "").with_file(user().packages_applied(), "[pacman\n");
    let findings = look(&PackageManifest, &host, true);
    assert_eq!(ids(&findings), [MANIFEST_INVALID]);
    assert_eq!(findings[0].severity, Severity::Critical);
    assert!(findings[0].evidence.contains("packages.applied.toml"));
}

#[test]
fn a_section_of_a_module_that_is_not_enabled_is_a_warning_that_says_how_to_enable_it() {
    let host = with_modules(&[], FLATPAK_SECTION);
    let findings = look(&PackageManifest, &host, true);
    assert_eq!(ids(&findings), [MODULE_DISABLED_SECTION]);
    assert_eq!(findings[0].severity, Severity::Warning);
    let fix = findings[0].fix.as_ref().unwrap();
    assert_eq!(
        fix.command.as_deref(),
        Some("rachi module enable pkg.flatpak")
    );
    assert!(!fix.auto);
}

#[test]
fn the_section_of_the_system_backend_needs_no_module() {
    let host = with_modules(&[], "[pacman]\npackages = [\"git\"]\n");
    assert_eq!(look(&PackageManifest, &host, true), []);
}

#[test]
fn a_module_of_another_contract_version_is_a_warning() {
    let host = with_modules(&["pkg.flatpak"], FLATPAK_SECTION).with_file(
        system().modules_dir().join("pkg/flatpak.toml"),
        module_manifest("flatpak", 2, ""),
    );
    let findings = look(&PackageManifest, &host, true);
    assert_eq!(ids(&findings), [BACKEND_INCOMPATIBLE]);
    assert_eq!(findings[0].severity, Severity::Warning);
    assert!(
        findings[0].evidence.starts_with("pkg.flatpak: contract 2"),
        "{}",
        findings[0].evidence
    );
}

#[test]
fn a_module_with_a_capability_outside_the_registry_is_a_warning_that_names_it() {
    let host = with_modules(&["pkg.flatpak"], FLATPAK_SECTION).with_file(
        system().modules_dir().join("pkg/flatpak.toml"),
        module_manifest("flatpak", 1, "\"pkg.teleport\""),
    );
    let findings = look(&PackageManifest, &host, true);
    assert_eq!(ids(&findings), [BACKEND_INCOMPATIBLE]);
    assert!(findings[0].evidence.contains("pkg.teleport"));
}

#[test]
fn an_incompatible_module_that_is_not_enabled_is_not_a_finding() {
    let host = with_modules(&[], "").with_file(
        system().modules_dir().join("pkg/flatpak.toml"),
        module_manifest("flatpak", 9, ""),
    );
    assert_eq!(look(&PackageManifest, &host, true), []);
}

#[test]
fn an_enabled_module_that_is_not_installed_is_not_this_checks_business() {
    let host = with_modules(&["pkg.gone"], "");
    assert_eq!(look(&PackageManifest, &host, true), []);
}

#[test]
fn a_list_of_modules_that_cannot_be_read_is_the_check_failing_and_not_silence() {
    let (system, user) = (system(), user());
    let host = FakeHost::new().with_file(user.modules_config(), "enabled = 3\n");
    let fs = MemSnapshotFs::new();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system, &fs).with_user(Some(&user));
    assert!(PackageManifest.run(&mut context).is_err());
}

fn with_database() -> FakeHost {
    FakeHost::new()
        .with_dir(system().package_db_dir())
        .with_reply("pgrep", Output::failed(1, ""))
        .with_reply(
            "pacman -Dk",
            Output::ok("No database errors have been found!\n"),
        )
}

#[test]
fn a_system_without_a_package_database_has_no_findings_and_asks_nothing() {
    let host = FakeHost::new();
    assert_eq!(look(&PackageDatabase, &host, false), []);
    assert_eq!(look(&GuardHook, &host, false), []);
}

#[test]
fn a_whole_database_without_a_lock_is_no_finding() {
    assert_eq!(look(&PackageDatabase, &with_database(), false), []);
}

#[test]
fn a_lock_with_no_package_manager_running_is_a_warning() {
    let host = with_database().with_file(system().package_db_lock(), "");
    let findings = look(&PackageDatabase, &host, false);
    assert_eq!(ids(&findings), [DB_LOCKED]);
    assert_eq!(findings[0].severity, Severity::Warning);
    assert!(findings[0].evidence.contains("db.lck"));
}

#[test]
fn a_lock_while_the_package_manager_runs_is_not_a_finding() {
    let host = with_database()
        .with_file(system().package_db_lock(), "")
        .with_reply("pgrep", Output::ok("4242\n"))
        .with_reply(
            "pacman -Dk",
            Output::failed(1, "error: 'many-1.0-1': file list is missing\n"),
        );
    assert_eq!(look(&PackageDatabase, &host, false), []);
}

#[test]
fn every_damaged_entry_is_a_critical_finding_that_names_it() {
    let host = with_database().with_reply(
        "pacman -Dk",
        Output::failed(
            1,
            "error: 'many-1.0-1': description file is missing\nerror: 'many-1.0-1': file list is missing\n",
        ),
    );
    let findings = look(&PackageDatabase, &host, false);
    assert_eq!(ids(&findings), [DB_DAMAGED, DB_DAMAGED]);
    assert!(
        findings
            .iter()
            .all(|finding| finding.severity == Severity::Critical)
    );
    assert!(
        findings[0]
            .evidence
            .ends_with("many-1.0-1: description file is missing")
    );
    assert!(
        findings[1]
            .evidence
            .ends_with("many-1.0-1: file list is missing")
    );
}

#[test]
fn dependency_problems_are_not_damage() {
    let host = with_database().with_reply(
        "pacman -Dk",
        Output::failed(
            1,
            "error: missing 'libfoo' dependency for 'bar'\nerror: 'a' conflicts with 'b'\nwarning: x\n",
        ),
    );
    assert_eq!(look(&PackageDatabase, &host, false), []);
}

#[test]
fn a_lock_and_a_damaged_entry_are_both_reported() {
    let host = with_database()
        .with_file(system().package_db_lock(), "")
        .with_reply(
            "pacman -Dk",
            Output::failed(1, "error: 'many-1.0-1': file list is missing\n"),
        );
    assert_eq!(
        ids(&look(&PackageDatabase, &host, false)),
        [DB_LOCKED, DB_DAMAGED]
    );
}

#[test]
fn a_check_of_the_database_that_dies_is_the_check_failing() {
    let (system, user) = (system(), user());
    let host = with_database().with_reply("pacman -Dk", Output::failed(127, "not found\n"));
    let fs = MemSnapshotFs::new();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system, &fs).with_user(Some(&user));
    assert!(PackageDatabase.run(&mut context).is_err());
}

#[test]
fn a_database_is_only_read() {
    let host = with_database().with_file(system().package_db_lock(), "");
    look(&PackageDatabase, &host, false);
    assert_eq!(host.transcript(), Vec::<String>::new());
}

#[test]
fn a_missing_guard_hook_is_info_and_names_both_files() {
    let findings = look(&GuardHook, &with_database(), false);
    assert_eq!(ids(&findings), [GUARD_HOOK_MISSING]);
    assert_eq!(findings[0].severity, Severity::Info);
    assert!(findings[0].evidence.contains("00-rachi-guard.hook"));
    assert!(findings[0].evidence.contains("pacman-guard"));
}

#[test]
fn a_guard_hook_in_place_is_no_finding() {
    let host = with_database()
        .with_file(system().package_guard_hook(), "")
        .with_file(system().package_guard_script(), "");
    assert_eq!(look(&GuardHook, &host, false), []);
}

#[test]
fn a_guard_hook_with_its_script_missing_is_still_a_finding() {
    let host = with_database().with_file(system().package_guard_hook(), "");
    let findings = look(&GuardHook, &host, false);
    assert_eq!(ids(&findings), [GUARD_HOOK_MISSING]);
    assert!(!findings[0].evidence.contains("00-rachi-guard.hook"));
}
