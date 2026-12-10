use std::fmt;

use hwprobe::Hardware;
use install_model::{Firmware, InstallConfig, LayoutError, erase_layout};
use rachi_boot::{BootImage, BootLayout, BootScheme, limine};
use rachi_caps::{Cap, CapSet, boot};

use crate::hardware::{hardware_packages, initramfs_hooks};
use crate::step::{
    FirmwareAccess, FstabEntry, FstabSource, InstallPlan, Luks, MountSpec, PlannedUser, Step,
};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// Room for the installed system itself and its first snapshots, before the
/// user's own data.
const SYSTEM_BYTES: u64 = 12 * GIB;
const DEFAULT_USER_DATA_GIB: u64 = 8;

const BOOT_LABEL: &str = "RACHI_BOOT";
const ROOT_LABEL: &str = "RACHI_ROOT";
const FS_LABEL: &str = "rachios";
const MAPPER_NAME: &str = "rachi-root";
const ROOT_SUBVOLUME: &str = "@";
const ROOT_MOUNT: &str = "/";
const MENU_TIMEOUT: u32 = 3;
const MENU_ENTRY: &str = "RachiOS";
/// The order matters: the container is opened by `sd-encrypt` after the
/// block devices appear and before file systems are looked for.
const INITRAMFS_HOOKS: &[&str] = &[
    "base",
    "systemd",
    "modconf",
    "keyboard",
    "sd-vconsole",
    "block",
    "sd-encrypt",
    "filesystems",
    "fsck",
];

const SWAP_TARGET: &str = "swap";
const SWAPFILE: &str = "swapfile";
/// Compressed memory is the swap of everyday use and has priority 100; the
/// file is there for hibernation and comes after it.
const SWAPFILE_OPTIONS: &str = "defaults,pri=0";

const SNAPSHOTS_TARGET: &str = ".snapshots";
const ROOT_SNAPSHOTS: &str = "root";
const FIRST_SNAPSHOT: &str = "fresh installation";
/// The settings snapper 0.13 gives a new configuration, without hourly
/// snapshots: the root is snapshotted around changes, not by the clock.
const ROOT_SNAPSHOT_SETTINGS: &str = r#"SUBVOLUME="/"
FSTYPE="btrfs"
QGROUP=""
SPACE_LIMIT="0.5"
FREE_LIMIT="0.2"
UNIQUE_NUMBERS="yes"
ALLOW_USERS=""
ALLOW_GROUPS=""
SYNC_ACL="no"
BACKGROUND_COMPARISON="yes"
NUMBER_CLEANUP="yes"
NUMBER_MIN_AGE="3600"
NUMBER_LIMIT="50"
NUMBER_LIMIT_IMPORTANT="10"
TIMELINE_CREATE="no"
TIMELINE_CLEANUP="yes"
TIMELINE_MIN_AGE="3600"
TIMELINE_LIMIT_HOURLY="10"
TIMELINE_LIMIT_DAILY="10"
TIMELINE_LIMIT_WEEKLY="0"
TIMELINE_LIMIT_MONTHLY="10"
TIMELINE_LIMIT_QUARTERLY="0"
TIMELINE_LIMIT_YEARLY="10"
EMPTY_PRE_POST_CLEANUP="yes"
EMPTY_PRE_POST_MIN_AGE="3600"
"#;

/// Subvolumes and where they are mounted, relative to the root.
const SUBVOLUMES: &[(&str, &str)] = &[
    (ROOT_SUBVOLUME, ""),
    ("@home", "home"),
    ("@snapshots", SNAPSHOTS_TARGET),
    ("@var_log", "var/log"),
    ("@var_cache", "var/cache"),
    ("@containers", "var/lib/containers"),
    ("@swap", SWAP_TARGET),
];

const BASE_PACKAGES: &[&str] = &[
    "base",
    "linux",
    "linux-firmware",
    "mkinitcpio",
    "btrfs-progs",
    "cryptsetup",
    "snapper",
    "dosfstools",
    "sudo",
    "polkit",
    "networkmanager",
    "limine",
    "sbctl",
    "systemd-ukify",
    "openssl",
];

/// The packages of `BASE_PACKAGES` that serve one capability of the way the
/// machine starts. A machine without the capability does not get them:
/// `sbctl` brings a package manager hook that signs what was updated, and
/// there is nothing to sign and no firmware to hold keys where the
/// firmware checks no signatures.
const CAPABILITY_PACKAGES: &[(&str, Cap)] =
    &[("sbctl", boot::SECUREBOOT), ("systemd-ukify", boot::UKI)];

/// The stand-ins of the session, the same ones as on the live medium.
const SESSION_PACKAGES: &[&str] = &[
    "xwayland-satellite",
    "greetd",
    "greetd-tuigreet",
    "waybar",
    "fuzzel",
    "mako",
    "swaybg",
    "swaylock",
    "swayidle",
    "alacritty",
    "xdg-desktop-portal-gtk",
    "mesa",
    "pipewire",
    "wireplumber",
    "noto-fonts",
    "otf-font-awesome",
];

/// What the plan needs to know about the machine. Probed before planning,
/// so planning itself reads nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub disk_bytes: u64,
    pub rotational: bool,
    /// The memory the system sees; hibernation writes all of it to the disk.
    pub memory_bytes: u64,
    pub uefi: bool,
    /// The firmware has no platform key and takes the keys it is given.
    pub setup_mode: bool,
    /// The firmware started the live system checking signatures.
    pub secure_boot: bool,
    /// Where the live medium keeps its package repository.
    pub repository: String,
    /// Extra kernel arguments, such as a serial console on a test machine.
    pub kernel_args: Vec<String>,
    /// The processor and display adapters that get packages of their own.
    pub hardware: Hardware,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The answer file asks for firmware the machine did not boot with.
    FirmwareMismatch {
        asked: &'static str,
        booted: &'static str,
    },
    /// Secure Boot is on with keys that are not this machine's own: what
    /// the installation puts on the disk carries no signature they accept.
    SecureBootForeignKeys,
    Layout(LayoutError),
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FirmwareMismatch { asked, booted } => {
                write!(
                    formatter,
                    "the answer file asks for {asked} firmware, the machine booted with {booted}"
                )
            }
            Self::SecureBootForeignKeys => formatter.write_str(
                "Secure Boot is on with keys that are not this machine's own, and the installed \
                 system would not be allowed to start. In the firmware setup, either turn Secure \
                 Boot off, or delete the Secure Boot keys to enter Setup Mode and let the \
                 installation enrol its own",
            ),
            Self::Layout(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for PlanError {}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn btrfs_options(rotational: bool) -> String {
    let medium = if rotational {
        "autodefrag"
    } else {
        "discard=async"
    };
    format!("noatime,compress=zstd:1,{medium}")
}

/// The size of the file hibernation writes the memory to: the memory itself,
/// in whole mebibytes.
pub fn swapfile_bytes(memory_bytes: u64) -> u64 {
    memory_bytes.div_ceil(MIB) * MIB
}

fn packages_with(compositors: &[String], wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let mut packages: Vec<String> = BASE_PACKAGES
        .iter()
        .filter(|package| wanted(package))
        .map(|package| (*package).to_owned())
        .collect();
    packages.extend(compositors.iter().cloned());
    packages.extend(owned(SESSION_PACKAGES));
    packages
}

/// Whether a machine that can do `caps` gets `package`.
fn serves(package: &str, caps: &CapSet) -> bool {
    CAPABILITY_PACKAGES
        .iter()
        .all(|(name, cap)| *name != package || caps.has(*cap))
}

/// Every package an installation with these compositors puts on the disk
/// of a machine that starts this way.
pub fn target_packages(compositors: &[String], scheme: BootScheme) -> Vec<String> {
    let caps = BootLayout::of(scheme).caps();
    packages_with(compositors, |package| serves(package, &caps))
}

/// The packages of every way of starting together: the live medium carries
/// exactly these, with their dependencies and those of the hardware.
pub(crate) fn every_target_package(compositors: &[String]) -> Vec<String> {
    packages_with(compositors, |_| true)
}

/// How the machine the installer runs on was started. This and
/// `scheme_of` are the one place of the installation that asks about the
/// firmware; everything after it works with the answer.
pub fn booted_scheme(facts: &Facts) -> BootScheme {
    if facts.uefi {
        BootScheme::Uefi
    } else {
        BootScheme::Bios
    }
}

/// How the machine being installed starts: the way it was started now,
/// unless the answers ask for the other one.
fn scheme_of(config: &InstallConfig, facts: &Facts) -> Result<BootScheme, PlanError> {
    let booted = booted_scheme(facts);
    match (config.firmware, booted) {
        (Firmware::Uefi, BootScheme::Bios) => Err(PlanError::FirmwareMismatch {
            asked: "UEFI",
            booted: "BIOS",
        }),
        (Firmware::Bios, BootScheme::Uefi) => Err(PlanError::FirmwareMismatch {
            asked: "BIOS",
            booted: "UEFI",
        }),
        (Firmware::Bios | Firmware::Auto, BootScheme::Bios)
        | (Firmware::Uefi | Firmware::Auto, BootScheme::Uefi) => Ok(booted),
    }
}

/// What the installed system keeps about its installation: the answers.
/// A record of a BIOS installation names the firmware even when the
/// answers left it open, so the record says what the disk was made for. A
/// UEFI record keeps the answer as it was given: records written before
/// there was a choice say `auto`, and that is read as UEFI.
fn record_of(config: &InstallConfig, scheme: BootScheme) -> String {
    let firmware = match scheme {
        BootScheme::Uefi => config.firmware,
        BootScheme::Bios => Firmware::Bios,
    };
    InstallConfig {
        firmware,
        ..config.clone()
    }
    .to_toml()
}

/// Builds the steps of an erase-the-disk installation. The configuration is
/// taken as valid: `install_model::validate` comes first.
pub fn plan(config: &InstallConfig, facts: &Facts) -> Result<InstallPlan, PlanError> {
    let scheme = scheme_of(config, facts)?;
    let boot_layout = BootLayout::of(scheme);
    let firmware = if !boot_layout.caps().has(boot::SECUREBOOT) {
        FirmwareAccess::Absent
    } else {
        match (facts.setup_mode, facts.secure_boot) {
            (true, _) => FirmwareAccess::SetupMode,
            (false, false) => FirmwareAccess::Closed,
            (false, true) => return Err(PlanError::SecureBootForeignKeys),
        }
    };
    let boot_target = boot_layout.mount;
    let image = boot_layout.image_in_system();
    let menu = limine::Config {
        timeout: MENU_TIMEOUT,
        serial: false,
        entries: vec![limine::Entry {
            name: MENU_ENTRY.to_owned(),
            boot: boot_layout.entry(""),
        }],
    };
    // A menu that names a unified image is whole now. One that carries the
    // command line waits for the step that knows where the swap file starts.
    let (bootloader_config, initramfs_menu) = match &boot_layout.image {
        BootImage::Uki(_) => (limine::render(&menu), None),
        BootImage::Pair { .. } => (String::new(), Some(menu)),
    };

    let user_data = config.sizes.user_data_gib.unwrap_or(DEFAULT_USER_DATA_GIB) * GIB;
    let swap = swapfile_bytes(facts.memory_bytes);
    let layout = erase_layout(facts.disk_bytes, SYSTEM_BYTES + user_data + swap, scheme)
        .map_err(PlanError::Layout)?;
    let number_of = |mount: &str| {
        layout
            .number_mounted_at(mount)
            .expect("the erase layout mounts the boot partition and the root")
    };
    let boot_partition = number_of(&format!("/{boot_target}"));
    let root_partition = number_of(ROOT_MOUNT);
    let swapfile = format!("/{SWAP_TARGET}/{SWAPFILE}");
    let disk = config.disk.target.clone();
    let luks = Luks {
        label: ROOT_LABEL.to_owned(),
        name: MAPPER_NAME.to_owned(),
        pbkdf: "argon2id".to_owned(),
        allow_discards: !facts.rotational,
    };

    let options = btrfs_options(facts.rotational);
    let mounts: Vec<MountSpec> = SUBVOLUMES
        .iter()
        .map(|(subvolume, target)| MountSpec {
            subvolume: Some((*subvolume).to_owned()),
            target: (*target).to_owned(),
            options: options.clone(),
        })
        .collect();
    let boot = MountSpec {
        subvolume: None,
        target: boot_target.to_owned(),
        options: "umask=0077".to_owned(),
    };

    let mut entries: Vec<FstabEntry> = mounts
        .iter()
        .map(|mount| {
            let subvolume = mount
                .subvolume
                .as_ref()
                .map(|name| format!("subvol={name},"))
                .unwrap_or_default();
            FstabEntry {
                source: FstabSource::Root,
                target: format!("/{}", mount.target),
                kind: "btrfs".to_owned(),
                options: format!("{subvolume}{}", mount.options),
                pass: 0,
            }
        })
        .collect();
    entries.push(FstabEntry {
        source: FstabSource::Boot,
        target: format!("/{boot_target}"),
        kind: "vfat".to_owned(),
        options: boot.options.clone(),
        pass: 2,
    });
    entries.push(FstabEntry {
        source: FstabSource::File(swapfile.clone()),
        target: "none".to_owned(),
        kind: "swap".to_owned(),
        options: SWAPFILE_OPTIONS.to_owned(),
        pass: 0,
    });

    let packages = target_packages(&config.session.wm, scheme);

    let names: Vec<&str> = config.users.iter().map(|user| user.name.as_str()).collect();
    let autologin = (names.len() == 1).then(|| names[0].to_owned());
    let session_command = format!(
        "{}-session",
        config.session.wm.first().map_or("niri", String::as_str)
    );

    let mut command_line =
        format!("root=/dev/mapper/{MAPPER_NAME} rootflags=subvol={ROOT_SUBVOLUME} rw");
    for argument in &facts.kernel_args {
        command_line.push(' ');
        command_line.push_str(argument);
    }
    let (initramfs_disk, initramfs_luks) = (disk.clone(), luks.clone());
    let loader_disk = match scheme {
        BootScheme::Uefi => None,
        BootScheme::Bios => Some(disk.clone()),
    };

    let jobs = vec![
        Step::Partition {
            disk: disk.clone(),
            script: layout.to_sfdisk(),
        },
        Step::Format {
            disk: disk.clone(),
            boot_partition,
            boot_label: BOOT_LABEL.to_owned(),
            root_partition,
            luks: luks.clone(),
            fs_label: FS_LABEL.to_owned(),
            subvolumes: SUBVOLUMES
                .iter()
                .map(|(subvolume, _)| (*subvolume).to_owned())
                .collect(),
        },
        Step::Mount {
            disk: disk.clone(),
            boot_partition,
            root_partition,
            luks: luks.clone(),
            mounts,
            boot,
        },
        Step::Unpack {
            repository: facts.repository.clone(),
            packages,
        },
        Step::Fstab {
            disk: disk.clone(),
            boot_partition,
            luks_name: luks.name.clone(),
            entries,
        },
        Step::Crypttab {
            disk,
            root_partition,
            luks,
        },
        Step::Locale {
            locale: config.locale.clone(),
            timezone: config.timezone.clone(),
            hostname: config.hostname.clone(),
        },
        Step::Keyboard {
            layouts: config.keymap.clone(),
        },
        Step::Users {
            users: config
                .users
                .iter()
                .map(|user| PlannedUser {
                    name: user.name.clone(),
                    admin: user.admin,
                })
                .collect(),
        },
        Step::Hwdrivers {
            repository: facts.repository.clone(),
            packages: hardware_packages(&facts.hardware),
        },
        Step::Session {
            session_command,
            autologin,
        },
        Step::Bootloader {
            scheme,
            disk: loader_disk,
            boot: boot_target.to_owned(),
            config: bootloader_config,
        },
        Step::Swapfile {
            path: swapfile.clone(),
            bytes: swap,
        },
        Step::Initramfs {
            scheme,
            disk: initramfs_disk,
            root_partition,
            luks: initramfs_luks,
            hooks: initramfs_hooks(owned(INITRAMFS_HOOKS), &facts.hardware),
            command_line,
            image: image.clone(),
            resume_from: Some(swapfile),
            loader_config: initramfs_menu,
        },
        Step::Secureboot {
            firmware,
            boot: boot_target.to_owned(),
            image,
        },
        Step::Snapper {
            config: ROOT_SNAPSHOTS.to_owned(),
            settings: ROOT_SNAPSHOT_SETTINGS.to_owned(),
            snapshots: format!("/{SNAPSHOTS_TARGET}"),
            first_snapshot: FIRST_SNAPSHOT.to_owned(),
        },
        Step::Persist,
        Step::Browser,
        Step::Services {
            enable: owned(&["NetworkManager.service", "greetd.service", "fstrim.timer"]),
        },
        Step::Finish {
            record: record_of(config, scheme),
        },
    ];
    Ok(InstallPlan { jobs })
}

#[cfg(test)]
mod tests {
    use rachi_boot::limine;

    use super::*;

    const ANSWERS: &str = r#"
schema = 1
mode = "disk"
locale = "en_US.UTF-8"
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

    fn config() -> InstallConfig {
        InstallConfig::from_toml(ANSWERS).unwrap()
    }

    fn minimum_for(memory_bytes: u64) -> u64 {
        install_model::minimum_disk_bytes(
            SYSTEM_BYTES + DEFAULT_USER_DATA_GIB * GIB + memory_bytes,
            BootScheme::Uefi,
        )
    }

    fn facts() -> Facts {
        Facts {
            disk_bytes: 64 * GIB,
            rotational: false,
            memory_bytes: 8 * GIB,
            uefi: true,
            setup_mode: true,
            secure_boot: false,
            repository: "/live/repo".to_owned(),
            kernel_args: Vec::new(),
            hardware: Hardware::default(),
        }
    }

    #[test]
    fn hardware_decides_what_hwdrivers_installs_and_whether_microcode_is_loaded() {
        let laptop = Facts {
            hardware: Hardware {
                cpu: Some(hwprobe::CpuVendor::Intel),
                gpus: vec![hwprobe::GpuVendor::Intel, hwprobe::GpuVendor::Nvidia],
            },
            ..facts()
        };
        let planned = plan(&config(), &laptop).unwrap();
        let touched: Vec<&Step> = planned
            .jobs
            .iter()
            .filter(|step| matches!(step, Step::Hwdrivers { .. } | Step::Initramfs { .. }))
            .collect();
        insta::assert_json_snapshot!(touched);
    }

    #[test]
    fn erase_plan_on_uefi_with_an_ssd() {
        insta::assert_json_snapshot!(plan(&config(), &facts()).unwrap());
    }

    #[test]
    fn the_exec_list_is_complete_and_in_order() {
        let ids: Vec<&str> = plan(&config(), &facts())
            .unwrap()
            .jobs
            .iter()
            .map(Step::id)
            .collect();
        assert_eq!(
            ids,
            [
                "partition",
                "format",
                "mount",
                "unpack",
                "fstab",
                "crypttab",
                "locale",
                "keyboard",
                "users",
                "hwdrivers",
                "session",
                "bootloader",
                "swapfile",
                "initramfs",
                "secureboot",
                "snapper",
                "persist",
                "browser",
                "services",
                "finish"
            ]
        );
    }

    #[test]
    fn a_rotating_disk_gets_no_discards() {
        let rotating = Facts {
            rotational: true,
            ..facts()
        };
        let text = serde_json::to_string(&plan(&config(), &rotating).unwrap()).unwrap();
        assert!(!text.contains("discard=async"));
        assert!(text.contains("autodefrag"));
        assert!(text.contains("\"allow_discards\":false"));
    }

    #[test]
    fn the_root_subvolume_is_named_at_boot_and_in_the_mount_table() {
        let planned = plan(&config(), &facts()).unwrap();
        let Step::Fstab { entries, .. } = &planned.jobs[4] else {
            panic!("fstab is the fifth step")
        };
        assert_eq!(entries[0].target, "/");
        assert!(entries[0].options.starts_with("subvol=@,"));
        let command_line = planned
            .jobs
            .iter()
            .find_map(|step| match step {
                Step::Initramfs { command_line, .. } => Some(command_line.as_str()),
                _ => None,
            })
            .expect("the plan builds a kernel image");
        assert_eq!(
            command_line,
            "root=/dev/mapper/rachi-root rootflags=subvol=@ rw"
        );
    }

    #[test]
    fn the_swap_file_is_the_memory_in_whole_mebibytes() {
        assert_eq!(swapfile_bytes(0), 0);
        assert_eq!(swapfile_bytes(1), MIB);
        assert_eq!(swapfile_bytes(MIB), MIB);
        assert_eq!(swapfile_bytes(16_303_428 * 1024), 15_922 * MIB);
        assert_eq!(swapfile_bytes(8 * GIB), 8 * GIB);
    }

    #[test]
    fn hibernation_gets_a_swap_file_made_before_the_image_that_names_it() {
        let odd_memory = Facts {
            memory_bytes: 4 * GIB - 4096,
            ..facts()
        };
        let planned = plan(&config(), &odd_memory).unwrap();
        let position = |id: &str| {
            planned
                .jobs
                .iter()
                .position(|step| step.id() == id)
                .unwrap()
        };
        assert!(position("swapfile") < position("initramfs"));
        assert_eq!(
            planned.jobs[position("swapfile")],
            Step::Swapfile {
                path: "/swap/swapfile".to_owned(),
                bytes: 4 * GIB,
            }
        );
        let Step::Initramfs { resume_from, .. } = &planned.jobs[position("initramfs")] else {
            panic!("the initramfs step has parameters")
        };
        assert_eq!(resume_from.as_deref(), Some("/swap/swapfile"));

        let Step::Fstab { entries, .. } = &planned.jobs[position("fstab")] else {
            panic!("the fstab step has parameters")
        };
        assert!(
            entries
                .iter()
                .any(|entry| entry.target == "/swap" && entry.options.starts_with("subvol=@swap,"))
        );
        assert_eq!(
            entries.last(),
            Some(&FstabEntry {
                source: FstabSource::File("/swap/swapfile".to_owned()),
                target: "none".to_owned(),
                kind: "swap".to_owned(),
                options: "defaults,pri=0".to_owned(),
                pass: 0,
            })
        );
    }

    #[test]
    fn the_disk_has_to_hold_the_memory_too() {
        let enough = minimum_for(8 * GIB);
        let fits = Facts {
            disk_bytes: enough,
            ..facts()
        };
        assert!(plan(&config(), &fits).is_ok());
        let more_memory = Facts {
            memory_bytes: 16 * GIB,
            ..fits
        };
        assert_eq!(
            plan(&config(), &more_memory),
            Err(PlanError::Layout(LayoutError::DiskTooSmall {
                needed: minimum_for(16 * GIB),
                available: enough,
            }))
        );
    }

    #[test]
    fn snapshots_of_the_root_go_to_the_flat_snapshots_subvolume() {
        let planned = plan(&config(), &facts()).unwrap();
        let Step::Unpack { packages, .. } = &planned.jobs[3] else {
            panic!("unpack is the fourth step")
        };
        assert!(packages.iter().any(|package| package == "snapper"));
        let Step::Fstab { entries, .. } = &planned.jobs[4] else {
            panic!("fstab is the fifth step")
        };
        let mounted = entries
            .iter()
            .find(|entry| entry.target == "/.snapshots")
            .expect("the snapshots are in the mount table");
        assert!(mounted.options.starts_with("subvol=@snapshots,"));
        let snapper = planned
            .jobs
            .iter()
            .find(|step| step.id() == "snapper")
            .expect("the plan sets up snapshots");
        let Step::Snapper {
            config,
            settings,
            snapshots,
            first_snapshot,
        } = snapper
        else {
            panic!("the snapper step has parameters")
        };
        assert_eq!(config, "root");
        assert_eq!(snapshots, "/.snapshots");
        assert!(settings.contains("SUBVOLUME=\"/\"\n"));
        assert!(settings.contains("FSTYPE=\"btrfs\"\n"));
        assert!(!first_snapshot.is_empty());
    }

    #[test]
    fn two_users_mean_a_greeter_instead_of_autologin() {
        let mut config = config();
        config.users.push(install_model::User {
            name: "second".into(),
            ..config.users[0].clone()
        });
        let planned = plan(&config, &facts()).unwrap();
        assert!(planned.jobs.iter().any(|step| matches!(
            step,
            Step::Session {
                autologin: None,
                ..
            }
        )));
    }

    #[test]
    fn firmware_that_does_not_match_and_small_disks_are_refused() {
        let bios = Facts {
            uefi: false,
            ..facts()
        };
        assert!(plan(&config(), &bios).is_ok());
        let mut asked_uefi = config();
        asked_uefi.firmware = Firmware::Uefi;
        assert_eq!(
            plan(&asked_uefi, &bios),
            Err(PlanError::FirmwareMismatch {
                asked: "UEFI",
                booted: "BIOS"
            })
        );
        let small = Facts {
            disk_bytes: 8 * GIB,
            ..facts()
        };
        assert!(matches!(
            plan(&config(), &small),
            Err(PlanError::Layout(LayoutError::DiskTooSmall { .. }))
        ));
    }

    fn bios_facts() -> Facts {
        Facts {
            uefi: false,
            setup_mode: false,
            ..facts()
        }
    }

    fn bios_plan(facts: &Facts) -> InstallPlan {
        plan(&config(), facts).unwrap()
    }

    #[test]
    fn erase_plan_on_bios_with_an_ssd() {
        insta::assert_json_snapshot!(bios_plan(&bios_facts()));
    }

    #[test]
    fn a_bios_plan_has_the_same_steps_in_the_same_order() {
        let ids =
            |plan: &InstallPlan| -> Vec<&'static str> { plan.jobs.iter().map(Step::id).collect() };
        assert_eq!(
            ids(&bios_plan(&bios_facts())),
            ids(&plan(&config(), &facts()).unwrap())
        );
    }

    #[test]
    fn on_bios_the_boot_partition_is_the_second_and_the_root_the_third() {
        let planned = bios_plan(&bios_facts());
        let mut seen = 0;
        for step in &planned.jobs {
            match step {
                Step::Format {
                    boot_partition,
                    root_partition,
                    ..
                }
                | Step::Mount {
                    boot_partition,
                    root_partition,
                    ..
                } => {
                    assert_eq!((*boot_partition, *root_partition), (2, 3));
                    seen += 1;
                }
                Step::Fstab { boot_partition, .. } => {
                    assert_eq!(*boot_partition, 2);
                    seen += 1;
                }
                Step::Crypttab { root_partition, .. } | Step::Initramfs { root_partition, .. } => {
                    assert_eq!(*root_partition, 3);
                    seen += 1;
                }
                _ => {}
            }
        }
        assert_eq!(seen, 5);
        let Step::Partition { script, .. } = &planned.jobs[0] else {
            panic!("partition is the first step")
        };
        assert_eq!(
            script
                .lines()
                .filter(|line| line.contains("start="))
                .count(),
            3
        );
    }

    #[test]
    fn on_bios_the_kernel_lies_on_the_partition_mounted_at_boot() {
        let planned = bios_plan(&bios_facts());
        let boot_mount = planned
            .jobs
            .iter()
            .find_map(|step| match step {
                Step::Mount { boot, .. } => Some(boot.target.as_str()),
                _ => None,
            })
            .unwrap();
        assert_eq!(boot_mount, "boot");
        let in_table = planned
            .jobs
            .iter()
            .find_map(|step| match step {
                Step::Fstab { entries, .. } => entries
                    .iter()
                    .find(|entry| entry.source == FstabSource::Boot),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (in_table.target.as_str(), in_table.kind.as_str()),
            ("/boot", "vfat")
        );
    }

    #[test]
    fn on_bios_the_loader_goes_to_the_disk_and_its_menu_waits_for_the_command_line() {
        let planned = bios_plan(&bios_facts());
        let bootloader = planned
            .jobs
            .iter()
            .find(|step| step.id() == "bootloader")
            .unwrap();
        assert_eq!(
            bootloader,
            &Step::Bootloader {
                scheme: BootScheme::Bios,
                disk: Some("/dev/disk/by-id/virtio-target".to_owned()),
                boot: "boot".to_owned(),
                config: String::new(),
            }
        );
        let Some(Step::Initramfs {
            scheme,
            image,
            loader_config: Some(menu),
            command_line,
            ..
        }) = planned.jobs.iter().find(|step| step.id() == "initramfs")
        else {
            panic!("the initramfs step of BIOS carries the menu")
        };
        assert_eq!(*scheme, BootScheme::Bios);
        assert_eq!(image.uki(), None);
        assert_eq!(image.files().len(), 2);
        assert_eq!(
            command_line,
            "root=/dev/mapper/rachi-root rootflags=subvol=@ rw"
        );

        // What the step does once it knows the whole command line.
        let mut filled = menu.clone();
        for entry in &mut filled.entries {
            if let limine::EntryBoot::Linux { cmdline, .. } = &mut entry.boot {
                *cmdline = format!("rd.luks.name=0a1b=rachi-root {command_line} resume_offset=1");
            }
        }
        insta::assert_snapshot!(limine::render(&filled), @r"
        timeout: 3

        /RachiOS
            protocol: linux
            path: boot():/vmlinuz-linux
            module_path: boot():/initramfs-linux.img
            cmdline: rd.luks.name=0a1b=rachi-root root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume_offset=1
        ");
    }

    #[test]
    fn on_uefi_the_menu_is_whole_when_the_loader_is_installed() {
        let planned = plan(&config(), &facts()).unwrap();
        for step in &planned.jobs {
            match step {
                Step::Bootloader {
                    scheme,
                    disk,
                    boot,
                    config,
                } => {
                    assert_eq!(
                        (*scheme, disk, boot.as_str()),
                        (BootScheme::Uefi, &None, "efi")
                    );
                    assert_eq!(
                        config,
                        "timeout: 3\n\n/RachiOS\n    protocol: efi\n    path: boot():/EFI/Linux/rachios.efi\n"
                    );
                }
                Step::Initramfs {
                    scheme,
                    image,
                    loader_config,
                    ..
                } => {
                    assert_eq!(*scheme, BootScheme::Uefi);
                    assert_eq!(image.uki(), Some("/efi/EFI/Linux/rachios.efi"));
                    assert_eq!(*loader_config, None);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn bios_has_no_secure_boot_whatever_the_probe_said() {
        for (setup_mode, secure_boot) in [(false, false), (true, false), (false, true)] {
            let probed = Facts {
                setup_mode,
                secure_boot,
                ..bios_facts()
            };
            let planned = bios_plan(&probed);
            assert!(planned.jobs.iter().any(|step| matches!(
                step,
                Step::Secureboot {
                    firmware: FirmwareAccess::Absent,
                    ..
                }
            )));
        }
    }

    #[test]
    fn a_bios_disk_needs_less_room_before_the_root() {
        let needed = install_model::minimum_disk_bytes(
            SYSTEM_BYTES + DEFAULT_USER_DATA_GIB * GIB + 8 * GIB,
            BootScheme::Bios,
        );
        assert!(needed < minimum_for(8 * GIB));
        let fits = Facts {
            disk_bytes: needed,
            ..bios_facts()
        };
        assert!(plan(&config(), &fits).is_ok());
        let short = Facts {
            disk_bytes: needed - 1,
            ..bios_facts()
        };
        assert_eq!(
            plan(&config(), &short),
            Err(PlanError::Layout(LayoutError::DiskTooSmall {
                needed,
                available: needed - 1,
            }))
        );
    }

    #[test]
    fn the_firmware_question_is_answered_from_the_machine_and_checked_against_the_answers() {
        let mut asked = config();
        assert_eq!(scheme_of(&asked, &facts()), Ok(BootScheme::Uefi));
        assert_eq!(scheme_of(&asked, &bios_facts()), Ok(BootScheme::Bios));
        asked.firmware = Firmware::Bios;
        assert_eq!(scheme_of(&asked, &bios_facts()), Ok(BootScheme::Bios));
        assert_eq!(
            scheme_of(&asked, &facts()),
            Err(PlanError::FirmwareMismatch {
                asked: "BIOS",
                booted: "UEFI"
            })
        );
    }

    #[test]
    fn a_bios_machine_gets_the_bios_plan_whether_the_answers_ask_for_it_or_leave_it_open() {
        let mut asked = config();
        let left_open = plan(&asked, &bios_facts()).unwrap();
        assert_eq!(left_open.scheme(), BootScheme::Bios);
        asked.firmware = Firmware::Bios;
        assert_eq!(plan(&asked, &bios_facts()), Ok(left_open));
        assert_eq!(
            plan(&config(), &facts()).unwrap().scheme(),
            BootScheme::Uefi
        );
    }

    fn record_of(plan: &InstallPlan) -> InstallConfig {
        let Some(Step::Finish { record }) = plan.jobs.last() else {
            panic!("finish is the last step")
        };
        InstallConfig::from_toml(record).unwrap()
    }

    #[test]
    fn the_record_of_a_bios_installation_names_the_firmware_it_was_made_for() {
        assert_eq!(config().firmware, Firmware::Auto);
        let recorded = record_of(&bios_plan(&bios_facts()));
        assert_eq!(recorded.firmware, Firmware::Bios);
        // Nothing else of the answers is touched.
        assert_eq!(
            InstallConfig {
                firmware: Firmware::Auto,
                ..recorded
            },
            config()
        );
        // A UEFI record is what it was before there was a choice.
        assert_eq!(record_of(&plan(&config(), &facts()).unwrap()), config());
    }

    fn unpacked(plan: &InstallPlan) -> &[String] {
        let Step::Unpack { packages, .. } = &plan.jobs[3] else {
            panic!("unpack is the fourth step")
        };
        packages
    }

    #[test]
    fn a_bios_system_gets_no_tools_for_what_its_firmware_cannot_do() {
        let bios = bios_plan(&bios_facts());
        let uefi = plan(&config(), &facts()).unwrap();
        let on_bios = unpacked(&bios);
        let on_uefi = unpacked(&uefi);
        let only_uefi: Vec<&String> = on_uefi
            .iter()
            .filter(|package| !on_bios.contains(package))
            .collect();
        assert_eq!(only_uefi, ["sbctl", "systemd-ukify"]);
        assert!(on_bios.iter().all(|package| on_uefi.contains(package)));
        // What starts a BIOS machine and builds what it starts from.
        for package in ["linux", "mkinitcpio", "limine", "dosfstools", "cryptsetup"] {
            assert!(on_bios.iter().any(|name| name == package), "no {package}");
        }
    }

    #[test]
    fn the_state_of_an_installation_started_before_bios_reads_as_the_uefi_plan() {
        let before = r#"[
            {"id": "bootloader", "params": {"boot": "efi", "config": "timeout: 3\n\n/RachiOS\n    protocol: efi\n    path: boot():/EFI/Linux/rachios.efi\n"}},
            {"id": "initramfs", "params": {
                "disk": "/dev/disk/by-id/virtio-target", "root_partition": 2,
                "luks": {"label": "RACHI_ROOT", "name": "rachi-root", "pbkdf": "argon2id", "allow_discards": true},
                "hooks": ["base", "systemd", "modconf", "keyboard", "sd-vconsole", "block", "sd-encrypt", "filesystems", "fsck"],
                "command_line": "root=/dev/mapper/rachi-root rootflags=subvol=@ rw",
                "image": "/efi/EFI/Linux/rachios.efi", "resume_from": "/swap/swapfile"}},
            {"id": "secureboot", "params": {"firmware": "setup-mode", "boot": "efi", "image": "/efi/EFI/Linux/rachios.efi"}}
        ]"#;
        let read: Vec<Step> = serde_json::from_str(before).unwrap();
        let planned = plan(&config(), &facts()).unwrap();
        let today: Vec<Step> = planned
            .jobs
            .iter()
            .filter(|step| ["bootloader", "initramfs", "secureboot"].contains(&step.id()))
            .cloned()
            .collect();
        assert_eq!(read, today);
        for (step, written) in today
            .iter()
            .zip(serde_json::from_str::<Vec<serde_json::Value>>(before).unwrap())
        {
            assert_eq!(serde_json::to_value(step).unwrap(), written);
        }
    }

    #[test]
    fn a_bios_plan_survives_the_trip_through_json() {
        let planned = bios_plan(&bios_facts());
        let text = serde_json::to_string(&planned).unwrap();
        assert_eq!(serde_json::from_str::<InstallPlan>(&text).unwrap(), planned);
    }

    #[test]
    fn firmware_that_holds_its_keys_gets_no_secure_boot_and_the_plan_says_so() {
        let closed = Facts {
            setup_mode: false,
            ..facts()
        };
        let planned = plan(&config(), &closed).unwrap();
        let touched: Vec<&Step> = planned
            .jobs
            .iter()
            .filter(|step| matches!(step, Step::Secureboot { .. }))
            .collect();
        insta::assert_json_snapshot!(touched);
        // Everything else is the plan of a machine in Setup Mode.
        let open = plan(&config(), &facts()).unwrap();
        let others = |plan: &InstallPlan| -> Vec<Step> {
            plan.jobs
                .iter()
                .filter(|step| !matches!(step, Step::Secureboot { .. }))
                .cloned()
                .collect()
        };
        assert_eq!(others(&planned), others(&open));
    }

    #[test]
    fn secure_boot_under_keys_of_others_is_refused() {
        let vendor = Facts {
            setup_mode: false,
            secure_boot: true,
            ..facts()
        };
        assert_eq!(
            plan(&config(), &vendor),
            Err(PlanError::SecureBootForeignKeys)
        );
        // Setup Mode wins: the keys can be replaced, whatever was checked at this start.
        let open = Facts {
            setup_mode: true,
            secure_boot: true,
            ..facts()
        };
        assert!(plan(&config(), &open).is_ok());
    }

    #[test]
    fn the_tools_that_sign_what_the_machine_boots_are_installed() {
        let offered = target_packages(&["niri".to_owned()], BootScheme::Uefi);
        for package in ["sbctl", "systemd-ukify", "openssl"] {
            assert!(offered.iter().any(|name| name == package), "no {package}");
        }
    }

    #[test]
    fn a_plan_survives_the_trip_through_json() {
        let planned = plan(&config(), &facts()).unwrap();
        let text = serde_json::to_string(&planned).unwrap();
        assert_eq!(serde_json::from_str::<InstallPlan>(&text).unwrap(), planned);
    }
}
