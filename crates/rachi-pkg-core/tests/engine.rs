//! The engine over backends in memory and a machine in memory: the
//! operations, the order of a change, and what a failure leaves behind.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use rachi_agent::AgentError;
use rachi_caps::CapSet;
use rachi_host::{FakeHost, RealHost};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::engine::{
    Control, Engine, EngineError, Event, InstallRequest, RemoveRequest, UpdateRequest, Verb,
};
use rachi_pkg_core::errors;
use rachi_pkg_core::manifest::Applied;
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate, TxCtx};
use serde_json::{Value, json};

const MANIFEST: &str = "/home/u/.config/rachi/packages.toml";
const APPLIED: &str = "/home/u/.local/state/rachi/packages.applied.toml";

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

enum Fault {
    Fail(AgentError),
    Panic,
}

type Log = Arc<Mutex<Vec<String>>>;

/// A backend in memory that tells every changing call to a shared log and
/// can be told to fail or panic at the next one.
#[derive(Clone)]
struct Spy {
    inner: MemBackend,
    log: Log,
    fault: Arc<Mutex<Option<Fault>>>,
}

impl Spy {
    fn new(inner: MemBackend, log: &Log) -> Self {
        Self {
            inner,
            log: Arc::clone(log),
            fault: Arc::default(),
        }
    }

    fn fail_with(&self, error: AgentError) {
        *self.fault.lock().unwrap() = Some(Fault::Fail(error));
    }

    fn panic_next(&self) {
        *self.fault.lock().unwrap() = Some(Fault::Panic);
    }

    fn change(&self, what: &str, names: &[PkgRef]) -> Result<()> {
        let names: Vec<&str> = names.iter().map(|package| package.name.as_str()).collect();
        self.log
            .lock()
            .unwrap()
            .push(format!("{} {what} {}", self.inner.id(), names.join(",")));
        let fault = self.fault.lock().unwrap().take();
        match fault {
            Some(Fault::Fail(error)) => Err(error),
            Some(Fault::Panic) => panic!("the backend panicked"),
            None => Ok(()),
        }
    }
}

impl PkgBackend for Spy {
    fn id(&self) -> BackendId {
        self.inner.id()
    }

    fn caps(&self) -> CapSet {
        self.inner.caps()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.inner.search(query)
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.inner.info(package)
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.change("install", packages)?;
        self.inner.install(packages, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.change("remove", packages)?;
        self.inner.remove(packages, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.change("update", &[])?;
        self.inner.update(job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.inner.list_installed()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.inner.list_updates()
    }
}

struct World {
    host: FakeHost,
    engine: Engine<FakeHost>,
    pacman: Spy,
    flatpak: Spy,
    log: Log,
}

fn world() -> World {
    world_with(None)
}

fn world_with(manifest: Option<&str>) -> World {
    let log = Log::default();
    let pacman = MemBackend::new(id("pacman"));
    for name in ["editor", "viewer", "shared"] {
        pacman.offer(name, "1.0");
    }
    let flatpak = MemBackend::new(id("flatpak"));
    for name in ["org.app", "shared", "viewer-gtk"] {
        flatpak.offer(name, "1.0");
    }
    let mut host = FakeHost::new();
    if let Some(text) = manifest {
        host = host.with_file(MANIFEST, text);
    }
    let pacman = Spy::new(pacman, &log);
    let flatpak = Spy::new(flatpak, &log);
    let mut engine = Engine::new(host.clone(), MANIFEST, APPLIED);
    engine.enable_shared(pacman.clone()).unwrap();
    engine.enable_shared(flatpak.clone()).unwrap();
    World {
        host,
        engine,
        pacman,
        flatpak,
        log,
    }
}

impl World {
    fn manifest(&self) -> Option<String> {
        self.host
            .file(MANIFEST)
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    fn applied(&self) -> Vec<String> {
        Applied::read(&mut self.host.clone(), APPLIED.as_ref())
            .unwrap()
            .packages()
            .into_iter()
            .map(|package| format!("{}/{}", package.backend, package.name))
            .collect()
    }

    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn install(&self, request: &InstallRequest) -> std::result::Result<Vec<String>, EngineError> {
        let change = self.engine.install(request, &mut Control::outside())?;
        Ok(change
            .done
            .iter()
            .map(|done| done.backend.to_string())
            .collect())
    }

    fn writes(&self, file: &str) -> usize {
        self.host
            .transcript()
            .iter()
            .filter(|line| line.starts_with(&format!("write: {file}")))
            .count()
    }
}

fn names(refs: &[PkgRef]) -> Vec<String> {
    refs.iter()
        .map(|package| format!("{}/{}", package.backend, package.name))
        .collect()
}

fn failed_with_details(backend: &str) -> AgentError {
    errors::failed(&id(backend), "the transaction broke", true)
        .detail("tx", "7f")
        .detail("rolled_back", true)
        .detail("outcome", "needs_reboot")
}

// Reads

#[test]
fn a_search_goes_over_all_backends_in_priority_order() {
    let world = world();
    let found = world.engine.search("shared", None).unwrap();
    assert_eq!(names(&found.items), ["pacman/shared", "flatpak/shared"]);
    assert!(found.unavailable.is_empty());
}

#[test]
fn a_search_can_be_limited_to_one_backend() {
    let world = world();
    let found = world.engine.search("shared", Some(&id("flatpak"))).unwrap();
    assert_eq!(names(&found.items), ["flatpak/shared"]);
}

#[test]
fn a_backend_that_is_not_enabled_is_input_invalid() {
    let world = world();
    let error = world.engine.search("x", Some(&id("box"))).unwrap_err();
    assert_eq!(error.id(), "input.invalid");
    assert_eq!(error.details()["value"], "box");
}

#[test]
fn a_backend_that_fails_is_a_warning_and_the_others_answer() {
    let log = Log::default();
    let mut engine = Engine::new(FakeHost::new(), MANIFEST, APPLIED);
    let working = MemBackend::new(id("pacman"));
    working.offer("editor", "1.0");
    let without_search = MemBackend::new(id("flatpak")).with_caps(CapSet::new());
    engine.enable_shared(Spy::new(working, &log)).unwrap();
    engine
        .enable_shared(Spy::new(without_search, &log))
        .unwrap();
    let found = engine.search("editor", None).unwrap();
    assert_eq!(names(&found.items), ["pacman/editor"]);
    assert_eq!(found.unavailable.len(), 1);
    assert_eq!(found.unavailable[0].backend, id("flatpak"));
    assert_eq!(found.unavailable[0].error.id, "module.unsupported");
}

#[test]
fn when_every_backend_fails_the_first_error_is_the_answer() {
    let mut engine = Engine::new(FakeHost::new(), MANIFEST, APPLIED);
    for name in ["pacman", "flatpak"] {
        engine
            .enable_shared(MemBackend::new(id(name)).with_caps(CapSet::new()))
            .unwrap();
    }
    let error = engine.search("x", None).unwrap_err();
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.details()["module"], "pkg.pacman");
}

#[test]
fn info_is_not_a_warning_where_the_package_is_unknown() {
    let world = world();
    let found = world.engine.info("org.app", None).unwrap();
    assert_eq!(found.items.len(), 1);
    assert!(found.unavailable.is_empty());
    let error = world.engine.info("nothing", None).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
}

#[test]
fn what_is_installed_and_what_has_updates_are_listed_over_all() {
    let world = world();
    world.pacman.inner.put("editor", "1.0");
    world.flatpak.inner.put("org.app", "0.9");
    let installed = world.engine.list_installed(None).unwrap();
    assert_eq!(
        names(
            &installed
                .items
                .iter()
                .map(PkgInfo::package)
                .collect::<Vec<_>>()
        ),
        ["pacman/editor", "flatpak/org.app"]
    );
    let updates = world.engine.list_updates(None).unwrap();
    assert_eq!(updates.items.len(), 1);
    assert_eq!(updates.items[0].name, "org.app");
}

#[test]
fn the_diff_and_the_plan_read_the_manifest_and_the_system() {
    let world = world_with(Some("[pacman]\npackages = [\"editor\"]\n"));
    let compared = world.engine.diff().unwrap();
    assert_eq!(names(&compared.diff.missing), ["pacman/editor"]);
    let planned = world.engine.plan(false).unwrap();
    assert_eq!(planned.plan.steps.len(), 1);
    assert!(world.calls().is_empty());
}

// install

#[test]
fn install_takes_the_source_by_priority_and_records_manifest_then_applied() {
    let world = world();
    let used = world.install(&InstallRequest::of(["shared"])).unwrap();
    assert_eq!(used, ["pacman"]);
    assert!(world.pacman.inner.installed().contains_key("shared"));
    assert!(world.manifest().unwrap().contains("shared"));
    assert_eq!(world.applied(), ["pacman/shared"]);
    let writes: Vec<String> = world
        .host
        .transcript()
        .into_iter()
        .filter(|line| line.starts_with("write:"))
        .collect();
    assert!(writes[0].contains("packages.toml"), "{writes:?}");
    assert!(writes[1].contains("packages.applied.toml"), "{writes:?}");
}

#[test]
fn a_source_chosen_while_another_was_silent_is_said_so() {
    let mut engine = Engine::new(FakeHost::new(), MANIFEST, APPLIED);
    let silent = MemBackend::new(id("pacman")).with_caps(CapSet::new());
    silent.offer("shared", "1.0");
    let answering = MemBackend::new(id("flatpak"));
    answering.offer("shared", "1.0");
    engine.enable_shared(silent).unwrap();
    engine.enable_shared(answering).unwrap();
    let request = InstallRequest::of(["shared"]);
    let change = engine.install(&request, &mut Control::outside()).unwrap();
    assert_eq!(change.done[0].backend, id("flatpak"));
    let unavailable: Vec<_> = change.unavailable.iter().map(|one| &one.backend).collect();
    assert_eq!(unavailable, [&id("pacman")]);
}

#[test]
fn install_through_via_asks_no_catalogue() {
    let world = world();
    world
        .install(&InstallRequest::of(["shared"]).via(id("flatpak")))
        .unwrap();
    assert!(world.flatpak.inner.installed().contains_key("shared"));
    assert!(world.manifest().unwrap().contains("[flatpak]"));
}

#[test]
fn install_of_an_unknown_name_is_not_found_and_changes_nothing() {
    let world = world();
    let error = world.install(&InstallRequest::of(["nothing"])).unwrap_err();
    assert_eq!(error.error().id(), "pkg.not_found");
    assert_eq!(error.error().details()["package"], "nothing");
    assert!(world.calls().is_empty());
    assert_eq!(world.manifest(), None);
}

#[test]
fn install_without_an_exact_name_lists_the_candidates() {
    let world = world();
    let error = world.install(&InstallRequest::of(["view"])).unwrap_err();
    assert_eq!(error.error().id(), "input.invalid");
    let candidates = error.error().details()["expected"]
        .as_array()
        .unwrap()
        .clone();
    let found: Vec<&str> = candidates
        .iter()
        .map(|candidate| candidate["name"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["viewer", "viewer-gtk"]);
    assert!(world.calls().is_empty());
}

#[test]
fn every_name_is_resolved_before_anything_changes() {
    let world = world();
    let error = world
        .install(&InstallRequest::of(["editor", "nothing"]))
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.not_found");
    assert!(world.calls().is_empty());
    assert!(world.pacman.inner.installed().is_empty());
    assert_eq!(world.manifest(), None);
}

#[test]
fn several_backends_get_one_call_each_in_priority_order() {
    let world = world();
    let mut seen = Vec::new();
    let mut sink = |event: Event| seen.push(event.backend.to_string());
    let change = world
        .engine
        .install(
            &InstallRequest::of(["org.app", "editor"]),
            &mut Control::outside().with_progress(&mut sink),
        )
        .unwrap();
    assert_eq!(
        world.calls(),
        ["pacman install editor", "flatpak install org.app"]
    );
    assert_eq!(change.done.len(), 2);
    assert_eq!(change.done[0].verb, Verb::Install);
    assert!(change.changed);
    assert_eq!(world.applied(), ["flatpak/org.app", "pacman/editor"]);
}

#[test]
fn a_failure_of_the_second_backend_leaves_a_true_record_of_the_first() {
    let world = world();
    world.flatpak.fail_with(failed_with_details("flatpak"));
    let error = world
        .install(&InstallRequest::of(["editor", "org.app"]))
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.failed");
    assert_eq!(error.done().len(), 1);
    assert_eq!(error.done()[0].backend, id("pacman"));
    let manifest = world.manifest().unwrap();
    assert!(manifest.contains("editor") && !manifest.contains("org.app"));
    assert_eq!(world.applied(), ["pacman/editor"]);
}

#[test]
fn a_backend_error_passes_untouched() {
    let world = world();
    let sent = failed_with_details("pacman");
    world.pacman.fail_with(sent.clone());
    let error = world.install(&InstallRequest::of(["editor"])).unwrap_err();
    assert_eq!(error.error(), &sent);
    assert!(error.done().is_empty());
    assert_eq!(world.manifest(), None);
    assert_eq!(world.writes(APPLIED), 0);
}

#[test]
fn a_backend_that_broke_is_backend_failed_with_its_id() {
    let world = world();
    world
        .flatpak
        .fail_with(errors::backend_failed(&id("flatpak"), "it hung"));
    let error = world
        .install(&InstallRequest::of(["org.app"]).via(id("flatpak")))
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.backend_failed");
    assert_eq!(error.error().details()["backend"], "flatpak");
}

#[test]
fn a_failure_to_write_the_manifest_leaves_the_system_ahead_and_a_repeat_ends_the_same() {
    let world = world();
    world.host.fail_on(&format!("write: {MANIFEST}"));
    let error = world.install(&InstallRequest::of(["editor"])).unwrap_err();
    assert_eq!(error.done().len(), 1);
    assert!(world.pacman.inner.installed().contains_key("editor"));
    assert_eq!(world.manifest(), None);
    assert!(world.applied().is_empty());

    world.install(&InstallRequest::of(["editor"])).unwrap();
    assert!(world.manifest().unwrap().contains("editor"));
    assert_eq!(world.applied(), ["pacman/editor"]);
}

#[test]
fn a_dry_run_changes_no_file() {
    let world = world();
    let change = world
        .engine
        .install(
            &InstallRequest::of(["editor"]),
            &mut Control::new(TxCtx::dry_run()),
        )
        .unwrap();
    assert!(!change.changed);
    assert!(world.pacman.inner.installed().is_empty());
    assert!(world.host.transcript().is_empty());
}

#[test]
fn settings_that_differ_from_the_section_are_refused_before_any_change() {
    let world = world_with(Some(
        "[flatpak]\nremote = \"flathub\"\npackages = [\"org.app\"]\n",
    ));
    let mut request = InstallRequest::of(["shared"]).via(id("flatpak"));
    request.settings.insert("remote".to_owned(), json!("other"));
    let error = world.install(&request).unwrap_err();
    assert_eq!(error.error().id(), "input.invalid");
    assert_eq!(
        error.error().details()["expected"],
        json!({"remote": "flathub"})
    );
    assert_eq!(error.error().details()["value"], json!({"remote": "other"}));
    assert!(world.calls().is_empty());
}

#[test]
fn settings_of_the_section_are_taken_when_none_are_given_and_accepted_when_equal() {
    let world = world_with(Some(
        "[flatpak]\nremote = \"flathub\"\npackages = [\"org.app\"]\n",
    ));
    world
        .install(&InstallRequest::of(["shared"]).via(id("flatpak")))
        .unwrap();
    assert_eq!(
        world.flatpak.inner.settings_of("shared").unwrap()["remote"],
        "flathub"
    );
    let mut request = InstallRequest::of(["viewer-gtk"]).via(id("flatpak"));
    request
        .settings
        .insert("remote".to_owned(), json!("flathub"));
    world.install(&request).unwrap();
    assert_eq!(world.applied(), ["flatpak/shared", "flatpak/viewer-gtk"]);
}

// remove

fn installed_by_hand_and_wanted() -> World {
    let world = world_with(Some("[pacman]\npackages = [\"editor\"]\n"));
    world.pacman.inner.put("editor", "1.0");
    world.flatpak.inner.put("shared", "1.0");
    world
}

#[test]
fn remove_takes_the_backend_whose_section_names_the_package() {
    let world = installed_by_hand_and_wanted();
    world.pacman.inner.put("shared", "1.0");
    world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["editor".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap();
    assert!(!world.pacman.inner.installed().contains_key("editor"));
    assert!(!world.manifest().unwrap().contains("editor"));
}

#[test]
fn remove_takes_the_backend_whose_record_names_the_package() {
    let world = world();
    world
        .install(&InstallRequest::of(["shared"]).via(id("flatpak")))
        .unwrap();
    world.pacman.inner.put("shared", "1.0");
    let change = world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["shared".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap();
    assert_eq!(change.done[0].backend, id("flatpak"));
    assert!(world.pacman.inner.installed().contains_key("shared"));
    assert!(world.applied().is_empty());
}

#[test]
fn remove_takes_the_backend_that_reports_the_package_installed() {
    let world = world();
    world.flatpak.inner.put("org.app", "1.0");
    let change = world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["org.app".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap();
    assert_eq!(change.done[0].backend, id("flatpak"));
    assert_eq!(world.writes(MANIFEST), 0);
}

#[test]
fn remove_of_what_two_backends_hold_is_refused_with_the_candidates() {
    let world = world();
    world.pacman.inner.put("shared", "1.0");
    world.flatpak.inner.put("shared", "1.0");
    let error = world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["shared".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap_err();
    assert_eq!(error.error().id(), "input.invalid");
    assert_eq!(
        error.error().details()["expected"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(world.calls().is_empty());
}

#[test]
fn remove_of_what_nobody_holds_is_not_found() {
    let world = world();
    let error = world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["editor".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.not_found");
}

#[test]
fn a_failed_remove_leaves_the_manifest_and_the_record() {
    let world = world();
    world.install(&InstallRequest::of(["editor"])).unwrap();
    world.pacman.fail_with(failed_with_details("pacman"));
    let before = (world.manifest(), world.applied());
    world
        .engine
        .remove(
            &RemoveRequest {
                names: vec!["editor".into()],
                via: None,
            },
            &mut Control::outside(),
        )
        .unwrap_err();
    assert_eq!((world.manifest(), world.applied()), before);
}

// sync

const WANTED: &str = "[pacman]\npackages = [\"editor\"]\n\n[flatpak]\nremote = \"flathub\"\npackages = [\"org.app\"]\n";

#[test]
fn sync_installs_what_is_missing_and_never_writes_the_manifest() {
    let world = world_with(Some(WANTED));
    let change = world.engine.sync(false, &mut Control::outside()).unwrap();
    assert_eq!(change.done.len(), 2);
    assert!(change.diff.is_settled());
    assert_eq!(world.manifest().as_deref(), Some(WANTED));
    assert_eq!(world.writes(MANIFEST), 0);
    assert_eq!(world.writes(APPLIED), 2);
    assert_eq!(world.applied(), ["flatpak/org.app", "pacman/editor"]);
}

#[test]
fn sync_records_the_applied_after_each_step() {
    let world = world_with(Some(WANTED));
    world.flatpak.fail_with(failed_with_details("flatpak"));
    let error = world
        .engine
        .sync(false, &mut Control::outside())
        .unwrap_err();
    assert_eq!(error.done().len(), 1);
    assert_eq!(world.applied(), ["pacman/editor"]);
}

#[test]
fn an_empty_plan_calls_no_backend_and_says_nothing_was_done() {
    let world = world_with(Some(WANTED));
    world.engine.sync(false, &mut Control::outside()).unwrap();
    let calls = world.calls().len();
    let transcript = world.host.transcript().len();
    let change = world.engine.sync(true, &mut Control::outside()).unwrap();
    assert!(!change.changed);
    assert!(change.done.is_empty());
    assert_eq!(world.calls().len(), calls);
    assert_eq!(world.host.transcript().len(), transcript);
}

#[test]
fn sync_after_install_is_empty() {
    let world = world();
    world
        .install(&InstallRequest::of(["editor", "org.app"]))
        .unwrap();
    let planned = world.engine.plan(true).unwrap();
    assert!(planned.plan.is_empty());
    let change = world.engine.sync(true, &mut Control::outside()).unwrap();
    assert!(change.done.is_empty());
}

#[test]
fn only_prune_removes_what_was_taken_out_of_the_manifest() {
    let world = world();
    world.install(&InstallRequest::of(["editor"])).unwrap();
    world.pacman.inner.put("viewer", "1.0");
    world
        .host
        .clone()
        .tree_mut(|tree| tree.put_file(MANIFEST, "", 0o644));
    let kept = world.engine.sync(false, &mut Control::outside()).unwrap();
    assert!(kept.done.is_empty());
    assert_eq!(kept.warnings.len(), 1);
    assert!(world.pacman.inner.installed().contains_key("editor"));
    let pruned = world.engine.sync(true, &mut Control::outside()).unwrap();
    assert_eq!(pruned.done[0].verb, Verb::Remove);
    assert!(!world.pacman.inner.installed().contains_key("editor"));
    assert!(world.pacman.inner.installed().contains_key("viewer"));
    assert!(world.applied().is_empty());
}

// update

#[test]
fn update_changes_neither_the_manifest_nor_the_record_nor_its_versions() {
    let world = world();
    world
        .install(&InstallRequest::of(["editor", "org.app"]))
        .unwrap();
    world.pacman.inner.offer("editor", "2.0");
    let manifest = world.manifest();
    let applied = world.applied();
    let writes = world.host.transcript().len();
    let change = world
        .engine
        .update(&UpdateRequest::default(), &mut Control::outside())
        .unwrap();
    assert_eq!(change.done.len(), 1);
    assert_eq!(change.done[0].verb, Verb::Update);
    assert_eq!(change.done[0].packages[0].version.as_deref(), Some("2.0"));
    assert_eq!(world.pacman.inner.installed()["editor"], "2.0");
    assert_eq!((world.manifest(), world.applied()), (manifest, applied));
    assert_eq!(world.host.transcript().len(), writes);
}

#[test]
fn update_by_name_calls_only_the_backend_that_holds_it() {
    let world = world();
    world.pacman.inner.put("editor", "0.9");
    world.flatpak.inner.put("org.app", "0.9");
    let request = UpdateRequest {
        names: vec!["org.app".into()],
        via: None,
    };
    world
        .engine
        .update(&request, &mut Control::outside())
        .unwrap();
    assert_eq!(world.calls(), ["flatpak update "]);
    let unknown = UpdateRequest {
        names: vec!["nothing".into()],
        via: None,
    };
    let error = world
        .engine
        .update(&unknown, &mut Control::outside())
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.not_found");
}

// the record of what was applied

fn applied_text(entries: &[(&str, &str)]) -> String {
    let mut text = String::new();
    for (backend, name) in entries {
        writeln!(text, "[{backend}.{name}]").unwrap();
    }
    text
}

#[test]
fn a_record_that_is_neither_wanted_nor_installed_is_forgotten_at_every_change() {
    let world = world();
    world.host.tree_mut(|tree| {
        tree.put_file(
            APPLIED,
            applied_text(&[("pacman", "ghost"), ("pacman", "kept")]),
            0o644,
        );
    });
    world.pacman.inner.put("kept", "1.0");
    world
        .engine
        .update(&UpdateRequest::default(), &mut Control::outside())
        .unwrap();
    assert_eq!(world.applied(), ["pacman/kept"]);
}

#[test]
fn a_package_put_by_hand_after_it_was_forgotten_is_not_pruned() {
    let world = world();
    world.host.tree_mut(|tree| {
        tree.put_file(APPLIED, applied_text(&[("pacman", "tool")]), 0o644);
    });
    world.engine.sync(true, &mut Control::outside()).unwrap();
    world.pacman.inner.put("tool", "1.0");
    let change = world.engine.sync(true, &mut Control::outside()).unwrap();
    assert!(change.done.is_empty());
    assert!(world.pacman.inner.installed().contains_key("tool"));
}

// a manifest that is not valid

#[test]
fn an_invalid_manifest_refuses_every_changing_operation_before_any_call() {
    let broken = "[pacman\npackages = ";
    let world = world_with(Some(broken));
    let mut control = Control::outside();
    let errors = [
        world
            .engine
            .install(&InstallRequest::of(["editor"]), &mut control)
            .unwrap_err(),
        world
            .engine
            .remove(
                &RemoveRequest {
                    names: vec!["editor".into()],
                    via: None,
                },
                &mut control,
            )
            .unwrap_err(),
        world.engine.sync(true, &mut control).unwrap_err(),
        world
            .engine
            .update(&UpdateRequest::default(), &mut control)
            .unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.error().id(), "pkg.manifest_invalid");
        assert_eq!(error.error().code().as_u8(), 4);
    }
    assert!(world.calls().is_empty());
    assert_eq!(world.manifest().as_deref(), Some(broken));
    assert!(world.host.transcript().is_empty());
}

// one at a time

struct Gate {
    inner: MemBackend,
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl PkgBackend for Gate {
    fn id(&self) -> BackendId {
        self.inner.id()
    }
    fn caps(&self) -> CapSet {
        self.inner.caps()
    }
    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.inner.search(query)
    }
    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.inner.info(package)
    }
    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.entered.send(()).unwrap();
        self.release.recv().unwrap();
        self.inner.install(packages, job)
    }
    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.inner.remove(packages, job)
    }
    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.inner.update(job)
    }
    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.inner.list_installed()
    }
    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.inner.list_updates()
    }
}

#[test]
fn a_second_change_is_busy_at_once_and_reads_do_not_wait() {
    let directory = tempfile::tempdir().unwrap();
    let mem = MemBackend::new(id("pacman"));
    mem.offer("editor", "1.0");
    let (entered, entered_signal) = mpsc::channel();
    let (release_signal, release) = mpsc::channel();
    let mut engine = Engine::new(
        RealHost,
        directory.path().join("packages.toml"),
        directory.path().join("applied.toml"),
    );
    let gate = Gate {
        inner: mem.clone(),
        entered,
        release,
    };
    engine
        .enable(Box::new(mem.clone()), Box::new(gate))
        .unwrap();
    let request = InstallRequest::of(["editor"]);

    thread::scope(|scope| {
        let running = scope.spawn(|| engine.install(&request, &mut Control::outside()));
        entered_signal.recv().unwrap();
        assert!(engine.is_busy());
        let busy = engine
            .install(&request, &mut Control::outside())
            .unwrap_err();
        assert_eq!(busy.error().id(), "pkg.busy");
        assert!(engine.list_installed(None).unwrap().items.is_empty());
        assert!(engine.diff().is_ok());
        release_signal.send(()).unwrap();
        running.join().unwrap().unwrap();
    });
    assert!(!engine.is_busy());
    assert!(mem.installed().contains_key("editor"));
}

#[test]
fn an_error_gives_the_cell_back() {
    let world = world();
    world.install(&InstallRequest::of(["nothing"])).unwrap_err();
    assert!(!world.engine.is_busy());
    world.install(&InstallRequest::of(["editor"])).unwrap();
}

#[test]
fn a_panic_gives_the_cell_back() {
    let world = world();
    world.pacman.panic_next();
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
        world
            .engine
            .install(&InstallRequest::of(["editor"]), &mut Control::outside())
    }));
    assert!(outcome.is_err());
    assert!(!world.engine.is_busy());
    world.install(&InstallRequest::of(["editor"])).unwrap();
    assert!(world.manifest().unwrap().contains("editor"));
}

// progress and cancel

#[test]
fn progress_of_a_backend_goes_on_with_its_id() {
    let world = world();
    let mut seen: Vec<Event> = Vec::new();
    let mut sink = |event: Event| seen.push(event);
    world
        .engine
        .install(
            &InstallRequest::of(["editor", "org.app"]),
            &mut Control::outside().with_progress(&mut sink),
        )
        .unwrap();
    let backends: Vec<String> = seen.iter().map(|event| event.backend.to_string()).collect();
    assert_eq!(backends, ["pacman", "flatpak"]);
    assert_eq!(seen[0].progress.package.as_deref(), Some("editor"));
}

#[test]
fn a_cancel_is_heard_between_backends_and_says_what_was_done() {
    let world = world();
    let cancelled = AtomicBool::new(false);
    let mut sink = |_: Event| cancelled.store(true, Ordering::SeqCst);
    let error = world
        .engine
        .install(
            &InstallRequest::of(["editor", "org.app"]),
            &mut Control::outside()
                .with_progress(&mut sink)
                .with_cancel(&cancelled),
        )
        .unwrap_err();
    assert_eq!(error.error().id(), "pkg.failed");
    assert_eq!(error.error().details()["reason"], "cancelled");
    assert_eq!(error.error().details()["backend"], "flatpak");
    assert_eq!(error.error().details()["changed"], true);
    assert_eq!(error.done().len(), 1);
    assert!(error.to_string().contains("pacman"));
    assert_eq!(world.calls(), ["pacman install editor"]);
    assert_eq!(world.applied(), ["pacman/editor"]);
}

#[test]
fn a_cancel_reaches_the_backend_in_the_middle_of_a_call() {
    let world = world();
    let cancelled = AtomicBool::new(false);
    let mut sink = |_: Event| cancelled.store(true, Ordering::SeqCst);
    let error = world
        .engine
        .install(
            &InstallRequest::of(["editor", "viewer"]),
            &mut Control::outside()
                .with_progress(&mut sink)
                .with_cancel(&cancelled),
        )
        .unwrap_err();
    assert_eq!(error.error().details()["reason"], "cancelled");
    assert_eq!(error.error().details()["changed"], true);
    assert_eq!(world.manifest(), None);
}

// what is returned

#[test]
fn what_an_operation_returns_is_json_and_reads_back() {
    let world = world();
    let change = world
        .engine
        .install(&InstallRequest::of(["editor"]), &mut Control::outside())
        .unwrap();
    let written: Value = serde_json::to_value(&change).unwrap();
    assert_eq!(written["done"][0]["verb"], "install");
    assert_eq!(written["changed"], true);
    let back: rachi_pkg_core::engine::Change = serde_json::from_value(written).unwrap();
    assert_eq!(back, change);
    let failure = world
        .install(&InstallRequest::of(["nothing"]))
        .unwrap_err()
        .report();
    assert_eq!(
        serde_json::to_value(&failure).unwrap()["error"]["id"],
        "pkg.not_found"
    );
}

#[test]
fn the_schemas_of_the_results_are_stable() {
    insta::assert_json_snapshot!(rachi_pkg_core::engine::schemas());
}

#[test]
fn the_system_port_speaks_json_and_can_be_a_trait_object() {
    use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
    let ops = [
        SystemOp::Install {
            names: vec!["a".into()],
        },
        SystemOp::Remove {
            names: vec!["a".into()],
        },
        SystemOp::Update { names: vec![] },
        SystemOp::InstallFiles {
            files: vec!["/tmp/a.pkg.tar.zst".into()],
        },
    ];
    let written = serde_json::to_value(&ops).unwrap();
    assert_eq!(
        written[3],
        json!({"op": "install_files", "files": ["/tmp/a.pkg.tar.zst"]})
    );
    let back: Vec<SystemOp> = serde_json::from_value(written).unwrap();
    assert_eq!(back, ops);
    let outcome = SystemOutcome {
        changed: true,
        tx: Some("7f".into()),
        rolled_back: false,
        reboot: true,
    };
    assert_eq!(
        serde_json::from_value::<SystemOutcome>(serde_json::to_value(&outcome).unwrap()).unwrap(),
        outcome
    );

    struct Nothing;
    impl SystemSteps for Nothing {
        fn plan(&mut self, _: &SystemOp) -> Result<SystemPlan> {
            Ok(SystemPlan::default())
        }
        fn apply(
            &mut self,
            _: &SystemOp,
            _: &mut dyn FnMut(rachi_pkg_core::types::Progress),
            _: &AtomicBool,
        ) -> Result<SystemOutcome> {
            Ok(SystemOutcome::default())
        }
    }
    let mut port: Box<dyn SystemSteps> = Box::new(Nothing);
    assert!(port.plan(&ops[0]).unwrap().targets.is_empty());
    let schemas: BTreeMap<&str, Value> = BTreeMap::from([
        ("op", rachi_agent::output_schema::<SystemOp>()),
        ("outcome", rachi_agent::output_schema::<SystemOutcome>()),
        ("plan", rachi_agent::output_schema::<SystemPlan>()),
    ]);
    insta::assert_json_snapshot!(schemas);
}
