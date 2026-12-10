//! What `list` says of a committed transaction after later rollbacks, on
//! snapshots in memory and on the model of a btrfs machine: one story, and
//! both must tell it the same way.

use std::cell::Cell;
use std::path::Path;

use rachi_host::FakeHost;
use rachi_paths::SystemPaths;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::{ConfigId, MemSnapshotFs, RollbackOutcome, SnapshotFs, Timestamp};
use rachi_tx::{NoChecks, Transactions, TxId, TxRecordState, Who};

use TxRecordState::{Committed, Open, RolledBack};

thread_local! {
    static OPENED: Cell<u16> = const { Cell::new(0) };
}

fn clock() -> (Timestamp, u16) {
    let count = OPENED.get() + 1;
    OPENED.set(count);
    let first: Timestamp = "2026-12-10T04:32:29Z".parse().unwrap();
    (Timestamp::from_unix(first.unix() + u64::from(count)), count)
}

/// A system the story is told on. Its transactions are compared in the
/// order they were opened in, which their ids keep: the model of the btrfs
/// machine dates its snapshots by a clock of its own.
trait System {
    fn fs(&self) -> &dyn SnapshotFs;
    fn host(&self) -> FakeHost;
    fn paths(&self) -> &SystemPaths;
    fn change(&self, content: &[u8]);
    fn restart(&self);
}

struct InMemory {
    fs: MemSnapshotFs,
    host: FakeHost,
    paths: SystemPaths,
}

impl System for InMemory {
    fn fs(&self) -> &dyn SnapshotFs {
        &self.fs
    }

    fn host(&self) -> FakeHost {
        self.host.clone()
    }

    fn paths(&self) -> &SystemPaths {
        &self.paths
    }

    fn change(&self, content: &[u8]) {
        self.fs.write(&ConfigId::root(), "srv/changed", content);
    }

    fn restart(&self) {}
}

struct OnBtrfs {
    machine: Machine,
    fs: rachi_snap::btrfs::Btrfs<FakeHost>,
}

impl System for OnBtrfs {
    fn fs(&self) -> &dyn SnapshotFs {
        &self.fs
    }

    fn host(&self) -> FakeHost {
        self.machine.host()
    }

    fn paths(&self) -> &SystemPaths {
        self.machine.paths()
    }

    fn change(&self, content: &[u8]) {
        self.machine.write(Path::new("/srv/changed"), content);
    }

    fn restart(&self) {
        self.machine.reboot().unwrap();
    }
}

fn in_memory() -> InMemory {
    InMemory {
        fs: MemSnapshotFs::new(),
        host: FakeHost::new(),
        paths: SystemPaths::new("/sysroot"),
    }
}

fn on_btrfs() -> OnBtrfs {
    let machine = Machine::installed();
    let fs = machine.btrfs();
    OnBtrfs { machine, fs }
}

fn transactions(system: &dyn System) -> Transactions<'_, FakeHost> {
    Transactions::new(system.fs(), system.host(), system.paths()).with_clock(clock)
}

fn states(system: &dyn System) -> Vec<TxRecordState> {
    let mut records = transactions(system).list().unwrap();
    records.sort_by(|first, second| first.id.cmp(&second.id));
    records.iter().map(|record| record.state).collect()
}

fn committed(system: &dyn System, content: &[u8]) -> TxId {
    let tx = transactions(system);
    let id = tx.begin(Who::Agent, "", false).unwrap().id;
    system.change(content);
    tx.commit(&NoChecks).unwrap();
    id
}

/// Rolls back and tells what `list` says before the restart, if one is
/// needed, and after it.
fn rolled_back(system: &dyn System, id: Option<&TxId>) -> Vec<TxRecordState> {
    let outcome = transactions(system).rollback(id).unwrap().outcome;
    let at_once = states(system);
    if outcome == RollbackOutcome::NeedsReboot {
        system.restart();
        assert_eq!(states(system), at_once, "the restart changes no answer");
    }
    at_once
}

/// Every answer of `list` along one story of commits and rollbacks.
fn story(system: &dyn System) -> Vec<Vec<TxRecordState>> {
    OPENED.set(0);
    let mut told = Vec::new();
    let first = committed(system, b"first");
    let second = committed(system, b"second");
    told.push(states(system));
    told.push(rolled_back(system, Some(&first)));
    committed(system, b"third");
    told.push(states(system));
    told.push(rolled_back(system, Some(&second)));
    transactions(system).begin(Who::Agent, "", false).unwrap();
    system.change(b"fourth");
    told.push(states(system));
    told.push(rolled_back(system, None));
    committed(system, b"fifth");
    told.push(states(system));
    told
}

fn expected() -> Vec<Vec<TxRecordState>> {
    vec![
        vec![Committed, Committed],
        vec![RolledBack, RolledBack],
        vec![RolledBack, RolledBack, Committed],
        // The second transaction's pre snapshot was taken with the first
        // one's changes in the root: rolling back to it brings them back.
        vec![Committed, RolledBack, RolledBack],
        vec![Committed, RolledBack, RolledBack, Open],
        vec![Committed, RolledBack, RolledBack, RolledBack],
        vec![Committed, RolledBack, RolledBack, RolledBack, Committed],
    ]
}

#[test]
fn in_memory_a_later_rollback_takes_a_committed_transaction_out() {
    assert_eq!(story(&in_memory()), expected());
}

#[test]
fn on_btrfs_a_later_rollback_takes_a_committed_transaction_out() {
    assert_eq!(story(&on_btrfs()), expected());
}

#[test]
fn snapshots_in_memory_and_btrfs_tell_the_same_story() {
    assert_eq!(story(&in_memory()), story(&on_btrfs()));
}

fn write_record(system: &OnBtrfs, content: &[u8]) {
    let record = system.machine.paths().rollback_record();
    let host = system.machine.host();
    host.tree_mut(|tree| tree.put_file(record, content, 0o600));
}

/// Rewrites the record of the running root as a version of this tool
/// before the fields `after` and `earlier` wrote it. Such a record places
/// its rollback by its time, and the model's rollbacks have a clock that
/// stands still: the time becomes that of the newest snapshot, as it is
/// when a rollback follows a snapshot within the second.
fn age_the_record(system: &OnBtrfs) {
    let record = system.machine.paths().rollback_record();
    let content = system.machine.host().file(record).unwrap();
    let mut record: serde_json::Value = serde_json::from_slice(&content).unwrap();
    let listed = system.fs.list(&ConfigId::root()).unwrap();
    let newest = listed.iter().map(|snapshot| snapshot.created).max();
    let fields = record.as_object_mut().unwrap();
    assert!(fields.remove("after").is_some());
    assert!(fields.remove("earlier").is_some());
    fields.insert("created".to_owned(), serde_json::json!(newest.unwrap()));
    let aged = serde_json::to_vec(&record).unwrap();
    write_record(system, &aged);
}

#[test]
fn a_record_that_cannot_be_read_leaves_every_commit_unknown_and_nothing_else() {
    let system = on_btrfs();
    OPENED.set(0);
    committed(&system, b"first");
    let second = committed(&system, b"second");
    assert_eq!(rolled_back(&system, Some(&second)), [Committed, RolledBack]);
    let tx = transactions(&system);
    tx.begin(Who::Agent, "", false).unwrap();
    tx.rollback(None).unwrap();
    system.restart();
    assert_eq!(states(&system), [Committed, RolledBack, RolledBack]);

    write_record(&system, b"{ torn");
    tx.begin(Who::Agent, "", false).unwrap();
    assert_eq!(
        states(&system),
        [
            TxRecordState::Unknown,
            TxRecordState::Unknown,
            RolledBack,
            Open
        ]
    );
}

#[test]
fn a_record_of_the_first_format_tells_what_its_own_rollback_took_out() {
    let system = on_btrfs();
    OPENED.set(0);
    let first = committed(&system, b"first");
    committed(&system, b"second");
    rolled_back(&system, Some(&first));
    age_the_record(&system);
    assert_eq!(
        states(&system),
        [RolledBack, RolledBack],
        "the only rollback there was: nothing is unknown"
    );
}

#[test]
fn a_record_of_the_first_format_does_not_know_the_rollbacks_before_it() {
    let system = on_btrfs();
    OPENED.set(0);
    let first = committed(&system, b"first");
    committed(&system, b"second");
    rolled_back(&system, Some(&first));
    let third = committed(&system, b"third");
    rolled_back(&system, Some(&third));
    assert_eq!(states(&system), [RolledBack, RolledBack, RolledBack]);

    age_the_record(&system);
    committed(&system, b"fourth");
    assert_eq!(
        states(&system),
        [
            TxRecordState::Unknown,
            TxRecordState::Unknown,
            RolledBack,
            Committed
        ]
    );
}
