//! The core of the helper over a package manager and snapshots in memory.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rachi_agent::AgentError;
use rachi_host::{FakeHost, Output};
use rachi_paths::SystemPaths;
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan};
use rachi_pkgd::helper::core::Core;
use rachi_pkgd::pacman::plan;
use rachi_snap::MemSnapshotFs;
use rachi_tx::{Condition, NoChecks, Transactions, TxRecordState, Who};

mod common;
#[path = "common/model.rs"]
mod model;
use common::{recorded, typed};
use model::{Break, Packages};

struct World {
    fs: MemSnapshotFs,
    host: FakeHost,
    paths: SystemPaths,
    packages: Rc<RefCell<Packages>>,
}

impl World {
    fn new() -> Self {
        let paths = SystemPaths::new("/sysroot");
        let host = FakeHost::new().with_file(
            paths.root().join("etc/pacman.conf"),
            "[options]\nCheckSpace\n",
        );
        let packages = model::attach(&host);
        {
            let mut packages = packages.borrow_mut();
            packages.put("base", "1-1", true);
            packages.put("lib", "1-1", false);
            packages.offer("base", "1-1", &["lib"]);
            packages.offer("lib", "1-1", &[]);
            packages.offer("tool", "3-1", &["toollib"]);
            packages.offer("toollib", "3-1", &[]);
        }
        Self {
            fs: MemSnapshotFs::new(),
            host,
            paths,
            packages,
        }
    }

    fn tx(&self) -> Transactions<'_, FakeHost> {
        Transactions::new(&self.fs, self.host.clone(), &self.paths)
    }

    fn plan(&self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        plan::plan(&mut self.host.clone(), operation)
    }

    fn apply(&self, operation: &SystemOp) -> Result<SystemOutcome, AgentError> {
        self.apply_until(operation, &|| false)
    }

    fn apply_until(
        &self,
        operation: &SystemOp,
        stop: &dyn Fn() -> bool,
    ) -> Result<SystemOutcome, AgentError> {
        Core::new(&self.fs, self.host.clone(), &self.paths).apply(
            operation,
            Who::User,
            &mut |_| {},
            stop,
        )
    }

    fn breaks(&self, after: usize, output: Output) {
        self.packages.borrow_mut().breaks = Some(Break { after, output });
    }

    fn states(&self) -> Vec<TxRecordState> {
        let records = self.tx().list().unwrap();
        records.iter().map(|record| record.state).collect()
    }

    fn has(&self, name: &str) -> bool {
        self.packages.borrow().installed.contains_key(name)
    }

    fn is_open(&self) -> bool {
        self.tx().condition().unwrap() != Condition::None
    }

    fn nothing_was_opened(&self) {
        assert!(
            self.fs.transcript().is_empty(),
            "{:?}",
            self.fs.transcript()
        );
        assert!(!self.is_open());
    }
}

fn install(names: &[&str]) -> SystemOp {
    SystemOp::Install {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn remove(names: &[&str]) -> SystemOp {
    SystemOp::Remove {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn network_failure() -> Output {
    typed(
        1,
        "",
        "error: failed retrieving file 'x' from mirror : Could not resolve host: mirror\n",
    )
}

#[test]
fn an_installation_is_one_committed_transaction() {
    let world = World::new();
    let outcome = world.apply(&install(&["tool"])).unwrap();
    assert!(outcome.changed && !outcome.joined);
    assert!(outcome.what.unwrap().contains("toollib 3-1 was added"));
    assert_eq!(world.states(), [TxRecordState::Committed]);
    assert_eq!(
        world.tx().list().unwrap()[0].id.to_string(),
        outcome.tx.unwrap()
    );
    assert!(world.has("tool"));
}

#[test]
fn what_is_there_already_opens_no_transaction() {
    let world = World::new();
    assert!(world.plan(&install(&["base"])).unwrap().is_empty());
    assert_eq!(
        world.apply(&install(&["base"])).unwrap(),
        SystemOutcome::default()
    );
    world.nothing_was_opened();
}

#[test]
fn a_dependency_that_is_asked_for_is_marked_so() {
    let world = World::new();
    assert_eq!(world.plan(&install(&["lib"])).unwrap().mark, ["lib"]);
    let outcome = world.apply(&install(&["lib"])).unwrap();
    assert_eq!(outcome.what.unwrap(), "lib was marked as asked for");
    assert!(world.packages.borrow().installed["lib"].explicit);
    assert_eq!(world.states(), [TxRecordState::Committed]);
    assert_eq!(
        world.apply(&install(&["lib"])).unwrap(),
        SystemOutcome::default()
    );
}

#[test]
fn a_refusal_comes_before_any_transaction() {
    let world = World::new();
    let unknown = world.apply(&install(&["nothing"])).unwrap_err();
    assert_eq!(unknown.id(), "pkg.not_found");
    let option = world.apply(&install(&["--root=/"])).unwrap_err();
    assert_eq!(option.id(), "input.invalid");
    let needed = world.apply(&remove(&["lib"])).unwrap_err();
    assert_eq!(needed.id(), "pkg.failed");
    assert_eq!(needed.details()["changed"], false);
    let files = SystemOp::InstallFiles {
        files: vec!["/x/y-1-1-any.pkg.tar.zst".to_owned()],
    };
    assert_eq!(world.apply(&files).unwrap_err().id(), "module.deferred");

    world.host.tree_mut(|tree| {
        tree.put_file(
            world.paths.root().join("etc/pacman.conf"),
            "[options]\n",
            0o644,
        );
    });
    let unsafe_settings = world.apply(&install(&["tool"])).unwrap_err();
    assert!(unsafe_settings.message().contains("CheckSpace"));
    world.nothing_was_opened();
}

#[test]
fn without_root_and_before_a_pending_reboot_everything_is_refused() {
    let world = World::new();
    world.host.set_effective_uid(1000);
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.id(), "auth.required");
    world.host.set_effective_uid(0);
    world
        .host
        .tree_mut(|tree| tree.put_file(world.paths.reboot_flag(), "", 0o644));
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.id(), "system.reboot_pending");
    assert!(!world.has("tool"));
    assert!(world.fs.transcript().is_empty());
}

#[test]
fn a_transaction_left_by_another_boot_refuses_until_somebody_decides() {
    let world = World::new();
    world.tx().begin(Who::Agent, "", false).unwrap();
    world.host.set_boot_id("boot-0002");
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.id(), "tx.open");
    assert!(!world.has("tool"));
}

#[test]
fn a_failure_that_changed_nothing_leaves_no_trace_and_needs_no_restart() {
    let world = World::new();
    world.breaks(0, network_failure());
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
    assert!(!error.details().contains_key("tx"));
    assert!(world.states().is_empty());
    assert!(!world.is_open());
    world.apply(&install(&["tool"])).unwrap();
}

#[test]
fn a_failure_half_way_is_rolled_back() {
    let world = World::new();
    world.breaks(1, recorded("full-S-small", 1));
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], true);
    assert_eq!(error.details()["rolled_back"], true);
    assert_eq!(error.details()["outcome"], "applied");
    assert!(error.details()["tx"].is_string());
    assert_eq!(world.states(), [TxRecordState::RolledBack]);
    assert!(!world.is_open());
}

#[test]
fn a_failure_of_any_kind_that_left_changes_is_rolled_back() {
    let world = World::new();
    world.breaks(1, recorded("stale-db-S", 1));
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(
        error.id(),
        "pkg.failed",
        "pkg.db_stale cannot say `changed`"
    );
    assert_eq!(error.details()["rolled_back"], true);
}

#[test]
fn a_rollback_that_is_refused_leaves_the_transaction_to_a_person() {
    let world = World::new();
    world.breaks(1, recorded("full-S-small", 1));
    world.fs.fail_on("rollback");
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert_eq!(error.details()["rolled_back"], false);
    let reason = error.details()["reason"].as_str().unwrap();
    assert!(reason.contains("still open"), "{reason}");
    assert!(world.is_open());
    world.tx().rollback(None).unwrap();
}

#[test]
fn an_open_transaction_is_joined_and_never_decided() {
    let world = World::new();
    let opened = world.tx().begin(Who::Agent, "a session", false).unwrap();
    let outcome = world.apply(&install(&["tool"])).unwrap();
    assert!(outcome.joined);
    assert_eq!(outcome.tx.unwrap(), opened.id.to_string());
    assert_eq!(world.states(), [TxRecordState::Open]);

    world.packages.borrow_mut().offer("more", "1-1", &[]);
    world.breaks(0, network_failure());
    let error = world.apply(&install(&["more"])).unwrap_err();
    assert_eq!(error.details()["changed"], false);
    assert_eq!(world.states(), [TxRecordState::Open]);

    world.breaks(1, recorded("full-S-small", 1));
    let error = world.apply(&install(&["more"])).unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert_eq!(error.details()["tx"], opened.id.as_str());
    assert!(!error.details().contains_key("rolled_back"));
    assert_eq!(world.states(), [TxRecordState::Open]);
    world.tx().commit(&NoChecks).unwrap();
}

#[test]
fn an_update_with_nothing_to_bring_leaves_no_trace() {
    let world = World::new();
    assert!(!world.plan(&SystemOp::Update).unwrap().is_empty());
    assert_eq!(
        world.apply(&SystemOp::Update).unwrap(),
        SystemOutcome::default()
    );
    assert!(world.states().is_empty());

    world.packages.borrow_mut().offer("lib", "2-1", &[]);
    let outcome = world.apply(&SystemOp::Update).unwrap();
    assert_eq!(outcome.what.unwrap(), "lib 1-1 became 2-1");
    assert!(!world.packages.borrow().installed["lib"].explicit);
    assert_eq!(world.states(), [TxRecordState::Committed]);
}

#[test]
fn a_removal_is_a_transaction_too() {
    let world = World::new();
    world.apply(&install(&["tool"])).unwrap();
    world.apply(&remove(&["tool"])).unwrap();
    assert!(!world.has("tool"));
    assert_eq!(world.states(), [TxRecordState::Committed; 2]);
}

#[test]
fn a_cancelled_operation_is_undone_unless_it_had_not_begun() {
    let world = World::new();
    let error = world
        .apply_until(&install(&["tool"]), &|| true)
        .unwrap_err();
    assert_eq!(error.details()["reason"], "cancelled");
    world.nothing_was_opened();

    let asked = Cell::new(0);
    let later = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    world.breaks(1, Output::ok(""));
    let error = world.apply_until(&install(&["tool"]), &later).unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert_eq!(error.details()["rolled_back"], true);
}

#[test]
fn a_commit_that_fails_says_where_the_packages_are() {
    let world = World::new();
    world.fs.fail_on("create root post");
    let error = world.apply(&install(&["tool"])).unwrap_err();
    assert_eq!(error.details()["changed"], true);
    assert!(error.message().contains("could not be committed"));
    assert!(world.is_open());
    world.tx().commit(&NoChecks).unwrap();
    assert!(world.has("tool"));
}
