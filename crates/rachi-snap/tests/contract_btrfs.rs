//! The contract of the snapshot trait on btrfs: on the model of a machine,
//! and, when asked, on the machine the test runs on.
//!
//! The real run changes the system it runs on (it takes and deletes
//! snapshots of the root and writes under `/var/lib/rachi-contract`), so it
//! is ignored unless asked for, needs root and is meant for a test machine:
//!
//! ```text
//! RACHI_SNAP_CONTRACT_REAL=1 cargo test -p rachi-snap --test contract_btrfs -- --ignored
//! ```

use std::path::{Path, PathBuf};

use rachi_host::{FakeHost, RealHost};
use rachi_paths::SystemPaths;
use rachi_snap::btrfs::Btrfs;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::contract::{self, Fixture};
use rachi_snap::{ConfigId, RollbackOutcome, SnapshotFs};

const OWN_DIRECTORY: &str = "/var/lib/rachi-contract";
const REAL_RUN: &str = "RACHI_SNAP_CONTRACT_REAL";
/// Needs a restart between the rollback and the look at its result, which
/// one test process cannot give: the VM scenario `tx_rollback_root` does.
const NEEDS_A_RESTART: &str = "a_rollback_brings_the_content_back";

struct ModelFixture {
    machine: Machine,
    fs: Btrfs<FakeHost>,
}

impl ModelFixture {
    fn new() -> Self {
        let machine = Machine::installed();
        let fs = machine.btrfs();
        Self { machine, fs }
    }
}

impl Fixture for ModelFixture {
    fn fs(&self) -> &dyn SnapshotFs {
        &self.fs
    }

    fn config(&self) -> ConfigId {
        ConfigId::root()
    }

    fn path(&self, name: &str) -> PathBuf {
        Path::new(OWN_DIRECTORY).join(name)
    }

    fn write(&self, path: &Path, content: &[u8]) {
        self.machine.write(path, content);
    }

    fn remove(&self, path: &Path) {
        self.machine.remove(path);
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.machine.read(path)
    }

    fn rollback_outcome(&self) -> RollbackOutcome {
        RollbackOutcome::NeedsReboot
    }

    fn reboot(&self) {
        self.machine
            .reboot()
            .expect("the machine starts after a rollback");
    }
}

#[test]
fn every_case_holds_on_a_fresh_machine() {
    for (name, case) in contract::CASES {
        let fixture = ModelFixture::new();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&fixture)));
        assert!(outcome.is_ok(), "case {name} does not hold");
    }
}

#[test]
fn the_cases_hold_one_after_another_on_one_machine() {
    let fixture = ModelFixture::new();
    fixture
        .machine
        .write(Path::new("/etc/elsewhere"), b"not of the contract");
    contract::run_all(&fixture);
    assert_eq!(
        fixture.fs.list(&ConfigId::root()).unwrap().len(),
        1,
        "only the installer's snapshot is left"
    );
    assert_eq!(fixture.machine.mounts(), Vec::<PathBuf>::new());
}

#[test]
fn the_rollback_case_needs_the_restart_it_is_given() {
    struct NoRestart(ModelFixture);
    impl Fixture for NoRestart {
        fn fs(&self) -> &dyn SnapshotFs {
            self.0.fs()
        }
        fn config(&self) -> ConfigId {
            self.0.config()
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.path(name)
        }
        fn write(&self, path: &Path, content: &[u8]) {
            self.0.write(path, content);
        }
        fn remove(&self, path: &Path) {
            self.0.remove(path);
        }
        fn read(&self, path: &Path) -> Option<Vec<u8>> {
            self.0.read(path)
        }
        fn rollback_outcome(&self) -> RollbackOutcome {
            RollbackOutcome::NeedsReboot
        }
        fn reboot(&self) {}
    }
    let fixture = NoRestart(ModelFixture::new());
    let (_, rollback) = contract::CASES
        .iter()
        .find(|(name, _)| *name == NEEDS_A_RESTART)
        .expect("the contract has a rollback case");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rollback(&fixture)));
    assert!(
        outcome.is_err(),
        "before the restart the running system still shows the old root"
    );
}

struct RealFixture {
    fs: Btrfs<RealHost>,
}

impl Fixture for RealFixture {
    fn fs(&self) -> &dyn SnapshotFs {
        &self.fs
    }

    fn config(&self) -> ConfigId {
        ConfigId::root()
    }

    fn path(&self, name: &str) -> PathBuf {
        Path::new(OWN_DIRECTORY).join(name)
    }

    fn write(&self, path: &Path, content: &[u8]) {
        std::fs::create_dir_all(OWN_DIRECTORY).expect("the directory of the cases is made");
        std::fs::write(path, content).expect("a file of the cases is written");
    }

    fn remove(&self, path: &Path) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("{} is removed: {error}", path.display()),
        }
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn rollback_outcome(&self) -> RollbackOutcome {
        RollbackOutcome::NeedsReboot
    }

    fn reboot(&self) {
        unreachable!("the case that needs a restart is not run here");
    }
}

#[test]
#[ignore = "changes the system it runs on; needs root, snapper and RACHI_SNAP_CONTRACT_REAL=1"]
fn the_contract_holds_on_this_system() {
    if std::env::var(REAL_RUN).as_deref() != Ok("1") {
        eprintln!("{REAL_RUN}=1 is not set: nothing was run and nothing was changed");
        return;
    }
    let fixture = RealFixture {
        fs: Btrfs::new(RealHost, &SystemPaths::default()),
    };
    for (name, case) in contract::CASES {
        if *name == NEEDS_A_RESTART {
            eprintln!("skipped: {name} (needs a restart)");
            continue;
        }
        eprintln!("case: {name}");
        case(&fixture);
    }
    let _ = std::fs::remove_dir(OWN_DIRECTORY);
}
