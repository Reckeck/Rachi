//! A system that starts a kernel and an initramfs, as an installation on
//! BIOS does, is told in plain words that its root is not rolled back yet.

use std::path::Path;

use rachi_snap::btrfs::model::Machine;
use rachi_snap::{ConfigId, Meta, SnapKind, SnapshotFs};

const PRESET: &str = "/etc/mkinitcpio.d/linux.preset";
const PAIR_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\n";

fn refusal_of(preset: &str) -> (rachi_agent::AgentError, Vec<String>) {
    let machine = Machine::installed();
    machine.write(Path::new(PRESET), preset.as_bytes());
    let id = machine
        .btrfs()
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap();
    let from = machine.host().transcript().len();
    let error = machine.btrfs().rollback(&id).unwrap_err();
    machine.reboot().expect("the machine starts as before");
    (error, machine.host().transcript()[from..].to_vec())
}

#[test]
fn a_system_that_starts_a_pair_is_refused_with_a_reason_of_its_own() {
    let (error, calls) = refusal_of(PAIR_PRESET);
    assert_eq!(error.id(), "rollback.refused", "{error:?}");
    assert_eq!(error.details()["reason"], "boot_pair");
    assert!(error.message().contains("BIOS"), "{}", error.message());
    assert!(error.message().contains("not"), "{}", error.message());
    assert_eq!(calls, Vec::<String>::new());
}

#[test]
fn a_preset_that_builds_nothing_known_is_still_an_unknown_image() {
    let (error, calls) = refusal_of("PRESETS=('default')\n");
    assert_eq!(error.details()["reason"], "image_unknown");
    assert_eq!(calls, Vec::<String>::new());
}
