//! The three-sided comparison and the plan that follows.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proptest::prelude::*;
use rachi_pkg_core::diff::{Diff, DriftReason, compare};
use rachi_pkg_core::manifest::{Applied, Manifest, Shape};
use rachi_pkg_core::plan::{Action, ChooseError, Plan, Warning, choose, sync};
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef};
use serde_json::json;

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

fn pkg(backend: &str, name: &str) -> PkgRef {
    PkgRef::new(id(backend), name)
}

fn info(backend: &str, name: &str, version: &str) -> PkgInfo {
    PkgInfo {
        backend: id(backend),
        name: name.to_owned(),
        version: Some(version.to_owned()),
        requested: None,
        description: None,
        origin: None,
        size: None,
        installed: true,
    }
}

fn enabled(backends: &[&str]) -> BTreeSet<BackendId> {
    backends.iter().map(|backend| id(backend)).collect()
}

fn manifest(entries: &[(&PkgRef, Shape)]) -> Manifest {
    let mut manifest = Manifest::empty(Path::new("packages.toml"));
    for (package, shape) in entries {
        manifest.add(package, *shape);
    }
    manifest
}

fn applied(records: &[&PkgRef]) -> Applied {
    let mut applied = Applied::empty(Path::new("packages.applied.toml"));
    for record in records {
        applied.record(record);
    }
    applied
}

fn names(packages: &[PkgRef]) -> Vec<String> {
    packages
        .iter()
        .map(|package| format!("{}/{}", package.backend, package.name))
        .collect()
}

#[test]
fn every_row_of_the_table_is_found() {
    let wanted = [
        pkg("pacman", "kept"),
        pkg("pacman", "missing"),
        pkg("pacman", "was-removed-by-hand"),
    ];
    let removed = pkg("pacman", "extra");
    let manifest = manifest(&[(&wanted[0], Shape::Packages), (&wanted[1], Shape::Packages)]);
    let installed = [
        info("pacman", "kept", "1"),
        info("pacman", "extra", "1"),
        info("pacman", "base", "1"),
        info("pacman", "linux", "6"),
    ];
    let diff = compare(
        &manifest,
        &installed,
        &applied(&[&wanted[0], &removed, &wanted[2]]),
        &enabled(&["pacman"]),
    );
    assert_eq!(names(&diff.missing), ["pacman/missing"]);
    assert_eq!(names(&diff.extra), ["pacman/extra"]);
    assert_eq!(names(&diff.unmanaged), ["pacman/base", "pacman/linux"]);
    assert!(diff.drift.is_empty() && diff.skipped.is_empty());
    assert!(!diff.is_settled());
}

#[test]
fn a_package_that_is_not_installed_any_more_is_not_extra() {
    let gone = pkg("pacman", "gone");
    let diff = compare(
        &manifest(&[]),
        &[],
        &applied(&[&gone]),
        &enabled(&["pacman"]),
    );
    assert!(diff.extra.is_empty() && diff.unmanaged.is_empty());
    assert!(diff.is_settled());
}

#[test]
fn a_version_differing_from_the_one_asked_for_is_drift() {
    let wanted = pkg("mise", "node").at("22");
    let manifest = manifest(&[(&wanted, Shape::Tools)]);
    let mut installed = info("mise", "node", "20.1.0");
    installed.requested = Some("lts".to_owned());
    let diff = compare(&manifest, &[installed], &applied(&[]), &enabled(&["mise"]));
    assert_eq!(diff.drift.len(), 1);
    assert_eq!(diff.drift[0].have.as_deref(), Some("lts"));
    assert_eq!(diff.drift[0].reasons, [DriftReason::Version]);
    assert!(!diff.is_settled());
}

#[test]
fn what_was_asked_for_matches_even_when_the_installed_version_is_another_word() {
    let wanted = pkg("mise", "node").at("lts");
    let manifest = manifest(&[(&wanted, Shape::Tools)]);
    let mut installed = info("mise", "node", "22.11.0");
    installed.requested = Some("lts".to_owned());
    let diff = compare(&manifest, &[installed], &applied(&[]), &enabled(&["mise"]));
    assert!(diff.is_settled());
}

#[test]
fn without_what_was_asked_for_the_installed_version_is_compared() {
    let wanted = pkg("box", "ubuntu").at("ubuntu:24.04");
    let manifest = manifest(&[(&wanted, Shape::Tables)]);
    let same = compare(
        &manifest,
        &[info("box", "ubuntu", "ubuntu:24.04")],
        &applied(&[]),
        &enabled(&["box"]),
    );
    assert!(same.is_settled());
    let other = compare(
        &manifest,
        &[info("box", "ubuntu", "ubuntu:22.04")],
        &applied(&[]),
        &enabled(&["box"]),
    );
    assert_eq!(other.drift[0].have.as_deref(), Some("ubuntu:22.04"));
}

#[test]
fn a_version_nobody_can_compare_is_no_drift() {
    let wanted = pkg("box", "ubuntu").at("ubuntu:24.04");
    let manifest = manifest(&[(&wanted, Shape::Tables)]);
    let mut installed = info("box", "ubuntu", "");
    installed.version = None;
    let diff = compare(&manifest, &[installed], &applied(&[]), &enabled(&["box"]));
    assert!(diff.is_settled());
}

#[test]
fn settings_differing_from_those_applied_are_drift() {
    let applied_with = pkg("mise", "node").at("lts").with_setting("url", "old");
    let wanted = pkg("mise", "node").at("lts").with_setting("url", "new");
    let manifest = manifest(&[(&wanted, Shape::Tools)]);
    let diff = compare(
        &manifest,
        &[info("mise", "node", "lts")],
        &applied(&[&applied_with]),
        &enabled(&["mise"]),
    );
    assert_eq!(diff.drift[0].reasons, [DriftReason::Settings]);
    let unrecorded = compare(
        &manifest,
        &[info("mise", "node", "lts")],
        &applied(&[]),
        &enabled(&["mise"]),
    );
    assert!(unrecorded.is_settled());
}

#[test]
fn a_section_of_a_backend_that_is_not_enabled_is_skipped_with_a_reason() {
    let manifest = manifest(&[
        (&pkg("pacman", "a"), Shape::Packages),
        (&pkg("flatpak", "b"), Shape::Packages),
        (&pkg("flatpak", "c"), Shape::Packages),
    ]);
    let diff = compare(
        &manifest,
        &[info("flatpak", "stale", "1")],
        &applied(&[]),
        &enabled(&["pacman"]),
    );
    assert_eq!(names(&diff.missing), ["pacman/a"]);
    assert_eq!(diff.skipped.len(), 1);
    assert_eq!(diff.skipped[0].backend, id("flatpak"));
    assert_eq!(diff.skipped[0].packages, ["b", "c"]);
    assert!(diff.skipped[0].reason.contains("pkg.flatpak"));
    assert!(diff.unmanaged.is_empty());
}

#[test]
fn the_rows_are_in_the_order_of_priority_then_name() {
    let manifest = manifest(&[
        (&pkg("mise", "z"), Shape::Tools),
        (&pkg("flatpak", "b"), Shape::Packages),
        (&pkg("pacman", "b"), Shape::Packages),
        (&pkg("pacman", "a"), Shape::Packages),
        (&pkg("apt", "x"), Shape::Packages),
    ]);
    let diff = compare(
        &manifest,
        &[],
        &applied(&[]),
        &enabled(&["pacman", "flatpak", "mise", "apt"]),
    );
    assert_eq!(
        names(&diff.missing),
        ["pacman/a", "pacman/b", "flatpak/b", "apt/x", "mise/z"]
    );
}

#[test]
fn the_base_system_with_an_empty_manifest_is_a_plan_of_nothing() {
    let base = ["base", "linux", "linux-firmware", "niri"].map(|name| info("pacman", name, "1"));
    let diff = compare(&manifest(&[]), &base, &applied(&[]), &enabled(&["pacman"]));
    assert_eq!(diff.unmanaged.len(), 4);
    assert!(diff.is_settled());
    for prune in [false, true] {
        let plan = sync(&diff, prune);
        assert!(plan.is_empty() && plan.warnings.is_empty(), "{prune}");
    }
}

fn mixed() -> Diff {
    let removed = [pkg("pacman", "old"), pkg("mise", "ruby").at("3")];
    let manifest = manifest(&[
        (&pkg("mise", "node").at("22"), Shape::Tools),
        (&pkg("pacman", "new"), Shape::Packages),
        (&pkg("flatpak", "app"), Shape::Packages),
    ]);
    compare(
        &manifest,
        &[
            info("pacman", "old", "1"),
            info("mise", "ruby", "3"),
            info("mise", "node", "20"),
            info("pacman", "by-hand", "1"),
        ],
        &applied(&[&removed[0], &removed[1]]),
        &enabled(&["pacman", "mise"]),
    )
}

fn steps(plan: &Plan) -> Vec<String> {
    plan.steps
        .iter()
        .map(|step| {
            format!(
                "{:?} {} {:?}",
                step.action,
                step.backend,
                names(&step.packages)
            )
        })
        .collect()
}

#[test]
fn installs_and_drift_come_before_removals_and_extra_only_with_prune() {
    let diff = mixed();
    let kept = sync(&diff, false);
    assert_eq!(
        steps(&kept),
        [
            r#"Install pacman ["pacman/new"]"#,
            r#"Install mise ["mise/node"]"#
        ]
    );
    assert!(kept.warnings.contains(&Warning::ExtraKept {
        package: pkg("pacman", "old")
    }));
    assert!(kept.warnings.contains(&Warning::ExtraKept {
        package: pkg("mise", "ruby").at("3")
    }));
    let pruned = sync(&diff, true);
    assert_eq!(
        steps(&pruned),
        [
            r#"Install pacman ["pacman/new"]"#,
            r#"Install mise ["mise/node"]"#,
            r#"Remove pacman ["pacman/old"]"#,
            r#"Remove mise ["mise/ruby"]"#,
        ]
    );
    assert!(
        pruned
            .warnings
            .iter()
            .all(|warning| matches!(warning, Warning::Skipped { .. }))
    );
}

#[test]
fn what_is_unmanaged_never_reaches_a_plan() {
    let diff = mixed();
    assert_eq!(names(&diff.unmanaged), ["pacman/by-hand"]);
    for prune in [false, true] {
        let plan = sync(&diff, prune);
        assert!(
            plan.steps
                .iter()
                .flat_map(|step| &step.packages)
                .all(|package| package.name != "by-hand")
        );
    }
}

#[test]
fn a_skipped_section_is_a_warning_and_not_a_step() {
    let manifest = manifest(&[(&pkg("flatpak", "app"), Shape::Packages)]);
    let diff = compare(&manifest, &[], &applied(&[]), &enabled(&["pacman"]));
    let plan = sync(&diff, true);
    assert!(plan.is_empty());
    assert!(
        matches!(&plan.warnings[..], [Warning::Skipped { backend, .. }] if *backend == id("flatpak"))
    );
}

fn hits(entries: &[(&str, &[&str])]) -> BTreeMap<BackendId, Vec<PkgRef>> {
    entries
        .iter()
        .map(|(backend, found)| {
            (
                id(backend),
                found.iter().map(|name| pkg(backend, name)).collect(),
            )
        })
        .collect()
}

#[test]
fn the_source_is_chosen_by_priority() {
    let all = hits(&[
        ("box", &["tool"]),
        ("aur", &["tool"]),
        ("flatpak", &["tool"]),
        ("pacman", &["tool"]),
        ("apt", &["tool"]),
    ]);
    assert_eq!(choose("tool", &all).unwrap().backend, id("pacman"));
    let without = hits(&[("box", &["tool"]), ("apt", &["tool"]), ("aur", &["tool"])]);
    assert_eq!(choose("tool", &without).unwrap().backend, id("aur"));
    let others = hits(&[("oci", &["tool"]), ("apt", &["tool"]), ("box", &["tool"])]);
    assert_eq!(choose("tool", &others).unwrap().backend, id("box"));
    let rest = hits(&[("oci", &["tool"]), ("apt", &["tool"])]);
    assert_eq!(choose("tool", &rest).unwrap().backend, id("apt"));
}

#[test]
fn a_backend_with_nothing_of_that_name_is_passed_over() {
    let found = hits(&[("pacman", &["tool-git", "toolbox"]), ("flatpak", &["tool"])]);
    assert_eq!(choose("tool", &found).unwrap().backend, id("flatpak"));
}

#[test]
fn several_of_one_name_inside_a_backend_are_not_guessed() {
    let mut found = hits(&[("pacman", &["tool"])]);
    found
        .get_mut(&id("pacman"))
        .unwrap()
        .push(pkg("pacman", "tool").at("2"));
    found.extend(hits(&[("flatpak", &["tool"])]));
    let Err(ChooseError::Ambiguous(candidates)) = choose("tool", &found) else {
        panic!("guessed");
    };
    assert_eq!(candidates.len(), 2);
    assert!(
        candidates
            .iter()
            .all(|package| package.backend == id("pacman"))
    );
}

#[test]
fn no_exact_name_leaves_the_candidates_to_a_person() {
    let found = hits(&[("aur", &["tool-bin"]), ("pacman", &["toolbox", "tools"])]);
    let Err(ChooseError::Ambiguous(candidates)) = choose("tool", &found) else {
        panic!("guessed");
    };
    assert_eq!(
        names(&candidates),
        ["pacman/toolbox", "pacman/tools", "aur/tool-bin"]
    );
    assert_eq!(
        choose("tool", &hits(&[("pacman", &[])])),
        Err(ChooseError::NotFound)
    );
    assert_eq!(choose("tool", &BTreeMap::new()), Err(ChooseError::NotFound));
}

#[test]
fn the_diff_and_the_plan_are_json_with_a_schema() {
    let diff = mixed();
    let value = serde_json::to_value(&diff).unwrap();
    assert_eq!(value["missing"][0]["name"], "new");
    assert_eq!(value["drift"][0]["reasons"], json!(["version"]));
    assert_eq!(serde_json::from_value::<Diff>(value).unwrap(), diff);
    let plan = sync(&diff, false);
    let value = serde_json::to_value(&plan).unwrap();
    assert_eq!(value["steps"][0]["action"], "install");
    assert_eq!(value["warnings"][0]["kind"], "extra_kept");
    assert_eq!(serde_json::from_value::<Plan>(value).unwrap(), plan);
    assert_eq!(
        Action::Remove,
        serde_json::from_value(json!("remove")).unwrap()
    );
}

#[test]
fn the_schemas_are_stable() {
    insta::assert_json_snapshot!(json!({
        "diff": rachi_pkg_core::diff::schema(),
        "plan": rachi_pkg_core::plan::schema(),
    }));
}

const BACKENDS: [&str; 4] = ["pacman", "flatpak", "mise", "box"];
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

fn shape_of(backend: &str) -> Shape {
    match backend {
        "mise" => Shape::Tools,
        "box" => Shape::Tables,
        _ => Shape::Packages,
    }
}

/// The backends of the model that remember what was asked for.
fn tells_requested(backend: &BackendId) -> bool {
    matches!(backend.as_str(), "mise" | "box")
}

#[derive(Clone, Debug)]
struct Held {
    version: String,
    requested: Option<String>,
}

type Model = BTreeMap<(BackendId, String), Held>;

fn infos(model: &Model) -> Vec<PkgInfo> {
    model
        .iter()
        .map(|((backend, name), held)| PkgInfo {
            backend: backend.clone(),
            name: name.clone(),
            version: Some(held.version.clone()),
            requested: held.requested.clone(),
            description: None,
            origin: None,
            size: None,
            installed: true,
        })
        .collect()
}

/// A machine that does what a plan says.
fn apply(model: &mut Model, record: &mut Applied, plan: &Plan) {
    for step in &plan.steps {
        for package in &step.packages {
            let key = (package.backend.clone(), package.name.clone());
            match step.action {
                Action::Install => {
                    let version = package
                        .version
                        .clone()
                        .or_else(|| model.get(&key).map(|held| held.version.clone()))
                        .unwrap_or_else(|| "1".to_owned());
                    let requested = tells_requested(&package.backend)
                        .then(|| package.version.clone())
                        .flatten();
                    model.insert(key, Held { version, requested });
                    record.record(package);
                }
                Action::Remove => {
                    model.remove(&key);
                    record.forget(package);
                }
            }
        }
    }
}

type Entry = (usize, usize, Option<usize>, bool);

fn entries() -> impl Strategy<Value = Vec<Entry>> {
    proptest::collection::vec(
        (
            0..4_usize,
            0..4_usize,
            proptest::option::of(0..3_usize),
            any::<bool>(),
        ),
        0..10,
    )
}

fn versions() -> [&'static str; 3] {
    ["1", "2", "lts"]
}

fn build_manifest(entries: &[Entry]) -> Manifest {
    let mut manifest = Manifest::empty(Path::new("packages.toml"));
    for (backend, name, version, with_setting) in entries {
        let backend = BACKENDS[*backend];
        let mut package = pkg(backend, NAMES[*name]);
        if backend != "pacman" && backend != "flatpak" {
            package.version = Some(versions()[version.unwrap_or(0)].to_owned());
            if *with_setting {
                package = package.with_setting("url", "wanted");
            }
        }
        manifest.add(&package, shape_of(backend));
    }
    manifest
}

fn build_model(held: &[(usize, usize, usize, bool)]) -> Model {
    held.iter()
        .map(|(backend, name, version, asked)| {
            let backend = id(BACKENDS[*backend]);
            let version = versions()[*version].to_owned();
            let requested = (tells_requested(&backend) && *asked).then(|| version.clone());
            (
                (backend, NAMES[*name].to_owned()),
                Held { version, requested },
            )
        })
        .collect()
}

fn build_applied(records: &[(usize, usize, usize, bool)]) -> Applied {
    let mut applied = Applied::empty(Path::new("packages.applied.toml"));
    for (backend, name, version, with_setting) in records {
        let backend = BACKENDS[*backend];
        let mut package = pkg(backend, NAMES[*name]);
        if backend != "pacman" && backend != "flatpak" {
            package.version = Some(versions()[*version].to_owned());
        }
        if *with_setting {
            package = package.with_setting("url", "old");
        }
        applied.record(&package);
    }
    applied
}

fn rows() -> impl Strategy<Value = Vec<(usize, usize, usize, bool)>> {
    proptest::collection::vec((0..4_usize, 0..4_usize, 0..3_usize, any::<bool>()), 0..10)
}

fn keys(packages: &[PkgRef]) -> BTreeSet<(String, String)> {
    packages
        .iter()
        .map(|package| (package.backend.to_string(), package.name.clone()))
        .collect()
}

proptest! {
    #[test]
    fn the_system_after_a_plan_is_settled(
        wanted in entries(),
        held in rows(),
        recorded in rows(),
        on in proptest::collection::vec(any::<bool>(), 4),
        prune in any::<bool>(),
    ) {
        let manifest = build_manifest(&wanted);
        let mut model = build_model(&held);
        let mut record = build_applied(&recorded);
        let enabled: BTreeSet<BackendId> = BACKENDS
            .iter()
            .zip(&on)
            .filter(|(_, on)| **on)
            .map(|(backend, _)| id(backend))
            .collect();

        let before = compare(&manifest, &infos(&model), &record, &enabled);
        let plan = sync(&before, prune);

        let touched = keys(&plan.steps.iter().flat_map(|step| step.packages.clone()).collect::<Vec<_>>());
        prop_assert!(touched.is_disjoint(&keys(&before.unmanaged)));
        prop_assert!(plan.steps.iter().all(|step| enabled.contains(&step.backend)));
        let mut seen_removal = false;
        for step in &plan.steps {
            seen_removal |= step.action == Action::Remove;
            prop_assert!(step.action == Action::Remove || !seen_removal);
        }

        apply(&mut model, &mut record, &plan);
        let after = compare(&manifest, &infos(&model), &record, &enabled);
        prop_assert!(after.missing.is_empty());
        prop_assert!(after.drift.is_empty(), "{:?}", after.drift);
        if prune {
            prop_assert!(after.is_settled());
        } else {
            prop_assert_eq!(keys(&after.extra), keys(&before.extra));
        }
        prop_assert!(sync(&after, prune).is_empty());
        prop_assert_eq!(after.skipped, before.skipped);
    }
}
