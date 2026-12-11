//! The types and the trait of the package backends: stable schemas, a stable
//! catalogue of errors, and a backend small enough to read that shows the
//! trait can be implemented and used through `dyn`.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_agent::{AgentError, ErrorCatalog, errors_schema};
use rachi_caps::{CapSet, pkg};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{
    BackendId, Phase, PkgInfo, PkgRef, PkgUpdate, Progress, TxCtx, schemas,
};
use serde_json::{Value, json};

#[test]
fn the_schemas_of_the_types_are_stable() {
    insta::assert_json_snapshot!(schemas());
}

#[test]
fn the_error_ids_of_the_packages_are_stable() {
    let all = errors_schema(&ErrorCatalog::core().with(errors::ALL));
    let own: Vec<&Value> = all["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|error| error["id"].as_str().unwrap().starts_with("pkg."))
        .collect();
    assert_eq!(own.len(), errors::ALL.len());
    insta::assert_json_snapshot!(own);
}

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

#[test]
fn a_backend_id_is_a_lowercase_word() {
    for good in ["pacman", "flatpak", "oci", "box2", "my-source"] {
        assert_eq!(id(good).as_str(), good);
    }
    for bad in [
        "",
        "Flatpak",
        "2box",
        "-rf",
        "a.b",
        "a/b",
        "a b",
        "_a",
        "my_source",
        "a-",
    ] {
        let error = BackendId::new(bad).unwrap_err();
        assert_eq!(error.id(), "input.invalid", "{bad:?}");
        assert_eq!(error.code().as_u8(), 2);
        assert_eq!(error.details()["value"], bad);
    }
    assert_eq!(id("flatpak").module(), "pkg.flatpak");
}

#[test]
fn a_backend_id_that_is_not_one_is_not_read_from_json() {
    assert_eq!(
        serde_json::from_value::<BackendId>(json!("mise")).unwrap(),
        id("mise")
    );
    assert!(serde_json::from_value::<BackendId>(json!("../mise")).is_err());
    assert_eq!(serde_json::to_value(id("mise")).unwrap(), json!("mise"));
}

#[test]
fn the_types_are_the_json_of_the_protocol() {
    let package = PkgRef::new(id("mise"), "node").at("22");
    assert_eq!(
        serde_json::to_value(&package).unwrap(),
        json!({"backend": "mise", "name": "node", "version": "22"})
    );
    assert_eq!(
        serde_json::to_value(PkgRef::new(id("pacman"), "editor")).unwrap(),
        json!({"backend": "pacman", "name": "editor"})
    );
    let progress = Progress::of(Phase::Download)
        .package("editor")
        .counted(3, 10);
    assert_eq!(
        serde_json::to_value(&progress).unwrap(),
        json!({"phase": "download", "package": "editor", "done": 3, "total": 10})
    );
    assert_eq!(
        serde_json::to_value(TxCtx::inside("20260101-000000-0001")).unwrap(),
        json!({"tx": "20260101-000000-0001", "dry_run": false})
    );
}

#[test]
fn what_a_later_version_adds_is_tolerated() {
    let progress: Progress =
        serde_json::from_value(json!({"phase": "verify", "speed": 12})).unwrap();
    assert_eq!(progress, Progress::of(Phase::Other));
    let info: PkgInfo = serde_json::from_value(
        json!({"backend": "oci", "name": "db", "installed": true, "licence": "x"}),
    )
    .unwrap();
    assert_eq!(info.version, None);
    assert_eq!(info.package(), PkgRef::new(id("oci"), "db"));
    let context: TxCtx = serde_json::from_value(json!({})).unwrap();
    assert_eq!(context, TxCtx::outside());
}

/// Installs names into a list; has no catalogue, so it cannot search.
struct Tiny {
    installed: Vec<String>,
}

impl PkgBackend for Tiny {
    fn id(&self) -> BackendId {
        id("tiny")
    }

    fn caps(&self) -> CapSet {
        CapSet::new()
    }

    fn search(&mut self, _query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        Ok(Vec::new())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        if !self.installed.contains(&package.name) {
            return Err(AgentError::new(errors::NOT_FOUND, "no such package")
                .detail("backend", self.id().as_str())
                .detail("package", package.name.as_str()));
        }
        Ok(PkgInfo {
            backend: self.id(),
            name: package.name.clone(),
            version: None,
            requested: None,
            description: None,
            origin: None,
            size: None,
            installed: true,
        })
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let total = packages.len() as u64;
        for (done, package) in (1..).zip(packages) {
            if job.is_cancelled() {
                break;
            }
            job.report(
                Progress::of(Phase::Install)
                    .package(&package.name)
                    .counted(done, total),
            );
            if !job.dry_run() && !self.installed.contains(&package.name) {
                self.installed.push(package.name.clone());
            }
        }
        Ok(())
    }

    fn remove(&mut self, packages: &[PkgRef], _job: &mut Job<'_>) -> Result<()> {
        self.installed
            .retain(|name| packages.iter().all(|package| package.name != *name));
        Ok(())
    }

    fn update(&mut self, _job: &mut Job<'_>) -> Result<()> {
        Ok(())
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        let names = self.installed.clone();
        names
            .iter()
            .map(|name| self.info(&PkgRef::new(self.id(), name)))
            .collect()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        Ok(Vec::new())
    }
}

fn tiny() -> Box<dyn PkgBackend> {
    Box::new(Tiny {
        installed: Vec::new(),
    })
}

fn names(backend: &mut dyn PkgBackend) -> Vec<String> {
    let installed = backend.list_installed().unwrap();
    installed.into_iter().map(|info| info.name).collect()
}

#[test]
fn a_backend_is_used_through_the_trait_and_reports_its_progress() {
    let mut backend = tiny();
    let wanted = [
        PkgRef::new(backend.id(), "editor"),
        PkgRef::new(backend.id(), "shell"),
    ];
    let mut seen = Vec::new();
    let mut sink = |progress: Progress| seen.push(progress);
    let mut job = Job::new(TxCtx::outside()).with_progress(&mut sink);
    backend.install(&wanted, &mut job).unwrap();
    assert_eq!(names(backend.as_mut()), ["editor", "shell"]);
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1],
        Progress::of(Phase::Install).package("shell").counted(2, 2)
    );

    backend
        .remove(&wanted[..1], &mut Job::new(TxCtx::outside()))
        .unwrap();
    assert_eq!(names(backend.as_mut()), ["shell"]);
}

#[test]
fn a_dry_run_and_a_cancelled_call_change_nothing() {
    let mut backend = tiny();
    let wanted = [PkgRef::new(backend.id(), "editor")];
    backend
        .install(&wanted, &mut Job::new(TxCtx::dry_run()))
        .unwrap();
    assert!(names(backend.as_mut()).is_empty());

    let cancelled = AtomicBool::new(false);
    let mut job = Job::new(TxCtx::outside()).with_cancel(&cancelled);
    assert!(!job.is_cancelled());
    cancelled.store(true, Ordering::SeqCst);
    backend.install(&wanted, &mut job).unwrap();
    assert!(names(backend.as_mut()).is_empty());
}

#[test]
fn a_backend_without_a_catalogue_refuses_a_search_with_code_6() {
    let error = tiny().search("editor").unwrap_err();
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.code().as_u8(), 6);
    assert_eq!(error.details()["module"], "pkg.tiny");
    assert_eq!(error.details()["cap"], "pkg.search");
}

#[test]
fn an_unknown_package_is_not_found_with_both_details() {
    let mut backend = tiny();
    let error = backend
        .info(&PkgRef::new(backend.id(), "ghost"))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.code().as_u8(), 2);
    assert!(error.missing_details().is_empty());
}

#[test]
fn settings_and_the_requested_version_are_json_and_left_out_when_empty() {
    let package = PkgRef::new(id("mise"), "node")
        .at("lts")
        .with_setting("url", "u");
    assert_eq!(
        serde_json::to_value(&package).unwrap(),
        json!({"backend": "mise", "name": "node", "version": "lts", "settings": {"url": "u"}})
    );
    let back: PkgRef = serde_json::from_value(serde_json::to_value(&package).unwrap()).unwrap();
    assert_eq!(back, package);
    let info: PkgInfo = serde_json::from_value(
        json!({"backend": "mise", "name": "node", "installed": true, "requested": "lts"}),
    )
    .unwrap();
    assert_eq!(info.requested.as_deref(), Some("lts"));
}

#[test]
fn backends_are_ordered_system_first_and_others_by_id() {
    let mut ids: Vec<BackendId> = ["oci", "box", "mise", "aur", "flatpak", "pacman", "apt"]
        .map(id)
        .to_vec();
    ids.sort_by(|left, right| left.priority().cmp(&right.priority()));
    let sorted: Vec<&str> = ids.iter().map(BackendId::as_str).collect();
    assert_eq!(
        sorted,
        ["pacman", "flatpak", "aur", "box", "apt", "mise", "oci"]
    );
}
