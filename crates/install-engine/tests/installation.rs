//! A whole installation against the fake machine: what it does to the disk,
//! and that an installation interrupted anywhere can be resumed.

use std::sync::atomic::AtomicBool;

use install_engine::{EngineError, Summary, run};
use install_jobs::{Context, Secrets, jobs};
use install_model::InstallConfig;
use install_plan::{Facts, InstallPlan, plan};
use install_sys::{
    Bootloader, CpuVendor, Crypt, Fake, FakeDisk, Files, FirmwareKeys, FirmwareKind, Fs, GpuVendor,
    Hardware, LuksParams, Probe, Secret, SecureBoot, Swapfile,
};

const DISK: &str = "/dev/disk/by-id/virtio-target";
const TARGET: &str = "/mnt";
const GIB: u64 = 1 << 30;
const MEMORY: u64 = 8 * GIB;
/// How the transcript starts the packages of every machine, and those of this one's hardware.
const SYSTEM_PACKAGES: &str = "packages /mnt from /live/repo: base ";
const HARDWARE_PACKAGES: &str = "packages /mnt from /live/repo: intel-ucode ";
const LOADER: &str = "/efi/EFI/BOOT/BOOTX64.EFI";
const IMAGE: &str = "/efi/EFI/Linux/rachios.efi";
const SIGN_LOADER: &str = "sign /mnt: /efi/EFI/BOOT/BOOTX64.EFI";
const SIGN_IMAGE: &str = "sign /mnt: /efi/EFI/Linux/rachios.efi";
/// Firmware without a platform key: it takes the keys it is given.
const SETUP_MODE: FirmwareKeys = FirmwareKeys {
    setup_mode: true,
    secure_boot: false,
};
/// Firmware that holds somebody's keys and checks nothing.
const CLOSED: FirmwareKeys = FirmwareKeys {
    setup_mode: false,
    secure_boot: false,
};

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
    plan_for(memory_bytes, SETUP_MODE, hardware())
}

fn plan_for(memory_bytes: u64, firmware_keys: FirmwareKeys, hardware: Hardware) -> InstallPlan {
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        memory_bytes,
        uefi: true,
        setup_mode: firmware_keys.setup_mode,
        secure_boot: firmware_keys.secure_boot,
        repository: "/live/repo".to_owned(),
        kernel_args: Vec::new(),
        hardware,
    };
    plan(&config, &facts).unwrap()
}

fn machine() -> Fake {
    machine_with(SETUP_MODE)
}

fn machine_with(firmware_keys: FirmwareKeys) -> Fake {
    Fake::new(FirmwareKind::Uefi, MEMORY)
        .with_firmware_keys(firmware_keys)
        .with_disk(DISK, FakeDisk::new(64 * GIB))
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

/// Looks at the disk of an installation that was released: opens and mounts
/// it, asks, and releases it again. Leaves no line in the transcript.
fn on_the_disk<T>(fake: &mut Fake, ask: impl FnOnce(&mut Fake, &str) -> T) -> T {
    let before = fake.transcript().to_vec();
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
    fake.mount(&format!("{DISK}-part1"), "/mnt/efi", "umask=0077")
        .unwrap();
    let answer = ask(fake, &mapped);
    fake.unmount_under(TARGET).unwrap();
    fake.luks_close("rachi-root").unwrap();
    assert!(fake.transcript().starts_with(&before));
    let asked = fake.transcript().len() - before.len();
    assert_eq!(asked, 8, "only the opening and the releasing are recorded");
    answer
}

/// What starting under Secure Boot depends on.
#[derive(Debug, PartialEq, Eq)]
struct BootChain {
    loader_bound_to_its_config: bool,
    loader_signed: bool,
    image_signed: bool,
    keys_in_firmware: bool,
}

const WHOLE_CHAIN: BootChain = BootChain {
    loader_bound_to_its_config: true,
    loader_signed: true,
    image_signed: true,
    keys_in_firmware: true,
};

fn boot_chain_of(fake: &mut Fake) -> BootChain {
    on_the_disk(fake, |fake, _| BootChain {
        loader_bound_to_its_config: fake.loader_config_pinned("/mnt/efi").unwrap(),
        loader_signed: fake.signed(TARGET, LOADER).unwrap(),
        image_signed: fake.signed(TARGET, IMAGE).unwrap(),
        keys_in_firmware: fake.keys_enrolled(TARGET).unwrap(),
    })
}

fn hibernation_of(fake: &mut Fake) -> Hibernation {
    on_the_disk(fake, hibernation_on)
}

fn hibernation_on(fake: &mut Fake, mapped: &str) -> Hibernation {
    let command_line = fake
        .read("/mnt/etc/kernel/cmdline")
        .unwrap()
        .expect("the command line was written");
    let swapfile = fake
        .swapfile("/mnt/swap/swapfile")
        .unwrap()
        .expect("the swap file is there");
    let holder = fake.block_info(mapped).unwrap().uuid.unwrap();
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
            ran: 18,
            skipped: 2
        })
    );
    let transcript = fake.transcript().join("\n");
    assert!(!transcript.contains("correct horse"));
    assert!(!transcript.contains("$y$j9T"));
    assert!(!transcript.contains("not a key"));
    insta::assert_snapshot!(transcript);
    assert_eq!(boot_chain_of(&mut fake), WHOLE_CHAIN);
    assert_eq!(fake.firmware_keys().unwrap(), CLOSED);
}

#[test]
fn firmware_that_is_not_in_setup_mode_gets_a_system_without_secure_boot() {
    let mut fake = machine_with(CLOSED);
    let closed = plan_for(MEMORY, CLOSED, hardware());
    assert_eq!(
        walk_plan(&mut fake, &closed),
        Ok(Summary {
            ran: 17,
            skipped: 3
        })
    );
    insta::assert_snapshot!(fake.transcript().join("\n"));
    for call in [
        "signing-keys ",
        "sign ",
        "enroll-keys ",
        "loader-config-checksum ",
    ] {
        assert_eq!(count(&fake, call), 0, "`{call}` on closed firmware");
    }
    // The image still signs its measurements: that does not need the firmware.
    assert_eq!(count(&fake, "policy-keys "), 1);
    let said: Vec<String> = jobs(&closed).iter().filter_map(|job| job.note()).collect();
    assert_eq!(said.len(), 1);
    assert!(said[0].contains("Setup Mode"), "{}", said[0]);
    let open: Vec<String> = jobs(&the_plan())
        .iter()
        .filter_map(|job| job.note())
        .collect();
    assert!(open.is_empty());
}

#[test]
fn the_firmware_gets_the_keys_after_everything_is_signed() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` in the transcript"))
    };
    let policy_keys = position("policy-keys /mnt: /etc/systemd/tpm2-pcr-private-key.pem ");
    let image_settings = position("write /mnt/etc/kernel/uki.conf ");
    let built = position("chroot /mnt: mkinitcpio ");
    assert!(policy_keys < built && image_settings < built);
    let keys = position("signing-keys /mnt");
    let bound = position("loader-config-checksum /mnt/efi");
    let loader = position(SIGN_LOADER);
    let image = position(SIGN_IMAGE);
    let enrolled = position("enroll-keys /mnt");
    assert!(built < keys && keys < bound && bound < loader);
    assert!(loader < enrolled && image < enrolled);
    assert_eq!(
        enrolled,
        position("write /mnt/etc/snapper/configs/root ") - 1
    );
}

#[test]
fn an_image_built_again_is_signed_again_with_the_keys_the_firmware_holds() {
    let mut fake = machine();
    walk(&mut fake).unwrap();

    // More memory: another swap file, so another command line and another image.
    fake.clear_transcript();
    walk_plan(&mut fake, &plan_for_memory(2 * MEMORY)).unwrap();
    assert_eq!(count(&fake, "chroot /mnt: mkinitcpio "), 1);
    assert_eq!(count(&fake, SIGN_IMAGE), 1);
    for call in [
        "signing-keys ",
        "policy-keys ",
        "enroll-keys ",
        "loader-config-checksum ",
        "bootloader ",
        SIGN_LOADER,
    ] {
        assert_eq!(count(&fake, call), 0, "`{call}` repeated");
    }
    assert_eq!(boot_chain_of(&mut fake), WHOLE_CHAIN);
}

#[test]
fn resuming_after_the_keys_went_into_the_firmware_does_not_touch_them() {
    let mut fake = machine();
    fake.fail_on("write /mnt/etc/snapper/configs/root ");
    assert!(walk(&mut fake).is_err());
    assert_eq!(count(&fake, "enroll-keys "), 1);
    // The firmware has left Setup Mode; the plan is the one made before.
    assert_eq!(fake.firmware_keys().unwrap(), CLOSED);

    fake.clear_transcript();
    walk(&mut fake).unwrap();
    for call in ["signing-keys ", "policy-keys ", "enroll-keys ", "sign "] {
        assert_eq!(count(&fake, call), 0, "`{call}` repeated");
    }
    assert_eq!(boot_chain_of(&mut fake), WHOLE_CHAIN);
}

#[test]
fn firmware_that_took_other_keys_meanwhile_stops_the_step() {
    let mut fake = machine();
    fake.fail_on("enroll-keys ");
    assert!(walk(&mut fake).is_err());
    fake.set_firmware_keys(CLOSED);
    fake.clear_transcript();
    let Err(EngineError::Step { id, error }) = walk(&mut fake) else {
        panic!("the installation went on under keys of others")
    };
    assert_eq!(id, "secureboot");
    assert!(error.message.contains("Setup Mode"), "{error}");
    assert_eq!(count(&fake, "enroll-keys "), 0);
    assert_eq!(count(&fake, "signing-keys "), 0);

    fake.set_firmware_keys(SETUP_MODE);
    fake.clear_transcript();
    walk(&mut fake).unwrap();
    assert_eq!(count(&fake, "signing-keys "), 0);
    assert_eq!(count(&fake, "enroll-keys "), 1);
    assert_eq!(boot_chain_of(&mut fake), WHOLE_CHAIN);
}

#[test]
fn a_loader_written_again_is_bound_to_its_configuration_and_signed_again() {
    let mut fake = machine();
    walk(&mut fake).unwrap();
    // A plan with another configuration: beside the loader that carries the
    // checksum of the old one it would make a pair that refuses to start.
    let mut other = the_plan();
    for step in &mut other.jobs {
        if let install_plan::Step::Bootloader { config, .. } = step {
            config.push_str("# another\n");
        }
    }
    fake.clear_transcript();
    walk_plan(&mut fake, &other).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` in the transcript"))
    };
    let copied = position("bootloader /mnt/efi");
    let written = position("write /mnt/efi/limine.conf ");
    let bound = position("loader-config-checksum /mnt/efi");
    let signed = position(SIGN_LOADER);
    assert!(copied < written && written < bound && bound < signed);
    assert_eq!(count(&fake, "enroll-keys "), 0);
    assert_eq!(count(&fake, "signing-keys "), 0);
    assert_eq!(boot_chain_of(&mut fake), WHOLE_CHAIN);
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
    let mut fake = machine();
    let summary = walk_plan(
        &mut fake,
        &plan_for(MEMORY, SETUP_MODE, Hardware::default()),
    );
    assert_eq!(
        summary,
        Ok(Summary {
            ran: 17,
            skipped: 3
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
        let once_at_most = ["signing-keys ", "policy-keys ", "enroll-keys "];
        let before = once_at_most.map(|made| count(&fake, made));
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
        // Keys are made once and given to the firmware once, over both runs.
        for (made, before) in once_at_most.into_iter().zip(before) {
            assert!(
                before + count(&fake, made) == 1,
                "call {index} `{call}`: `{made}` ran {before} + {} times",
                count(&fake, made)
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
        // And what it starts is signed with the keys the firmware holds.
        assert_eq!(
            boot_chain_of(&mut fake),
            WHOLE_CHAIN,
            "after call {index} `{call}`"
        );
    }
}

const BIOS_LOADER_CALL: &str = "bootloader-bios /mnt/boot /dev/disk/by-id/virtio-target";
const BUILD: &str = "chroot /mnt: mkinitcpio ";
const MENU: &str = "/mnt/boot/limine/limine.conf";
const SPARE_MENU: &str = "/mnt/boot/limine.conf";
const PUT_MENU: &str = "replace /mnt/boot/limine/limine.conf ";
const PUT_SPARE_MENU: &str = "replace /mnt/boot/limine.conf ";
/// What only a machine with Secure Boot and a unified image is asked to do.
const UEFI_ONLY_CALLS: &[&str] = &[
    "bootloader /mnt",
    "signing-keys ",
    "policy-keys ",
    "sign ",
    "enroll-keys ",
    "loader-config-checksum ",
    "write /mnt/etc/kernel/",
];

fn bios_plan_for_memory(memory_bytes: u64) -> InstallPlan {
    let config = InstallConfig::from_toml(ANSWERS).unwrap();
    let facts = Facts {
        disk_bytes: 64 * GIB,
        rotational: false,
        memory_bytes,
        uefi: false,
        setup_mode: false,
        secure_boot: false,
        repository: "/live/repo".to_owned(),
        kernel_args: Vec::new(),
        hardware: hardware(),
    };
    plan(&config, &facts).unwrap()
}

fn bios_plan() -> InstallPlan {
    bios_plan_for_memory(MEMORY)
}

fn bios_machine() -> Fake {
    Fake::new(FirmwareKind::Bios, MEMORY).with_disk(DISK, FakeDisk::new(64 * GIB))
}

/// What a BIOS machine starts from, read from the disk of a released
/// installation.
#[derive(Debug, PartialEq, Eq)]
struct BiosStart {
    loader_installed: bool,
    kernel_there: bool,
    initramfs_there: bool,
    menu: Option<String>,
    spare_menu: Option<String>,
    /// The menu a machine with this disk has to find: the container, the
    /// file system and the swap file that are on it now.
    wanted_menu: String,
    preset: Option<String>,
}

impl BiosStart {
    fn is_whole(&self) -> bool {
        self.loader_installed
            && self.kernel_there
            && self.initramfs_there
            && self.menu.as_deref() == Some(&self.wanted_menu)
            && self.spare_menu == self.menu
    }
}

fn text_at(fake: &mut Fake, path: &str) -> Option<String> {
    fake.read(path)
        .unwrap()
        .map(|content| String::from_utf8(content).unwrap())
}

fn bios_start_of(fake: &mut Fake) -> BiosStart {
    let before = fake.transcript().to_vec();
    let params = LuksParams {
        pbkdf: "argon2id".to_owned(),
        allow_discards: true,
    };
    let container = format!("{DISK}-part3");
    let mapped = fake
        .luks_open(
            &container,
            "rachi-root",
            &Secret::new("correct horse"),
            &params,
        )
        .unwrap();
    fake.mount(&mapped, TARGET, "subvol=@").unwrap();
    fake.mount(&mapped, "/mnt/swap", "subvol=@swap").unwrap();
    fake.mount(&format!("{DISK}-part2"), "/mnt/boot", "umask=0077")
        .unwrap();
    let container = fake.block_info(&container).unwrap().uuid.unwrap();
    let holder = fake.block_info(&mapped).unwrap().uuid.unwrap();
    let offset = fake
        .swapfile("/mnt/swap/swapfile")
        .unwrap()
        .map_or(0, |swapfile| swapfile.resume_offset);
    let found = BiosStart {
        loader_installed: fake.bios_installed("/mnt/boot", DISK).unwrap(),
        kernel_there: fake.read("/mnt/boot/vmlinuz-linux").unwrap().is_some(),
        initramfs_there: fake
            .read("/mnt/boot/initramfs-linux.img")
            .unwrap()
            .is_some(),
        menu: text_at(fake, MENU),
        spare_menu: text_at(fake, SPARE_MENU),
        wanted_menu: format!(
            "timeout: 3\n\n/RachiOS\n    protocol: linux\n    path: boot():/vmlinuz-linux\n    \
             module_path: boot():/initramfs-linux.img\n    cmdline: \
             rd.luks.name={container}=rachi-root rd.luks.options=discard \
             root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume=UUID={holder} \
             resume_offset={offset}\n"
        ),
        preset: text_at(fake, "/mnt/etc/mkinitcpio.d/linux.preset"),
    };
    fake.unmount_under(TARGET).unwrap();
    fake.luks_close("rachi-root").unwrap();
    assert!(fake.transcript().starts_with(&before));
    found
}

/// The start of a machine without what differs from disk to disk.
fn shape_of(start: &BiosStart) -> (bool, bool, bool, bool, bool, Option<String>) {
    (
        start.loader_installed,
        start.kernel_there,
        start.initramfs_there,
        start.menu.as_deref() == Some(&start.wanted_menu),
        start.spare_menu == start.menu,
        start.preset.clone(),
    )
}

#[test]
fn a_clean_installation_on_bios_does_this_to_the_machine() {
    let mut fake = bios_machine();
    assert_eq!(
        walk_plan(&mut fake, &bios_plan()),
        Ok(Summary {
            ran: 17,
            skipped: 3
        })
    );
    let transcript = fake.transcript().join("\n");
    assert!(!transcript.contains("correct horse"));
    assert!(!transcript.contains("$y$j9T"));
    insta::assert_snapshot!(transcript);
    for call in UEFI_ONLY_CALLS {
        assert_eq!(count(&fake, call), 0, "`{call}` on BIOS");
    }
    let said: Vec<String> = jobs(&bios_plan())
        .iter()
        .filter_map(|job| job.note())
        .collect();
    assert!(said.is_empty(), "{said:?}");
    let start = bios_start_of(&mut fake);
    assert!(start.is_whole(), "{start:?}");
    assert_eq!(
        start.preset.as_deref(),
        Some(
            "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\ndefault_image=\"/boot/initramfs-linux.img\"\n"
        )
    );
}

#[test]
fn on_bios_the_menu_comes_after_everything_it_names() {
    let mut fake = bios_machine();
    walk_plan(&mut fake, &bios_plan()).unwrap();
    let position = |prefix: &str| {
        fake.transcript()
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` in the transcript"))
    };
    let mounted = position("mount /dev/disk/by-id/virtio-target-part2 /mnt/boot ");
    let kernel = position(SYSTEM_PACKAGES);
    let loader = position(BIOS_LOADER_CALL);
    let swapfile = position(&format!("swapfile /mnt/swap/swapfile bytes={MEMORY}"));
    let built = position(BUILD);
    let menu = position(PUT_MENU);
    let spare = position(PUT_SPARE_MENU);
    assert!(mounted < kernel && kernel < loader && loader < swapfile);
    assert!(swapfile < built && built < menu && menu < spare);
    assert_eq!(
        spare + 1,
        position("write /mnt/var/lib/rachi/install/steps/initramfs ")
    );
    // The disk is told to start the loader only on BIOS, and only once.
    assert_eq!(count(&fake, "bootloader-bios "), 1);
    assert_eq!(count(&fake, "replace "), 2);
}

#[test]
fn walking_a_finished_bios_installation_again_only_mounts_it() {
    let mut fake = bios_machine();
    walk_plan(&mut fake, &bios_plan()).unwrap();
    fake.clear_transcript();
    assert_eq!(
        walk_plan(&mut fake, &bios_plan()),
        Ok(Summary {
            ran: 1,
            skipped: 19
        })
    );
    for call in [
        "partition ",
        "mkfs.",
        "packages ",
        "write ",
        "replace ",
        "chroot ",
        "bootloader",
    ] {
        assert_eq!(count(&fake, call), 0, "`{call}` repeated");
    }
}

#[test]
fn a_bios_installation_that_failed_at_the_loader_goes_on_from_the_loader() {
    let mut fake = bios_machine();
    fake.fail_on("bootloader-bios ");
    let Err(EngineError::Step { id, .. }) = walk_plan(&mut fake, &bios_plan()) else {
        panic!("the injected failure was not met")
    };
    assert_eq!(id, "bootloader");
    assert_eq!(count(&fake, "replace "), 0);

    fake.clear_transcript();
    walk_plan(&mut fake, &bios_plan()).unwrap();
    assert_eq!(count(&fake, "partition "), 0);
    assert_eq!(count(&fake, "packages "), 0);
    assert_eq!(count(&fake, "bootloader-bios "), 1);
    let start = bios_start_of(&mut fake);
    assert!(start.is_whole(), "{start:?}");
}

#[test]
fn a_bios_installation_that_failed_while_the_menu_was_made_builds_and_writes_it_again() {
    for call in [BUILD, PUT_MENU, PUT_SPARE_MENU] {
        let mut fake = bios_machine();
        fake.fail_on(call);
        let Err(EngineError::Step { id, .. }) = walk_plan(&mut fake, &bios_plan()) else {
            panic!("the injected failure was not met")
        };
        assert_eq!(id, "initramfs", "{call}");
        // Whatever menu the machine would find names files that are there.
        let left = bios_start_of(&mut fake);
        if left.menu.is_some() || left.spare_menu.is_some() {
            assert!(
                left.kernel_there && left.initramfs_there,
                "{call}: {left:?}"
            );
        }
        assert!(!left.is_whole(), "{call}");

        fake.clear_transcript();
        walk_plan(&mut fake, &bios_plan()).unwrap();
        assert_eq!(count(&fake, "bootloader-bios "), 0, "{call}");
        assert_eq!(count(&fake, "swapfile "), 0, "{call}");
        assert_eq!(count(&fake, BUILD), 1, "{call}");
        assert_eq!(count(&fake, PUT_MENU), 1, "{call}");
        assert_eq!(count(&fake, PUT_SPARE_MENU), 1, "{call}");
        let start = bios_start_of(&mut fake);
        assert!(start.is_whole(), "{call}: {start:?}");
    }
}

#[test]
fn on_bios_a_swap_file_made_again_gets_the_menu_written_again_with_its_offset() {
    let mut fake = bios_machine();
    walk_plan(&mut fake, &bios_plan()).unwrap();
    let first = bios_start_of(&mut fake);

    fake.clear_transcript();
    walk_plan(&mut fake, &bios_plan_for_memory(2 * MEMORY)).unwrap();
    assert_eq!(count(&fake, "swapfile /mnt/swap/swapfile "), 1);
    assert_eq!(count(&fake, PUT_MENU), 1);
    assert_eq!(count(&fake, PUT_SPARE_MENU), 1);
    assert_eq!(count(&fake, "bootloader-bios "), 0);
    assert_eq!(count(&fake, "packages "), 0);
    let second = bios_start_of(&mut fake);
    assert!(second.is_whole(), "{second:?}");
    assert_ne!(second.menu, first.menu);
}

#[test]
fn a_bios_installation_interrupted_at_any_call_ends_in_the_same_system() {
    let mut reference = bios_machine();
    walk_plan(&mut reference, &bios_plan()).unwrap();
    let calls: Vec<String> = reference
        .transcript()
        .iter()
        .map(|line| line.lines().next().unwrap().to_owned())
        .collect();
    let wanted = bios_start_of(&mut reference);
    assert!(wanted.is_whole());

    for (index, call) in calls.iter().enumerate() {
        let mut fake = bios_machine();
        fake.fail_on(call);
        let first = walk_plan(&mut fake, &bios_plan());
        fake.clear_transcript();
        let resumed = walk_plan(&mut fake, &bios_plan());
        assert!(
            resumed.is_ok(),
            "call {index} `{call}`: the resumed run failed: {resumed:?}"
        );
        for destructive in ["partition ", "luks-format ", SYSTEM_PACKAGES] {
            assert!(
                count(&fake, destructive) <= 1,
                "call {index} `{call}`: `{destructive}` repeated"
            );
        }
        for call in UEFI_ONLY_CALLS {
            assert_eq!(count(&fake, call), 0, "`{call}` on BIOS");
        }
        if first.is_ok() {
            // Releasing the finished installation was what failed.
            assert!(call.starts_with("umount ") || call.starts_with("luks-close "));
        }

        fake.clear_transcript();
        assert_eq!(
            walk_plan(&mut fake, &bios_plan()),
            Ok(Summary {
                ran: 1,
                skipped: 19
            }),
            "after call {index} `{call}`"
        );
        let start = bios_start_of(&mut fake);
        assert!(start.is_whole(), "call {index} `{call}`: {start:?}");
        assert_eq!(shape_of(&start), shape_of(&wanted), "call {index} `{call}`");
    }
}
