use std::fmt;

use hwprobe::Hardware;
use install_model::{Firmware, InstallConfig, LayoutError, erase_layout};
use rachi_boot::BootScheme;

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

const BOOT_PARTITION: u32 = 1;
const ROOT_PARTITION: u32 = 2;
const BOOT_LABEL: &str = "RACHI_BOOT";
const ROOT_LABEL: &str = "RACHI_ROOT";
const FS_LABEL: &str = "rachios";
const MAPPER_NAME: &str = "rachi-root";
const BOOT_TARGET: &str = "efi";
const ROOT_SUBVOLUME: &str = "@";
const IMAGE: &str = "EFI/Linux/rachios.efi";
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
    /// BIOS installations come with a later milestone.
    BiosNotAvailable,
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
            Self::BiosNotAvailable => {
                formatter.write_str("installing on BIOS firmware is not available in this version")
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

/// Every package an installation with these compositors puts on the disk.
/// The live medium carries exactly these, with their dependencies.
pub fn target_packages(compositors: &[String]) -> Vec<String> {
    let mut packages = owned(BASE_PACKAGES);
    packages.extend(compositors.iter().cloned());
    packages.extend(owned(SESSION_PACKAGES));
    packages
}

/// Builds the steps of an erase-the-disk installation. The configuration is
/// taken as valid: `install_model::validate` comes first.
pub fn plan(config: &InstallConfig, facts: &Facts) -> Result<InstallPlan, PlanError> {
    match (config.firmware, facts.uefi) {
        (Firmware::Uefi, false) => {
            return Err(PlanError::FirmwareMismatch {
                asked: "UEFI",
                booted: "BIOS",
            });
        }
        (Firmware::Bios, true) => {
            return Err(PlanError::FirmwareMismatch {
                asked: "BIOS",
                booted: "UEFI",
            });
        }
        (Firmware::Bios | Firmware::Auto, false) => return Err(PlanError::BiosNotAvailable),
        (Firmware::Uefi | Firmware::Auto, true) => {}
    }

    let firmware = match (facts.setup_mode, facts.secure_boot) {
        (true, _) => FirmwareAccess::SetupMode,
        (false, false) => FirmwareAccess::Closed,
        (false, true) => return Err(PlanError::SecureBootForeignKeys),
    };

    let user_data = config.sizes.user_data_gib.unwrap_or(DEFAULT_USER_DATA_GIB) * GIB;
    let swap = swapfile_bytes(facts.memory_bytes);
    let layout = erase_layout(
        facts.disk_bytes,
        SYSTEM_BYTES + user_data + swap,
        BootScheme::Uefi,
    )
    .map_err(PlanError::Layout)?;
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
        target: BOOT_TARGET.to_owned(),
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
        target: format!("/{BOOT_TARGET}"),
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

    let packages = target_packages(&config.session.wm);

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

    let jobs = vec![
        Step::Partition {
            disk: disk.clone(),
            script: layout.to_sfdisk(),
        },
        Step::Format {
            disk: disk.clone(),
            boot_partition: BOOT_PARTITION,
            boot_label: BOOT_LABEL.to_owned(),
            root_partition: ROOT_PARTITION,
            luks: luks.clone(),
            fs_label: FS_LABEL.to_owned(),
            subvolumes: SUBVOLUMES
                .iter()
                .map(|(subvolume, _)| (*subvolume).to_owned())
                .collect(),
        },
        Step::Mount {
            disk: disk.clone(),
            boot_partition: BOOT_PARTITION,
            root_partition: ROOT_PARTITION,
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
            boot_partition: BOOT_PARTITION,
            luks_name: luks.name.clone(),
            entries,
        },
        Step::Crypttab {
            disk,
            root_partition: ROOT_PARTITION,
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
            boot: BOOT_TARGET.to_owned(),
            config: format!(
                "timeout: 3\n\n/RachiOS\n    protocol: efi\n    path: boot():/{IMAGE}\n"
            ),
        },
        Step::Swapfile {
            path: swapfile.clone(),
            bytes: swap,
        },
        Step::Initramfs {
            disk: initramfs_disk,
            root_partition: ROOT_PARTITION,
            luks: initramfs_luks,
            hooks: initramfs_hooks(owned(INITRAMFS_HOOKS), &facts.hardware),
            command_line,
            image: format!("/{BOOT_TARGET}/{IMAGE}"),
            resume_from: Some(swapfile),
        },
        Step::Secureboot {
            firmware,
            boot: BOOT_TARGET.to_owned(),
            image: format!("/{BOOT_TARGET}/{IMAGE}"),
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
            record: config.to_toml(),
        },
    ];
    Ok(InstallPlan { jobs })
}

#[cfg(test)]
mod tests {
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
        assert_eq!(plan(&config(), &bios), Err(PlanError::BiosNotAvailable));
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
        let offered = target_packages(&["niri".to_owned()]);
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
