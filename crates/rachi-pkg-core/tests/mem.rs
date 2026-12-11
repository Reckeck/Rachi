//! What tests may order from the backend in memory.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::types::{BackendId, PkgRef, TxCtx};

fn backend() -> MemBackend {
    let backend = MemBackend::new(BackendId::new("mem").unwrap());
    for name in ["first", "second", "third"] {
        backend.offer(name, "1.0");
    }
    backend
}

fn packages() -> Vec<PkgRef> {
    ["first", "second", "third"]
        .map(|name| PkgRef::new(BackendId::new("mem").unwrap(), name))
        .to_vec()
}

fn names(backend: &MemBackend) -> Vec<String> {
    backend.installed().into_keys().collect()
}

#[test]
fn a_failure_ordered_leaves_the_changes_made_before_it() {
    for (after, installed) in [(0, vec![]), (2, vec!["first", "second"])] {
        let mut backend = backend();
        backend.fail_after(after);
        let error = backend
            .install(&packages(), &mut Job::new(TxCtx::outside()))
            .unwrap_err();
        assert_eq!(error.id(), "pkg.failed");
        assert_eq!(error.details()["changed"], after > 0);
        assert_eq!(names(&backend), installed);
        backend
            .install(&packages(), &mut Job::new(TxCtx::outside()))
            .expect("one failure was ordered, not two");
        assert_eq!(names(&backend).len(), 3);
    }
}

#[test]
fn a_cancel_stops_between_two_packages() {
    let mut backend = backend();
    let cancelled = AtomicBool::new(false);
    let error = backend
        .install(
            &packages(),
            &mut Job::new(TxCtx::outside())
                .with_progress(&mut |_| cancelled.store(true, Ordering::SeqCst))
                .with_cancel(&cancelled),
        )
        .unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert_eq!(names(&backend), ["first"]);
}

#[test]
fn a_version_is_the_one_wanted_or_not_found() {
    let mut backend = backend();
    let wanted = packages().remove(0);
    let mut install =
        |package: PkgRef| backend.install(&[package], &mut Job::new(TxCtx::outside()));
    install(wanted.clone().at("1.0")).unwrap();
    assert_eq!(
        install(wanted.clone().at("7")).unwrap_err().id(),
        "pkg.not_found"
    );
    backend.put("first", "0.9");
    backend
        .install(&[wanted.at("1.0")], &mut Job::new(TxCtx::outside()))
        .unwrap();
    assert_eq!(
        backend.installed(),
        BTreeMap::from([("first".to_owned(), "1.0".to_owned())]),
        "a wanted version replaces another one"
    );
}

#[test]
fn a_slow_source_takes_its_time() {
    let mut backend = backend();
    backend.slow_down(Duration::from_millis(20));
    let began = Instant::now();
    backend
        .install(&packages(), &mut Job::new(TxCtx::outside()))
        .unwrap();
    assert!(began.elapsed() >= Duration::from_millis(60));
}

#[test]
fn the_backend_remembers_what_was_asked_and_the_settings() {
    let mut backend = backend();
    let wanted = PkgRef::new(BackendId::new("mem").unwrap(), "first")
        .at("1.0")
        .with_setting("url", "u");
    backend
        .install(
            std::slice::from_ref(&wanted),
            &mut Job::new(TxCtx::outside()),
        )
        .unwrap();
    let info = backend.list_installed().unwrap().remove(0);
    assert_eq!(info.requested.as_deref(), Some("1.0"));
    assert_eq!(backend.settings_of("first"), Some(wanted.settings.clone()));

    let other = wanted.clone().with_setting("url", "v");
    backend
        .install(
            std::slice::from_ref(&other),
            &mut Job::new(TxCtx::outside()),
        )
        .unwrap();
    assert_eq!(backend.settings_of("first"), Some(other.settings));
}
