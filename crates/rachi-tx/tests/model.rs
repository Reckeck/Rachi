//! Transactions against snapshots in memory and a fake machine.

use std::cell::Cell;
use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_host::FakeHost;
use rachi_paths::SystemPaths;
use rachi_snap::caps::{CapSet, fs as caps};
use rachi_snap::{ConfigId, MemSnapshotFs, RollbackOutcome, SnapKind, SnapshotFs, Timestamp};
use rachi_tx::{
    Condition, NoChecks, Transactions, TxId, TxRecord, TxRecordState, TxState, Validate, Who,
};

thread_local! {
    static OPENED: Cell<u16> = const { Cell::new(0) };
}

fn clock() -> (Timestamp, u16) {
    let count = OPENED.get() + 1;
    OPENED.set(count);
    let first: Timestamp = "2026-12-10T04:32:29Z".parse().unwrap();
    (Timestamp::from_unix(first.unix() + u64::from(count)), count)
}

struct World {
    fs: MemSnapshotFs,
    host: FakeHost,
    paths: SystemPaths,
}

impl World {
    fn new(fs: MemSnapshotFs) -> Self {
        OPENED.set(0);
        Self {
            fs,
            host: FakeHost::new(),
            paths: SystemPaths::new("/sysroot"),
        }
    }

    fn root_only() -> Self {
        Self::new(MemSnapshotFs::new())
    }

    fn with_home(caps: CapSet) -> Self {
        Self::new(MemSnapshotFs::with_caps(caps).with_config(ConfigId::home()))
    }

    fn tx(&self) -> Transactions<'_, FakeHost> {
        Transactions::new(&self.fs, self.host.clone(), &self.paths).with_clock(clock)
    }

    fn state_file(&self) -> Option<Vec<u8>> {
        self.host.file(self.paths.tx_state_file())
    }

    fn reboot(&self) {
        self.host.set_boot_id("boot-0002");
    }

    fn states(&self) -> Vec<TxRecordState> {
        let records = self.tx().list().unwrap();
        records.iter().map(|record| record.state).collect()
    }

    fn posts(&self, config: &ConfigId) -> usize {
        let snapshots = self.fs.list(config).unwrap();
        snapshots
            .iter()
            .filter(|snapshot| matches!(snapshot.kind, SnapKind::Post { .. }))
            .count()
    }
}

fn root() -> ConfigId {
    ConfigId::root()
}

fn home() -> ConfigId {
    ConfigId::home()
}

fn open_state(condition: Condition) -> TxState {
    match condition {
        Condition::Open(state) => state,
        other => panic!("a transaction is open in this boot, found {other:?}"),
    }
}

fn any_id() -> TxId {
    let (moment, salt) = clock();
    TxId::generate(moment, salt)
}

struct Refusing;

impl Validate for Refusing {
    fn validate(&self) -> Result<(), AgentError> {
        Err(AgentError::invalid_input("the configuration is wrong"))
    }
}

#[test]
fn a_full_circle_leaves_a_pair_and_no_state_file() {
    let world = World::root_only();
    let tx = world.tx();
    assert_eq!(tx.condition().unwrap(), Condition::None);
    assert!(tx.list().unwrap().is_empty());

    let opened = tx.begin(Who::Agent, "switch the theme", false).unwrap();
    assert_eq!(opened.id.as_str(), "20261210-043230-0001");
    assert_eq!(opened.boot_id, "boot-0001");
    assert_eq!(opened.configs.len(), 1);
    assert_eq!(open_state(tx.condition().unwrap()), opened);
    assert_eq!(world.states(), [TxRecordState::Open]);
    tx.guard_mutation().unwrap();

    let committed = tx.commit(&NoChecks).unwrap();
    assert_eq!(committed.id, opened.id);
    assert_eq!(committed.configs[0].pre, opened.configs[0].pre);
    assert_eq!(world.state_file(), None);
    assert_eq!(
        world.fs.transcript(),
        ["create root pre", "create root post of root/1"]
    );
    let snapshots = world.fs.list(&root()).unwrap();
    assert_eq!(snapshots[0].pair.as_ref(), Some(&committed.configs[0].post));
    for snapshot in &snapshots {
        assert_eq!(snapshot.meta["rachi-tx"], opened.id.as_str());
        assert_eq!(snapshot.meta["who"], "agent");
    }
    assert_eq!(
        tx.list().unwrap(),
        [TxRecord {
            id: opened.id,
            who: Some(Who::Agent),
            state: TxRecordState::Committed,
            configs: vec![root()],
            opened_at: snapshots[0].created,
        }]
    );
}

#[test]
fn the_snapshot_is_taken_before_the_state_file_is_written() {
    let world = World::root_only();
    world.host.fail_on("write:");
    world.tx().begin(Who::User, "", false).unwrap_err();
    assert_eq!(world.fs.transcript(), ["create root pre"]);
    assert_eq!(world.state_file(), None);
}

#[test]
fn tx_busy_rejected() {
    let world = World::root_only();
    let tx = world.tx();
    let opened = tx.begin(Who::Agent, "first", false).unwrap();
    let error = tx.begin(Who::User, "second", false).unwrap_err();
    assert_eq!(error.id(), "tx.busy");
    assert_eq!(error.code().as_u8(), 1);
    assert_eq!(error.details()["id"], opened.id.as_str());
    assert_eq!(error.details()["who"], "agent");
    assert_eq!(world.fs.transcript(), ["create root pre"]);
    assert_eq!(open_state(tx.condition().unwrap()), opened);
}

#[test]
fn tx_open_after_crash() {
    let world = World::root_only();
    let opened = world
        .tx()
        .begin(Who::Agent, "interrupted work", false)
        .unwrap();
    world.reboot();
    let tx = world.tx();
    assert_eq!(tx.condition().unwrap(), Condition::Stale(opened.clone()));
    assert_eq!(world.states(), [TxRecordState::Open]);

    let refusals = [
        tx.guard_mutation().unwrap_err(),
        tx.begin(Who::User, "new work", false).unwrap_err(),
        tx.track(&root(), &[PathBuf::from("/conf/file")])
            .unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error.id(), "tx.open");
        assert_eq!(error.code().as_u8(), 1);
        assert_eq!(error.details()["id"], opened.id.as_str());
    }
    assert_eq!(tx.condition().unwrap(), Condition::Stale(opened));
    assert_eq!(world.fs.transcript(), ["create root pre"]);
}

#[test]
fn a_transaction_left_open_is_closed_by_commit_or_by_rollback() {
    let committed = World::root_only();
    committed.tx().begin(Who::Agent, "", false).unwrap();
    committed.reboot();
    committed.tx().commit(&NoChecks).unwrap();
    committed.tx().guard_mutation().unwrap();
    assert_eq!(committed.states(), [TxRecordState::Committed]);

    let rolled_back = World::root_only();
    rolled_back.fs.write(&root(), "/conf/file", "before");
    rolled_back.tx().begin(Who::Agent, "", false).unwrap();
    rolled_back.fs.write(&root(), "/conf/file", "after");
    rolled_back.reboot();
    rolled_back.tx().rollback(None).unwrap();
    rolled_back.tx().guard_mutation().unwrap();
    assert_eq!(
        rolled_back.fs.read(&root(), "/conf/file").unwrap(),
        b"before"
    );
    assert_eq!(rolled_back.states(), [TxRecordState::RolledBack]);
}

#[test]
fn a_rollback_takes_the_root_back_and_closes_the_transaction() {
    let world = World::root_only();
    world.fs.write(&root(), "/conf/changed", "before");
    world.fs.write(&root(), "/conf/removed", "before");
    let tx = world.tx();
    let opened = tx.begin(Who::Agent, "", false).unwrap();
    world.fs.write(&root(), "/conf/changed", "after");
    world.fs.write(&root(), "/conf/added", "new");
    world.fs.remove(&root(), "/conf/removed");

    let rolled_back = tx.rollback(None).unwrap();
    assert_eq!(rolled_back.id, opened.id);
    assert_eq!(rolled_back.outcome, RollbackOutcome::Applied);
    assert_eq!(world.fs.read(&root(), "/conf/changed").unwrap(), b"before");
    assert_eq!(world.fs.read(&root(), "/conf/removed").unwrap(), b"before");
    assert_eq!(world.fs.read(&root(), "/conf/added"), None);
    assert_eq!(world.state_file(), None);
    assert_eq!(world.states(), [TxRecordState::RolledBack]);
    assert_eq!(tx.rollback(None).unwrap_err().id(), "tx.none");
    assert_eq!(tx.commit(&NoChecks).unwrap_err().id(), "tx.none");
    tx.begin(Who::Agent, "the next one", false).unwrap();
}

#[test]
fn a_failed_check_refuses_the_commit_and_keeps_the_transaction_open() {
    let world = World::root_only();
    let tx = world.tx();
    let opened = tx.begin(Who::Agent, "", false).unwrap();
    let error = tx.commit(&Refusing).unwrap_err();
    assert_eq!(error.message(), "the configuration is wrong");
    assert_eq!(open_state(tx.condition().unwrap()), opened);
    assert_eq!(world.posts(&root()), 0);
    tx.commit(&NoChecks).unwrap();
}

#[test]
fn home_joins_at_begin_or_on_its_first_file() {
    let world = World::with_home(CapSet::of(&[caps::FILE_RESTORE]));
    let tx = world.tx();
    let at_once = tx.begin(Who::User, "", true).unwrap();
    assert_eq!(at_once.configs.len(), 2);
    assert_eq!(
        world.fs.transcript(),
        ["create root pre", "create home pre"]
    );
    let committed = tx.commit(&NoChecks).unwrap();
    assert_eq!(committed.configs.len(), 2);
    assert_eq!(world.posts(&home()), 1);

    let lazily = tx.begin(Who::User, "", false).unwrap();
    assert_eq!(lazily.configs.len(), 1);
    let mine = PathBuf::from("/user/theme.toml");
    let joined = tx.track(&home(), std::slice::from_ref(&mine)).unwrap();
    tx.track(&home(), &[mine.clone(), "/user/wallpaper.toml".into()])
        .unwrap();
    assert_eq!(
        joined.config(&home()).unwrap().files,
        std::slice::from_ref(&mine)
    );
    let state = open_state(tx.condition().unwrap());
    assert_eq!(
        state.config(&home()).unwrap().files,
        [mine, PathBuf::from("/user/wallpaper.toml")]
    );
    assert_eq!(world.fs.list(&home()).unwrap().len(), 3);
    assert_eq!(tx.list().unwrap()[1].configs, [home(), root()]);
    tx.commit(&NoChecks).unwrap();
    assert_eq!(world.posts(&home()), 2);
}

#[test]
fn home_is_refused_where_it_is_not_snapshotted() {
    let world = World::root_only();
    let tx = world.tx();
    let error = tx.begin(Who::User, "", true).unwrap_err();
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.code().as_u8(), 6);
    assert_eq!(error.details()["module"], "fs.mem");
    assert_eq!(error.details()["config"], "home");
    assert!(world.fs.transcript().is_empty());
    assert_eq!(world.state_file(), None);

    let opened = tx.begin(Who::User, "", false).unwrap();
    let error = tx.track(&home(), &["/user/file".into()]).unwrap_err();
    assert_eq!(error.code().as_u8(), 6);
    assert_eq!(open_state(tx.condition().unwrap()), opened);
    assert_eq!(tx.track(&root(), &[]).unwrap(), opened);
}

fn change_home_in_a_transaction(world: &World) {
    world.fs.write(&home(), "/user/mine", "before");
    world.fs.write(&home(), "/user/theirs", "before");
    world.fs.write(&root(), "/conf/file", "before");
    let tx = world.tx();
    tx.begin(Who::Agent, "", false).unwrap();
    tx.track(&home(), &["/user/mine".into(), "/user/new".into()])
        .unwrap();
    world.fs.write(&home(), "/user/mine", "after");
    world
        .fs
        .write(&home(), "/user/new", "made by the transaction");
    world
        .fs
        .write(&home(), "/user/theirs", "changed by the person meanwhile");
    world.fs.write(&root(), "/conf/file", "after");
}

#[test]
fn a_rollback_restores_only_the_tracked_files_of_home() {
    let world = World::with_home(CapSet::of(&[caps::FILE_RESTORE]));
    change_home_in_a_transaction(&world);
    world.tx().rollback(None).unwrap();
    assert_eq!(world.fs.read(&home(), "/user/mine").unwrap(), b"before");
    assert_eq!(world.fs.read(&home(), "/user/new"), None);
    assert_eq!(
        world.fs.read(&home(), "/user/theirs").unwrap(),
        b"changed by the person meanwhile"
    );
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"before");
    assert_eq!(
        world.fs.transcript()[2..],
        ["restore_files home/2: 2 files", "rollback root/1"]
    );
    assert_eq!(world.state_file(), None);
}

#[test]
fn without_file_restore_the_rollback_is_refused_before_any_change() {
    let world = World::with_home(CapSet::new());
    change_home_in_a_transaction(&world);
    let state_before = world.state_file();
    let error = world.tx().rollback(None).unwrap_err();
    assert_eq!(error.id(), "module.unsupported");
    assert_eq!(error.code().as_u8(), 6);
    assert_eq!(error.details()["cap"], "snapshot.file_restore");
    assert_eq!(world.fs.read(&home(), "/user/mine").unwrap(), b"after");
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"after");
    assert_eq!(world.state_file(), state_before);
    assert_eq!(
        world.fs.transcript(),
        ["create root pre", "create home pre"]
    );
}

#[test]
fn booted_from_a_snapshot_every_change_is_refused_with_code_5() {
    let world = World::root_only();
    world.tx().begin(Who::Agent, "", false).unwrap();
    world
        .host
        .tree_mut(|tree| tree.put_file(world.paths.snapboot_flag(), "", 0o644));
    let tx = world.tx();
    let refusals = [
        tx.guard_mutation().unwrap_err(),
        tx.begin(Who::Agent, "", false).unwrap_err(),
        tx.track(&root(), &[]).unwrap_err(),
        tx.commit(&NoChecks).unwrap_err(),
        tx.rollback(None).unwrap_err(),
        tx.discard(&any_id()).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error.id(), "system.snapshot_boot");
        assert_eq!(error.code().as_u8(), 5);
    }
    assert_eq!(world.fs.transcript(), ["create root pre"]);
    assert_eq!(world.states(), [TxRecordState::Open]);
}

#[test]
fn until_the_reboot_after_a_rollback_every_change_is_refused() {
    let world = World::root_only();
    world
        .host
        .tree_mut(|tree| tree.put_file(world.paths.reboot_flag(), "", 0o644));
    let tx = world.tx();
    let refusals = [
        tx.guard_mutation().unwrap_err(),
        tx.begin(Who::Agent, "", false).unwrap_err(),
        tx.commit(&NoChecks).unwrap_err(),
        tx.rollback(None).unwrap_err(),
        tx.discard(&any_id()).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error.id(), "system.reboot_pending");
        assert_eq!(error.code().as_u8(), 1);
    }
    assert!(world.fs.transcript().is_empty());
}

#[test]
fn without_root_every_change_is_refused_with_code_3_and_reading_is_not() {
    let world = World::root_only();
    world.tx().begin(Who::Agent, "", false).unwrap();
    world.host.set_effective_uid(1000);
    let tx = world.tx();
    let refusals = [
        tx.guard_mutation().unwrap_err(),
        tx.begin(Who::Agent, "", false).unwrap_err(),
        tx.track(&root(), &[]).unwrap_err(),
        tx.commit(&NoChecks).unwrap_err(),
        tx.rollback(None).unwrap_err(),
        tx.discard(&any_id()).unwrap_err(),
    ];
    for error in refusals {
        assert_eq!(error.id(), "auth.required");
        assert_eq!(error.code().as_u8(), 3);
    }
    assert_eq!(world.states(), [TxRecordState::Open]);
    assert!(matches!(tx.condition().unwrap(), Condition::Open(_)));
}

#[test]
fn a_closed_transaction_is_rolled_back_by_its_id_only_while_none_is_open() {
    let world = World::root_only();
    let tx = world.tx();
    world.fs.write(&root(), "/conf/file", "first");
    let first = tx.begin(Who::Agent, "", false).unwrap();
    world.fs.write(&root(), "/conf/file", "second");
    tx.commit(&NoChecks).unwrap();

    let second = tx.begin(Who::Agent, "", false).unwrap();
    let error = tx.rollback(Some(&first.id)).unwrap_err();
    assert_eq!(error.id(), "tx.busy");
    assert_eq!(error.details()["id"], second.id.as_str());
    world.reboot();
    assert_eq!(tx.rollback(Some(&first.id)).unwrap_err().id(), "tx.open");
    world.fs.write(&root(), "/conf/file", "third");
    assert_eq!(tx.rollback(Some(&second.id)).unwrap().id, second.id);
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"second");

    let unknown: TxId = "20200101-000000-ffff".parse().unwrap();
    let error = tx.rollback(Some(&unknown)).unwrap_err();
    assert_eq!(error.id(), "tx.unknown");
    assert_eq!(error.code().as_u8(), 2);
    assert_eq!(error.details()["id"], unknown.as_str());

    assert_eq!(
        world.states(),
        [TxRecordState::Committed, TxRecordState::RolledBack]
    );
    let rolled_back = tx.rollback(Some(&first.id)).unwrap();
    assert_eq!(rolled_back.outcome, RollbackOutcome::Applied);
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"first");
    assert_eq!(
        world.states(),
        [TxRecordState::RolledBack, TxRecordState::RolledBack],
        "the commit of the first transaction is no longer in the root"
    );
}

#[derive(Clone, Copy, Debug)]
enum Party {
    Snapshots,
    Machine,
}

fn interrupt(world: &World, step: &(Party, String)) {
    match step.0 {
        Party::Snapshots => world.fs.fail_on(&step.1),
        Party::Machine => world.host.fail_on(&step.1),
    }
}

fn steps_of(world: &World, operation: impl FnOnce(&World)) -> Vec<(Party, String)> {
    let (snapshots_before, machine_before) =
        (world.fs.transcript().len(), world.host.transcript().len());
    operation(world);
    let snapshots = world.fs.transcript().split_off(snapshots_before);
    let machine = world.host.transcript().split_off(machine_before);
    let mut steps: Vec<(Party, String)> = Vec::new();
    steps.extend(snapshots.into_iter().map(|line| (Party::Snapshots, line)));
    steps.extend(machine.into_iter().map(|line| (Party::Machine, line)));
    steps
}

fn home_world() -> World {
    let world = World::with_home(CapSet::of(&[caps::FILE_RESTORE]));
    world.fs.write(&root(), "/conf/file", "before");
    world.fs.write(&home(), "/user/mine", "before");
    world
}

#[test]
fn begin_interrupted_before_any_step_opens_nothing_and_can_be_repeated() {
    let begin = |world: &World| world.tx().begin(Who::Agent, "", true);
    let steps = steps_of(&home_world(), |world| {
        begin(world).unwrap();
    });
    assert_eq!(steps.len(), 3, "{steps:?}");
    for (index, step) in steps.iter().enumerate() {
        let world = home_world();
        interrupt(&world, step);
        let error = begin(&world).unwrap_err();
        assert_eq!(error.id(), "internal.error", "{step:?}");
        assert_eq!(world.tx().condition().unwrap(), Condition::None, "{step:?}");
        assert_eq!(world.fs.transcript().len(), index.min(2), "{step:?}");
        let orphans = vec![TxRecordState::RolledBack; usize::from(index > 0)];
        assert_eq!(world.states(), orphans, "{step:?}");

        world.tx().guard_mutation().unwrap();
        let opened = begin(&world).unwrap();
        assert_eq!(
            open_state(world.tx().condition().unwrap()),
            opened,
            "{step:?}"
        );
        assert_eq!(
            world.states().last(),
            Some(&TxRecordState::Open),
            "{step:?}"
        );
    }
}

#[test]
fn track_interrupted_before_any_step_leaves_the_transaction_as_it_was() {
    let track = |world: &World| world.tx().track(&home(), &["/user/mine".into()]);
    let opened_world = || {
        let world = home_world();
        world.tx().begin(Who::Agent, "", false).unwrap();
        world
    };
    let steps = steps_of(&opened_world(), |world| {
        track(world).unwrap();
    });
    assert_eq!(steps.len(), 2, "{steps:?}");
    for step in &steps {
        let world = opened_world();
        let before = world.tx().condition().unwrap();
        interrupt(&world, step);
        track(&world).unwrap_err();
        assert_eq!(world.tx().condition().unwrap(), before, "{step:?}");
        let state = track(&world).unwrap();
        assert_eq!(
            state.config(&home()).unwrap().files,
            [PathBuf::from("/user/mine")]
        );
        world.tx().commit(&NoChecks).unwrap();
        assert_eq!(world.posts(&root()), 1, "{step:?}");
    }
}

#[test]
fn commit_interrupted_before_its_first_snapshot_stays_open_and_after_it_is_decided() {
    let opened_world = || {
        let world = home_world();
        world.tx().begin(Who::Agent, "", true).unwrap();
        world
    };
    let steps = steps_of(&opened_world(), |world| {
        world.tx().commit(&NoChecks).unwrap();
    });
    assert_eq!(steps.len(), 3, "{steps:?}");
    for (index, step) in steps.iter().enumerate() {
        for completed_by_commit in [true, false] {
            let world = opened_world();
            interrupt(&world, step);
            world.tx().commit(&NoChecks).unwrap_err();
            assert!(world.state_file().is_some(), "{step:?}");
            if index == 0 {
                assert_eq!(world.states(), [TxRecordState::Open], "{step:?}");
                assert_eq!(
                    world.tx().commit(&Refusing).unwrap_err().id(),
                    "input.invalid"
                );
                assert!(matches!(
                    world.tx().condition().unwrap(),
                    Condition::Open(_)
                ));
            } else {
                assert_eq!(world.states(), [TxRecordState::Committed], "{step:?}");
            }

            if completed_by_commit {
                let committed = world
                    .tx()
                    .commit(&Refusing)
                    .or_else(|_| world.tx().commit(&NoChecks));
                assert_eq!(committed.unwrap().configs.len(), 2, "{step:?}");
            } else if index > 0 {
                world.tx().guard_mutation().unwrap();
            } else {
                continue;
            }
            assert_eq!(world.state_file(), None, "{step:?}");
            assert_eq!(world.states(), [TxRecordState::Committed], "{step:?}");
            assert_eq!(
                (world.posts(&root()), world.posts(&home())),
                (1, 1),
                "{step:?}"
            );
            assert_eq!(world.tx().commit(&NoChecks).unwrap_err().id(), "tx.none");
        }
    }
}

#[test]
fn a_commit_that_was_decided_is_not_undone_by_a_rollback() {
    let world = home_world();
    world.tx().begin(Who::Agent, "", false).unwrap();
    world.fs.write(&root(), "/conf/file", "after");
    world.host.fail_on("remove:");
    world.tx().commit(&NoChecks).unwrap_err();
    assert_eq!(world.tx().rollback(None).unwrap_err().id(), "tx.none");
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"after");
    assert_eq!(world.states(), [TxRecordState::Committed]);
}

#[test]
fn rollback_interrupted_before_any_step_ends_the_same_when_repeated() {
    let changed_world = || {
        let world = home_world();
        world.tx().begin(Who::Agent, "", false).unwrap();
        world.tx().track(&home(), &["/user/mine".into()]).unwrap();
        world.fs.write(&root(), "/conf/file", "after");
        world.fs.write(&home(), "/user/mine", "after");
        world
    };
    let steps = steps_of(&changed_world(), |world| {
        world.tx().rollback(None).unwrap();
    });
    assert_eq!(steps.len(), 3, "{steps:?}");
    for step in &steps {
        let world = changed_world();
        interrupt(&world, step);
        world.tx().rollback(None).unwrap_err();
        assert!(
            matches!(world.tx().condition().unwrap(), Condition::Open(_)),
            "{step:?}"
        );

        world.tx().rollback(None).unwrap();
        assert_eq!(
            world.fs.read(&root(), "/conf/file").unwrap(),
            b"before",
            "{step:?}"
        );
        assert_eq!(
            world.fs.read(&home(), "/user/mine").unwrap(),
            b"before",
            "{step:?}"
        );
        assert_eq!(world.state_file(), None, "{step:?}");
        assert_eq!(world.states(), [TxRecordState::RolledBack], "{step:?}");
    }
}

fn held_elsewhere(world: &World) -> rachi_host::FileLock {
    use rachi_host::Host;
    let mut other_process = world.host.clone();
    other_process
        .lock(&world.paths.lock_file())
        .unwrap()
        .expect("nobody holds the lock yet")
}

#[test]
fn while_another_rachi_changes_the_system_every_change_is_refused() {
    let world = World::root_only();
    let held = held_elsewhere(&world);
    let tx = world.tx();
    let refusals = [
        tx.begin(Who::User, "", false).unwrap_err(),
        tx.track(&root(), &[]).unwrap_err(),
        tx.commit(&NoChecks).unwrap_err(),
        tx.rollback(None).unwrap_err(),
        tx.guard_mutation().unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal.id(), "system.busy");
        assert_eq!(refusal.code(), rachi_agent::ExitCode::Failure);
    }
    assert!(world.fs.transcript().is_empty());
    assert!(world.host.transcript().is_empty());

    drop(held);
    tx.begin(Who::User, "", false).unwrap();
}

#[test]
fn reading_needs_no_lock() {
    let world = World::root_only();
    world.tx().begin(Who::User, "", false).unwrap();
    let _held = held_elsewhere(&world);
    world.host.set_effective_uid(1000);
    assert!(matches!(
        world.tx().condition().unwrap(),
        Condition::Open(_)
    ));
    assert_eq!(world.states(), [TxRecordState::Open]);
}

#[test]
fn an_operation_gives_the_lock_back_when_it_ends_either_way() {
    let world = World::root_only();
    let tx = world.tx();
    tx.begin(Who::User, "", false).unwrap();
    tx.begin(Who::User, "", false).unwrap_err();
    tx.commit(&NoChecks).unwrap();
    drop(held_elsewhere(&world));
}

#[test]
fn without_root_the_refusal_is_code_3_even_while_the_lock_is_held() {
    let world = World::root_only();
    let _held = held_elsewhere(&world);
    world.host.set_effective_uid(1000);
    let refusal = world.tx().begin(Who::User, "", false).unwrap_err();
    assert_eq!(refusal.id(), "auth.required");
}

#[test]
fn recover_completes_a_decided_commit_and_settles_an_interrupted_rollback() {
    let world = World::root_only();
    let tx = world.tx();
    let opened = tx.begin(Who::User, "", false).unwrap();
    assert_eq!(tx.commit_debt().unwrap(), None);
    world.host.fail_on("remove:");
    tx.commit(&NoChecks).unwrap_err();
    assert_eq!(tx.commit_debt().unwrap(), Some(opened.id.clone()));
    world.fs.interrupt_rollback();

    let recovered = tx.recover().unwrap();
    assert_eq!(recovered.rollback, rachi_snap::Settled::Discarded);
    assert_eq!(recovered.commit, Some(opened.id));
    assert_eq!(world.state_file(), None);
    assert_eq!(tx.commit_debt().unwrap(), None);

    let nothing = tx.recover().unwrap();
    assert_eq!(nothing.rollback, rachi_snap::Settled::Nothing);
    assert_eq!(nothing.commit, None);
}

#[test]
fn recover_decides_nothing_about_a_transaction_that_is_only_open() {
    let world = World::root_only();
    let tx = world.tx();
    let opened = tx.begin(Who::User, "", false).unwrap();
    world.reboot();
    assert_eq!(tx.recover().unwrap().commit, None);
    assert!(matches!(tx.condition().unwrap(), Condition::Stale(state) if state == opened));

    world.host.set_effective_uid(1000);
    assert_eq!(tx.recover().unwrap_err().id(), "auth.required");
    world.host.set_effective_uid(0);
    let _held = held_elsewhere(&world);
    assert_eq!(tx.recover().unwrap_err().id(), "system.busy");
}

#[test]
fn a_plan_refuses_as_the_operation_would_and_changes_nothing() {
    let world = World::with_home(CapSet::of(&[]));
    let tx = world.tx();
    assert_eq!(tx.plan_begin(true).unwrap(), [root(), home()]);
    assert_eq!(tx.plan_commit(&NoChecks).unwrap_err().id(), "tx.none");
    assert_eq!(tx.plan_rollback(None).unwrap_err().id(), "tx.none");
    let unknown: TxId = "20260101-000000-0001".parse().unwrap();
    assert_eq!(
        tx.plan_rollback(Some(&unknown)).unwrap_err().id(),
        "tx.unknown"
    );
    assert!(world.fs.transcript().is_empty());
    assert!(world.host.transcript().is_empty());

    let opened = tx.begin(Who::User, "", false).unwrap();
    let before = (world.fs.transcript(), world.host.transcript());
    assert_eq!(tx.plan_begin(false).unwrap_err().id(), "tx.busy");
    assert_eq!(tx.plan_commit(&NoChecks).unwrap(), opened);
    assert_eq!(tx.plan_commit(&Refusing).unwrap_err().id(), "input.invalid");
    assert_eq!(tx.plan_rollback(None).unwrap(), opened.id);
    tx.track(&home(), &["/user/file".into()]).unwrap();
    let before_plan = (world.fs.transcript(), world.host.transcript());
    assert_eq!(tx.plan_rollback(None).unwrap_err().code().as_u8(), 6);
    assert_eq!(
        (world.fs.transcript(), world.host.transcript()),
        before_plan
    );
    assert_ne!(before, before_plan);

    let _held = held_elsewhere(&world);
    assert_eq!(tx.plan_commit(&NoChecks).unwrap().id, opened.id);
    world.host.set_effective_uid(1000);
    for refusal in [
        tx.plan_begin(false).unwrap_err(),
        tx.plan_commit(&NoChecks).unwrap_err(),
        tx.plan_rollback(None).unwrap_err(),
    ] {
        assert_eq!(refusal.id(), "auth.required");
    }
}

#[test]
fn a_transaction_nothing_changed_in_is_given_up_without_a_trace() {
    let world = home_world();
    let opened = world
        .tx()
        .begin(Who::User, "a failed download", true)
        .unwrap();
    let given_up = world.tx().discard(&opened.id).unwrap();
    assert_eq!(given_up.id, opened.id);
    assert!(given_up.left.is_empty());
    assert_eq!(world.tx().condition().unwrap(), Condition::None);
    assert!(world.tx().list().unwrap().is_empty());
    assert_eq!(
        world.tx().rollback(Some(&opened.id)).unwrap_err().id(),
        "tx.unknown"
    );
    assert_eq!(world.fs.read(&root(), "/conf/file").unwrap(), b"before");
    world.tx().begin(Who::User, "the next", false).unwrap();
}

#[test]
fn only_the_open_transaction_of_this_boot_is_given_up_and_by_its_id() {
    let world = World::root_only();
    let first = world.tx().begin(Who::User, "", false).unwrap();
    world.tx().commit(&NoChecks).unwrap();
    assert_eq!(world.tx().discard(&first.id).unwrap_err().id(), "tx.none");

    let opened = world.tx().begin(Who::Agent, "", false).unwrap();
    let other = TxId::generate(opened.opened_at, 7);
    assert_ne!(other, opened.id);
    assert_eq!(world.tx().discard(&other).unwrap_err().id(), "tx.busy");
    world.reboot();
    assert_eq!(world.tx().discard(&opened.id).unwrap_err().id(), "tx.open");
    assert!(world.state_file().is_some(), "a refusal changes nothing");
    world.tx().rollback(None).unwrap();
}

#[test]
fn a_decided_commit_is_completed_and_not_given_up() {
    let world = World::root_only();
    let opened = world.tx().begin(Who::User, "", false).unwrap();
    world.host.fail_on("remove:");
    world.tx().commit(&NoChecks).unwrap_err();
    assert_eq!(world.tx().discard(&opened.id).unwrap_err().id(), "tx.none");
    assert_eq!(world.states(), [TxRecordState::Committed]);
}

#[test]
fn giving_up_interrupted_before_any_step_leaves_it_open_or_leaves_orphans() {
    let opened_world = || {
        let world = home_world();
        let opened = world.tx().begin(Who::User, "", true).unwrap();
        (world, opened.id)
    };
    let (probe, id) = opened_world();
    let steps = steps_of(&probe, |world| {
        world.tx().discard(&id).unwrap();
    });
    assert_eq!(steps.len(), 3, "{steps:?}");
    for step in &steps {
        let (world, id) = opened_world();
        interrupt(&world, step);
        match (&step.0, world.tx().discard(&id)) {
            (Party::Machine, result) => {
                assert_eq!(result.unwrap_err().id(), "internal.error", "{step:?}");
                assert_eq!(world.states(), [TxRecordState::Open], "{step:?}");
                world.tx().discard(&id).unwrap();
                assert!(world.states().is_empty(), "{step:?}");
            }
            (Party::Snapshots, result) => {
                assert_eq!(result.unwrap().left.len(), 1, "{step:?}");
                assert_eq!(world.states(), [TxRecordState::RolledBack], "{step:?}");
            }
        }
        world.tx().begin(Who::User, "", false).unwrap();
    }
}
