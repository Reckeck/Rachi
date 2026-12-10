//! The rollback of the root on the model of a machine: the order of its
//! changing calls, a cut at every one of them, Secure Boot, another kernel.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rachi_host::{FakeHost, Host, HostError, Output};
use rachi_snap::btrfs::Btrfs;
use rachi_snap::btrfs::model::Machine;
use rachi_snap::{
    ConfigId, Meta, RollbackOutcome, Settled, SnapKind, SnapshotFs, SnapshotId, Timestamp,
};

const KEY_ONE: &str =
    "-----BEGIN CERTIFICATE-----\nbWFjaGluZS1rZXktb25l\n-----END CERTIFICATE-----\n";
const KEY_TWO: &str =
    "-----BEGIN CERTIFICATE-----\nbWFjaGluZS1rZXktdHdv\n-----END CERTIFICATE-----\n";
const MODIFIED: &str = "/etc/t2-modified";
const CREATED: &str = "/etc/t2-created";
const DELETED: &str = "/etc/t2-deleted";
const OPEN_TRANSACTION: &str = "/var/lib/rachi/tx/current.json";
const NEXT: &str = "@.next";

fn take(machine: &Machine) -> SnapshotId {
    machine
        .btrfs()
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap()
}

/// State A is kept in a snapshot, then the root moves on to state B the way
/// an open transaction does.
fn scenario_on(machine: Machine) -> (Machine, SnapshotId) {
    machine.write(Path::new(MODIFIED), b"state A");
    machine.write(Path::new(DELETED), b"to be deleted");
    machine.write(Path::new(OPEN_TRANSACTION), b"{\"id\":\"one\"}");
    let id = take(&machine);
    machine.write(Path::new(CREATED), b"new");
    machine.write(Path::new(MODIFIED), b"state B");
    machine.remove(Path::new(DELETED));
    (machine, id)
}

fn scenario() -> (Machine, SnapshotId) {
    scenario_on(Machine::installed())
}

/// The same on a root that was itself rolled back to once and carries the
/// record of it.
fn second_scenario() -> (Machine, SnapshotId) {
    let (machine, first) = scenario();
    machine.btrfs().rollback(&first).unwrap();
    machine.reboot().unwrap();
    scenario_on(machine)
}

/// A machine whose running kernel is newer than the one in the snapshot.
fn kernel_scenario() -> (Machine, SnapshotId) {
    let machine = Machine::installed();
    let id = take(&machine);
    machine.update_kernel("7.3.8-arch1-1");
    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), "7.3.8-arch1-1");
    (machine, id)
}

fn secure_scenario() -> (Machine, SnapshotId) {
    let machine = Machine::installed();
    machine.set_up_secure_boot(KEY_ONE);
    scenario_on(machine)
}

/// What the system is after a restart: its files, the boot partition
/// included, without the record of the rollback and without volatile files.
fn outcome(machine: &Machine) -> BTreeMap<PathBuf, Vec<u8>> {
    let root = machine.paths().root().to_path_buf();
    let tree = machine.host().tree();
    tree.paths()
        .filter_map(|known| {
            let below = known.strip_prefix(&root).ok()?;
            let skipped = below.starts_with("run")
                || below.starts_with(".snapshots")
                || below == Path::new("var/lib/rachi/rollback.json");
            let content = tree.file(known)?;
            (!skipped).then(|| (below.to_path_buf(), content.to_vec()))
        })
        .collect()
}

fn clean_outcome(make: fn() -> (Machine, SnapshotId)) -> BTreeMap<PathBuf, Vec<u8>> {
    let (machine, id) = make();
    assert_eq!(
        machine.btrfs().rollback(&id).unwrap(),
        RollbackOutcome::NeedsReboot
    );
    machine.reboot().unwrap();
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    outcome(&machine)
}

fn changing_calls(make: fn() -> (Machine, SnapshotId)) -> Vec<String> {
    let (machine, id) = make();
    let before = machine.host().transcript().len();
    machine.btrfs().rollback(&id).unwrap();
    machine.host().transcript()[before..].to_vec()
}

fn reboot_flag(machine: &Machine) -> bool {
    machine.host().tree().exists(&machine.paths().reboot_flag())
}

fn assert_nothing_left(machine: &Machine, context: &str) {
    assert!(
        !machine.subvolumes().contains(&NEXT.to_owned()),
        "{context}: {:?}",
        machine.subvolumes()
    );
    assert_eq!(machine.images(), ["rachios.efi"], "{context}");
    assert_eq!(machine.mounts(), Vec::<PathBuf>::new(), "{context}");
}

fn identities(machine: &Machine) -> Vec<u64> {
    let names = machine.subvolumes();
    names
        .iter()
        .filter_map(|name| machine.identity(name))
        .collect()
}

fn refusal_reason(error: &rachi_agent::AgentError) -> String {
    assert_eq!(error.id(), "rollback.refused", "{error:?}");
    assert_eq!(error.code().as_u8(), 1);
    error.details()["reason"].as_str().unwrap().to_owned()
}

/// A machine that loses power at its `cut_at`-th changing call: that call
/// and everything after it fails, reading included.
struct CutHost {
    inner: FakeHost,
    cut_at: usize,
    calls: Rc<Cell<usize>>,
    /// Only the one call fails and the machine goes on: a tool that failed,
    /// not a power cut.
    goes_on: bool,
}

impl CutHost {
    fn changing<Done>(
        &mut self,
        act: impl FnOnce(&mut FakeHost) -> rachi_host::Result<Done>,
    ) -> rachi_host::Result<Done> {
        let call = self.calls.get();
        if call == self.cut_at && self.goes_on {
            self.calls.set(call + 1);
            return Err(HostError::new("one call", "injected failure"));
        }
        if call >= self.cut_at && !self.goes_on {
            self.calls.set(usize::MAX);
            return Err(HostError::new("any call", "the power is cut"));
        }
        self.calls.set(call + 1);
        act(&mut self.inner)
    }

    fn reading<Done>(
        &mut self,
        act: impl FnOnce(&mut FakeHost) -> rachi_host::Result<Done>,
    ) -> rachi_host::Result<Done> {
        if self.calls.get() == usize::MAX && !self.goes_on {
            return Err(HostError::new("any call", "the power is cut"));
        }
        act(&mut self.inner)
    }
}

impl Host for CutHost {
    fn run(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> rachi_host::Result<Output> {
        self.changing(|host| host.run(argv, stdin))
    }

    fn query(&mut self, argv: &[&str]) -> rachi_host::Result<Output> {
        self.reading(|host| host.query(argv))
    }

    fn read(&mut self, path: &Path) -> rachi_host::Result<Option<Vec<u8>>> {
        self.reading(|host| host.read(path))
    }

    fn exists(&mut self, path: &Path) -> rachi_host::Result<bool> {
        self.reading(|host| host.exists(path))
    }

    fn list(&mut self, path: &Path) -> rachi_host::Result<Option<Vec<String>>> {
        self.reading(|host| host.list(path))
    }

    fn lock(&mut self, path: &Path) -> rachi_host::Result<Option<rachi_host::FileLock>> {
        self.reading(|host| host.lock(path))
    }

    fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> rachi_host::Result<()> {
        self.changing(|host| host.write_atomic(path, content, mode))
    }

    fn create_dir(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.changing(|host| host.create_dir(path))
    }

    fn remove(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.changing(|host| host.remove(path))
    }

    fn rename(&mut self, from: &Path, to: &Path) -> rachi_host::Result<()> {
        self.changing(|host| host.rename(from, to))
    }

    fn exchange(&mut self, first: &Path, second: &Path) -> rachi_host::Result<()> {
        self.changing(|host| host.exchange(first, second))
    }

    fn sync(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.changing(|host| host.sync(path))
    }

    fn effective_uid(&self) -> u32 {
        self.inner.effective_uid()
    }

    fn boot_id(&mut self) -> rachi_host::Result<String> {
        self.reading(|host| host.boot_id())
    }
}

fn clock() -> Timestamp {
    Timestamp::from_unix(1_796_880_571)
}

fn interrupted_rollback(
    machine: &Machine,
    id: &SnapshotId,
    cut_at: usize,
    goes_on: bool,
) -> rachi_agent::AgentError {
    let host = CutHost {
        inner: machine.host(),
        cut_at,
        calls: Rc::new(Cell::new(0)),
        goes_on,
    };
    let fs = Btrfs::new(host, machine.paths()).with_clock(clock);
    fs.rollback(id)
        .expect_err("an interrupted rollback does not report success")
}

fn cut_rollback(machine: &Machine, id: &SnapshotId, cut_at: usize) {
    interrupted_rollback(machine, id, cut_at, false);
}

#[test]
fn a_clean_rollback_makes_its_changes_in_this_order() {
    let calls = changing_calls(scenario);
    insta::assert_snapshot!(calls.join("\n"));
}

#[test]
fn a_clean_rollback_leaves_the_snapshot_as_the_root_and_the_old_root_as_a_backup() {
    let (machine, id) = scenario();
    let old_root = machine.identity("@").unwrap();
    let old_image = machine.host().file(machine.image()).unwrap();
    assert_eq!(
        machine.btrfs().rollback(&id).unwrap(),
        RollbackOutcome::NeedsReboot
    );
    let record = machine.rollback_record_of("@").unwrap();
    assert_eq!(record.snapshot, id);
    assert_eq!(record.previous, None);
    assert_eq!(record.modules_copy, None);
    assert_eq!(machine.subvolumes(), ["@", record.backup.as_str()]);
    assert!(record.backup.starts_with("@backup-20261210T052931Z-"));
    assert_eq!(machine.identity(&record.backup), Some(old_root));
    assert_nothing_left(&machine, "after the rollback");
    assert!(reboot_flag(&machine));
    assert_eq!(
        machine.read(Path::new(MODIFIED)).as_deref(),
        Some(&b"state B"[..]),
        "the running system is the old root until the restart"
    );
    assert_eq!(machine.host().file(machine.image()).unwrap(), old_image);

    machine.reboot().unwrap();
    assert_eq!(
        machine.read(Path::new(MODIFIED)).as_deref(),
        Some(&b"state A"[..])
    );
    assert_eq!(machine.read(Path::new(CREATED)), None);
    assert_eq!(
        machine.read(Path::new(DELETED)).as_deref(),
        Some(&b"to be deleted"[..])
    );
    assert_eq!(
        machine.read(Path::new(OPEN_TRANSACTION)),
        None,
        "the transaction that was open in the snapshot is not open in the new root"
    );
    let backup = machine.subvolume(&record.backup);
    assert_eq!(
        machine
            .host()
            .file(backup.join("etc/t2-created"))
            .as_deref(),
        Some(&b"new"[..])
    );
    assert!(!reboot_flag(&machine));
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    assert_eq!(machine.btrfs().last_rollback().unwrap().unwrap(), record);
}

#[test]
fn a_second_rollback_records_the_one_before_it() {
    let (machine, id) = second_scenario();
    let first = machine.btrfs().last_rollback().unwrap().unwrap();
    machine.btrfs().rollback(&id).unwrap();
    let second = machine.rollback_record_of("@").unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.previous.as_deref(), Some(first.id.as_str()));
    assert_ne!(second.backup, first.backup);
    assert_eq!(machine.subvolumes().len(), 3);
    machine.reboot().unwrap();
}

fn power_is_cut_at_every_changing_call(make: fn() -> (Machine, SnapshotId)) {
    let calls = changing_calls(make);
    let clean = clean_outcome(make);
    let exchange = calls
        .iter()
        .position(|line| line.starts_with("exchange:"))
        .expect("a rollback exchanges two names");
    for (cut_at, line) in calls.iter().enumerate() {
        let context = format!("cut before call {cut_at} `{line}`");
        let (machine, id) = make();
        let kept = identities(&machine);
        let before = outcome(&machine);
        cut_rollback(&machine, &id, cut_at);

        machine
            .reboot()
            .unwrap_or_else(|reason| panic!("{context}: the machine starts: {reason}"));
        let quiet = machine.host().transcript().len();
        assert_eq!(
            machine.btrfs().unsettled().unwrap(),
            machine.subvolumes().contains(&NEXT.to_owned()),
            "{context}: a rollback half done is told"
        );
        assert_eq!(machine.host().transcript().len(), quiet, "{context}");
        let settled = machine
            .btrfs()
            .settle()
            .unwrap_or_else(|error| panic!("{context}: settling works: {error:?}"));
        assert!(!machine.btrfs().unsettled().unwrap(), "{context}");
        for identity in &kept {
            assert!(
                identities(&machine).contains(identity),
                "{context}: a subvolume that was there before is gone"
            );
        }
        assert_nothing_left(&machine, &context);
        if cut_at <= exchange {
            assert_eq!(outcome(&machine), before, "{context}: the old system whole");
            assert!(
                matches!(settled, Settled::Nothing | Settled::Discarded),
                "{context}: {settled:?}"
            );
        } else {
            assert_eq!(
                machine.read(Path::new(CREATED)),
                None,
                "{context}: the new root"
            );
        }
        assert_eq!(
            machine.btrfs().settle().unwrap(),
            Settled::Nothing,
            "{context}: settling twice"
        );

        if reboot_flag(&machine) {
            machine.reboot().unwrap();
        }
        machine
            .btrfs()
            .rollback(&id)
            .unwrap_or_else(|error| panic!("{context}: the rollback works again: {error:?}"));
        machine.reboot().unwrap();
        assert_eq!(
            machine.btrfs().settle().unwrap(),
            Settled::Nothing,
            "{context}"
        );
        assert_eq!(outcome(&machine), clean, "{context}: as a clean rollback");
        assert_nothing_left(&machine, &context);
        for identity in &kept {
            assert!(identities(&machine).contains(identity), "{context}");
        }
    }
}

#[test]
fn a_power_cut_at_any_changing_call_leaves_a_machine_that_starts_and_settles() {
    power_is_cut_at_every_changing_call(scenario);
}

#[test]
fn a_power_cut_is_survived_on_a_root_that_was_rolled_back_before() {
    power_is_cut_at_every_changing_call(second_scenario);
}

#[test]
fn a_power_cut_is_survived_when_the_kernel_changes_and_with_secure_boot() {
    power_is_cut_at_every_changing_call(kernel_scenario);
    power_is_cut_at_every_changing_call(secure_scenario);
}

fn one_call_fails_at_a_time(make: fn() -> (Machine, SnapshotId)) {
    let calls = changing_calls(make);
    let clean = clean_outcome(make);
    let exchange = calls
        .iter()
        .position(|line| line.starts_with("exchange:"))
        .unwrap();
    for (failed_at, line) in calls.iter().enumerate() {
        let context = format!("failure of call {failed_at} `{line}`");
        let (machine, id) = make();
        let kept = identities(&machine);
        let before = outcome(&machine);
        let error = interrupted_rollback(&machine, &id, failed_at, true);

        if failed_at <= exchange {
            assert_eq!(error.id(), "internal.error", "{context}");
            assert_nothing_left(&machine, &context);
            assert_eq!(identities(&machine), kept, "{context}");
            assert!(!reboot_flag(&machine), "{context}");
            assert_eq!(outcome(&machine), before, "{context}: nothing changed");
            assert_eq!(
                machine.btrfs().settle().unwrap(),
                Settled::Nothing,
                "{context}"
            );
            machine
                .btrfs()
                .rollback(&id)
                .unwrap_or_else(|error| panic!("{context}: the rollback works again: {error:?}"));
        } else {
            assert_eq!(error.id(), "rollback.interrupted", "{context}");
            let settled = machine.btrfs().settle().unwrap();
            assert_ne!(settled, Settled::Discarded, "{context}");
            assert!(reboot_flag(&machine), "{context}: a restart is asked for");
            assert_nothing_left(&machine, &context);
            let again = machine.btrfs().rollback(&id).unwrap_err();
            assert_eq!(refusal_reason(&again), "reboot_pending", "{context}");
        }
        machine.reboot().unwrap();
        assert_eq!(
            machine.btrfs().settle().unwrap(),
            Settled::Nothing,
            "{context}"
        );
        assert_eq!(outcome(&machine), clean, "{context}: as a clean rollback");
        assert_nothing_left(&machine, &context);
    }
}

#[test]
fn a_failed_call_before_the_exchange_leaves_nothing_and_after_it_is_finished_by_settle() {
    one_call_fails_at_a_time(scenario);
    one_call_fails_at_a_time(secure_scenario);
    one_call_fails_at_a_time(kernel_scenario);
}

#[test]
fn the_running_kernels_modules_go_along_and_leave_after_the_new_image_runs() {
    let (machine, id) = kernel_scenario();
    let copied = "usr/lib/modules/7.3.8-arch1-1";
    let calls = changing_calls(kernel_scenario);
    assert!(
        calls
            .iter()
            .any(|line| line.starts_with("run: cp -a --reflink=always")),
        "{calls:#?}"
    );
    let after_exchange = calls
        .iter()
        .position(|line| line.starts_with("exchange:"))
        .unwrap()
        + 2;
    cut_rollback(&machine, &id, after_exchange);

    machine
        .reboot()
        .expect("the old image finds its modules in the new root");
    assert_eq!(machine.running_kernel(), "7.3.8-arch1-1");
    let record = machine.btrfs().last_rollback().unwrap().unwrap();
    assert_eq!(record.modules_copy.as_deref(), Some(copied));
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Finished);
    assert!(
        machine
            .host()
            .tree()
            .exists(&machine.paths().root().join(copied)),
        "the modules of the kernel that runs stay"
    );
    assert!(!reboot_flag(&machine), "the new root is the one that runs");

    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), "7.3.7-arch1-1");
    let other = machine.paths().root().join("usr/lib/modules/unrelated");
    machine.host().tree_mut(|tree| tree.put_dir(&other));
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    let tree = machine.host().tree();
    assert!(!tree.exists(&machine.paths().root().join(copied)));
    assert!(
        tree.exists(&other),
        "only the recorded directory is removed"
    );
    assert!(tree.exists(&machine.paths().root().join("usr/lib/modules/7.3.7-arch1-1")));
    let record = machine.btrfs().last_rollback().unwrap().unwrap();
    assert_eq!(record.modules_copy, None);
    let quiet = machine.host().transcript().len();
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    assert_eq!(machine.host().transcript().len(), quiet);
}

#[test]
fn a_record_that_names_anything_but_a_modules_directory_removes_nothing() {
    let (machine, id) = kernel_scenario();
    machine.btrfs().rollback(&id).unwrap();
    machine.reboot().unwrap();
    let record_file = machine.paths().rollback_record();
    let text = String::from_utf8(machine.host().file(&record_file).unwrap()).unwrap();
    for hostile in [
        "usr/lib/modules/../../../etc",
        "etc",
        "usr/lib/modules",
        "/usr/lib/modules/x",
    ] {
        let forged = text.replace("usr/lib/modules/7.3.8-arch1-1", hostile);
        assert_ne!(forged, text);
        machine
            .host()
            .tree_mut(|tree| tree.put_file(&record_file, forged, 0o600));
        let before = machine.host().transcript().len();
        machine.btrfs().settle().unwrap();
        let calls = machine.host().transcript()[before..].to_vec();
        assert!(
            !calls.iter().any(|line| line.starts_with("run: rm")),
            "{hostile}: {calls:?}"
        );
    }
}

#[test]
fn with_secure_boot_the_new_image_carries_the_machines_signature() {
    let (machine, id) = secure_scenario();
    machine.btrfs().rollback(&id).unwrap();
    assert!(machine.firmware_accepts(&machine.image()));
    assert!(
        !machine
            .host()
            .transcript()
            .iter()
            .any(|line| line.contains("sbctl")),
        "the hook of the signing tool signed while the image was built"
    );
    machine.reboot().unwrap();
}

#[test]
fn an_image_the_build_left_unsigned_is_signed_before_the_exchange() {
    let (machine, id) = secure_scenario();
    machine.set_signing_hook(false);
    machine.btrfs().rollback(&id).unwrap();
    let calls = machine.host().transcript();
    let signed = calls
        .iter()
        .position(|line| {
            line.starts_with("run: sbctl sign /sysroot/efi/EFI/Linux/rachios.efi.rollback-")
        })
        .expect("the signing tool is asked");
    let exchanged = calls
        .iter()
        .position(|line| line.starts_with("exchange:"))
        .unwrap();
    assert!(signed < exchanged);
    assert!(machine.firmware_accepts(&machine.image()));
    machine.reboot().unwrap();
}

fn assert_refused_without_a_trace(machine: &Machine, id: &SnapshotId, reason: &str) {
    let before = outcome(machine);
    let kept = identities(machine);
    let from = machine.host().transcript().len();
    let error = machine.btrfs().rollback(id).unwrap_err();
    assert_eq!(refusal_reason(&error), reason, "{}", error.message());
    assert_nothing_left(machine, reason);
    assert_eq!(identities(machine), kept, "{reason}");
    assert_eq!(outcome(machine), before, "{reason}");
    assert!(!reboot_flag(machine), "{reason}");
    let calls = machine.host().transcript()[from..].to_vec();
    assert!(
        !calls.iter().any(|line| line.starts_with("exchange:")),
        "{calls:?}"
    );
    machine.reboot().expect("the machine starts as before");
    assert_eq!(outcome(machine), before, "{reason}: after a restart");
}

#[test]
fn an_image_that_cannot_be_signed_stops_the_rollback_before_the_exchange() {
    let (machine, id) = secure_scenario();
    machine.set_signing_hook(false);
    machine.set_signing_works(false);
    assert_refused_without_a_trace(&machine, &id, "secure_boot");
}

#[test]
fn a_snapshot_without_the_machines_keys_is_refused_before_anything_is_copied() {
    let machine = Machine::installed();
    let (machine, before_the_keys) = scenario_on(machine);
    machine.set_up_secure_boot(KEY_ONE);
    let from = machine.host().transcript().len();
    assert_refused_without_a_trace(&machine, &before_the_keys, "secure_boot");
    let calls = machine.host().transcript()[from..].to_vec();
    assert!(
        !calls
            .iter()
            .any(|line| line.contains("btrfs subvolume snapshot")),
        "{calls:?}"
    );

    let (machine, with_other_keys) = secure_scenario();
    machine.set_up_secure_boot(KEY_TWO);
    assert_refused_without_a_trace(&machine, &with_other_keys, "secure_boot");
}

#[test]
fn a_signed_image_without_keys_to_sign_the_next_one_is_refused() {
    let (machine, id) = secure_scenario();
    machine.remove(Path::new("/var/lib/sbctl/keys/db/db.pem"));
    assert_refused_without_a_trace(&machine, &id, "secure_boot");
}

#[test]
fn a_snapshot_with_other_measurement_keys_is_refused() {
    let machine = Machine::installed();
    let public = Path::new("/etc/systemd/tpm2-pcr-public-key.pem");
    machine.write(public, b"public key one");
    let (machine, id) = scenario_on(machine);
    machine.write(public, b"public key two");
    assert_refused_without_a_trace(&machine, &id, "measurement_keys");
}

#[test]
fn a_rollback_is_refused_before_any_change_when_it_cannot_work() {
    let (machine, id) = scenario();
    machine.host().set_effective_uid(1000);
    let error = machine.btrfs().rollback(&id).unwrap_err();
    assert_eq!((error.id(), error.code().as_u8()), ("auth.required", 3));
    assert_eq!(machine.btrfs().settle().unwrap_err().id(), "auth.required");
    machine.host().set_effective_uid(0);

    let home = "home/2".parse::<SnapshotId>().unwrap();
    assert_eq!(
        machine.btrfs().rollback(&home).unwrap_err().id(),
        "input.invalid"
    );
    let absent = "root/999".parse::<SnapshotId>().unwrap();
    assert_eq!(
        machine.btrfs().rollback(&absent).unwrap_err().id(),
        "snapshot.unknown"
    );
    assert!(
        machine
            .host()
            .transcript()
            .iter()
            .all(|line| line.starts_with("run: snapper"))
    );

    machine.set_boot_free(100);
    assert_refused_without_a_trace(&machine, &id, "boot_space");
    machine.set_boot_free(1 << 30);

    let snapboot = machine.paths().snapboot_flag();
    machine
        .host()
        .tree_mut(|tree| tree.put_file(&snapboot, "", 0o644));
    let error = machine.btrfs().rollback(&id).unwrap_err();
    assert_eq!(refusal_reason(&error), "snapshot_boot");
    machine.host().tree_mut(|tree| tree.remove(&snapboot));

    machine.btrfs().rollback(&id).unwrap();
    let error = machine.btrfs().rollback(&id).unwrap_err();
    assert_eq!(refusal_reason(&error), "reboot_pending");
}

#[test]
fn settle_renames_a_copy_without_a_mark_and_never_deletes_it() {
    let (machine, _) = scenario();
    let stray = machine.subvolume(NEXT);
    machine
        .host()
        .tree_mut(|tree| tree.put_file(stray.join("etc/precious"), "data", 0o644));
    machine.nest_subvolume(&stray);
    let identity = machine.identity(NEXT).unwrap();

    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Discarded);
    let names = machine.subvolumes();
    let kept = names
        .iter()
        .find(|name| name.starts_with("@backup-unknown-"))
        .unwrap_or_else(|| panic!("{names:?}"));
    assert_eq!(machine.identity(kept), Some(identity));
    assert_eq!(
        machine
            .host()
            .file(machine.subvolume(kept).join("etc/precious"))
            .as_deref(),
        Some(&b"data"[..])
    );
    assert!(
        !machine
            .host()
            .transcript()
            .iter()
            .any(|line| line.contains("subvolume delete"))
    );
    assert_nothing_left(&machine, "after settling");
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
}

#[test]
fn settle_deletes_a_marked_copy_with_the_subvolumes_inside_it() {
    let (machine, id) = scenario();
    let calls = changing_calls(scenario);
    let build = calls
        .iter()
        .position(|line| line.contains("mkinitcpio"))
        .unwrap();
    cut_rollback(&machine, &id, build + 1);
    machine.reboot().unwrap();
    assert!(machine.images().len() == 2, "{:?}", machine.images());
    machine.nest_subvolume(&machine.subvolume(NEXT).join("var/lib/machines"));

    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Discarded);
    assert_nothing_left(&machine, "after settling");
    assert_eq!(machine.subvolumes(), ["@"]);
    assert!(
        machine
            .host()
            .transcript()
            .iter()
            .any(|line| line.contains("btrfs subvolume delete --recursive")),
    );
}

#[test]
fn settle_never_deletes_the_root_that_runs_whatever_its_name_and_marks() {
    let (machine, id) = second_scenario();
    let running = machine.identity("@").unwrap();
    let record = machine
        .host()
        .file(machine.paths().rollback_record())
        .unwrap();
    let copy = machine.subvolume("@copy");
    let host = machine.host();
    host.tree_mut(|tree| tree.put_file(copy.join("etc/os-release"), "", 0o644));
    machine.nest_subvolume(&copy);
    let top = machine.paths().top_level_mount();
    let mut direct = machine.host();
    direct.exchange(&top.join("@"), &copy).unwrap();
    direct.rename(&copy, &top.join(NEXT)).unwrap();
    let forged = String::from_utf8(record)
        .unwrap()
        .replace("\"previous\":null", "\"previous\":\"none\"");
    host.tree_mut(|tree| {
        tree.put_file(
            top.join(NEXT).join("var/lib/rachi/rollback.json"),
            forged,
            0o600,
        )
    });
    assert_eq!(machine.identity(NEXT), Some(running));

    let settled = machine.btrfs().settle();
    assert!(identities(&machine).contains(&running), "{settled:?}");
    assert!(
        !machine
            .host()
            .transcript()
            .iter()
            .any(|line| line.contains("subvolume delete")),
        "{settled:?}"
    );
    let _ = id;
}

#[test]
fn a_rollback_half_done_is_told_without_changing_anything() {
    let (machine, id) = scenario();
    assert!(!machine.btrfs().unsettled().unwrap());
    let calls = changing_calls(scenario);
    let exchange = calls
        .iter()
        .position(|line| line.starts_with("exchange:"))
        .unwrap();

    interrupted_rollback(&machine, &id, exchange + 2, true);
    assert_eq!(machine.subvolumes(), ["@", NEXT]);
    let quiet = machine.host().transcript().len();
    assert!(machine.btrfs().unsettled().unwrap());
    machine.host().set_effective_uid(1000);
    assert!(
        machine.btrfs().unsettled().unwrap(),
        "the running root under the side name is seen without root"
    );
    machine.host().set_effective_uid(0);
    assert_eq!(machine.host().transcript().len(), quiet);

    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Finished);
    assert!(!machine.btrfs().unsettled().unwrap());
    machine.reboot().unwrap();
    assert!(!machine.btrfs().unsettled().unwrap());
}
