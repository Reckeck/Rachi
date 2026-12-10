//! A whole installation against the fake machine: what it does to the disk,
//! and that an installation interrupted anywhere can be resumed.

use std::sync::atomic::AtomicBool;

use install_engine::{EngineError, Summary, run};
use install_jobs::{Context, Secrets, jobs};
use install_model::InstallConfig;
use install_plan::{Facts, InstallPlan, plan};
use install_sys::{
    CpuVendor, Crypt, Fake, FakeDisk, Files, FirmwareKind, Fs, GpuVendor, Hardware, LuksParams,
    Probe, Secret, Swapfile,
};

const DISK: &str = "/dev/disk/by-id/virtio-target";
const TARGET: &str = "/mnt";
const GIB: u64 = 1 << 30;
const MEMORY: u64 = 8 * GIB;
/// How the transcript starts the packages of every machine, and those of this one's hardware.
const SYSTEM_PACKAGES: &str = "packages /mnt from /live/repo: base ";
const HARDWARE_PACKAGES: &str = "packages /mnt from /live/repo: intel-ucode ";

const ANSWERS: &str = r#"
schema = 1
mode = "disk"
locale = "ru_RU.UTF-8"
keymap = ["us", "ru"]
timezone = "Europe/Moscow"
hostname = "rachi"

[disk]
target = "/dev/disk/by-id/virtio-target"
scenario = "erase"
[disk.encryption]
password_file = "/run/credentials/install/luks"

[[users]]
name = "user"
password_hash_file = "/run/credentials/install/user"
admin = true
"#;

fn hardware() -> Hardware {
    Hardware {
        cpu: Some(CpuVendor::Intel),
        gpus: vec![GpuVendor::Intel],
    }
}

fn the_plan() -> InstallPlan {
    plan_for_memory(MEMORY)
}

fn plan_for_memory(memory_bytes: u64) -> InstallPlan {
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        memory_bytes,
        uefi: true,
        repository: "/live/repo".to_owned(),
        kernel_args: Vec::new(),
        hardware: hardware(),
    };
    plan(&config, &facts).unwrap()
}

fn machine() -> Fake {
    Fake::new(FirmwareKind::Uefi, MEMORY).with_disk(DISK, FakeDisk::new(64 * GIB))
}

fn secrets() -> Secrets {
    let mut secrets = Secrets {
        disk_passphrase: Some(Secret::new("correct horse")),
        ..Secrets::default()
    };
    secrets
        .password_hashes
        .insert("user".to_owned(), Secret::new("$y$j9T$fake$hash"));
    secrets
}

fn walk(fake: &mut Fake) -> Result<Summary, EngineError> {
    walk_plan(fake, &the_plan())
}

fn walk_plan(fake: &mut Fake, plan: &InstallPlan) -> Result<Summary, EngineError> {
    let secrets = secrets();
    let mut context = Context {
        system: fake,
        secrets: &secrets,
        target: TARGET,
    };
    run(
        &jobs(plan),
        &mut context,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

/// What hibernation depends on, read from the disk of a finished
/// installation.
struct Hibernation {
    /// The command line built into the kernel image.
    command_line: String,
    swapfile: Swapfile,
    /// What the command line has to say for a resume from that file.
    expected: String,
}

fn hibernation_of(fake: &mut Fake) -> Hibernation {
    let params = LuksParams {
        pbkdf: "argon2id".to_owned(),
        allow_discards: true,
    };
    let mapped = fake
        .luks_open(
            &format!("{DISK}-part2"),
            "rachi-root",
            &Secret::new("correct horse"),
            &params,
        )
        .unwrap();
    fake.mount(&mapped, TARGET, "subvol=@").unwrap();
    fake.mount(&mapped, "/mnt/swap", "subvol=@swap").unwrap();
    let command_line = fake
        .read("/mnt/etc/kernel/cmdline")
        .unwrap()
        .expect("the command line was written");
    let swapfile = fake
        .swapfile("/mnt/swap/swapfile")
        .unwrap()
        .expect("the swap file is there");
    let holder = fake.block_info(&mapped).unwrap().uuid.unwrap();
    fake.unmount_under(TARGET).unwrap();
    fake.luks_close("rachi-root").unwrap();
    Hibernation {
        command_line: String::from_utf8(command_line).unwrap(),
        swapfile,
        expected: format!(
            " resume=UUID={holder} resume_offset={}\n",
            swapfile.resume_offset
        ),
    }
}

fn count(fake: &Fake, prefix: &str) -> usize {
    fake.transcript()
        .iter()
        .filter(|line| line.starts_with(prefix))
        .count()
}

#[test]
fn a_clean_installation_does_this_to_the_machine() {
    let mut fake = machine();
    assert_eq!(
        walk(&mut fake),
        Ok(Summary {
            ran: 17,
            skipped: 3
        })
    );
    let transcript = fake.transcript().join("\n");
    assert!(!transcript.contains("correct horse"));
    assert!(!transcript.contains("$y$j9T"));
    insta::assert_snapshot!(transcript);
}

#[test]
fn walking_a_finished_installation_again_only_mounts_it() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    fake.clear_transcript();
    assert_eq!(
        walk(&mut fake),
        Ok(Summary {
            ran: 1,
            skipped: 19
        })
    );
    assert_eq!(count(&fake, "partition "), 0);
    assert_eq!(count(&fake, "luks-format "), 0);
    assert_eq!(count(&fake, "mkfs."), 0);
    assert_eq!(count(&fake, "packages "), 0);
    assert_eq!(count(&fake, "write "), 0);
    assert_eq!(count(&fake, "chroot "), 0);
}

/// What the snapshot tool does when asked for a snapshot: the first one is number 1.
fn snapper_takes_a_snapshot(
    fake: &mut Fake,
    root: &str,
    argv: &[&str],
) -> install_sys::Result<String> {
    if argv.first() == Some(&"snapper") && argv.contains(&"create") {
        fake.write(
            &format!("{root}/.snapshots/1/info.xml"),
            b"<snapshot/>",
            0o600,
        )?;
    }
    Ok(String::new())
}

#[test]
fn snapshots_are_set_up_on_the_mounted_snapshots_subvolume() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    let transcript = fake.transcript();
    let position = |prefix: &str| {
        transcript
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` in the transcript"))
    };
    let configured = position("write /mnt/etc/snapper/configs/root ");
    let listed = position("write /mnt/etc/conf.d/snapper ");
    let taken = position("chroot /mnt: snapper --no-dbus -c root create ");
    let unmounted = position("umount /mnt/.snapshots");
    assert!(configured < taken && listed < taken && taken < unmounted);
    // The subvolume mounted there is the one that holds the snapshots: nothing makes another.
    assert_eq!(
        count(
            &fake,
            "chroot /mnt: snapper --no-dbus -c root create-config"
        ),
        0
    );
    assert_eq!(
        count(
            &fake,
            "mount /dev/mapper/rachi-root /mnt/.snapshots subvol=@snapshots,"
        ),
        1
    );
}

#[test]
fn a_first_snapshot_that_was_taken_is_not_taken_again() {
    let mut fake = machine();
    fake.on_chroot(snapper_takes_a_snapshot);
    fake.fail_on("write /mnt/var/lib/rachi/install/steps/snapper ");
    assert!(walk(&mut fake).is_err());
    assert_eq!(
        count(&fake, "chroot /mnt: snapper --no-dbus -c root create "),
        1
    );
    fake.clear_transcript();
    walk(&mut fake).unwrap();
    assert_eq!(
        count(&fake, "chroot /mnt: snapper --no-dbus -c root create "),
        0
    );
    assert_eq!(
        count(&fake, "write /mnt/var/lib/rachi/install/steps/snapper "),
        1
    );
}

#[test]
fn the_kernel_image_names_the_swap_file_that_is_on_the_disk() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` in the transcript"))
    };
    let made = position(&format!("swapfile /mnt/swap/swapfile bytes={MEMORY}"));
    let named = position("write /mnt/etc/kernel/cmdline ");
    let built = position("chroot /mnt: mkinitcpio ");
    assert!(made < named && named < built);

    let found = hibernation_of(&mut fake);
    assert_eq!(found.swapfile.bytes, MEMORY);
    assert!(
        found.command_line.ends_with(&found.expected),
        "`{}` does not end with `{}`",
        found.command_line,
        found.expected
    );
}

#[test]
fn a_swap_file_made_again_gets_the_kernel_image_built_again_with_its_offset() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    let first = hibernation_of(&mut fake);

    // The same installation walked with a plan for more memory: the file on
    // the disk is too small, so another one takes its place.
    fake.clear_transcript();
    walk_plan(&mut fake, &plan_for_memory(2 * MEMORY)).unwrap();
    assert_eq!(count(&fake, "swapfile /mnt/swap/swapfile "), 1);
    assert_eq!(count(&fake, "chroot /mnt: mkinitcpio "), 1);
    assert_eq!(count(&fake, "packages "), 0);
    assert_eq!(count(&fake, "mkfs."), 0);

    let second = hibernation_of(&mut fake);
    assert_eq!(second.swapfile.bytes, 2 * MEMORY);
    assert_ne!(second.swapfile.resume_offset, first.swapfile.resume_offset);
    assert!(
        second.command_line.ends_with(&second.expected),
        "`{}` does not end with `{}`",
        second.command_line,
        second.expected
    );
}

#[test]
fn a_swap_file_left_half_made_is_made_again() {
    let mut fake = machine();
    fake.fail_on("swapfile ");
    assert!(walk(&mut fake).is_err());
    assert_eq!(count(&fake, "chroot /mnt: mkinitcpio "), 0);
    fake.clear_transcript();
    walk(&mut fake).unwrap();
    assert_eq!(count(&fake, "swapfile /mnt/swap/swapfile "), 1);
    assert_eq!(count(&fake, "packages "), 0);
    let found = hibernation_of(&mut fake);
    assert!(found.command_line.ends_with(&found.expected));
}

#[test]
fn packages_interrupted_half_way_go_into_an_emptied_target() {
    let mut fake = machine();
    fake.fail_on("packages ");
    assert!(walk(&mut fake).is_err());
    fake.clear_transcript();
    walk(&mut fake).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
    };
    let discarded = position("discard packages ").expect("the leftovers were kept");
    let installed = position("packages ").expect("nothing was installed");
    assert!(discarded < installed);

    // An installation that was not interrupted leaves nothing to distrust.
    let mut clean = machine();
    walk(&mut clean).unwrap();
    assert_eq!(count(&clean, "discard packages "), 0);
}

#[test]
fn hardware_packages_interrupted_half_way_leave_nothing_of_the_target_trusted() {
    let mut fake = machine();
    fake.fail_on(HARDWARE_PACKAGES);
    assert!(walk(&mut fake).is_err());
    fake.clear_transcript();
    walk(&mut fake).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
    };
    let discarded = position("discard packages ").expect("the leftovers were kept");
    let system = position(SYSTEM_PACKAGES).expect("the system was not installed again");
    let hardware = position(HARDWARE_PACKAGES).expect("the hardware packages were left out");
    assert!(discarded < system && system < hardware);
    assert_eq!(count(&fake, "partition "), 0);
    assert_eq!(count(&fake, "mkfs."), 0);
}

#[test]
fn a_machine_without_known_hardware_installs_no_hardware_packages() {
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        memory_bytes: MEMORY,
        uefi: true,
        repository: "/live/repo".to_owned(),
        kernel_args: Vec::new(),
        hardware: Hardware::default(),
    };
    let secrets = secrets();
    let mut fake = machine();
    let mut context = Context {
        system: &mut fake,
        secrets: &secrets,
        target: TARGET,
    };
    let summary = run(
        &jobs(&plan(&config, &facts).unwrap()),
        &mut context,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert_eq!(
        summary,
        Ok(Summary {
            ran: 16,
            skipped: 4
        })
    );
    assert_eq!(count(&fake, "packages "), 1);
}

#[test]
fn an_installation_interrupted_at_any_call_can_be_resumed() {
    let mut reference = machine();
    walk(&mut reference).unwrap();
    let calls: Vec<String> = reference
        .transcript()
        .iter()
        .map(|line| line.lines().next().unwrap().to_owned())
        .collect();

    for (index, call) in calls.iter().enumerate() {
        let mut fake = machine();
        fake.fail_on(call);
        let first = walk(&mut fake);
        let marked_before = fake
            .transcript()
            .iter()
            .any(|line| line.contains("/steps/unpack "));
        fake.clear_transcript();
        let resumed = walk(&mut fake);
        assert!(
            resumed.is_ok(),
            "call {index} `{call}`: the resumed run failed: {resumed:?}"
        );

        // What destroys data happens at most once after the interruption.
        for destructive in ["partition ", "luks-format ", SYSTEM_PACKAGES] {
            assert!(
                count(&fake, destructive) <= 1,
                "call {index} `{call}`: `{destructive}` repeated"
            );
        }
        // The system's packages are installed again only when the first run did not get to
        // mark them done, or when a later package installation was the one interrupted.
        if first.is_err() {
            let distrusted = call.starts_with(HARDWARE_PACKAGES);
            assert_eq!(
                count(&fake, SYSTEM_PACKAGES),
                usize::from(!marked_before || distrusted),
                "call {index} `{call}`"
            );
        }

        // The result is a finished installation: one more walk has only the mounting to do.
        fake.clear_transcript();
        assert_eq!(
            walk(&mut fake),
            Ok(Summary {
                ran: 1,
                skipped: 19
            }),
            "after call {index} `{call}`"
        );

        // Wherever it was interrupted, the machine resumes from the swap
        // file that is on the disk now.
        let found = hibernation_of(&mut fake);
        assert!(
            found.command_line.ends_with(&found.expected),
            "call {index} `{call}`: `{}` does not end with `{}`",
            found.command_line,
            found.expected
        );
    }
}
