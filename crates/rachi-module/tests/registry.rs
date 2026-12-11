//! The installed manifests, and the findings over the whole set.

mod common;

use common::{host_with, read_both, system, with_enabled};
use rachi_host::FakeHost;
use rachi_module::manifest::FindingId;
use rachi_module::registry::{Registry, SetFindingId, findings_schema, schema};

const NONE: &[&str] = &[];

fn set_findings(host: &mut FakeHost) -> Vec<(SetFindingId, String, String)> {
    let (registry, enabled) = read_both(host);
    registry
        .check(&enabled)
        .into_iter()
        .map(|found| (found.id, found.module, found.evidence))
        .collect()
}

#[test]
fn the_schemas_are_stable() {
    insta::assert_json_snapshot!("registry", schema());
    insta::assert_json_snapshot!("set_findings", findings_schema());
}

#[test]
fn no_directory_is_an_empty_registry() {
    let registry = Registry::read(&mut FakeHost::new(), &system()).unwrap();
    assert_eq!(registry, Registry::default());
}

#[test]
fn manifests_are_read_in_the_order_of_their_paths() {
    let mut host = host_with(&[
        ("pkg", "flatpak", NONE, NONE),
        ("fs", "btrfs", NONE, NONE),
        ("pkg", "aur", NONE, NONE),
    ]);
    let registry = Registry::read(&mut host, &system()).unwrap();
    let paths: Vec<&str> = registry
        .modules
        .iter()
        .map(|found| found.path.as_str())
        .collect();
    assert_eq!(paths, ["fs/btrfs.toml", "pkg/aur.toml", "pkg/flatpak.toml"]);
    assert!(
        registry
            .modules
            .iter()
            .all(|found| found.findings.is_empty())
    );
    assert!(registry.get("pkg.aur").is_some());
    assert!(registry.get("pkg.nothing").is_none());
}

#[test]
fn a_broken_file_is_a_finding_and_the_others_are_still_read() {
    let mut host = host_with(&[("pkg", "aur", NONE, NONE)])
        .with_file(system().modules_dir().join("pkg/bad.toml"), "id = [")
        .with_file(
            system().modules_dir().join("pkg/bytes.toml"),
            vec![0xff, 0xfe],
        );
    let registry = Registry::read(&mut host, &system()).unwrap();
    assert_eq!(registry.modules.len(), 1);
    let broken: Vec<(&str, FindingId)> = registry
        .broken
        .iter()
        .map(|found| (found.path.as_str(), found.finding.id))
        .collect();
    assert_eq!(
        broken,
        [
            ("pkg/bad.toml", FindingId::Invalid),
            ("pkg/bytes.toml", FindingId::Invalid)
        ]
    );
}

#[test]
fn a_manifest_that_disagrees_with_its_place_is_misplaced() {
    let mut host = host_with(&[])
        .with_file(
            system().modules_dir().join("pkg/other.toml"),
            "id = \"aur\"\nkind = \"pkg\"\ncontract = 1\n",
        )
        .with_file(
            system().modules_dir().join("fs/btrfs.toml"),
            "id = \"btrfs\"\nkind = \"pkg\"\ncontract = 1\n",
        );
    let registry = Registry::read(&mut host, &system()).unwrap();
    for installed in &registry.modules {
        assert_eq!(installed.findings.len(), 1);
        assert_eq!(installed.findings[0].id, FindingId::Misplaced);
    }
    assert_eq!(
        registry.modules[1].findings[0].evidence,
        "pkg/other.toml declares pkg.aur"
    );
}

#[test]
fn two_manifests_with_one_address_are_both_marked() {
    let mut host = host_with(&[("pkg", "aur", NONE, NONE)]).with_file(
        system().modules_dir().join("pkg/copy.toml"),
        "id = \"aur\"\nkind = \"pkg\"\ncontract = 1\n",
    );
    let registry = Registry::read(&mut host, &system()).unwrap();
    let ids: Vec<Vec<FindingId>> = registry
        .modules
        .iter()
        .map(|found| found.findings.iter().map(|finding| finding.id).collect())
        .collect();
    assert_eq!(
        ids,
        [
            vec![FindingId::Duplicate],
            vec![FindingId::Misplaced, FindingId::Duplicate]
        ]
    );
    assert_eq!(
        registry.modules[0].findings[0].evidence,
        "pkg/aur.toml, pkg/copy.toml"
    );
}

#[test]
fn an_unknown_directory_and_a_file_that_is_not_toml_are_told_apart() {
    let mut host = host_with(&[("pkg", "aur", NONE, NONE)])
        .with_file(system().modules_dir().join("pkg/README"), "text")
        .with_file(system().modules_dir().join("games/doom.toml"), "")
        .with_file(system().modules_dir().join("stray"), "");
    let registry = Registry::read(&mut host, &system()).unwrap();
    assert_eq!(registry.modules.len(), 1);
    let paths: Vec<&str> = registry
        .broken
        .iter()
        .map(|found| found.path.as_str())
        .collect();
    assert_eq!(paths, ["games", "stray"]);
    assert!(
        registry
            .broken
            .iter()
            .all(|found| found.finding.id == FindingId::UnknownKind)
    );
}

#[test]
fn a_clean_set_has_no_findings() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "flatpak", &["pkg.pacman"], NONE),
        ]),
        &[],
        &["pkg.pacman", "pkg.flatpak"],
    );
    assert_eq!(set_findings(&mut host), []);
}

#[test]
fn a_requirement_that_is_not_installed_is_a_finding() {
    let mut host = host_with(&[("pkg", "flatpak", &["pkg.pacman"], NONE)]);
    assert_eq!(
        set_findings(&mut host),
        [(
            SetFindingId::RequiresMissing,
            "pkg.flatpak".into(),
            "pkg.pacman".into()
        )]
    );
}

#[test]
fn a_cycle_in_requires_is_a_finding_for_every_module_on_it() {
    let mut host = host_with(&[
        ("pkg", "a", &["pkg.b"], NONE),
        ("pkg", "b", &["pkg.c"], NONE),
        ("pkg", "c", &["pkg.a"], NONE),
        ("pkg", "tail", &["pkg.a"], NONE),
    ]);
    assert_eq!(
        set_findings(&mut host),
        [
            (
                SetFindingId::RequiresCycle,
                "pkg.a".into(),
                "pkg.a -> pkg.b -> pkg.c -> pkg.a".into()
            ),
            (
                SetFindingId::RequiresCycle,
                "pkg.b".into(),
                "pkg.b -> pkg.c -> pkg.a -> pkg.b".into()
            ),
            (
                SetFindingId::RequiresCycle,
                "pkg.c".into(),
                "pkg.c -> pkg.a -> pkg.b -> pkg.c".into()
            ),
        ]
    );
}

#[test]
fn an_enabled_module_that_is_not_installed_is_a_finding() {
    let mut host = with_enabled(host_with(&[]), &["wm.niri"], &[]);
    assert_eq!(
        set_findings(&mut host),
        [(
            SetFindingId::EnabledMissing,
            "wm.niri".into(),
            String::new()
        )]
    );
}

#[test]
fn two_enabled_modules_conflict_when_either_side_says_so() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "a", NONE, &["pkg.b"]),
            ("pkg", "b", NONE, NONE),
            ("pkg", "c", NONE, NONE),
            ("pkg", "d", NONE, &["pkg.c"]),
        ]),
        &[],
        &["pkg.b", "pkg.a", "pkg.c"],
    );
    assert_eq!(
        set_findings(&mut host),
        [(SetFindingId::Conflict, "pkg.a".into(), "pkg.b".into())]
    );
    let mut host = with_enabled(
        host_with(&[("pkg", "c", NONE, NONE), ("pkg", "d", NONE, &["pkg.c"])]),
        &[],
        &["pkg.c", "pkg.d"],
    );
    assert_eq!(
        set_findings(&mut host),
        [(SetFindingId::Conflict, "pkg.c".into(), "pkg.d".into())]
    );
}

#[test]
fn an_enabled_module_whose_requirement_is_disabled_is_a_finding() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "flatpak", &["pkg.pacman"], NONE),
        ]),
        &[],
        &["pkg.flatpak"],
    );
    assert_eq!(
        set_findings(&mut host),
        [(
            SetFindingId::RequiresDisabled,
            "pkg.flatpak".into(),
            "pkg.pacman".into()
        )]
    );
}

#[test]
fn an_enabled_module_with_findings_is_a_finding() {
    let mut host = with_enabled(
        host_with(&[]).with_file(
            system().modules_dir().join("pkg/odd.toml"),
            "id = \"odd\"\nkind = \"pkg\"\ncontract = 1\ncaps = [\"pkg.nothing\"]\n",
        ),
        &[],
        &["pkg.odd"],
    );
    assert_eq!(
        set_findings(&mut host),
        [(
            SetFindingId::EnabledInvalid,
            "pkg.odd".into(),
            "module.manifest_unknown_cap".into()
        )]
    );
}
