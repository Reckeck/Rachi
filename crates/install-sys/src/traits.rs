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

pub trait Probe {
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
    fn symlink(&mut self, target: &str, link: &str) -> Result<()>;
    fn read_link(&mut self, link: &str) -> Result<Option<String>>;
}

pub trait Bootloader {
    /// Puts the boot loader's own files on the boot partition mounted at `boot`.
    fn install_uefi(&mut self, boot: &str) -> Result<()>;
    fn uefi_installed(&mut self, boot: &str) -> Result<bool>;
}

/// Everything at once: what a step of the installation gets.
pub trait System: Probe + Disks + Crypt + Fs + Packages + Chroot + Files + Bootloader {}

impl<T: Probe + Disks + Crypt + Fs + Packages + Chroot + Files + Bootloader> System for T {}
