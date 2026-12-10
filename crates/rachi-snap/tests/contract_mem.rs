//! The contract of the snapshot trait on the implementation in memory.

use std::path::{Path, PathBuf};

use rachi_caps::{CapSet, fs as caps};
use rachi_snap::contract::{self, Fixture};
use rachi_snap::{ConfigId, MemSnapshotFs, RollbackOutcome, SnapshotFs};

struct MemFixture {
    fs: MemSnapshotFs,
    config: ConfigId,
    claimed_outcome: RollbackOutcome,
}

impl MemFixture {
    fn new(fs: MemSnapshotFs, config: ConfigId) -> Self {
        Self {
            fs,
            config,
            claimed_outcome: RollbackOutcome::Applied,
        }
    }
}

impl Fixture for MemFixture {
    fn fs(&self) -> &dyn SnapshotFs {
        &self.fs
    }

    fn config(&self) -> ConfigId {
        self.config.clone()
    }

    fn path(&self, name: &str) -> PathBuf {
        Path::new("/contract").join(name)
    }

    fn write(&self, path: &Path, content: &[u8]) {
        self.fs.write(&self.config, path, content);
    }

    fn remove(&self, path: &Path) {
        self.fs.remove(&self.config, path);
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.fs.read(&self.config, path)
    }

    fn rollback_outcome(&self) -> RollbackOutcome {
        self.claimed_outcome
    }

    fn reboot(&self) {}
}

fn run_each_case(make: impl Fn() -> MemFixture) {
    for (name, case) in contract::CASES {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&make())));
        assert!(outcome.is_ok(), "case {name} does not hold");
    }
}

#[test]
fn the_contract_holds_without_file_restore() {
    run_each_case(|| MemFixture::new(MemSnapshotFs::new(), ConfigId::root()));
}

#[test]
fn the_contract_holds_with_every_capability() {
    run_each_case(|| {
        MemFixture::new(
            MemSnapshotFs::with_caps(CapSet::of(&caps::ALL)),
            ConfigId::root(),
        )
    });
}

#[test]
fn the_contract_holds_for_a_second_configuration() {
    let home = || {
        MemSnapshotFs::with_caps(CapSet::of(&[caps::FILE_RESTORE])).with_config(ConfigId::home())
    };
    run_each_case(|| MemFixture::new(home(), ConfigId::home()));
}

#[test]
fn the_cases_hold_one_after_another_on_one_system_with_snapshots() {
    let fixture = MemFixture::new(MemSnapshotFs::new(), ConfigId::root());
    fixture
        .fs
        .write(&ConfigId::root(), "/elsewhere/file", "not of the contract");
    fixture
        .fs
        .create(
            &ConfigId::root(),
            rachi_snap::SnapKind::Single,
            &rachi_snap::Meta::new(),
        )
        .unwrap();
    contract::run_all(&fixture);
    assert_eq!(fixture.fs.list(&ConfigId::root()).unwrap().len(), 1);
}

#[test]
#[should_panic(expected = "a_rollback_brings_the_content_back")]
fn the_contract_notices_an_implementation_that_answers_otherwise_than_claimed() {
    let mut fixture = MemFixture::new(MemSnapshotFs::new(), ConfigId::root());
    fixture.claimed_outcome = RollbackOutcome::NeedsReboot;
    contract::run_all(&fixture);
}
