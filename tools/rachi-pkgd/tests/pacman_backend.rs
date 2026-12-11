//! The backend of the system package manager over recordings of a real
//! pacman and over a package manager in memory, with a port that changes the
//! same model.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use rachi_agent::AgentError;
use rachi_host::{FakeHost, Output};
use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPackage, SystemPlan, SystemSteps};
use rachi_pkg_core::errors;
use rachi_pkg_core::plan::choose;
use rachi_pkg_core::types::{BackendId, Phase, PkgRef, Progress, TxCtx};
use rachi_pkgd::pacman::backend::PacmanBackend;

mod common;
#[path = "common/model.rs"]
mod model;
use common::recorded;
use model::Packages;

const PRIVATE: &str = "/home/user/.cache/rachi/pkg/db";
const PACMAN: &str = "env LC_ALL=C pacman";

fn pacman() -> BackendId {
    BackendId::new("pacman").expect("a well formed id")
}

fn package(name: &str) -> PkgRef {
    PkgRef::new(pacman(), name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    dry_run: bool,
    operation: SystemOp,
    cancelled: bool,
}

/// The port over the same model: it changes what the commands read.
#[derive(Clone)]
struct ModelSteps {
    packages: Rc<RefCell<Packages>>,
    calls: Rc<RefCell<Vec<Call>>>,
    refusal: Rc<RefCell<Option<AgentError>>>,
}

impl ModelSteps {
    fn record(&self, dry_run: bool, operation: &SystemOp, cancelled: bool) {
        self.calls.borrow_mut().push(Call {
            dry_run,
            operation: operation.clone(),
            cancelled,
        });
    }

    fn check(&self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        if let Some(error) = self.refusal.borrow().clone() {
            return Err(error);
        }
        let packages = self.packages.borrow();
        let mut plan = SystemPlan {
            complete: true,
            ..SystemPlan::default()
        };
        let listed = |name: &String, version: String| SystemPackage {
            name: name.clone(),
            version,
        };
        match operation {
            SystemOp::Install { names } => {
                for name in names {
                    let (version, _) = packages
                        .offered
                        .get(name)
                        .ok_or_else(|| errors::not_found(&pacman(), name))?;
                    match packages.installed.get(name) {
                        None => plan.install.push(listed(name, version.clone())),
                        Some(known) if !known.explicit => plan.mark.push(name.clone()),
                        Some(_) => {}
                    }
                }
            }
            SystemOp::Remove { names } => {
                for name in names {
                    let known = packages
                        .installed
                        .get(name)
                        .ok_or_else(|| errors::not_found(&pacman(), name))?;
                    plan.remove.push(listed(name, known.version.clone()));
                }
            }
            SystemOp::Update => plan.complete = false,
            SystemOp::InstallFiles { .. } => unreachable!("the backend never asks for files"),
        }
        Ok(plan)
    }
}

impl SystemSteps for ModelSteps {
    fn plan(&mut self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        self.record(true, operation, false);
        self.check(operation)
    }

    fn apply(
        &mut self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        let cancelled = cancel.load(Ordering::SeqCst);
        self.record(false, operation, cancelled);
        let plan = self.check(operation)?;
        if cancelled {
            return Err(errors::failed(&pacman(), "cancelled", false));
        }
        let mut packages = self.packages.borrow_mut();
        match operation {
            SystemOp::Install { names } => {
                for name in names {
                    progress(Progress::of(Phase::Install).package(name.as_str()));
                    let version = packages.installed.get(name).map_or_else(
                        || packages.offered[name].0.clone(),
                        |known| known.version.clone(),
                    );
                    packages.put(name, &version, true);
                }
            }
            SystemOp::Remove { names } => {
                for name in names {
                    progress(Progress::of(Phase::Remove).package(name.as_str()));
                    packages.installed.remove(name);
                }
            }
            SystemOp::Update => {
                progress(Progress::of(Phase::Install));
                let newer: Vec<(String, String, bool)> = packages
                    .installed
                    .iter()
                    .filter_map(|(name, known)| {
                        let (version, _) = packages.offered.get(name)?;
                        (*version != known.version)
                            .then(|| (name.clone(), version.clone(), known.explicit))
                    })
                    .collect();
                for (name, version, explicit) in newer {
                    packages.put(&name, &version, explicit);
                }
            }
            SystemOp::InstallFiles { .. } => unreachable!("the backend never asks for files"),
        }
        Ok(SystemOutcome {
            changed: !plan.is_empty() || matches!(operation, SystemOp::Update),
            ..SystemOutcome::default()
        })
    }
}

struct World {
    host: FakeHost,
    packages: Rc<RefCell<Packages>>,
    steps: ModelSteps,
}

impl World {
    fn new() -> Self {
        let host = FakeHost::new().with_reply("unshare", Output::ok(""));
        let packages = model::attach(&host);
        {
            let mut packages = packages.borrow_mut();
            packages.put("base", "1-1", true);
            packages.put("lib", "1-1", false);
            packages.put("local-build", "1-1", true);
            packages.offer("base", "1-1", &["lib"]);
            packages.offer("lib", "1-1", &[]);
            packages.offer("tool", "3-1", &[]);
            packages.offer("c++", "1-1", &[]);
        }
        let steps = ModelSteps {
            packages: Rc::clone(&packages),
            calls: Rc::default(),
            refusal: Rc::default(),
        };
        Self {
            host,
            packages,
            steps,
        }
    }

    fn backend(&self) -> PacmanBackend<FakeHost, ModelSteps> {
        PacmanBackend::new(self.host.clone(), self.steps.clone(), PRIVATE)
    }

    fn calls(&self) -> Vec<Call> {
        self.steps.calls.borrow().clone()
    }

    fn operations(&self) -> Vec<SystemOp> {
        self.calls()
            .into_iter()
            .map(|call| call.operation)
            .collect()
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn outside<'call>() -> Job<'call> {
    Job::new(TxCtx::outside())
}

/// A machine that answers `reads` with recordings; the longer prefix wins.
fn recorded_host(reads: &[(&str, &str, i32)]) -> FakeHost {
    let host = FakeHost::new();
    let mut sorted = reads.to_vec();
    sorted.sort_by_key(|(prefix, ..)| prefix.len());
    for (prefix, name, status) in sorted {
        host.reply(&format!("{PACMAN} {prefix}"), recorded(name, status));
    }
    host
}

fn over_recordings(host: FakeHost) -> PacmanBackend<FakeHost, ModelSteps> {
    let steps = ModelSteps {
        packages: Rc::default(),
        calls: Rc::default(),
        refusal: Rc::default(),
    };
    PacmanBackend::new(host, steps, PRIVATE)
}

#[test]
fn the_installed_list_is_what_was_asked_for_from_the_repositories() {
    let host = recorded_host(&[("-Qqe", "Qqe", 0), ("-Qqm", "Qqm", 0), ("-Q", "Q", 0)]);
    let listed = over_recordings(host).list_installed().unwrap();
    assert_eq!(listed.len(), 1);
    let info = &listed[0];
    assert_eq!(
        (info.name.as_str(), info.version.as_deref()),
        ("b", Some("1.0-1"))
    );
    assert_eq!(info.requested, None);
    assert!(info.installed);
    assert_eq!(info.backend, pacman());
}

#[test]
fn foreign_packages_and_dependencies_are_not_listed() {
    let world = World::new();
    let listed = world.backend().list_installed().unwrap();
    let listed: Vec<&str> = listed.iter().map(|info| info.name.as_str()).collect();
    assert_eq!(
        listed,
        ["base"],
        "`lib` is a dependency, `local-build` is foreign"
    );
}

#[test]
fn info_of_an_installed_package_reads_the_installed_description() {
    let host = recorded_host(&[("-Qi", "Qi-two", 0)]);
    let info = over_recordings(host).info(&package("a")).unwrap();
    assert!(info.installed);
    assert_eq!(info.name, "a");
    assert_eq!(info.size, Some(22));
}

#[test]
fn info_of_an_offered_package_reads_the_repository() {
    let host = recorded_host(&[("-Qi", "Qi-unknown", 1), ("-Si", "Si-b", 0)]);
    let info = over_recordings(host).info(&package("b")).unwrap();
    assert!(!info.installed);
    assert_eq!(info.origin.as_deref(), Some("rachi-test"));
}

#[test]
fn info_of_an_unknown_package_is_not_found() {
    let host = recorded_host(&[("-Qi", "Qi-unknown", 1), ("-Si", "Si-unknown", 1)]);
    let error = over_recordings(host).info(&package("zzzz")).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.details()["package"], "zzzz");
}

#[test]
fn info_of_a_dependency_says_installed_while_the_list_leaves_it_out() {
    let world = World::new();
    let mut backend = world.backend();
    assert!(backend.info(&package("lib")).unwrap().installed);
    assert!(
        backend
            .list_installed()
            .unwrap()
            .iter()
            .all(|info| info.name != "lib")
    );
}

#[test]
fn a_search_gives_refs_that_choose_can_pick() {
    let host = recorded_host(&[("-Ss", "Ss-installed", 0)]);
    let found = over_recordings(host).search("a").unwrap();
    assert!(
        found
            .iter()
            .all(|hit| hit.version.is_none() && hit.backend == pacman())
    );
    let hits = [(pacman(), found)].into_iter().collect();
    assert_eq!(choose("big", &hits), Ok(package("big")));
}

#[test]
fn a_search_text_is_taken_literally() {
    let host =
        FakeHost::new().with_reply(&format!("{PACMAN} -Ss -- c\\+\\+"), Output::failed(1, ""));
    assert_eq!(over_recordings(host).search("c++").unwrap(), []);
    let error = over_recordings(FakeHost::new()).search("-x").unwrap_err();
    assert_eq!(error.id(), "input.invalid");
}

#[test]
fn updates_come_from_a_private_database_refreshed_without_root() {
    let world = World::new();
    world.packages.borrow_mut().offer("base", "2-1", &["lib"]);
    let updates = world.backend().list_updates().unwrap();
    assert_eq!(
        (
            updates[0].name.as_str(),
            updates[0].from.as_str(),
            updates[0].to.as_str()
        ),
        ("base", "1-1", "2-1")
    );
    let runs: Vec<String> = world
        .host
        .transcript()
        .into_iter()
        .filter(|line| line.starts_with("run:"))
        .collect();
    assert_eq!(
        runs,
        [
            format!("run: ln -s -- /var/lib/pacman/local {PRIVATE}/local"),
            format!("run: unshare -r {PACMAN} -Sy --dbpath {PRIVATE} --logfile /dev/null"),
        ]
    );
}

#[test]
fn the_link_to_the_real_database_is_made_once() {
    let world = World::new();
    world
        .host
        .tree_mut(|tree| tree.put_dir(format!("{PRIVATE}/local")));
    assert_eq!(world.backend().list_updates().unwrap(), []);
    let links = world
        .host
        .transcript()
        .into_iter()
        .filter(|line| line.starts_with("run: ln"))
        .count();
    assert_eq!(links, 0);
}

#[test]
fn a_refresh_that_fails_is_an_error_with_its_reason_never_an_empty_list() {
    for text in [
        "unshare: unshare failed: Operation not permitted\n",
        "error: failed retrieving file 'core.db' from mirror.example : Connection timed out\n",
    ] {
        let world = World::new();
        world.host.reply("unshare", Output::failed(1, text));
        let error = world.backend().list_updates().unwrap_err();
        assert_eq!(error.id(), "pkg.failed");
        let reason = error.details()["reason"].as_str().unwrap();
        assert!(reason.contains(text.trim()), "{reason}");
    }
}

#[test]
fn a_change_with_a_version_or_a_setting_is_refused_before_anything() {
    let world = World::new();
    let mut backend = world.backend();
    let refused = [
        package("tool").at("1-1"),
        package("tool").with_setting("remote", "x"),
        package("-tool"),
    ];
    for refused in refused {
        let packages = [package("base"), refused];
        for error in [
            backend.install(&packages, &mut outside()).unwrap_err(),
            backend.remove(&packages, &mut outside()).unwrap_err(),
        ] {
            assert_eq!(error.id(), "input.invalid");
        }
    }
    assert!(world.calls().is_empty());
    assert!(world.host.transcript().is_empty());
}

#[test]
fn nothing_asked_asks_nothing() {
    let world = World::new();
    let mut backend = world.backend();
    backend.install(&[], &mut outside()).unwrap();
    backend.remove(&[], &mut outside()).unwrap();
    assert!(world.calls().is_empty());
}

#[test]
fn a_satisfied_install_does_not_call_the_port() {
    let world = World::new();
    world.packages.borrow_mut().offer("base", "2-1", &["lib"]);
    world
        .backend()
        .install(&[package("base")], &mut outside())
        .unwrap();
    world
        .backend()
        .install(&[package("base")], &mut Job::new(TxCtx::dry_run()))
        .unwrap();
    assert!(world.calls().is_empty());
    assert_eq!(world.packages.borrow().installed["base"].version, "1-1");
}

#[test]
fn only_what_is_missing_or_not_asked_for_goes_to_the_port() {
    let world = World::new();
    world
        .backend()
        .install(
            &[package("base"), package("lib"), package("tool")],
            &mut outside(),
        )
        .unwrap();
    assert_eq!(
        world.operations(),
        [SystemOp::Install {
            names: names(&["lib", "tool"])
        }]
    );
    assert!(world.packages.borrow().installed["lib"].explicit);
}

#[test]
fn a_removal_hands_over_only_what_is_installed() {
    let world = World::new();
    let mut backend = world.backend();
    backend.remove(&[package("tool")], &mut outside()).unwrap();
    assert!(world.calls().is_empty());
    backend
        .remove(&[package("tool"), package("base")], &mut outside())
        .unwrap();
    assert_eq!(
        world.operations(),
        [SystemOp::Remove {
            names: names(&["base"])
        }]
    );
    assert!(!world.packages.borrow().installed.contains_key("base"));
}

#[test]
fn a_dry_run_only_plans() {
    let world = World::new();
    let mut backend = world.backend();
    let dry = || Job::new(TxCtx::dry_run());
    backend.install(&[package("tool")], &mut dry()).unwrap();
    backend.remove(&[package("base")], &mut dry()).unwrap();
    backend.update(&mut dry()).unwrap();
    let calls = world.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|call| call.dry_run));
    assert!(!world.packages.borrow().installed.contains_key("tool"));
    assert!(world.packages.borrow().installed.contains_key("base"));
}

#[test]
fn an_update_asks_for_the_whole_system() {
    let world = World::new();
    world.packages.borrow_mut().offer("base", "2-1", &["lib"]);
    world.backend().update(&mut outside()).unwrap();
    assert_eq!(world.operations(), [SystemOp::Update]);
    assert_eq!(world.packages.borrow().installed["base"].version, "2-1");
}

#[test]
fn progress_and_the_cancel_flag_reach_the_port() {
    let world = World::new();
    let cancel = AtomicBool::new(false);
    let mut seen = Vec::new();
    world
        .backend()
        .install(
            &[package("tool")],
            &mut outside()
                .with_progress(&mut |step| seen.push(step))
                .with_cancel(&cancel),
        )
        .unwrap();
    assert_eq!(seen, [Progress::of(Phase::Install).package("tool")]);
    assert!(!world.calls()[0].cancelled);

    cancel.store(true, Ordering::SeqCst);
    let error = world
        .backend()
        .remove(&[package("base")], &mut outside().with_cancel(&cancel))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert!(world.calls()[1].cancelled);
}

#[test]
fn the_errors_of_the_port_pass_untouched() {
    let world = World::new();
    let refusal = AgentError::new(errors::BUSY, "another operation is changing packages");
    *world.steps.refusal.borrow_mut() = Some(refusal.clone());
    let mut backend = world.backend();
    let error = backend
        .install(&[package("tool")], &mut outside())
        .unwrap_err();
    assert_eq!(
        (error.id(), error.message()),
        (refusal.id(), refusal.message())
    );
    let error = backend
        .install(&[package("tool")], &mut Job::new(TxCtx::dry_run()))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.busy");
}

struct Machine {
    world: World,
}

impl Fixture for Machine {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(self.world.backend())
    }

    fn offered(&self) -> [PkgRef; 2] {
        [package("tool"), package("c++")]
    }

    fn unknown(&self) -> PkgRef {
        package("nosuch")
    }

    fn release(&self, release: &PkgRef) -> bool {
        self.world
            .packages
            .borrow_mut()
            .offer(&release.name, "9-9", &[]);
        true
    }
}

#[test]
fn the_contract_cases_hold() {
    for (name, case) in contract::CASES {
        let machine = Machine {
            world: World::new(),
        };
        println!("case {name}");
        case(&machine);
    }
}
