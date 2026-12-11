//! The manifest of a module: read, checked against the registry, refused
//! with a finding when it claims what does not exist.

use rachi_module::manifest::{Finding, FindingId, Kind, Manifest, schema};
use serde_json::json;

const FLATPAK: &str = r#"
id = "flatpak"
kind = "pkg"
contract = 1
caps = ["pkg.search"]
requires = ["pkg.pacman"]
polkit_actions = []

[section_schema]
type = "object"

[section_schema.properties.packages]
type = "array"
items = { type = "string" }
"#;

fn manifest(text: &str) -> Manifest {
    Manifest::parse(text).unwrap()
}

fn ids(findings: &[Finding]) -> Vec<(FindingId, &str)> {
    findings
        .iter()
        .map(|finding| (finding.id, finding.evidence.as_str()))
        .collect()
}

#[test]
fn the_schema_of_a_manifest_is_stable() {
    insta::assert_json_snapshot!(schema());
}

#[test]
fn a_manifest_of_a_package_backend_is_read_and_clean() {
    let flatpak = manifest(FLATPAK);
    assert_eq!(flatpak.address(), "pkg.flatpak");
    assert_eq!(flatpak.kind(), Some(Kind::Pkg));
    assert_eq!(flatpak.contract, 1);
    assert_eq!(flatpak.caps, ["pkg.search"]);
    assert_eq!(flatpak.requires, ["pkg.pacman"]);
    assert!(flatpak.conflicts.is_empty());
    assert_eq!(
        flatpak.section_schema.as_ref().unwrap()["properties"]["packages"]["items"],
        json!({"type": "string"})
    );
    assert_eq!(flatpak.check(), []);
}

#[test]
fn the_shortest_manifest_declares_nothing_optional() {
    let small = manifest("id = \"btrfs\"\nkind = \"fs\"\ncontract = 1\n");
    assert!(small.caps.is_empty() && small.requires.is_empty());
    assert_eq!(small.section_schema, None);
    assert_eq!(small.check(), []);
}

#[test]
fn a_capability_outside_the_registry_is_a_finding() {
    let text = FLATPAK.replace("[\"pkg.search\"]", "[\"pkg.search\", \"pkg.teleport\"]");
    let findings = manifest(&text).check();
    assert_eq!(ids(&findings), [(FindingId::UnknownCap, "pkg.teleport")]);
    assert_eq!(
        serde_json::to_value(&findings[0]).unwrap(),
        json!({"id": "module.manifest_unknown_cap", "evidence": "pkg.teleport"})
    );
}

#[test]
fn a_capability_of_another_kind_is_a_finding_too() {
    let text = FLATPAK.replace("pkg.search", "snapshot.boot");
    assert_eq!(
        ids(&manifest(&text).check()),
        [(FindingId::UnknownCap, "snapshot.boot")]
    );
    let of_its_kind = "id = \"btrfs\"\nkind = \"fs\"\ncontract = 1\ncaps = [\"snapshot.boot\"]\n";
    assert_eq!(manifest(of_its_kind).check(), []);
}

#[test]
fn a_kind_nobody_knows_is_a_finding_and_its_capabilities_are_not_judged() {
    let text = FLATPAK.replace("kind = \"pkg\"", "kind = \"kernel\"");
    let unknown = manifest(&text);
    assert_eq!(unknown.kind(), None);
    assert_eq!(ids(&unknown.check()), [(FindingId::UnknownKind, "kernel")]);
}

#[test]
fn a_kind_whose_capabilities_are_not_registered_may_declare_none() {
    let text = "id = \"niri\"\nkind = \"wm\"\ncontract = 1\ncaps = [\"layout.scrolling\"]\n";
    assert_eq!(
        ids(&manifest(text).check()),
        [(FindingId::UnknownCap, "layout.scrolling")]
    );
}

#[test]
fn names_that_are_not_names_are_findings() {
    let text = "id = \"../flatpak\"\nkind = \"pkg\"\ncontract = 1\n\
        requires = [\"pacman\", \"pkg.pacman\"]\nconflicts = [\"kernel.x\", \"pkg.-rf\"]\n";
    assert_eq!(
        ids(&manifest(text).check()),
        [
            (FindingId::BadName, "../flatpak"),
            (FindingId::BadName, "pacman"),
            (FindingId::BadName, "kernel.x"),
            (FindingId::BadName, "pkg.-rf"),
        ]
    );
}

#[test]
fn a_file_that_is_not_a_manifest_is_one_finding() {
    for text in [
        "id = ",
        "kind = \"pkg\"\n",
        "id = \"a\"\nkind = \"pkg\"\ncontract = \"one\"\n",
    ] {
        let refused = Manifest::parse(text).unwrap_err();
        assert_eq!(refused.id, FindingId::Invalid, "{text:?}");
        assert!(!refused.evidence.is_empty());
    }
}

#[test]
fn a_field_of_a_later_version_is_ignored() {
    let text = format!("{FLATPAK}\n[translations]\nru = \"Flatpak\"\n");
    assert_eq!(manifest(&text), manifest(FLATPAK));
}

#[test]
fn every_kind_has_its_name_and_only_registered_capabilities() {
    for kind in Kind::ALL {
        assert_eq!(Kind::of(kind.name()), Some(kind));
        for cap in kind.registry() {
            assert!(cap.name().contains('.'));
        }
    }
    assert_eq!(Kind::of("wallpaper"), None);
    let names: Vec<&str> = Kind::Pkg.registry().iter().map(|cap| cap.name()).collect();
    assert_eq!(names, ["pkg.rollback", "pkg.search"]);
}
