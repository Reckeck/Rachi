//! The rollback of the root on the model of a machine that BIOS firmware
//! starts: the boot loader is told about a kernel and an initramfs in its
//! configuration, and the rollback switches that configuration over.
//!
//! The invariant of every test: at any moment the machine starts, which on
//! the model means that the main configuration, or the spare one when the
//! main one is gone, names a kernel and an initramfs that are there, whole
//! and built for each other, and the root that starts holds the modules of
//! that kernel (`Machine::reboot`).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rachi_boot::BootScheme;
use rachi_host::{FakeHost, Host, HostError, Output};
use rachi_snap::btrfs::Btrfs;
use rachi_snap::btrfs::boot::kernel_naming;
use rachi_snap::btrfs::model::{Machine, checksum};
use rachi_snap::{
    ConfigId, Meta, RollbackOutcome, Settled, SnapKind, SnapshotFs, SnapshotId, Timestamp,
};

const FIRST_KERNEL: &str = "7.3.7-arch1-1";
const SECOND_KERNEL: &str = "7.3.8-arch1-1";
const MODIFIED: &str = "/etc/t2-modified";
const CREATED: &str = "/etc/t2-created";
const NEXT: &str = "@.next";
const PRESET: &str = "/etc/mkinitcpio.d/linux.preset";
const MAIN_CONFIG: &str = "limine/limine.conf";
const SPARE_CONFIG: &str = "limine.conf";
const USUAL_FILES: [&str; 4] = [
    "initramfs-linux.img",
    SPARE_CONFIG,
    MAIN_CONFIG,
    "vmlinuz-linux",
];
const SIGNING_CERTIFICATE: &str = "/var/lib/sbctl/keys/db/db.pem";
const MEASUREMENT_KEY: &str = "/etc/systemd/tpm2-pcr-public-key.pem";
const KEY: &str = "-----BEGIN CERTIFICATE-----\nbWFjaGluZS1rZXktb25l\n-----END CERTIFICATE-----\n";

fn take(machine: &Machine) -> SnapshotId {
    machine
        .btrfs()
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap()
}

/// State A is kept in a snapshot, then the root moves on to state B.
fn scenario_on(machine: Machine) -> (Machine, SnapshotId) {
    machine.write(Path::new(MODIFIED), b"state A");
    let id = take(&machine);
    machine.write(Path::new(CREATED), b"new");
    machine.write(Path::new(MODIFIED), b"state B");
    (machine, id)
}

fn scenario() -> (Machine, SnapshotId) {
    scenario_on(Machine::installed_on(BootScheme::Bios))
}

/// The same on a root that was itself rolled back to once.
fn second_scenario() -> (Machine, SnapshotId) {
    let (machine, first) = scenario();
    machine.btrfs().rollback(&first).unwrap();
    machine.reboot().unwrap();
    scenario_on(machine)
}

/// The snapshot holds an older kernel than the one that runs and lies on
/// the boot partition.
fn kernel_scenario() -> (Machine, SnapshotId) {
    let (machine, id) = scenario();
    machine.update_kernel(SECOND_KERNEL);
    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), SECOND_KERNEL);
    (machine, id)
}

/// The kernel package was updated after the snapshot and the system was
/// not restarted: the kernel that runs is the snapshot's, the boot
/// partition and the modules of the root are of the new one.
fn updated_scenario() -> (Machine, SnapshotId) {
    let (machine, id) = scenario();
    machine.update_kernel(SECOND_KERNEL);
    assert_eq!(machine.running_kernel(), FIRST_KERNEL);
    assert_eq!(machine.started_kernel().as_deref(), Ok(SECOND_KERNEL));
    (machine, id)
}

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

fn boot_file(machine: &Machine, name: &str) -> Option<Vec<u8>> {
    machine.host().file(machine.boot_partition().join(name))
}

fn reboot_flag(machine: &Machine) -> bool {
    machine.host().tree().exists(&machine.paths().reboot_flag())
}

/// No side subvolume, no mount, and on the boot partition the four files
/// of an installation with both configurations as the installer wrote them.
fn assert_nothing_left(machine: &Machine, installed_config: &[u8], context: &str) {
    assert!(
        !machine.subvolumes().contains(&NEXT.to_owned()),
        "{context}: {:?}",
        machine.subvolumes()
    );
    assert_eq!(machine.boot_files(), USUAL_FILES, "{context}");
    for config in [MAIN_CONFIG, SPARE_CONFIG] {
        assert_eq!(
            boot_file(machine, config).as_deref(),
            Some(installed_config),
            "{context}: {config}"
        );
    }
    assert_eq!(machine.mounts(), Vec::<PathBuf>::new(), "{context}");
}

fn starts(machine: &Machine, context: &str) {
    machine
        .reboot()
        .unwrap_or_else(|reason| panic!("{context}: the machine starts: {reason}"));
}

/// A machine that loses power at its `cut_at`-th changing call: that call
/// and everything after it fails, reading included.
struct CutHost {
    inner: FakeHost,
    cut_at: usize,
    calls: Rc<Cell<usize>>,
}

impl CutHost {
    fn changing<Done>(
        &mut self,
        act: impl FnOnce(&mut FakeHost) -> rachi_host::Result<Done>,
    ) -> rachi_host::Result<Done> {
        let call = self.calls.get();
        if call >= self.cut_at {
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
        if self.calls.get() == usize::MAX {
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

/// The implementation on a machine that loses power at its `cut_at`-th
/// changing call from now.
fn cut(machine: &Machine, cut_at: usize) -> Btrfs<CutHost> {
    let host = CutHost {
        inner: machine.host(),
        cut_at,
        calls: Rc::new(Cell::new(0)),
    };
    Btrfs::new(host, machine.paths()).with_clock(clock)
}

fn changing_calls(make: fn() -> (Machine, SnapshotId)) -> Vec<String> {
    let (machine, id) = make();
    let before = machine.host().transcript().len();
    machine.btrfs().rollback(&id).unwrap();
    machine.host().transcript()[before..].to_vec()
}

fn position(calls: &[String], start: &str) -> usize {
    calls
        .iter()
        .position(|line| line.starts_with(start))
        .unwrap_or_else(|| panic!("no call `{start}` in {calls:#?}"))
}

#[test]
fn a_clean_rollback_makes_its_changes_in_this_order() {
    let (machine, id) = kernel_scenario();
    let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
    let before = machine.host().transcript().len();
    assert_eq!(
        machine.btrfs().rollback(&id).unwrap(),
        RollbackOutcome::NeedsReboot
    );
    insta::assert_snapshot!(machine.host().transcript()[before..].join("\n"));

    assert_eq!(machine.started_kernel().as_deref(), Ok(FIRST_KERNEL));
    assert_nothing_left(&machine, &installed_config, "before the restart");
    let record = machine.rollback_record_of("@").unwrap();
    assert_eq!(record.scheme, BootScheme::Bios);
    assert_eq!(record.image, "/boot/vmlinuz-linux");
    assert_eq!(
        record.modules_copy.as_deref(),
        Some("usr/lib/modules/7.3.8-arch1-1")
    );
    assert!(reboot_flag(&machine));

    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), FIRST_KERNEL);
    assert_eq!(
        machine.read(Path::new(MODIFIED)).as_deref(),
        Some(&b"state A"[..])
    );
    assert_eq!(machine.read(Path::new(CREATED)), None);
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    assert_eq!(
        machine.read(Path::new("/usr/lib/modules/7.3.8-arch1-1/modules.dep")),
        None,
        "the modules carried over for one start are gone once another kernel runs"
    );
    assert_eq!(machine.btrfs().litter().unwrap(), Vec::<PathBuf>::new());
    assert_nothing_left(&machine, &installed_config, "after the restart");
}

fn power_is_cut_at_every_changing_call(make: fn() -> (Machine, SnapshotId)) {
    let calls = changing_calls(make);
    let exchange = position(&calls, "exchange:");
    let clean = {
        let (machine, id) = make();
        machine.btrfs().rollback(&id).unwrap();
        machine.reboot().unwrap();
        machine.btrfs().settle().unwrap();
        outcome(&machine)
    };
    for (cut_at, line) in calls.iter().enumerate() {
        let context = format!("cut before call {cut_at} `{line}`");
        let (machine, id) = make();
        let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
        let before = outcome(&machine);
        cut(&machine, cut_at)
            .rollback(&id)
            .expect_err("an interrupted rollback does not report success");

        starts(&machine, &context);
        let settled = machine
            .btrfs()
            .settle()
            .unwrap_or_else(|error| panic!("{context}: settling works: {error:?}"));
        assert!(!machine.btrfs().unsettled().unwrap(), "{context}");
        assert_nothing_left(&machine, &installed_config, &context);
        assert_eq!(
            machine.btrfs().litter().unwrap(),
            Vec::<PathBuf>::new(),
            "{context}"
        );
        if cut_at <= exchange {
            assert_eq!(outcome(&machine), before, "{context}: the old system whole");
            assert!(
                matches!(settled, Settled::Nothing | Settled::Discarded),
                "{context}: {settled:?}"
            );
        } else {
            assert_eq!(machine.read(Path::new(CREATED)), None, "{context}");
            assert_eq!(
                machine.started_kernel().as_deref(),
                Ok(FIRST_KERNEL),
                "{context}: the kernel of the snapshot is the one started next"
            );
        }
        assert_eq!(
            machine.btrfs().settle().unwrap(),
            Settled::Nothing,
            "{context}: settling twice"
        );
        starts(&machine, &context);

        machine
            .btrfs()
            .rollback(&id)
            .unwrap_or_else(|error| panic!("{context}: the rollback works again: {error:?}"));
        starts(&machine, &context);
        assert_eq!(
            machine.btrfs().settle().unwrap(),
            Settled::Nothing,
            "{context}"
        );
        assert_eq!(outcome(&machine), clean, "{context}: as a clean rollback");
        assert_nothing_left(&machine, &installed_config, &context);
    }
}

#[test]
fn a_power_cut_at_any_changing_call_leaves_a_machine_that_starts_and_settles() {
    power_is_cut_at_every_changing_call(scenario);
}

#[test]
fn a_power_cut_is_survived_when_the_snapshot_holds_another_kernel() {
    power_is_cut_at_every_changing_call(kernel_scenario);
}

#[test]
fn a_power_cut_is_survived_when_the_kernel_was_updated_and_not_started_yet() {
    power_is_cut_at_every_changing_call(updated_scenario);
}

#[test]
fn a_power_cut_is_survived_on_a_root_that_was_rolled_back_before() {
    power_is_cut_at_every_changing_call(second_scenario);
}

#[test]
fn a_second_power_cut_while_the_first_is_settled_is_survived_too() {
    let calls = changing_calls(kernel_scenario);
    let exchange = position(&calls, "exchange:");
    let mut cuts_while_settling = 0;
    for (first, line) in calls.iter().enumerate() {
        for second in 0.. {
            let context = format!("cut at {first} `{line}`, then at {second}");
            let (machine, id) = kernel_scenario();
            let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
            cut(&machine, first).rollback(&id).unwrap_err();
            starts(&machine, &context);
            let whole = cut(&machine, second).settle().is_ok();
            cuts_while_settling += usize::from(!whole);
            starts(&machine, &context);
            machine
                .btrfs()
                .settle()
                .unwrap_or_else(|error| panic!("{context}: settling works: {error:?}"));
            assert_nothing_left(&machine, &installed_config, &context);
            let expected = if first <= exchange {
                SECOND_KERNEL
            } else {
                FIRST_KERNEL
            };
            assert_eq!(
                machine.started_kernel().as_deref(),
                Ok(expected),
                "{context}"
            );
            starts(&machine, &context);
            assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
            if whole {
                break;
            }
        }
    }
    assert!(
        cuts_while_settling > 3 * calls.len(),
        "{cuts_while_settling}"
    );
}

/// The main configuration is lost the way a damaged directory of the boot
/// partition loses it; the boot loader then reads the spare one.
fn lose_main_config(machine: &Machine) {
    let main = machine.boot_partition().join(MAIN_CONFIG);
    machine.host().tree_mut(|tree| tree.remove(&main));
}

#[test]
fn a_main_configuration_lost_at_any_cut_is_written_again() {
    let calls = changing_calls(kernel_scenario);
    let exchange = position(&calls, "exchange:");
    let side_kernel = position(&calls, "write: /sysroot/boot/vmlinuz-linux.rollback-");
    let finish = position(&calls, "write: /sysroot/boot/vmlinuz-linux mode");
    for cut_at in (side_kernel..=finish).chain([calls.len() - 1]) {
        let context = format!("cut before call {cut_at} `{}`", calls[cut_at]);
        let (machine, id) = kernel_scenario();
        let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
        cut(&machine, cut_at).rollback(&id).unwrap_err();
        lose_main_config(&machine);
        starts(&machine, &context);
        machine
            .btrfs()
            .settle()
            .unwrap_or_else(|error| panic!("{context}: settling works: {error:?}"));
        assert_nothing_left(&machine, &installed_config, &context);
        let expected = if cut_at <= exchange {
            SECOND_KERNEL
        } else {
            FIRST_KERNEL
        };
        assert_eq!(
            machine.started_kernel().as_deref(),
            Ok(expected),
            "{context}"
        );
        starts(&machine, &context);
    }
}

/// The side files of the rollback `id` as `prepare` leaves them, and the
/// main configuration naming them as `commit` leaves it.
fn commit_again(machine: &Machine, id: &str, version: &str) {
    let boot = machine.boot_partition();
    let (kernel, initramfs) = (
        kernel_naming(version),
        format!("initramfs for {version}").into_bytes(),
    );
    let installed = String::from_utf8(boot_file(machine, MAIN_CONFIG).unwrap()).unwrap();
    let committed = installed
        .replace(
            "boot():/vmlinuz-linux\n",
            &format!(
                "boot():/vmlinuz-linux.rollback-{id}#{}\n",
                checksum(&kernel)
            ),
        )
        .replace(
            "boot():/initramfs-linux.img\n",
            &format!(
                "boot():/initramfs-linux.img.rollback-{id}#{}\n",
                checksum(&initramfs)
            ),
        );
    assert_ne!(committed, installed);
    machine.host().tree_mut(|tree| {
        tree.put_file(
            boot.join(format!("vmlinuz-linux.rollback-{id}")),
            kernel,
            0o644,
        );
        tree.put_file(
            boot.join(format!("initramfs-linux.img.rollback-{id}")),
            initramfs,
            0o600,
        );
        tree.put_file(boot.join(MAIN_CONFIG), committed, 0o644);
    });
}

#[test]
fn the_switch_is_finished_even_when_the_replaced_root_already_has_its_backup_name() {
    let (machine, id) = kernel_scenario();
    let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
    machine.btrfs().rollback(&id).unwrap();
    machine.reboot().unwrap();
    let record = machine.btrfs().last_rollback().unwrap().unwrap();
    // The boot partition lost what `finish` wrote: the boot loader starts
    // the side names again, and the usual names hold the replaced kernel.
    let boot = machine.boot_partition();
    machine.host().tree_mut(|tree| {
        let replaced = kernel_naming(SECOND_KERNEL);
        tree.put_file(boot.join("vmlinuz-linux"), replaced, 0o644);
        let replaced = format!("initramfs for {SECOND_KERNEL}");
        tree.put_file(boot.join("initramfs-linux.img"), replaced, 0o600);
    });
    commit_again(&machine, &record.id, FIRST_KERNEL);
    assert_eq!(machine.started_kernel().as_deref(), Ok(FIRST_KERNEL));
    assert_eq!(
        machine.btrfs().litter().unwrap(),
        Vec::<PathBuf>::new(),
        "a file the configuration names is never litter"
    );
    assert_eq!(machine.btrfs().sweep().unwrap(), Vec::<PathBuf>::new());

    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Nothing);
    assert_eq!(machine.boot_files(), USUAL_FILES);
    assert_eq!(
        boot_file(&machine, MAIN_CONFIG).as_deref(),
        Some(&installed_config[..])
    );
    assert_eq!(
        boot_file(&machine, "vmlinuz-linux").as_deref(),
        Some(&kernel_naming(FIRST_KERNEL)[..])
    );
    assert_eq!(machine.started_kernel().as_deref(), Ok(FIRST_KERNEL));
}

fn side_files(machine: &Machine, id: &str) -> Vec<PathBuf> {
    let boot = machine.boot_partition();
    let files = vec![
        boot.join(format!("initramfs-linux.img.rollback-{id}")),
        boot.join(format!("limine/limine.conf.rollback-{id}")),
        boot.join(format!("vmlinuz-linux.rollback-{id}")),
    ];
    machine.host().tree_mut(|tree| {
        for file in &files {
            tree.put_file(file, "left behind", 0o644);
        }
    });
    files
}

#[test]
fn side_files_no_rollback_owns_are_litter_and_only_they_are_swept() {
    let (machine, _) = scenario();
    let expected = side_files(&machine, "6b1a2f3b");
    let boot = machine.boot_partition();
    machine.host().tree_mut(|tree| {
        tree.put_file(boot.join("vmlinuz-linux.rollback-mine"), "kept", 0o644);
        tree.put_file(boot.join("vmlinuz-linux-lts"), "kept", 0o644);
    });
    let fs = machine.btrfs();
    assert_eq!(fs.litter().unwrap(), expected);
    assert_eq!(fs.sweep().unwrap(), expected);
    assert_eq!(fs.litter().unwrap(), Vec::<PathBuf>::new());
    let mut kept = USUAL_FILES.map(str::to_owned).to_vec();
    kept.extend(["vmlinuz-linux-lts", "vmlinuz-linux.rollback-mine"].map(str::to_owned));
    kept.sort();
    assert_eq!(machine.boot_files(), kept);
    machine.reboot().unwrap();
}

#[test]
fn the_side_files_of_a_rollback_half_done_are_not_litter() {
    let calls = changing_calls(scenario);
    let exchange = position(&calls, "exchange:");
    let backup_name = position(&calls, "rename: /sysroot/run/rachi/top-level/@.next");
    for cut_at in [exchange, exchange + 2, backup_name] {
        let (machine, id) = scenario();
        cut(&machine, cut_at).rollback(&id).unwrap_err();
        machine.reboot().unwrap();
        assert!(machine.btrfs().unsettled().unwrap(), "{cut_at}");
        assert_eq!(machine.btrfs().litter().unwrap(), Vec::<PathBuf>::new());
        assert_eq!(machine.btrfs().sweep().unwrap(), Vec::<PathBuf>::new());
        machine.reboot().unwrap();
    }
}

/// The rollback is refused with `reason`, nothing was changed and the
/// machine starts as before.
fn assert_refused(machine: &Machine, id: &SnapshotId, reason: &str) -> String {
    let before = outcome(machine);
    let from = machine.host().transcript().len();
    let error = machine.btrfs().rollback(id).unwrap_err();
    assert_eq!(error.id(), "rollback.refused", "{reason}: {error:?}");
    assert_eq!(error.details()["reason"], reason, "{error:?}");
    assert_eq!(
        machine.host().transcript()[from..],
        Vec::<String>::new(),
        "{reason}"
    );
    assert_eq!(outcome(machine), before, "{reason}");
    machine.reboot().expect("the machine starts as before");
    error.message().to_owned()
}

#[test]
fn a_boot_partition_too_full_for_the_second_pair_and_its_copies_refuses() {
    let (machine, id) = scenario();
    let kernel = boot_file(&machine, "vmlinuz-linux").unwrap().len() as u64;
    let initramfs = boot_file(&machine, "initramfs-linux.img").unwrap().len() as u64;
    let config = boot_file(&machine, MAIN_CONFIG).unwrap().len() as u64;
    let needed = rachi_snap::btrfs::boot::pair_room(kernel, initramfs, config);
    assert!(
        needed > 2 * kernel + initramfs + config,
        "the side pair, the side configuration and a temporary copy: {needed}"
    );
    machine.set_boot_free(needed - 1);
    let message = assert_refused(&machine, &id, "boot_space");
    assert!(message.contains(&needed.to_string()), "{message}");
    machine.set_boot_free(needed);
    machine.btrfs().rollback(&id).unwrap();
    machine.reboot().unwrap();
}

#[test]
fn a_configuration_of_the_boot_loader_the_system_did_not_write_refuses() {
    let (machine, id) = scenario();
    let main = machine.boot_partition().join(MAIN_CONFIG);
    let installed = boot_file(&machine, MAIN_CONFIG).unwrap();
    let mut edited = b"# mine\n".to_vec();
    edited.extend(&installed);
    machine
        .host()
        .tree_mut(|tree| tree.put_file(&main, edited, 0o644));
    let message = assert_refused(&machine, &id, "loader_config");
    assert!(message.contains("more than the system wrote"), "{message}");
}

#[test]
fn a_preset_or_a_snapshot_that_names_no_kernel_to_start_refuses() {
    let (machine, id) = scenario();
    let preset = machine.read(Path::new(PRESET)).unwrap();
    machine.write(Path::new(PRESET), b"PRESETS=('default')\n");
    assert_refused(&machine, &id, "image_unknown");
    machine.write(
        Path::new(PRESET),
        b"PRESETS=('default')\ndefault_image=\"/boot/other.img\"\n",
    );
    assert_refused(&machine, &id, "image_unknown");
    machine.write(Path::new(PRESET), &preset);

    let unified = b"ALL_kver=\"/boot/vmlinuz-linux\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n";
    machine.write(Path::new(PRESET), unified);
    let other_layout = take(&machine);
    machine.write(Path::new(PRESET), &preset);
    assert_refused(&machine, &other_layout, "image_unknown");

    machine.write(
        Path::new("/usr/lib/modules/7.3.9-arch1-1/vmlinuz"),
        &kernel_naming("7.3.9-arch1-1"),
    );
    machine.write(
        Path::new("/usr/lib/modules/7.3.9-arch1-1/pkgbase"),
        b"linux\n",
    );
    let two_kernels = take(&machine);
    let message = assert_refused(&machine, &two_kernels, "image_unknown");
    assert!(message.contains("2 kernels"), "{message}");

    machine.write(
        Path::new("/usr/lib/modules/7.3.9-arch1-1/pkgbase"),
        b"linux-lts\n",
    );
    let another_package = take(&machine);
    machine.btrfs().rollback(&another_package).unwrap();
    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), FIRST_KERNEL);
}

#[test]
fn keys_of_secure_boot_and_of_measurements_decide_nothing_where_the_layout_has_neither() {
    let (machine, id) = scenario();
    machine.write(Path::new(SIGNING_CERTIFICATE), KEY.as_bytes());
    machine.write(
        Path::new(MEASUREMENT_KEY),
        b"a key the snapshot does not hold",
    );
    let from = machine.host().transcript().len();
    machine.btrfs().rollback(&id).unwrap();
    let calls = machine.host().transcript()[from..].join("\n");
    assert!(!calls.contains("sbctl"), "{calls}");
    machine.reboot().unwrap();
}

#[test]
fn modules_carried_over_by_an_earlier_rollback_are_not_taken_for_the_kernel() {
    let (machine, id) = kernel_scenario();
    machine.btrfs().rollback(&id).unwrap();
    machine.reboot().unwrap();
    // Before anything settles: the root still holds the modules, and with
    // them the kernel file, of the kernel it was rolled back from.
    let modules = machine.paths().root().join("usr/lib/modules");
    assert!(
        machine
            .host()
            .tree()
            .exists(&modules.join(SECOND_KERNEL).join("vmlinuz"))
    );
    let with_both = machine
        .host()
        .run(
            &[
                "snapper",
                "--no-dbus",
                "-c",
                "root",
                "create",
                "--print-number",
            ],
            None,
        )
        .unwrap();
    let number = with_both.stdout_text().trim().to_owned();
    let with_both: SnapshotId = format!("root/{number}").parse().unwrap();
    machine.write(Path::new(CREATED), b"new");
    machine.btrfs().rollback(&with_both).unwrap();
    machine.reboot().unwrap();
    assert_eq!(machine.running_kernel(), FIRST_KERNEL);
    assert_eq!(machine.read(Path::new(CREATED)), None);
}

#[test]
fn a_copy_whose_record_has_no_hexadecimal_id_is_kept_and_names_no_file() {
    let calls = changing_calls(scenario);
    let (machine, id) = scenario();
    let installed_config = boot_file(&machine, MAIN_CONFIG).unwrap();
    let before = outcome(&machine);
    cut(&machine, position(&calls, "mkdir:"))
        .rollback(&id)
        .unwrap_err();
    machine.reboot().unwrap();
    let record = machine.subvolume(NEXT).join("var/lib/rachi/rollback.json");
    let written = String::from_utf8(machine.host().file(&record).unwrap()).unwrap();
    let own = machine.rollback_record_of(NEXT).unwrap().id;
    let hostile = written.replace(
        &format!("\"id\":\"{own}\""),
        "\"id\":\"/../../initramfs-linux.img\"",
    );
    assert_ne!(hostile, written);
    machine
        .host()
        .tree_mut(|tree| tree.put_file(&record, hostile, 0o600));
    assert_eq!(machine.btrfs().settle().unwrap(), Settled::Discarded);
    let kept = machine.subvolumes();
    assert!(
        kept.iter().any(|name| name.starts_with("@backup-unknown-")),
        "{kept:?}"
    );
    assert_eq!(outcome(&machine), before);
    assert_nothing_left(&machine, &installed_config, "a record with a hostile id");
    machine.reboot().unwrap();
}
