use std::fmt;

use hwprobe::Hardware;

use crate::secret::Secret;

/// A failed call: which operation, and what the system said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysError {
    pub operation: String,
    pub message: String,
}

impl SysError {
    pub fn new(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for SysError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.message)
    }
}

impl std::error::Error for SysError {}

pub type Result<T> = std::result::Result<T, SysError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareKind {
    Uefi,
    Bios,
}

/// What a block device holds, as seen without opening or mounting it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockInfo {
    /// `vfat`, `btrfs`, `crypto_LUKS`, …
    pub kind: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub device: String,
    pub target: String,
    pub options: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuksParams {
    pub pbkdf: String,
    /// Passes discards through to an SSD.
    pub allow_discards: bool,
}

/// A finished swap file, as it lies on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swapfile {
    pub bytes: u64,
    /// Where the file starts on its device, in pages: what the kernel is
    /// told to resume from. Another file at the same path starts elsewhere.
    pub resume_offset: u64,
}

/// What the firmware says about its Secure Boot keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FirmwareKeys {
    /// No platform key: the firmware takes whatever keys it is given.
    pub setup_mode: bool,
    /// The firmware started this system checking signatures.
    pub secure_boot: bool,
}

pub trait Probe {
    /// The Secure Boot state; all off on firmware that has none.
    fn firmware_keys(&mut self) -> Result<FirmwareKeys>;
    fn firmware(&mut self) -> Result<FirmwareKind>;
    fn memory_bytes(&mut self) -> Result<u64>;
    fn is_rotational(&mut self, disk: &str) -> Result<bool>;
    fn block_info(&mut self, device: &str) -> Result<BlockInfo>;
    /// The processor and the display adapters: what decides which hardware
    /// packages the installed system gets.
    fn hardware(&mut self) -> Result<Hardware>;
}

pub trait Disks {
    fn disk_size(&mut self, disk: &str) -> Result<u64>;
    /// The partition table as an `sfdisk` dump; `None` when the disk has none.
    fn table(&mut self, disk: &str) -> Result<Option<String>>;
    /// Replaces the partition table. Everything on the disk is lost.
    fn write_table(&mut self, disk: &str, script: &str) -> Result<()>;
    /// The device of partition `number` (from 1) of `disk`.
    fn partition(&mut self, disk: &str, number: u32) -> Result<String>;
}

pub trait Crypt {
    fn luks_format(&mut self, device: &str, passphrase: &Secret, params: &LuksParams)
    -> Result<()>;
    fn luks_set_label(&mut self, device: &str, label: &str) -> Result<()>;
    /// Opens `device` as `/dev/mapper/<name>` and returns that path.
    fn luks_open(
        &mut self,
        device: &str,
        name: &str,
        passphrase: &Secret,
        params: &LuksParams,
    ) -> Result<String>;
    /// The mapped device, when `name` is open.
    fn luks_opened(&mut self, name: &str) -> Result<Option<String>>;
    fn luks_close(&mut self, name: &str) -> Result<()>;
}

pub trait Fs {
    fn mkfs_fat32(&mut self, device: &str, label: &str) -> Result<()>;
    fn mkfs_btrfs(&mut self, device: &str, label: &str) -> Result<()>;
    /// Creates subvolumes at the top level of the btrfs on `device`. None
    /// becomes the default one: every mount names its subvolume.
    fn create_subvolumes(&mut self, device: &str, names: &[String]) -> Result<()>;
    fn mount(&mut self, device: &str, target: &str, options: &str) -> Result<()>;
    /// Everything mounted at or under `root`, outermost first.
    fn mounts_under(&mut self, root: &str) -> Result<Vec<Mount>>;
    /// Unmounts everything at or under `root`, innermost first.
    fn unmount_under(&mut self, root: &str) -> Result<()>;
    /// Makes a swap file of `bytes` at `path`, in place of whatever is there.
    fn make_swapfile(&mut self, path: &str, bytes: u64) -> Result<()>;
    /// The swap file at `path`; `None` when nothing is there or what is
    /// there was never finished.
    fn swapfile(&mut self, path: &str) -> Result<Option<Swapfile>>;
}

pub trait Packages {
    /// Installs `packages` into the system mounted at `root` from the
    /// package repository at `repository` (a directory on the live medium).
    fn install(&mut self, root: &str, repository: &str, packages: &[String]) -> Result<()>;
    /// Removes what an interrupted `install` left at `root`: every file on
    /// the file systems mounted at or under it. The mount points stay, and
    /// so does the package manager's lock, until the next `install`.
    fn discard(&mut self, root: &str) -> Result<()>;
}

pub trait Chroot {
    /// Runs a program inside the system mounted at `root`; `stdin`, when
    /// given, is written to it and never logged. Returns its standard output.
    fn run_in(&mut self, root: &str, argv: &[&str], stdin: Option<&Secret>) -> Result<String>;
}

pub trait Files {
    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>>;
    /// Creates the parent directories as needed.
    fn write(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()>;
    /// Puts `content` in the place of the file at `path` so that a machine
    /// that loses power finds either the old file or the new one, whole:
    /// the content is written and flushed under another name beside it,
    /// then renamed over it, and the directory is flushed. For files a
    /// system cannot start without; `write` leaves an empty file behind
    /// when it is cut short. Creates the parent directories as needed.
    fn replace(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()>;
    fn symlink(&mut self, target: &str, link: &str) -> Result<()>;
    fn read_link(&mut self, link: &str) -> Result<Option<String>>;
}

pub trait Bootloader {
    /// Puts the boot loader's own files on the boot partition mounted at `boot`.
    fn install_uefi(&mut self, boot: &str) -> Result<()>;
    fn uefi_installed(&mut self, boot: &str) -> Result<bool>;
    /// Makes `disk` start the boot loader on firmware that reads no file
    /// system: the loader's last stage as a file on the boot partition
    /// mounted at `boot`, the first two into the first sector of the disk
    /// and its BIOS boot partition. Doing it again changes nothing.
    fn install_bios(&mut self, boot: &str, disk: &str) -> Result<()>;
    /// Whether the loader's last stage lies at `boot` with something in it,
    /// and the first sector of `disk` holds a program the firmware can
    /// start. Whose program that is cannot be told: there is nothing to
    /// compare it with, so a step that has to know keeps its own marker.
    fn bios_installed(&mut self, boot: &str, disk: &str) -> Result<bool>;
    /// Writes the checksum of the configuration that lies at `boot` into
    /// the boot loader there. The loader then refuses any other
    /// configuration, and a signature it carried is no longer valid.
    fn pin_loader_config(&mut self, boot: &str) -> Result<()>;
    /// Whether the boot loader at `boot` carries the checksum of the
    /// configuration that lies beside it now.
    fn loader_config_pinned(&mut self, boot: &str) -> Result<bool>;
}

/// The machine's own Secure Boot keys, kept in the system mounted at `root`,
/// and the signatures made with them. `file` is a path inside that system.
pub trait SecureBoot {
    fn signing_keys_exist(&mut self, root: &str) -> Result<bool>;
    /// Makes the keys that are missing; keys that exist stay as they are.
    fn create_signing_keys(&mut self, root: &str) -> Result<()>;
    fn sign(&mut self, root: &str, file: &str) -> Result<()>;
    /// Whether the EFI program at `file` carries a signature of these keys.
    fn signed(&mut self, root: &str, file: &str) -> Result<bool>;
    /// Gives the keys to the firmware, with the vendor keys option ROMs and
    /// other systems are signed with. The firmware takes them in Setup Mode
    /// only, and checks signatures from the next start on.
    fn enroll_keys(&mut self, root: &str) -> Result<()>;
    /// Whether the firmware's platform key is the one of these keys.
    fn keys_enrolled(&mut self, root: &str) -> Result<bool>;
    /// Makes the key pair the measurements of a kernel image are signed
    /// with, at these paths inside the system; the private key is readable
    /// by root only. The public key is written last.
    fn create_policy_keys(&mut self, root: &str, private: &str, public: &str) -> Result<()>;
}

/// Everything at once: what a step of the installation gets.
pub trait System:
    Probe + Disks + Crypt + Fs + Packages + Chroot + Files + Bootloader + SecureBoot
{
}

impl<T: Probe + Disks + Crypt + Fs + Packages + Chroot + Files + Bootloader + SecureBoot> System
    for T
{
}
