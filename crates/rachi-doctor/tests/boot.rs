//! The check of the boot partition against models of the two installations.

use std::path::{Path, PathBuf};

use rachi_boot::{BootLayout, BootScheme, limine};
use rachi_doctor::checks::BootPartition;
use rachi_doctor::{Check, CheckError, Context, Finding, Severity, run};
use rachi_host::{FakeHost, Output};
use rachi_paths::SystemPaths;
use rachi_snap::MemSnapshotFs;
use rachi_snap::btrfs::boot::image_carrying;

const OFFSET: &str = "533760";
const SWAPS: &str = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n\
     /swap/swapfile                          file\t\t8388604\t\t0\t\t-2\n";
const UEFI_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n";
const BIOS_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\n";
const STOCK_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default' 'fallback')\n\
     default_image=\"/boot/initramfs-linux.img\"\n#default_uki=\"/efi/EFI/Linux/arch-linux.efi\"\n";
const CHECKSUM_OF_THE_KERNEL: &str = "0f";
const SIDE_ID: &str = "6b1a38bb";

fn root() -> PathBuf {
    PathBuf::from("/fake-root")
}

fn paths() -> SystemPaths {
    SystemPaths::new(root())
}

fn command_line(offset: &str) -> String {
    format!(
        "root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume=UUID=0a1b resume_offset={offset}"
    )
}

fn config(scheme: BootScheme, command_line: &str) -> String {
    limine::render(&limine::Config {
        timeout: 3,
        serial: false,
        entries: vec![limine::Entry {
            name: "RachiOS".to_owned(),
            boot: BootLayout::of(scheme).entry(command_line),
        }],
    })
}

fn record(firmware: &str) -> String {
    format!("schema = 1\nmode = \"disk\"\nfirmware = \"{firmware}\"\n")
}

fn machine(scheme: BootScheme) -> FakeHost {
    let system = paths();
    let host = FakeHost::new()
        .with_file(root().join("proc/swaps"), SWAPS)
        .with_reply(
            "btrfs inspect-internal map-swapfile -r /swap/swapfile",
            Output::ok(format!("{OFFSET}\n")),
        );
    match scheme {
        BootScheme::Uefi => host
            .with_file(system.install_record(), record("uefi"))
            .with_file(system.kernel_preset(), UEFI_PRESET)
            .with_file(root().join("efi/limine.conf"), config(scheme, ""))
            .with_file(
                root().join("efi/EFI/Linux/rachios.efi"),
                image_carrying(&command_line(OFFSET)),
            ),
        BootScheme::Bios => {
            let text = config(scheme, &command_line(OFFSET));
            host.with_file(system.install_record(), record("bios"))
                .with_file(system.kernel_preset(), BIOS_PRESET)
                .with_file(root().join("boot/limine/limine.conf"), &*text)
                .with_file(root().join("boot/limine.conf"), &*text)
                .with_file(root().join("boot/vmlinuz-linux"), "kernel")
                .with_file(root().join("boot/initramfs-linux.img"), "initramfs")
        }
    }
}

fn main_config(scheme: BootScheme) -> PathBuf {
    let layout = BootLayout::of(scheme);
    root().join(layout.mount).join(layout.loader_config)
}

fn look(host: &FakeHost, fs: &MemSnapshotFs) -> Result<Vec<Finding>, CheckError> {
    let system = paths();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system, fs);
    BootPartition.run(&mut context)
}

fn findings_of(host: &FakeHost) -> Vec<Finding> {
    look(host, &MemSnapshotFs::new()).expect("the check ran")
}

fn only(host: &FakeHost, context: &str) -> Finding {
    let mut findings = findings_of(host);
    assert_eq!(findings.len(), 1, "{context}: {findings:?}");
    findings.remove(0)
}

const BOTH: [BootScheme; 2] = [BootScheme::Uefi, BootScheme::Bios];

#[test]
fn healthy_installations_of_both_kinds_have_no_finding_and_nothing_is_changed() {
    for scheme in BOTH {
        let host = machine(scheme);
        assert_eq!(findings_of(&host), [], "{scheme:?}");
        assert_eq!(host.transcript(), Vec::<String>::new());
    }
}

#[test]
fn a_machine_the_installer_did_not_set_up_is_not_looked_at() {
    let host = FakeHost::new().with_file(paths().kernel_preset(), STOCK_PRESET);
    assert_eq!(findings_of(&host), []);
}

#[test]
fn an_installation_whose_record_and_preset_disagree_is_not_guessed_at() {
    let host = machine(BootScheme::Uefi).with_file(paths().kernel_preset(), STOCK_PRESET);
    let error = look(&host, &MemSnapshotFs::new()).unwrap_err();
    assert!(error.to_string().contains("linux.preset"), "{error}");
}

#[test]
fn a_main_configuration_that_starts_nothing_is_critical() {
    for scheme in BOTH {
        let path = main_config(scheme);
        let gone = machine(scheme);
        gone.tree_mut(|tree| tree.remove(&path));
        let cases = [
            ("gone", gone, "is not there"),
            ("empty", machine(scheme).with_file(&path, ""), "no entry"),
            (
                "of zeroes",
                machine(scheme).with_file(&path, vec![0_u8; 512]),
                "cannot be read",
            ),
            (
                "without entries",
                machine(scheme).with_file(&path, "timeout: 3\n"),
                "no entry",
            ),
        ];
        for (what, host, words) in cases {
            let findings = findings_of(&host);
            let finding = &findings[0];
            assert_eq!(finding.id, "boot.loader_config", "{scheme:?} {what}");
            assert_eq!(finding.severity, Severity::Critical, "{scheme:?} {what}");
            assert!(finding.evidence.contains(words), "{}", finding.evidence);
            assert!(
                finding.evidence.contains(path.to_str().unwrap()),
                "{}",
                finding.evidence
            );
            assert!(!finding.fix.as_ref().unwrap().auto);
            assert!(
                findings
                    .iter()
                    .all(|other| other.id != "boot.resume_offset"),
                "{findings:?}"
            );
        }
    }
}

#[test]
fn an_entry_that_names_a_file_that_is_not_there_is_critical() {
    for (scheme, file) in [
        (BootScheme::Uefi, "efi/EFI/Linux/rachios.efi"),
        (BootScheme::Bios, "boot/vmlinuz-linux"),
        (BootScheme::Bios, "boot/initramfs-linux.img"),
    ] {
        let host = machine(scheme);
        host.tree_mut(|tree| tree.remove(&root().join(file)));
        let finding = only(&host, file);
        assert_eq!(finding.id, "boot.loader_config");
        assert_eq!(finding.severity, Severity::Critical);
        assert!(finding.evidence.contains("RachiOS"), "{}", finding.evidence);
        assert!(finding.evidence.contains(file), "{}", finding.evidence);
    }
}

fn with_checksum(host: FakeHost, named: &str, printed: &str) -> FakeHost {
    let pair = config(BootScheme::Bios, &command_line(OFFSET)).replace(
        "boot():/vmlinuz-linux\n",
        &format!("boot():/vmlinuz-linux#{}\n", named.repeat(64)),
    );
    let kernel = root().join("boot/vmlinuz-linux");
    host.with_file(main_config(BootScheme::Bios), &*pair)
        .with_file(root().join("boot/limine.conf"), pair)
        .with_reply(
            &format!("b2sum -- {}", kernel.display()),
            Output::ok(format!("{}  {}\n", printed.repeat(64), kernel.display())),
        )
}

#[test]
fn a_file_that_is_not_the_one_its_checksum_was_taken_of_is_critical() {
    let host = machine(BootScheme::Bios);
    let same = with_checksum(host.clone(), CHECKSUM_OF_THE_KERNEL, CHECKSUM_OF_THE_KERNEL);
    assert_eq!(findings_of(&same), []);
    let upper = with_checksum(host.clone(), "0F", CHECKSUM_OF_THE_KERNEL);
    assert_eq!(findings_of(&upper), []);

    let other = with_checksum(host, CHECKSUM_OF_THE_KERNEL, "a1");
    let finding = only(&other, "another checksum");
    assert_eq!(finding.id, "boot.loader_config");
    assert_eq!(finding.severity, Severity::Critical);
    assert!(
        finding.evidence.contains("vmlinuz-linux"),
        "{}",
        finding.evidence
    );
    assert!(
        finding.evidence.contains("checksum"),
        "{}",
        finding.evidence
    );
}

#[test]
fn an_entry_of_a_kind_the_system_does_not_write_is_not_judged() {
    for scheme in BOTH {
        let path = main_config(scheme);
        let own = String::from_utf8(machine(scheme).file(&path).unwrap()).unwrap();
        let other = format!(
            "{own}\n/Other system\n    protocol: efi_chainload\n    path: boot():/EFI/other.efi\n"
        );
        let host = machine(scheme).with_file(&path, &*other);
        host.tree_mut(|tree| {
            if tree.exists(&root().join("boot/limine.conf")) {
                tree.put_file(root().join("boot/limine.conf"), other, 0o644);
            }
        });
        assert_eq!(findings_of(&host), [], "{scheme:?}");
    }
}

#[test]
fn a_spare_configuration_that_is_gone_or_differs_is_a_warning_where_there_is_one() {
    let spare = root().join("boot/limine.conf");
    let gone = machine(BootScheme::Bios);
    gone.tree_mut(|tree| tree.remove(&spare));
    let older = machine(BootScheme::Bios).with_file(&spare, config(BootScheme::Bios, "quiet"));
    for (what, host, words) in [("gone", gone, "is not there"), ("older", older, "differs")] {
        let finding = only(&host, what);
        assert_eq!(finding.id, "boot.fallback_config", "{what}");
        assert_eq!(finding.severity, Severity::Warning, "{what}");
        assert!(finding.evidence.contains(words), "{}", finding.evidence);
        assert!(
            finding.evidence.contains("boot/limine.conf"),
            "{}",
            finding.evidence
        );
    }
    assert_eq!(BootLayout::of(BootScheme::Uefi).fallback_config, None);
}

fn with_command_line(scheme: BootScheme, text: &str) -> FakeHost {
    match scheme {
        BootScheme::Uefi => machine(scheme).with_file(
            root().join("efi/EFI/Linux/rachios.efi"),
            image_carrying(text),
        ),
        BootScheme::Bios => machine(scheme)
            .with_file(main_config(scheme), config(scheme, text))
            .with_file(root().join("boot/limine.conf"), config(scheme, text)),
    }
}

#[test]
fn a_resume_offset_that_is_not_the_swap_files_is_a_warning() {
    for scheme in BOTH {
        let host = with_command_line(scheme, &command_line("1"));
        let finding = only(&host, "another offset");
        assert_eq!(finding.id, "boot.resume_offset", "{scheme:?}");
        assert_eq!(finding.severity, Severity::Warning);
        assert!(
            finding.evidence.contains("resume_offset=1"),
            "{}",
            finding.evidence
        );
        assert!(finding.evidence.contains(OFFSET), "{}", finding.evidence);
        assert!(
            finding.evidence.contains("/swap/swapfile"),
            "{}",
            finding.evidence
        );
    }
}

#[test]
fn without_an_offset_to_resume_from_or_a_swap_file_nothing_is_compared() {
    for scheme in BOTH {
        let no_offset = with_command_line(scheme, "root=/dev/mapper/rachi-root rw");
        assert_eq!(findings_of(&no_offset), [], "{scheme:?}");

        let partition = "Filename\tType\tSize\tUsed\tPriority\n/dev/dm-1 partition 1 0 -2\n";
        let no_file = with_command_line(scheme, &command_line("1"))
            .with_file(root().join("proc/swaps"), partition);
        assert_eq!(findings_of(&no_file), [], "{scheme:?}");

        let no_table = with_command_line(scheme, &command_line("1"));
        no_table.tree_mut(|tree| tree.remove(&root().join("proc/swaps")));
        assert_eq!(findings_of(&no_table), [], "{scheme:?}");
    }
}

#[test]
fn the_offset_of_the_swap_file_is_not_asked_for_without_root_and_that_is_said() {
    for scheme in BOTH {
        let host = machine(scheme);
        host.set_effective_uid(1000);
        host.reply(
            "btrfs inspect-internal map-swapfile",
            Output::failed(1, "this must not be asked"),
        );
        let finding = only(&host, "a normal user who may read the boot partition");
        assert_eq!(finding.id, "doctor.check_failed", "{scheme:?}");
        assert_eq!(finding.severity, Severity::Warning);
        assert!(
            finding.evidence.contains("needs root"),
            "{}",
            finding.evidence
        );
        assert!(
            finding.evidence.contains("auth.required"),
            "{}",
            finding.evidence
        );
        assert!(
            !finding.evidence.contains("must not be asked"),
            "{}",
            finding.evidence
        );
    }
}

#[test]
fn an_offset_that_cannot_be_computed_is_said_and_is_no_finding_about_the_offset() {
    let host = machine(BootScheme::Uefi).with_reply(
        "btrfs inspect-internal map-swapfile",
        Output::failed(1, "ERROR: not a btrfs file system"),
    );
    let finding = only(&host, "the tool failed");
    assert_eq!(finding.id, "doctor.check_failed");
    assert!(
        finding.evidence.contains("not a btrfs"),
        "{}",
        finding.evidence
    );
}

#[test]
fn a_normal_user_is_told_the_boot_partition_is_closed_and_nothing_else() {
    for scheme in BOTH {
        let host = machine(scheme);
        host.set_root_only(root().join(BootLayout::of(scheme).mount));
        host.set_effective_uid(1000);
        let error = look(&host, &MemSnapshotFs::new()).unwrap_err();
        assert!(error.to_string().contains("auth.required"), "{error}");
        assert!(error.to_string().contains("needs root"), "{error}");

        let (system, fs) = (paths(), MemSnapshotFs::new());
        let mut asked = host.clone();
        let mut context = Context::new(&mut asked, &system, &fs);
        let checks: Vec<Box<dyn Check>> = vec![Box::new(BootPartition)];
        let report = run(&checks, &mut context, false);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        assert_eq!(report.findings[0].id, "doctor.check_failed");
        assert_eq!(report.findings[0].severity, Severity::Warning);
        assert!(!report.findings[0].evidence.contains("internal.error"));

        host.set_effective_uid(0);
        assert_eq!(findings_of(&host), [], "{scheme:?}: root reads it");
    }
}

fn beside(file: &str) -> PathBuf {
    root().join(format!("{file}.rollback-{SIDE_ID}"))
}

#[test]
fn side_files_of_a_pair_outside_a_rollback_are_worth_knowing_and_no_problem() {
    let host = machine(BootScheme::Bios)
        .with_file(beside("boot/vmlinuz-linux"), "kernel")
        .with_file(beside("boot/initramfs-linux.img"), "initramfs")
        .with_file(beside("boot/limine/limine.conf"), "timeout: 3\n")
        .with_file(root().join("boot/vmlinuz-linux.rollback-"), "no id")
        .with_file(root().join("boot/vmlinuz-linux.rollback-mine"), "not an id")
        .with_file(root().join("boot/vmlinuz-linux.old"), "somebody's");
    let findings = findings_of(&host);
    let named: Vec<&str> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.id, "boot.side_files");
            assert_eq!(finding.severity, Severity::Info);
            finding.evidence.split(' ').next().unwrap()
        })
        .collect();
    let expected = [
        beside("boot/initramfs-linux.img"),
        beside("boot/limine/limine.conf"),
        beside("boot/vmlinuz-linux"),
    ];
    let expected: Vec<&str> = expected.iter().map(|file| file.to_str().unwrap()).collect();
    assert_eq!(named, expected);

    let fs = MemSnapshotFs::new();
    fs.interrupt_rollback();
    assert_eq!(look(&host, &fs).unwrap(), [], "a rollback is half done");
}

#[test]
fn the_side_image_of_a_unified_image_is_left_to_the_snapshot_layer() {
    let host = machine(BootScheme::Uefi).with_file(beside("efi/EFI/Linux/rachios.efi"), "image");
    assert_eq!(findings_of(&host), []);
}

#[test]
fn the_check_is_one_of_the_checks_doctor_runs() {
    let ids: Vec<&str> = rachi_doctor::checks::all()
        .iter()
        .map(|check| check.id())
        .collect();
    assert!(ids.contains(&"boot"), "{ids:?}");
    assert_eq!(Path::new("/fake-root"), root());
}
