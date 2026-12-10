use rachi_boot::{BootImage, BootScheme, limine};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The ordered steps of one installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallPlan {
    pub jobs: Vec<Step>,
}

impl InstallPlan {
    /// How the machine this plan was made for starts: what its
    /// `bootloader` step says, and UEFI when that says nothing.
    pub fn scheme(&self) -> BootScheme {
        self.jobs
            .iter()
            .find_map(|step| match step {
                Step::Bootloader { scheme, .. } => Some(*scheme),
                _ => None,
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Luks {
    /// The label of the container; set last, it marks a finished format.
    pub label: String,
    /// The name it is opened under, during installation and at boot.
    pub name: String,
    pub pbkdf: String,
    pub allow_discards: bool,
}

/// One mount of the target. `target` is relative to the target's root; empty
/// is the root itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MountSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subvolume: Option<String>,
    pub target: String,
    pub options: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FstabSource {
    /// The btrfs inside the encrypted container.
    Root,
    /// The boot partition.
    Boot,
    /// A file of the installed system, by its absolute path.
    File(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FstabEntry {
    pub source: FstabSource,
    /// Absolute in the installed system; `none` for what is not mounted.
    pub target: String,
    pub kind: String,
    pub options: String,
    pub pass: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlannedUser {
    pub name: String,
    pub admin: bool,
}

/// What the firmware let the installation do about Secure Boot when the
/// plan was made. Decided once: enrolling keys changes what the firmware
/// reports, and a resumed installation must not read that as a reason to skip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FirmwareAccess {
    /// The firmware was in Setup Mode: it takes the machine's own keys.
    SetupMode,
    /// The firmware holds a platform key and checks no signatures: nothing
    /// can be enrolled, and nothing is.
    Closed,
    /// The machine starts in a way that has no Secure Boot: there is
    /// nothing to set up and nothing to tell the user to change.
    Absent,
}

/// One step with everything it needs to know. The step names are the ones of
/// the installer's `exec` list. A step whose work belongs to a later
/// milestone is in the list and does nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "id", content = "params", rename_all = "kebab-case")]
pub enum Step {
    Partition {
        disk: String,
        /// The partition table as an `sfdisk` script.
        script: String,
    },
    Format {
        disk: String,
        boot_partition: u32,
        boot_label: String,
        root_partition: u32,
        luks: Luks,
        fs_label: String,
        subvolumes: Vec<String>,
    },
    Mount {
        disk: String,
        boot_partition: u32,
        root_partition: u32,
        luks: Luks,
        /// Outermost first; the first one is the root.
        mounts: Vec<MountSpec>,
        boot: MountSpec,
    },
    Unpack {
        /// The package repository on the live medium.
        repository: String,
        packages: Vec<String>,
    },
    Fstab {
        disk: String,
        boot_partition: u32,
        /// The name the root container is open under.
        luks_name: String,
        entries: Vec<FstabEntry>,
    },
    Crypttab {
        disk: String,
        root_partition: u32,
        luks: Luks,
    },
    Locale {
        locale: String,
        timezone: String,
        hostname: String,
    },
    Keyboard {
        layouts: Vec<String>,
    },
    Users {
        users: Vec<PlannedUser>,
    },
    /// Packages only this machine's hardware needs; none on a machine
    /// that needs none.
    Hwdrivers {
        repository: String,
        packages: Vec<String>,
    },
    Session {
        /// The compositor session the greeter starts.
        session_command: String,
        /// Logged in without asking: the disk passphrase was the login.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        autologin: Option<String>,
    },
    Bootloader {
        /// How the machine starts. A plan made before there was a choice
        /// does not say, and means UEFI.
        #[serde(default, skip_serializing_if = "BootScheme::is_uefi")]
        scheme: BootScheme,
        /// The disk whose first sector starts the boot loader, where the
        /// firmware does not find the loader as a file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disk: Option<String>,
        /// Where the boot file system is mounted, relative to the root.
        boot: String,
        /// The whole configuration of the boot loader. Empty where the
        /// configuration holds the kernel command line: that one is
        /// written by `initramfs`, the step that knows the line.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        config: String,
    },
    /// The file hibernation writes the memory to.
    Swapfile {
        /// Absolute in the installed system.
        path: String,
        bytes: u64,
    },
    Initramfs {
        #[serde(default, skip_serializing_if = "BootScheme::is_uefi")]
        scheme: BootScheme,
        disk: String,
        root_partition: u32,
        luks: Luks,
        hooks: Vec<String>,
        /// The kernel command line after the part that names the encrypted container.
        command_line: String,
        /// What the boot loader starts, as paths inside the installed
        /// system: the unified kernel image this step builds, or the kernel
        /// and the initramfs it builds for it.
        image: BootImage,
        /// The swap file the machine resumes from after hibernation, as a
        /// path inside the installed system. Where it starts on the disk is
        /// known only once it is there: this step asks the disk and puts
        /// the answer into the command line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_from: Option<String>,
        /// The boot loader's menu, where the command line is not built
        /// into the image: this step puts the line into the entries and
        /// writes the configuration and its spare.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loader_config: Option<limine::Config>,
    },
    /// The machine's own keys, the signatures on what it boots, and the
    /// keys given to the firmware last. The disk key is not bound to the
    /// TPM here: that is for the first start under Secure Boot.
    Secureboot {
        firmware: FirmwareAccess,
        /// Where the boot file system is mounted, relative to the root.
        boot: String,
        /// What the boot loader starts, as paths inside the installed
        /// system. Only a unified kernel image can be signed.
        image: BootImage,
    },
    Snapper {
        /// The name of the snapshot configuration.
        config: String,
        /// The whole configuration file.
        settings: String,
        /// Where the subvolume that holds the snapshots is mounted, absolute
        /// in the installed system. The mount step put it there.
        snapshots: String,
        /// The description of the snapshot taken of the fresh system.
        first_snapshot: String,
    },
    Persist,
    Browser,
    Services {
        enable: Vec<String>,
    },
    Finish {
        /// The install record written to the installed system: the answer file as TOML.
        record: String,
    },
}

impl Step {
    /// The step's name in the plan, the log and the progress events.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Partition { .. } => "partition",
            Self::Format { .. } => "format",
            Self::Mount { .. } => "mount",
            Self::Unpack { .. } => "unpack",
            Self::Fstab { .. } => "fstab",
            Self::Crypttab { .. } => "crypttab",
            Self::Locale { .. } => "locale",
            Self::Keyboard { .. } => "keyboard",
            Self::Users { .. } => "users",
            Self::Hwdrivers { .. } => "hwdrivers",
            Self::Session { .. } => "session",
            Self::Bootloader { .. } => "bootloader",
            Self::Swapfile { .. } => "swapfile",
            Self::Initramfs { .. } => "initramfs",
            Self::Secureboot { .. } => "secureboot",
            Self::Snapper { .. } => "snapper",
            Self::Persist => "persist",
            Self::Browser => "browser",
            Self::Services { .. } => "services",
            Self::Finish { .. } => "finish",
        }
    }
}
