//! A normal user on btrfs. snapper never says "permission denied" to one:
//! it lists no configuration and calls the one that exists not found (see
//! the `user-*` fixtures). Read as it is printed, that would be "this
//! system has no snapshots", which is false.

use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::{ConfigId, Meta, SnapKind, SnapshotFs, SnapshotId};

fn assert_needs_root<Done: std::fmt::Debug>(what: &str, answer: Result<Done, AgentError>) {
    let error = answer.expect_err(what);
    assert_eq!(error.id(), "auth.required", "{what}: {error:?}");
    assert_eq!(error.code().as_u8(), 3, "{what}");
}

#[test]
fn what_snapper_hides_from_a_normal_user_is_a_matter_of_rights() {
    let machine = Machine::installed();
    let root = ConfigId::root();
    let first: SnapshotId = "root/1".parse().unwrap();
    let fs = machine.btrfs();
    assert_eq!(fs.configs().unwrap(), std::slice::from_ref(&root));
    machine.set_normal_user(true);
    let quiet = machine.host().transcript().len();

    assert_needs_root("configs", fs.configs());
    assert_needs_root("list", fs.list(&root));
    assert_needs_root("usage", fs.usage(&root));
    assert_needs_root("create", fs.create(&root, SnapKind::Single, &Meta::new()));
    assert_needs_root("diff", fs.diff(&first, &first));
    assert_needs_root("delete", fs.delete(&first));
    assert_needs_root("mount_ro", fs.mount_ro(&first));
    assert_needs_root(
        "restore_files",
        fs.restore_files(&first, &[PathBuf::from("/etc/x")]),
    );
    assert_needs_root("rollback", fs.rollback(&first));
    assert_needs_root("settle", fs.settle());
    assert_needs_root("litter", fs.litter());
    assert_needs_root("sweep", fs.sweep());
    assert!(!fs.unsettled().unwrap());
    let changing: Vec<String> = machine.host().transcript()[quiet..]
        .iter()
        .filter(|line| !line.contains("snapper"))
        .cloned()
        .collect();
    assert_eq!(changing, Vec::<String>::new());
}

#[test]
fn a_configuration_that_does_not_exist_is_unknown_to_a_normal_user_too() {
    let machine = Machine::installed();
    for normal_user in [true, false] {
        machine.set_normal_user(normal_user);
        let error = machine.btrfs().list(&ConfigId::home()).unwrap_err();
        assert_eq!(error.id(), "snapshot.unknown", "{normal_user}");
    }
}
