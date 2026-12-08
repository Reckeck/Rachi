//! A whole installation against the fake machine: what it does to the disk,
//! and that an installation interrupted anywhere can be resumed.

use std::sync::atomic::AtomicBool;

use install_engine::{EngineError, Summary, run};
use install_jobs::{Context, Secrets, jobs};
use install_model::InstallConfig;
use install_plan::{Facts, InstallPlan, plan};
use install_sys::{CpuVendor, Fake, FakeDisk, Files, FirmwareKind, GpuVendor, Hardware, Secret};

const DISK: &str = "/dev/disk/by-id/virtio-target";
const TARGET: &str = "/mnt";
const GIB: u64 = 1 << 30;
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
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        uefi: true,
        repository: "/live/repo".to_owned(),
        kernel_args: Vec::new(),
        hardware: hardware(),
    };
    plan(&config, &facts).unwrap()
}

fn machine() -> Fake {
    Fake::new(FirmwareKind::Uefi, 8 * GIB).with_disk(DISK, FakeDisk::new(64 * GIB))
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
    let secrets = secrets();
    let mut context = Context {
        system: fake,
        secrets: &secrets,
        target: TARGET,
    };
    run(
        &jobs(&the_plan()),
        &mut context,
        &AtomicBool::new(false),
        &mut |_| {},
    )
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
            ran: 16,
            skipped: 4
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
            ran: 15,
            skipped: 5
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
    }
}
