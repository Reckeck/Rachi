//! A kernel that was updated and not started yet: the boot partition holds
//! another kernel than the one that runs. This is when a rollback is wanted
//! most, so it works: the modules carried into the new root are those of
//! the kernel on the partition, read from the file there, because that is
//! the kernel a power cut in the middle starts the new root with.

use std::path::Path;

use rachi_boot::BootScheme;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::{ConfigId, Meta, Settled, SnapKind, SnapshotFs, SnapshotId};

const FIRST_KERNEL: &str = "7.3.7-arch1-1";
const SECOND_KERNEL: &str = "7.3.8-arch1-1";
const SECOND_MODULES: &str = "usr/lib/modules/7.3.8-arch1-1";

fn take(machine: &Machine) -> SnapshotId {
    machine
        .btrfs()
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap()
}

/// A snapshot with the first kernel, then an update to the second one and
/// no restart.
fn updated(scheme: BootScheme) -> (Machine, SnapshotId) {
    let machine = Machine::installed_on(scheme);
    let id = take(&machine);
    machine.update_kernel(SECOND_KERNEL);
    assert_eq!(machine.running_kernel(), FIRST_KERNEL, "{scheme}");
    assert_eq!(
        machine.started_kernel().as_deref(),
        Ok(SECOND_KERNEL),
        "{scheme}"
    );
    (machine, id)
}

fn has(machine: &Machine, inside: &str) -> bool {
    let path = machine.paths().root().join(inside);
    machine.host().tree().exists(&path)
}

fn assert_refused(machine: &Machine, id: &SnapshotId, reason: &str, context: &str) -> String {
    let from = machine.host().transcript().len();
    let error = machine.btrfs().rollback(id).unwrap_err();
    assert_eq!(error.id(), "rollback.refused", "{context}: {error:?}");
    assert_eq!(error.details()["reason"], reason, "{context}: {error:?}");
    assert_eq!(
        machine.host().transcript()[from..],
        Vec::<String>::new(),
        "{context}: nothing was changed"
    );
    error.message().to_owned()
}

#[test]
fn the_rollback_works_before_the_restart_and_starts_the_kernel_of_the_snapshot() {
    for scheme in [BootScheme::Uefi, BootScheme::Bios] {
        let context = format!("{scheme}");
        let (machine, id) = updated(scheme);
        machine.btrfs().rollback(&id).expect(&context);
        let record = machine.rollback_record_of("@").unwrap();
        assert_eq!(
            record.modules_copy.as_deref(),
            Some(SECOND_MODULES),
            "{context}: the modules of the kernel on the partition, not of the one that runs"
        );

        machine.reboot().expect(&context);
        assert_eq!(machine.running_kernel(), FIRST_KERNEL, "{context}");
        assert!(has(&machine, SECOND_MODULES), "{context}");
        assert_eq!(
            machine.btrfs().spare_modules().unwrap(),
            Some(machine.paths().root().join(SECOND_MODULES)),
            "{context}: the new root has started, the bridge is not needed"
        );
        assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
        assert!(!has(&machine, SECOND_MODULES), "{context}");
        assert!(has(&machine, "usr/lib/modules/7.3.7-arch1-1"), "{context}");
        assert_eq!(machine.btrfs().spare_modules().unwrap(), None, "{context}");
    }
}

#[test]
fn a_cut_right_after_the_exchange_starts_the_new_root_with_the_updated_kernel() {
    for scheme in [BootScheme::Uefi, BootScheme::Bios] {
        let context = format!("{scheme}");
        let (machine, id) = updated(scheme);
        let before = machine.host().transcript().len();
        {
            let (probe, probe_id) = updated(scheme);
            probe.btrfs().rollback(&probe_id).unwrap();
            let calls = probe.host().transcript()[before..].to_vec();
            let exchange = calls
                .iter()
                .position(|line| line.starts_with("exchange:"))
                .unwrap();
            machine.host().fail_at(before + exchange + 1);
        }
        machine.btrfs().rollback(&id).unwrap_err();

        machine.reboot().expect(&context);
        assert_eq!(
            machine.running_kernel(),
            SECOND_KERNEL,
            "{context}: the boot loader was not switched yet"
        );
        assert!(
            machine.rollback_record_of("@").is_some(),
            "{context}: the new root"
        );
        assert_eq!(
            machine.btrfs().spare_modules().unwrap(),
            None,
            "{context}: the kernel that runs needs them"
        );
        assert_eq!(machine.btrfs().settle().unwrap(), Settled::Finished);
        assert!(has(&machine, SECOND_MODULES), "{context}");
        assert_eq!(machine.btrfs().spare_modules().unwrap(), None, "{context}");

        machine.reboot().expect(&context);
        assert_eq!(machine.running_kernel(), FIRST_KERNEL, "{context}");
        assert!(machine.btrfs().spare_modules().unwrap().is_some());
        assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
        assert!(!has(&machine, SECOND_MODULES), "{context}");
    }
}

#[test]
fn a_snapshot_that_has_the_modules_of_the_kernel_on_the_partition_gets_none() {
    for scheme in [BootScheme::Uefi, BootScheme::Bios] {
        let machine = Machine::installed_on(scheme);
        machine.update_kernel(SECOND_KERNEL);
        let id = take(&machine);
        machine.btrfs().rollback(&id).unwrap();
        let record = machine.rollback_record_of("@").unwrap();
        assert_eq!(record.modules_copy, None, "{scheme}");
        machine.reboot().unwrap();
        assert_eq!(machine.running_kernel(), SECOND_KERNEL, "{scheme}");
    }
}

#[test]
fn a_kernel_on_the_partition_whose_version_cannot_be_read_refuses() {
    for (scheme, file) in [
        (BootScheme::Uefi, "EFI/Linux/rachios.efi"),
        (BootScheme::Bios, "vmlinuz-linux"),
    ] {
        let (machine, id) = updated(scheme);
        let kernel = machine.boot_partition().join(file);
        machine
            .host()
            .tree_mut(|tree| tree.put_file(&kernel, "not a kernel", 0o644));
        let message = assert_refused(&machine, &id, "kernel_unreadable", &format!("{scheme}"));
        assert!(message.contains(file), "{message}");
    }
}

#[test]
fn modules_of_the_kernel_on_the_partition_that_no_root_holds_refuse() {
    for scheme in [BootScheme::Uefi, BootScheme::Bios] {
        let (machine, id) = updated(scheme);
        machine.remove(Path::new("/usr/lib/modules/7.3.8-arch1-1"));
        let message = assert_refused(&machine, &id, "modules_missing", &format!("{scheme}"));
        assert!(message.contains(SECOND_MODULES), "{message}");
    }
}
