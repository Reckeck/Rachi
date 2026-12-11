//! The cases every package backend must pass, in memory, in another process
//! and over a real source.
//!
//! A case starts from a machine where the packages of the fixture are not
//! installed and leaves it so. It looks only at those packages: a real
//! machine has others.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_caps::pkg as caps;

use crate::backend::{Job, PkgBackend};
use crate::types::{PkgInfo, PkgRef, TxCtx};

/// What a case needs besides the backend.
pub trait Fixture {
    /// The backend over the same machine, every time.
    fn backend(&self) -> Box<dyn PkgBackend>;

    /// Two packages the source offers, without a version, not installed.
    fn offered(&self) -> [PkgRef; 2];

    /// A package the source does not have.
    fn unknown(&self) -> PkgRef;

    /// Makes the source offer a newer version of `package`. `false` when
    /// this source cannot: the cases about updates are left out then.
    fn release(&self, package: &PkgRef) -> bool;
}

pub type Case = fn(&dyn Fixture);

/// Every case by its name, in the order `run_all` runs them.
pub const CASES: &[(&str, Case)] = &[
    (
        "an_installed_package_is_listed",
        an_installed_package_is_listed,
    ),
    (
        "installing_twice_changes_nothing",
        installing_twice_changes_nothing,
    ),
    (
        "removing_what_is_absent_is_a_success",
        removing_what_is_absent_is_a_success,
    ),
    (
        "an_unknown_package_changes_nothing",
        an_unknown_package_changes_nothing,
    ),
    ("a_dry_run_changes_nothing", a_dry_run_changes_nothing),
    (
        "info_tells_whether_it_is_installed",
        info_tells_whether_it_is_installed,
    ),
    (
        "a_search_finds_or_is_refused_by_caps",
        a_search_finds_or_is_refused_by_caps,
    ),
    (
        "a_rollback_is_declared_or_refused_by_caps",
        a_rollback_is_declared_or_refused_by_caps,
    ),
    (
        "an_update_brings_what_was_listed",
        an_update_brings_what_was_listed,
    ),
    ("a_change_reports_progress", a_change_reports_progress),
    (
        "a_cancelled_change_is_no_success",
        a_cancelled_change_is_no_success,
    ),
];

/// Runs every case against the fixture.
///
/// # Panics
/// When a case does not hold.
pub fn run_all(fixture: &dyn Fixture) {
    for (_, case) in CASES {
        case(fixture);
    }
}

fn job<'call>() -> Job<'call> {
    Job::new(TxCtx::outside())
}

fn found(backend: &mut dyn PkgBackend, package: &PkgRef) -> Option<PkgInfo> {
    backend
        .list_installed()
        .expect("what is installed can be listed")
        .into_iter()
        .find(|info| info.name == package.name)
}

fn clean_up(backend: &mut dyn PkgBackend, packages: &[PkgRef]) {
    backend
        .remove(packages, &mut job())
        .expect("what a case installed can be removed");
    for package in packages {
        assert_eq!(found(backend, package), None, "it is still listed");
    }
}

fn an_installed_package_is_listed(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let packages = fixture.offered();
    for package in &packages {
        assert_eq!(found(&mut *backend, package), None, "the fixture is dirty");
    }
    backend
        .install(&packages, &mut job())
        .expect("it is offered");
    for package in &packages {
        let info = found(&mut *backend, package).expect("an installed package is listed");
        assert!(info.installed);
        assert!(info.version.is_some(), "its version is known");
        assert_eq!(info.backend, backend.id());
    }
    let [first, second] = &packages;
    clean_up(&mut *backend, std::slice::from_ref(first));
    assert!(
        found(&mut *backend, second).is_some(),
        "only one was removed"
    );
    clean_up(&mut *backend, std::slice::from_ref(second));
}

fn installing_twice_changes_nothing(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let [package, _] = fixture.offered();
    let packages = [package];
    backend
        .install(&packages, &mut job())
        .expect("it is offered");
    let before = found(&mut *backend, &packages[0]);
    backend
        .install(&packages, &mut job())
        .expect("the second time is a success too");
    assert_eq!(found(&mut *backend, &packages[0]), before);
    clean_up(&mut *backend, &packages);
}

fn removing_what_is_absent_is_a_success(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    backend
        .remove(&fixture.offered(), &mut job())
        .expect("nothing to remove is no failure");
}

fn an_unknown_package_changes_nothing(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let unknown = fixture.unknown();
    let error = backend.info(&unknown).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found", "{error}");

    let [offered, _] = fixture.offered();
    let error = backend
        .install(&[offered.clone(), unknown.clone()], &mut job())
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found", "{error}");
    assert_eq!(error.details()["package"], unknown.name.as_str());
    assert_eq!(
        found(&mut *backend, &offered),
        None,
        "the packages of one call are installed together or not at all"
    );
}

fn a_dry_run_changes_nothing(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let packages = fixture.offered();
    backend
        .install(&packages, &mut Job::new(TxCtx::dry_run()))
        .expect("it could be installed");
    for package in &packages {
        assert_eq!(found(&mut *backend, package), None);
    }
    let error = backend
        .install(&[fixture.unknown()], &mut Job::new(TxCtx::dry_run()))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.not_found", "a dry run finds the mistake");
    backend
        .install(&packages, &mut job())
        .expect("it is offered");
    backend
        .remove(&packages, &mut Job::new(TxCtx::dry_run()))
        .expect("it could be removed");
    for package in &packages {
        assert!(found(&mut *backend, package).is_some());
    }
    clean_up(&mut *backend, &packages);
}

fn info_tells_whether_it_is_installed(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let [package, _] = fixture.offered();
    let packages = [package];
    let info = backend.info(&packages[0]).expect("it is offered");
    assert_eq!(info.name, packages[0].name);
    assert!(!info.installed);
    backend
        .install(&packages, &mut job())
        .expect("it is offered");
    assert!(backend.info(&packages[0]).expect("it is there").installed);
    clean_up(&mut *backend, &packages);
}

fn a_search_finds_or_is_refused_by_caps(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let [package, _] = fixture.offered();
    let result = backend.search(&package.name);
    if backend.caps().has(caps::SEARCH) {
        let hits = result.expect("the source can be searched");
        assert!(hits.iter().any(|hit| hit.name == package.name), "{hits:?}");
        let none = backend
            .search(&fixture.unknown().name)
            .expect("finding nothing is no failure");
        assert!(none.is_empty(), "{none:?}");
    } else {
        assert_unsupported(&*backend, &result.unwrap_err(), caps::SEARCH.name());
    }
}

fn a_rollback_is_declared_or_refused_by_caps(fixture: &dyn Fixture) {
    let backend = fixture.backend();
    let result = backend.require(caps::ROLLBACK);
    if backend.caps().has(caps::ROLLBACK) {
        result.expect("what is declared is not refused");
    } else {
        assert_unsupported(&*backend, &result.unwrap_err(), caps::ROLLBACK.name());
    }
}

fn assert_unsupported(backend: &dyn PkgBackend, error: &rachi_agent::AgentError, cap: &str) {
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.code().as_u8(), 6);
    assert_eq!(error.details()["module"], backend.id().module());
    assert_eq!(error.details()["cap"], cap);
}

fn an_update_brings_what_was_listed(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let [package, _] = fixture.offered();
    let packages = [package];
    backend
        .install(&packages, &mut job())
        .expect("it is offered");
    let pending = |backend: &mut dyn PkgBackend| {
        backend
            .list_updates()
            .expect("the updates can be listed")
            .into_iter()
            .find(|update| update.name == packages[0].name)
    };
    assert_eq!(pending(&mut *backend), None, "it was installed just now");
    if fixture.release(&packages[0]) {
        let update = pending(&mut *backend).expect("a newer version is offered");
        let before = found(&mut *backend, &packages[0]).expect("it is installed");
        assert_eq!(before.version.as_ref(), Some(&update.from));
        backend
            .install(&packages, &mut job())
            .expect("installing again is a success");
        assert_eq!(
            found(&mut *backend, &packages[0]),
            Some(before),
            "to install is not to update"
        );
        backend.update(&mut job()).expect("the update can be done");
        let after = found(&mut *backend, &packages[0]).expect("it is still installed");
        assert_eq!(after.version, Some(update.to));
        assert_eq!(pending(&mut *backend), None);
    }
    clean_up(&mut *backend, &packages);
}

fn a_change_reports_progress(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let packages = fixture.offered();
    let mut seen = Vec::new();
    backend
        .install(
            &packages,
            &mut job().with_progress(&mut |progress| seen.push(progress)),
        )
        .expect("it is offered");
    assert!(!seen.is_empty(), "an operation without progress looks hung");
    for progress in &seen {
        if let (Some(done), Some(total)) = (progress.done, progress.total) {
            assert!(done <= total, "{progress:?}");
        }
    }
    clean_up(&mut *backend, &packages);
}

/// The call was cancelled before it began. Where it stops is the backend's
/// choice; it must not claim success, and what it says about the machine
/// must be true.
fn a_cancelled_change_is_no_success(fixture: &dyn Fixture) {
    let mut backend = fixture.backend();
    let packages = fixture.offered();
    let cancelled = AtomicBool::new(false);
    cancelled.store(true, Ordering::SeqCst);
    let error = backend
        .install(&packages, &mut job().with_cancel(&cancelled))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed", "{error}");
    let changed = packages
        .iter()
        .any(|package| found(&mut *backend, package).is_some());
    assert_eq!(error.details()["changed"], changed);
    clean_up(&mut *backend, &packages);
}
