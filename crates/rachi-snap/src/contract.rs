//! The cases every implementation of the snapshot trait must pass.
//!
//! A case assumes nothing about the snapshots that are already there, looks
//! only at the files it wrote itself and deletes the snapshots it took, so
//! the same cases run on trees in memory and on an installed system.

use std::path::{Path, PathBuf};

use rachi_caps::fs as caps;

use crate::types::{
    Change, ConfigId, Meta, RollbackOutcome, Settled, SnapKind, Snapshot, SnapshotFs, SnapshotId,
};

/// What a case needs besides the implementation: the live files of one
/// configuration, and what this implementation is expected to answer.
pub trait Fixture {
    fn fs(&self) -> &dyn SnapshotFs;

    /// The configuration the cases take snapshots of.
    fn config(&self) -> ConfigId;

    /// Where a file of the cases lies, as the snapshots of the configuration
    /// name it. Files of the cases have a directory to themselves.
    fn path(&self, name: &str) -> PathBuf;

    fn write(&self, path: &Path, content: &[u8]);

    fn remove(&self, path: &Path);

    /// The file as the system shows it now; after a rollback that needs a
    /// reboot, as it shows it after `reboot`.
    fn read(&self, path: &Path) -> Option<Vec<u8>>;

    /// What a rollback of the configuration answers here.
    fn rollback_outcome(&self) -> RollbackOutcome;

    /// Called after a rollback that answered `NeedsReboot`.
    fn reboot(&self);
}

pub type Case = fn(&dyn Fixture);

/// Every case by its name, in the order `run_all` runs them. The rollback is
/// last: on a disk nothing can follow it before a reboot.
pub const CASES: &[(&str, Case)] = &[
    ("the_configuration_is_listed", the_configuration_is_listed),
    (
        "a_created_snapshot_is_listed_last",
        a_created_snapshot_is_listed_last,
    ),
    ("a_pre_and_a_post_are_a_pair", a_pre_and_a_post_are_a_pair),
    (
        "meta_is_kept_or_refused_whole",
        meta_is_kept_or_refused_whole,
    ),
    (
        "diff_tells_created_modified_deleted",
        diff_tells_created_modified_deleted,
    ),
    ("a_deleted_snapshot_is_gone", a_deleted_snapshot_is_gone),
    ("an_unknown_id_is_wrong_input", an_unknown_id_is_wrong_input),
    (
        "an_unknown_configuration_is_wrong_input",
        an_unknown_configuration_is_wrong_input,
    ),
    ("a_snapshot_can_be_read", a_snapshot_can_be_read),
    (
        "files_are_restored_or_refused_by_caps",
        files_are_restored_or_refused_by_caps,
    ),
    ("usage_is_told", usage_is_told),
    ("settle_finds_nothing_twice", settle_finds_nothing_twice),
    (
        "the_content_descends_from_a_snapshot_just_taken",
        the_content_descends_from_a_snapshot_just_taken,
    ),
    (
        "a_rollback_brings_the_content_back",
        a_rollback_brings_the_content_back,
    ),
];

/// Runs every case against the fixture.
///
/// # Panics
/// When a case does not hold; the message starts with the name of the case.
pub fn run_all(fixture: &dyn Fixture) {
    for (_, case) in CASES {
        case(fixture);
    }
}

fn tags(case: &str) -> Meta {
    Meta::from([
        ("rachi-contract".to_owned(), case.to_owned()),
        ("who".to_owned(), "agent".to_owned()),
    ])
}

fn take(fixture: &dyn Fixture, kind: SnapKind, case: &str) -> SnapshotId {
    fixture
        .fs()
        .create(&fixture.config(), kind, &tags(case))
        .unwrap_or_else(|error| panic!("{case}: a snapshot is created: {error:?}"))
}

fn listed(fixture: &dyn Fixture, case: &str) -> Vec<Snapshot> {
    fixture
        .fs()
        .list(&fixture.config())
        .unwrap_or_else(|error| panic!("{case}: the snapshots are listed: {error:?}"))
}

fn find(snapshots: &[Snapshot], id: &SnapshotId, case: &str) -> Snapshot {
    snapshots
        .iter()
        .find(|snapshot| &snapshot.id == id)
        .unwrap_or_else(|| panic!("{case}: {id} is listed"))
        .clone()
}

fn drop_all(fixture: &dyn Fixture, ids: &[&SnapshotId], case: &str) {
    for id in ids {
        fixture
            .fs()
            .delete(id)
            .unwrap_or_else(|error| panic!("{case}: {id} is deleted: {error:?}"));
    }
}

fn stale_id(fixture: &dyn Fixture, case: &str) -> SnapshotId {
    let id = take(fixture, SnapKind::Single, case);
    drop_all(fixture, &[&id], case);
    id
}

fn the_configuration_is_listed(fixture: &dyn Fixture) {
    let case = "the_configuration_is_listed";
    let configs = fixture
        .fs()
        .configs()
        .expect("the configurations are listed");
    assert!(configs.contains(&fixture.config()), "{case}: {configs:?}");
    let mut sorted = configs.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(configs, sorted, "{case}: by name, each once");
}

fn a_created_snapshot_is_listed_last(fixture: &dyn Fixture) {
    let case = "a_created_snapshot_is_listed_last";
    let before = listed(fixture, case);
    let id = take(fixture, SnapKind::Single, case);
    assert_eq!(id.config(), &fixture.config(), "{case}");
    let after = listed(fixture, case);
    assert_eq!(after.len(), before.len() + 1, "{case}: one more snapshot");
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "{case}: the others are as they were"
    );
    let snapshot = after.last().expect("the list is not empty");
    assert_eq!(snapshot.id, id, "{case}: oldest first");
    assert_eq!(snapshot.kind, SnapKind::Single, "{case}");
    assert_eq!(snapshot.pair, None, "{case}");
    if let Some(previous) = before.last() {
        assert!(
            previous.created <= snapshot.created,
            "{case}: time does not run back"
        );
    }
    drop_all(fixture, &[&id], case);
    assert_eq!(
        listed(fixture, case),
        before,
        "{case}: nothing is left behind"
    );
}

fn a_pre_and_a_post_are_a_pair(fixture: &dyn Fixture) {
    let case = "a_pre_and_a_post_are_a_pair";
    let pre = take(fixture, SnapKind::Pre, case);
    let alone = find(&listed(fixture, case), &pre, case);
    assert_eq!(alone.kind, SnapKind::Pre, "{case}");
    assert_eq!(alone.pair, None, "{case}: a pre without a post has no pair");

    let post = take(fixture, SnapKind::Post { pre: pre.clone() }, case);
    let snapshots = listed(fixture, case);
    let (first, second) = (find(&snapshots, &pre, case), find(&snapshots, &post, case));
    assert_eq!(first.pair.as_ref(), Some(&post), "{case}");
    assert_eq!(second.pair.as_ref(), Some(&pre), "{case}");
    assert_eq!(second.kind, SnapKind::Post { pre: pre.clone() }, "{case}");

    drop_all(fixture, &[&post], case);
    let widowed = find(&listed(fixture, case), &pre, case);
    assert_eq!(widowed.pair, None, "{case}: the pair is gone with the post");
    drop_all(fixture, &[&pre], case);

    let error = fixture
        .fs()
        .create(&fixture.config(), SnapKind::Post { pre }, &tags(case))
        .expect_err("a post of a deleted pre is refused");
    assert_eq!(error.id(), "snapshot.unknown", "{case}");
}

fn meta_is_kept_or_refused_whole(fixture: &dyn Fixture) {
    let case = "meta_is_kept_or_refused_whole";
    let meta = Meta::from([
        ("rachi-tx".to_owned(), "20261210-043229-1a2b".to_owned()),
        ("who".to_owned(), "agent with a space".to_owned()),
    ]);
    let id = fixture
        .fs()
        .create(&fixture.config(), SnapKind::Single, &meta)
        .expect("a snapshot with meta is created");
    assert_eq!(find(&listed(fixture, case), &id, case).meta, meta, "{case}");
    drop_all(fixture, &[&id], case);

    let before = listed(fixture, case);
    for (key, value) in [
        ("who", "a,b"),
        ("who", "a=b"),
        ("who", ""),
        ("Who", "agent"),
    ] {
        let meta = Meta::from([(key.to_owned(), value.to_owned())]);
        let error = fixture
            .fs()
            .create(&fixture.config(), SnapKind::Single, &meta)
            .expect_err("meta that cannot be kept is refused");
        assert_eq!(error.id(), "input.invalid", "{case}: {key}={value}");
    }
    assert_eq!(
        listed(fixture, case),
        before,
        "{case}: a refusal creates nothing"
    );
}

fn own_changes(fixture: &dyn Fixture, changes: Vec<Change>) -> Vec<Change> {
    let directory = fixture.path("");
    changes
        .into_iter()
        .filter(|change| change.path().starts_with(&directory))
        .collect()
}

fn diff_tells_created_modified_deleted(fixture: &dyn Fixture) {
    let case = "diff_tells_created_modified_deleted";
    let (created, modified, deleted, kept) = (
        fixture.path("diff-created"),
        fixture.path("diff-modified"),
        fixture.path("diff-deleted"),
        fixture.path("diff-kept"),
    );
    fixture.write(&modified, b"state A");
    fixture.write(&deleted, b"to be deleted");
    fixture.write(&kept, b"the same");
    let from = take(fixture, SnapKind::Pre, case);
    fixture.write(&created, b"new");
    fixture.write(&modified, b"state B");
    fixture.remove(&deleted);
    let to = take(fixture, SnapKind::Post { pre: from.clone() }, case);

    let forward = fixture
        .fs()
        .diff(&from, &to)
        .expect("two snapshots are compared");
    let mut sorted = forward.clone();
    sorted.sort_by(|first, second| first.path().cmp(second.path()));
    assert_eq!(forward, sorted, "{case}: in the order of the paths");
    assert_eq!(
        own_changes(fixture, forward),
        [
            Change::Created(created.clone()),
            Change::Deleted(deleted.clone()),
            Change::Modified(modified.clone()),
        ],
        "{case}"
    );
    let backward = fixture
        .fs()
        .diff(&to, &from)
        .expect("the reverse is compared");
    assert_eq!(
        own_changes(fixture, backward),
        [
            Change::Deleted(created.clone()),
            Change::Created(deleted),
            Change::Modified(modified.clone()),
        ],
        "{case}: the reverse"
    );
    assert_eq!(
        fixture
            .fs()
            .diff(&to, &to)
            .expect("a snapshot is compared with itself"),
        [],
        "{case}: a snapshot does not differ from itself"
    );

    drop_all(fixture, &[&to, &from], case);
    for path in [created, modified, kept] {
        fixture.remove(&path);
    }
}

fn a_deleted_snapshot_is_gone(fixture: &dyn Fixture) {
    let case = "a_deleted_snapshot_is_gone";
    let before = listed(fixture, case);
    let id = take(fixture, SnapKind::Single, case);
    drop_all(fixture, &[&id], case);
    assert_eq!(listed(fixture, case), before, "{case}");
    let error = fixture
        .fs()
        .delete(&id)
        .expect_err("a second delete is refused");
    assert_eq!(error.id(), "snapshot.unknown", "{case}");
    assert_eq!(error.details()["snapshot"], id.to_string(), "{case}");
}

fn an_unknown_id_is_wrong_input(fixture: &dyn Fixture) {
    let case = "an_unknown_id_is_wrong_input";
    let known = take(fixture, SnapKind::Single, case);
    let stale = stale_id(fixture, case);
    let fs = fixture.fs();
    let mut refusals = vec![
        ("delete", fs.delete(&stale).err()),
        ("mount_ro", fs.mount_ro(&stale).err()),
        ("rollback", fs.rollback(&stale).err()),
        ("diff from", fs.diff(&stale, &known).err()),
        ("diff to", fs.diff(&known, &stale).err()),
    ];
    if fs.caps().has(caps::FILE_RESTORE) {
        let paths = [fixture.path("unknown-id")];
        refusals.push(("restore_files", fs.restore_files(&stale, &paths).err()));
    }
    for (call, refusal) in refusals {
        let error = refusal.unwrap_or_else(|| panic!("{case}: {call} of {stale} is refused"));
        assert_eq!(error.id(), "snapshot.unknown", "{case}: {call}");
        assert_eq!(error.code().as_u8(), 2, "{case}: {call}");
    }
    drop_all(fixture, &[&known], case);
}

fn an_unknown_configuration_is_wrong_input(fixture: &dyn Fixture) {
    let case = "an_unknown_configuration_is_wrong_input";
    let absent = ConfigId::new("rachi-contract-absent");
    let fs = fixture.fs();
    let refusals = [
        ("list", fs.list(&absent).err()),
        ("usage", fs.usage(&absent).err()),
        (
            "create",
            fs.create(&absent, SnapKind::Single, &tags(case)).err(),
        ),
    ];
    for (call, refusal) in refusals {
        let error = refusal.unwrap_or_else(|| panic!("{case}: {call} is refused"));
        assert_eq!(error.id(), "snapshot.unknown", "{case}: {call}");
        assert_eq!(error.details()["config"], absent.as_str(), "{case}: {call}");
    }
}

fn a_snapshot_can_be_read(fixture: &dyn Fixture) {
    let case = "a_snapshot_can_be_read";
    let id = take(fixture, SnapKind::Single, case);
    let mount = fixture
        .fs()
        .mount_ro(&id)
        .expect("a snapshot is made readable");
    assert!(!mount.path().as_os_str().is_empty(), "{case}");
    drop_all(fixture, &[&id], case);
}

fn files_are_restored_or_refused_by_caps(fixture: &dyn Fixture) {
    let case = "files_are_restored_or_refused_by_caps";
    let (named, other, added) = (
        fixture.path("restore-named"),
        fixture.path("restore-other"),
        fixture.path("restore-added"),
    );
    fixture.write(&named, b"before");
    fixture.write(&other, b"before");
    let id = take(fixture, SnapKind::Single, case);
    fixture.write(&named, b"after");
    fixture.write(&other, b"after");
    fixture.write(&added, b"made later");

    let asked = [named.clone(), added.clone()];
    let answer = fixture.fs().restore_files(&id, &asked);
    if fixture.fs().caps().has(caps::FILE_RESTORE) {
        answer.expect("the files are restored");
        assert_eq!(
            fixture.read(&named).as_deref(),
            Some(&b"before"[..]),
            "{case}"
        );
        assert_eq!(
            fixture.read(&added),
            None,
            "{case}: a file the snapshot lacks is removed"
        );
    } else {
        let error = answer.expect_err("restoring is refused without the capability");
        assert_eq!(error.id(), "module.unsupported", "{case}");
        assert_eq!(error.code().as_u8(), 6, "{case}");
        assert_eq!(error.details()["cap"], "snapshot.file_restore", "{case}");
        assert_eq!(error.details()["module"], fixture.fs().module(), "{case}");
        assert_eq!(
            fixture.read(&named).as_deref(),
            Some(&b"after"[..]),
            "{case}: nothing is changed"
        );
        assert_eq!(
            fixture.read(&added).as_deref(),
            Some(&b"made later"[..]),
            "{case}"
        );
    }
    assert_eq!(
        fixture.read(&other).as_deref(),
        Some(&b"after"[..]),
        "{case}: a file that was not named is not touched"
    );

    drop_all(fixture, &[&id], case);
    for path in [named, other, added] {
        fixture.remove(&path);
    }
}

fn usage_is_told(fixture: &dyn Fixture) {
    let case = "usage_is_told";
    let id = take(fixture, SnapKind::Single, case);
    let usage = fixture
        .fs()
        .usage(&fixture.config())
        .expect("the usage is told");
    assert!(
        usage.free > 0,
        "{case}: a system that can take a snapshot has free space"
    );
    if let Some(limit) = usage.limit {
        assert!(limit > 0, "{case}");
    }
    drop_all(fixture, &[&id], case);
}

fn settle_finds_nothing_twice(fixture: &dyn Fixture) {
    let case = "settle_finds_nothing_twice";
    let before = listed(fixture, case);
    for _ in 0..2 {
        let settled = fixture
            .fs()
            .settle()
            .expect("settling a quiet system works");
        assert_eq!(settled, Settled::Nothing, "{case}");
    }
    assert_eq!(listed(fixture, case), before, "{case}");
}

fn descends(fixture: &dyn Fixture, id: &SnapshotId, case: &str) -> Option<bool> {
    let descent = fixture
        .fs()
        .descent(&fixture.config())
        .unwrap_or_else(|error| panic!("{case}: the descent is told: {error:?}"));
    descent.of(id)
}

fn the_content_descends_from_a_snapshot_just_taken(fixture: &dyn Fixture) {
    let case = "the_content_descends_from_a_snapshot_just_taken";
    let id = take(fixture, SnapKind::Single, case);
    assert_eq!(descends(fixture, &id, case), Some(true), "{case}");
    drop_all(fixture, &[&id], case);
    assert_eq!(
        descends(fixture, &id, case),
        None,
        "{case}: nothing is told of a snapshot that is not listed"
    );
}

fn a_rollback_brings_the_content_back(fixture: &dyn Fixture) {
    let case = "a_rollback_brings_the_content_back";
    let (created, modified, deleted) = (
        fixture.path("rollback-created"),
        fixture.path("rollback-modified"),
        fixture.path("rollback-deleted"),
    );
    fixture.write(&modified, b"state A");
    fixture.write(&deleted, b"to be deleted");
    let id = take(fixture, SnapKind::Pre, case);
    fixture.write(&created, b"new");
    fixture.write(&modified, b"state B");
    fixture.remove(&deleted);
    let changed = take(fixture, SnapKind::Single, case);

    let outcome = fixture.fs().rollback(&id).expect("the rollback works");
    assert_eq!(outcome, fixture.rollback_outcome(), "{case}");
    let reboots = usize::from(outcome == RollbackOutcome::NeedsReboot);
    for reboot in 0..=reboots {
        if reboot == 1 {
            fixture.reboot();
        }
        assert_eq!(
            descends(fixture, &id, case),
            Some(true),
            "{case}: the content is the snapshot's (after {reboot} restarts)"
        );
        assert_eq!(
            descends(fixture, &changed, case),
            Some(false),
            "{case}: what was snapshotted after it is out of the content (after {reboot} restarts)"
        );
    }
    let afterwards = take(fixture, SnapKind::Single, case);
    assert_eq!(descends(fixture, &afterwards, case), Some(true), "{case}");
    assert_eq!(fixture.read(&created), None, "{case}");
    assert_eq!(
        fixture.read(&modified).as_deref(),
        Some(&b"state A"[..]),
        "{case}"
    );
    assert_eq!(
        fixture.read(&deleted).as_deref(),
        Some(&b"to be deleted"[..]),
        "{case}"
    );
    find(&listed(fixture, case), &id, case);

    drop_all(fixture, &[&id, &changed, &afterwards], case);
    for path in [modified, deleted] {
        fixture.remove(&path);
    }
}
