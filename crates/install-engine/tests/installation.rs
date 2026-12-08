//! A whole installation against the fake machine: what it does to the disk,
//! and that an installation interrupted anywhere can be resumed.

use std::sync::atomic::AtomicBool;

use install_engine::{EngineError, Summary, run};
use install_jobs::{Context, Secrets, jobs};
use install_model::InstallConfig;
use install_plan::{Facts, InstallPlan, RootSelection, plan};
use install_sys::{Fake, FakeDisk, FirmwareKind, Secret};

const DISK: &str = "/dev/disk/by-id/virtio-target";
const TARGET: &str = "/mnt";
const GIB: u64 = 1 << 30;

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

fn the_plan() -> InstallPlan {
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        uefi: true,
        repository: "/live/repo".to_owned(),
        root_selection: RootSelection::Named,
        kernel_args: Vec::new(),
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
            ran: 14,
            skipped: 6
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
        for destructive in ["partition ", "luks-format ", "packages "] {
            assert!(
                count(&fake, destructive) <= 1,
                "call {index} `{call}`: `{destructive}` repeated"
            );
        }
        // Packages are installed again only when the first run did not get to mark them done.
        if first.is_err() {
            assert_eq!(
                count(&fake, "packages "),
                usize::from(!marked_before),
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
