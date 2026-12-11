//! A kernel that was updated and not started yet: the boot partition holds
//! another kernel than the one that runs, and the modules a rollback would
//! carry over are not its modules. The rollback is refused before anything
//! changes, on both layouts, wherever the fact can be read.

use std::path::Path;

use rachi_boot::BootScheme;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::{ConfigId, Meta, SnapKind, SnapshotFs, SnapshotId};

const FIRST_KERNEL: &str = "7.3.7-arch1-1";
const SECOND_KERNEL: &str = "7.3.8-arch1-1";

fn take(machine: &Machine) -> SnapshotId {
    machine
        .btrfs()
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap()
}

fn assert_told_to_restart(machine: &Machine, id: &SnapshotId, context: &str) {
    let from = machine.host().transcript().len();
    let error = machine.btrfs().rollback(id).unwrap_err();
    assert_eq!(error.id(), "rollback.refused", "{context}: {error:?}");
    assert_eq!(error.details()["reason"], "kernel_updated", "{context}");
    assert!(error.message().contains("restart"), "{}", error.message());
    assert_eq!(
        machine.host().transcript()[from..],
        Vec::<String>::new(),
        "{context}: nothing was changed"
    );
}

#[test]
fn a_kernel_updated_and_not_started_yet_refuses_until_the_restart() {
    for scheme in [BootScheme::Uefi, BootScheme::Bios] {
        let context = format!("{scheme}");
        let machine = Machine::installed_on(scheme);
        let id = take(&machine);
        machine.update_kernel(SECOND_KERNEL);
        assert_eq!(machine.running_kernel(), FIRST_KERNEL, "{context}");
        assert_told_to_restart(&machine, &id, &context);

        machine.reboot().unwrap();
        assert_eq!(machine.running_kernel(), SECOND_KERNEL, "{context}");
        machine.btrfs().rollback(&id).unwrap();
        machine.reboot().unwrap();
        assert_eq!(machine.running_kernel(), FIRST_KERNEL, "{context}");
    }
}

#[test]
fn another_kernel_on_the_boot_partition_than_the_one_that_runs_refuses() {
    let machine = Machine::installed_on(BootScheme::Bios);
    let id = take(&machine);
    let kernel = machine.boot_partition().join("vmlinuz-linux");
    let initramfs = machine.boot_partition().join("initramfs-linux.img");
    machine.host().tree_mut(|tree| {
        tree.put_file(&kernel, format!("kernel {SECOND_KERNEL}"), 0o644);
        tree.put_file(&initramfs, format!("initramfs for {SECOND_KERNEL}"), 0o600);
    });
    assert_told_to_restart(
        &machine,
        &id,
        "the modules of the running kernel are still there",
    );
}

#[test]
fn where_the_running_kernel_cannot_be_compared_the_rollback_is_not_refused() {
    let machine = Machine::installed_on(BootScheme::Bios);
    let id = take(&machine);
    // The snapshot keeps the kernel file; the running root loses it, so the
    // kernel on the boot partition has nothing to be compared with.
    let own = format!("/usr/lib/modules/{FIRST_KERNEL}/vmlinuz");
    machine.remove(Path::new(&own));
    machine.btrfs().rollback(&id).unwrap();
    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), FIRST_KERNEL);
}
