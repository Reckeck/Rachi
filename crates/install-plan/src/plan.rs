use std::fmt;

use hwprobe::Hardware;
use install_model::{Firmware, InstallConfig, LayoutError, erase_layout};

use crate::hardware::{hardware_packages, initramfs_hooks};
use crate::step::{FstabEntry, FstabSource, InstallPlan, Luks, MountSpec, PlannedUser, Step};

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
    ("@swap", "swap"),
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
    pub uefi: bool,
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

    let user_data = config.sizes.user_data_gib.unwrap_or(DEFAULT_USER_DATA_GIB) * GIB;
    let layout =
        erase_layout(facts.disk_bytes, SYSTEM_BYTES + user_data).map_err(PlanError::Layout)?;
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
        Step::Secureboot,
        Step::Initramfs {
            disk: initramfs_disk,
            root_partition: ROOT_PARTITION,
            luks: initramfs_luks,
            hooks: initramfs_hooks(owned(INITRAMFS_HOOKS), &facts.hardware),
            command_line,
            image: format!("/{BOOT_TARGET}/{IMAGE}"),
        },
        Step::Snapper {
            config: ROOT_SNAPSHOTS.to_owned(),
            settings: ROOT_SNAPSHOT_SETTINGS.to_owned(),
            snapshots: format!("/{SNAPSHOTS_TARGET}"),
            first_snapshot: FIRST_SNAPSHOT.to_owned(),
        },
        Step::Swapfile,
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

    fn facts() -> Facts {
        Facts {
            disk_bytes: 64 * GIB,
            rotational: false,
            uefi: true,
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
                "secureboot",
                "initramfs",
                "snapper",
                "swapfile",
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
    fn a_plan_survives_the_trip_through_json() {
        let planned = plan(&config(), &facts()).unwrap();
        let text = serde_json::to_string(&planned).unwrap();
        assert_eq!(serde_json::from_str::<InstallPlan>(&text).unwrap(), planned);
    }
}
