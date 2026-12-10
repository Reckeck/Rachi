//! Transactions on the model of a btrfs machine: what a rollback that was
//! interrupted after its exchange means for the next changing command.

use std::path::Path;

use rachi_snap::btrfs::model::Machine;
use rachi_snap::{Settled, SnapshotFs};
use rachi_tx::{Transactions, Who};

/// A transaction is rolled back and the rollback stops right after the
/// exchange of the two names: the snapshot is the root of the next start.
fn rollback_stopped_after_the_exchange(machine: &Machine) {
    let fs = machine.btrfs();
    let tx = Transactions::new(&fs, machine.host(), machine.paths());
    tx.begin(Who::Agent, "", false).unwrap();
    machine.write(Path::new("/srv/changed"), b"inside the transaction");
    machine.host().fail_on("rename:");
    let error = tx.rollback(None).unwrap_err();
    assert_eq!(error.id(), "rollback.interrupted");
    assert!(machine.subvolumes().contains(&"@.next".to_owned()));
}

#[test]
fn while_the_old_root_still_runs_a_completed_rollback_asks_for_the_reboot() {
    let machine = Machine::installed();
    rollback_stopped_after_the_exchange(&machine);
    let fs = machine.btrfs();
    let tx = Transactions::new(&fs, machine.host(), machine.paths());

    let error = tx.begin(Who::Agent, "", false).unwrap_err();
    assert_eq!(error.id(), "system.reboot_pending");
    assert!(!machine.subvolumes().contains(&"@.next".to_owned()));
    assert!(machine.host().tree().exists(&machine.paths().reboot_flag()));
}

#[test]
fn after_a_power_cut_the_new_root_runs_already_and_changes_go_on() {
    let machine = Machine::installed();
    rollback_stopped_after_the_exchange(&machine);
    machine.reboot().unwrap();
    assert_eq!(machine.read(Path::new("/srv/changed")), None);
    let fs = machine.btrfs();
    assert!(fs.unsettled().unwrap());
    let tx = Transactions::new(&fs, machine.host(), machine.paths());

    let opened = tx.begin(Who::Agent, "", false);
    assert!(opened.is_ok(), "{opened:?}");
    assert!(!machine.subvolumes().contains(&"@.next".to_owned()));
    assert!(!machine.host().tree().exists(&machine.paths().reboot_flag()));
    assert_eq!(fs.settle().unwrap(), Settled::Nothing);
}

#[test]
fn recover_after_a_power_cut_finishes_the_rollback_and_leaves_the_system_free() {
    let machine = Machine::installed();
    rollback_stopped_after_the_exchange(&machine);
    machine.reboot().unwrap();
    let fs = machine.btrfs();
    let tx = Transactions::new(&fs, machine.host(), machine.paths());

    assert_eq!(tx.recover().unwrap().rollback, Settled::Finished);
    tx.guard_mutation().unwrap();
}
