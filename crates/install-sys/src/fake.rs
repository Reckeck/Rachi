use std::collections::{BTreeMap, BTreeSet};

use hwprobe::Hardware;

use crate::paths::TargetPaths;
use crate::secret::Secret;
use crate::traits::{
    BlockInfo, Bootloader, Chroot, Crypt, Disks, Files, FirmwareKeys, FirmwareKind, Fs, LuksParams,
    Mount, Packages, Probe, Result, SecureBoot, Swapfile, SysError,
};

const LOADER_FILE: &str = TargetPaths::LOADER_FILE;
const BIOS_LOADER_FILE: &str = TargetPaths::BIOS_LOADER_FILE;
const FRESH_LOADER: &str = "loader";
const SIGNING_CERTIFICATE: &str = "var/lib/sbctl/keys/db/db.pem";
const SIGNED_BY: &str = "\nsigned by ";
const IMAGE_BUILDER: &str = "mkinitcpio";
const IMAGE_PRESET: &str = "etc/mkinitcpio.d/linux.preset";
/// What a preset can build, the unified image first: a preset that names
/// one builds nothing else that is kept.
const IMAGE_SETTINGS: [&str; 2] = ["default_uki=", "default_image="];
/// The package whose install script puts the kernel where the boot loader
/// or the image builder finds it.
const KERNEL_PACKAGE: &str = "linux";
const KERNEL_FILE: &str = "boot/vmlinuz-linux";
const FRESH_KERNEL: &[u8] = b"kernel";
/// What stands in for key material: the fake machine has none.
const PRIVATE_KEY_STAND_IN: &[u8] = b"not a key";
const PUBLIC_KEY_STAND_IN: &[u8] =
    b"-----BEGIN PUBLIC KEY-----\nnot a key\n-----END PUBLIC KEY-----\n";
const SWAP_OFFSET: u64 = 533_760;
const SWAP_MARK: &str = "swap";
/// What a swap file is before it is finished: space without a signature.
const UNFINISHED_SWAP: &[u8] = b"allocated";

/// A disk of the fake machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeDisk {
    pub size: u64,
    pub rotational: bool,
    table: Option<String>,
    /// The first sector holds a program the firmware can start.
    boot_code: bool,
}

impl FakeDisk {
    pub fn new(size: u64) -> Self {
        Self {
            size,
            rotational: false,
            table: None,
            boot_code: false,
        }
    }
}

/// A block device with something on it. `epoch` changes whenever the content
/// is destroyed, so files written before that are gone.
#[derive(Clone, Debug, Default)]
struct Block {
    info: BlockInfo,
    epoch: u64,
    subvolumes: BTreeSet<String>,
}

#[derive(Clone, Debug)]
struct Entry {
    content: Vec<u8>,
    link: bool,
    /// Where the file lives: a mounted file system, or the live system itself.
    storage: String,
}

type ChrootHook = fn(&mut Fake, &str, &[&str]) -> Result<String>;

/// A model of a machine. Calls that change it are recorded, one line each, in
/// the transcript; calls that only look are not.
pub struct Fake {
    firmware: FirmwareKind,
    firmware_keys: FirmwareKeys,
    /// The signing keys whose platform key the firmware holds.
    platform_key: Option<String>,
    memory: u64,
    hardware: Hardware,
    disks: BTreeMap<String, FakeDisk>,
    blocks: BTreeMap<String, Block>,
    /// What is inside a closed encrypted container, by its device.
    sealed: BTreeMap<String, Block>,
    /// Open containers: mapping name to the device underneath.
    opened: BTreeMap<String, String>,
    mounts: Vec<Mount>,
    files: BTreeMap<String, Entry>,
    transcript: Vec<String>,
    counter: u64,
    fail_on: Option<String>,
    chroot_hook: Option<ChrootHook>,
}

fn is_under(path: &str, root: &str) -> bool {
    path == root
        || root == "/"
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn option_value<'a>(options: &'a str, key: &str) -> Option<&'a str> {
    options
        .split(',')
        .find_map(|option| option.strip_prefix(key)?.strip_prefix('='))
}

impl Fake {
    pub fn new(firmware: FirmwareKind, memory: u64) -> Self {
        Self {
            firmware,
            firmware_keys: FirmwareKeys::default(),
            platform_key: None,
            memory,
            hardware: Hardware::default(),
            disks: BTreeMap::new(),
            blocks: BTreeMap::new(),
            sealed: BTreeMap::new(),
            opened: BTreeMap::new(),
            mounts: Vec::new(),
            files: BTreeMap::new(),
            transcript: Vec::new(),
            counter: 0,
            fail_on: None,
            chroot_hook: None,
        }
    }

    pub fn with_disk(mut self, path: &str, disk: FakeDisk) -> Self {
        self.disks.insert(path.to_owned(), disk);
        self
    }

    pub fn with_hardware(mut self, hardware: Hardware) -> Self {
        self.hardware = hardware;
        self
    }

    /// The Secure Boot state the firmware reports. Keys it holds from the
    /// start are somebody else's.
    pub fn with_firmware_keys(mut self, keys: FirmwareKeys) -> Self {
        self.set_firmware_keys(keys);
        self
    }

    pub fn set_firmware_keys(&mut self, keys: FirmwareKeys) {
        self.firmware_keys = keys;
        self.platform_key = (!keys.setup_mode).then(|| "a vendor's".to_owned());
    }

    /// Every change made so far, in order.
    pub fn transcript(&self) -> &[String] {
        &self.transcript
    }

    pub fn clear_transcript(&mut self) {
        self.transcript.clear();
    }

    /// Makes the next changing call whose transcript line starts with
    /// `prefix` fail instead of happening. One failure, then back to normal.
    pub fn fail_on(&mut self, prefix: &str) {
        self.fail_on = Some(prefix.to_owned());
    }

    /// The file at `path` is gone, as after a file system lost it.
    pub fn lose(&mut self, path: &str) {
        self.files.remove(path);
    }

    /// The first sector of `disk` no longer starts anything, as after
    /// another tool wrote over it.
    pub fn blank_first_sector(&mut self, disk: &str) {
        if let Some(disk) = self.disks.get_mut(disk) {
            disk.boot_code = false;
        }
    }

    /// What programs run in the installed system do to the fake machine and
    /// print. Without a hook they do nothing and print nothing.
    pub fn on_chroot(&mut self, hook: ChrootHook) {
        self.chroot_hook = Some(hook);
    }

    fn record(&mut self, line: String) -> Result<()> {
        if let Some(prefix) = &self.fail_on
            && line.starts_with(prefix.as_str())
        {
            self.fail_on = None;
            let operation = line.lines().next().unwrap_or_default().to_owned();
            return Err(SysError::new(operation, "injected failure"));
        }
        self.transcript.push(line);
        Ok(())
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{:04}", self.counter)
    }

    fn disk(&self, disk: &str) -> Result<&FakeDisk> {
        self.disks
            .get(disk)
            .ok_or_else(|| SysError::new(format!("disk {disk}"), "no such disk"))
    }

    fn block(&self, device: &str) -> Result<&Block> {
        self.blocks
            .get(device)
            .ok_or_else(|| SysError::new(format!("device {device}"), "no such device"))
    }

    fn block_mut(&mut self, device: &str) -> Result<&mut Block> {
        self.blocks
            .get_mut(device)
            .ok_or_else(|| SysError::new(format!("device {device}"), "no such device"))
    }

    fn busy(&self, device: &str) -> bool {
        self.mounts.iter().any(|mount| mount.device == device)
            || self.opened.values().any(|under| under == device)
    }

    fn refuse_busy(&self, operation: &str, device: &str) -> Result<()> {
        if self.busy(device) {
            return Err(SysError::new(
                format!("{operation} {device}"),
                "the device is in use",
            ));
        }
        Ok(())
    }

    fn reformat(&mut self, device: &str, kind: &str, label: Option<&str>) -> Result<()> {
        let uuid = self.next_id(kind);
        let block = self.block_mut(device)?;
        *block = Block {
            info: BlockInfo {
                kind: Some(kind.to_owned()),
                label: label.map(str::to_owned),
                uuid: Some(uuid),
            },
            epoch: block.epoch + 1,
            ..Block::default()
        };
        self.sealed.remove(device);
        Ok(())
    }

    /// Where a path lives right now.
    fn storage_of(&self, path: &str) -> String {
        let covering = self
            .mounts
            .iter()
            .filter(|mount| is_under(path, &mount.target))
            .max_by_key(|mount| mount.target.len());
        let Some(mount) = covering else {
            return "live".to_owned();
        };
        let block = self.blocks.get(&mount.device);
        let subvolume = option_value(&mount.options, "subvol").unwrap_or_default();
        format!(
            "{}#{}:{subvolume}",
            mount.device,
            block.map_or(0, |block| block.epoch)
        )
    }

    fn entry(&self, path: &str) -> Option<&Entry> {
        self.files
            .get(path)
            .filter(|entry| entry.storage == self.storage_of(path))
    }

    /// Which signing keys the system at `root` holds.
    fn signing_keys(&self, root: &str) -> Option<String> {
        let certificate = TargetPaths::new(root).at(SIGNING_CERTIFICATE);
        self.entry(&certificate)
            .map(|entry| String::from_utf8_lossy(&entry.content).into_owned())
    }

    fn signature(&self, root: &str) -> Option<String> {
        self.signing_keys(root)
            .map(|keys| format!("{SIGNED_BY}{keys}"))
    }

    /// What the loader carries once it is bound to the configuration beside it.
    fn pinned_loader(&self, boot: &str) -> Option<String> {
        let config = self.entry(&format!("{boot}/limine.conf"))?;
        Some(format!(
            "{FRESH_LOADER} for {}",
            String::from_utf8_lossy(&config.content)
        ))
    }

    /// A new kernel image, or a new initramfs, where the preset of the
    /// system at `root` wants it: another file than before, without a
    /// signature.
    fn build_image(&mut self, root: &str) {
        let paths = TargetPaths::new(root);
        let Some(preset) = self.entry(&paths.at(IMAGE_PRESET)) else {
            return;
        };
        let preset = String::from_utf8_lossy(&preset.content).into_owned();
        let Some(image) = IMAGE_SETTINGS
            .iter()
            .find_map(|setting| preset.lines().find_map(|line| line.strip_prefix(setting)))
        else {
            return;
        };
        let content = self.next_id("image");
        self.put(
            &paths.at(image.trim_matches('"')),
            content.as_bytes(),
            false,
        );
    }

    fn put(&mut self, path: &str, content: &[u8], link: bool) {
        let storage = self.storage_of(path);
        self.files.insert(
            path.to_owned(),
            Entry {
                content: content.to_vec(),
                link,
                storage,
            },
        );
    }
}

impl Probe for Fake {
    fn firmware(&mut self) -> Result<FirmwareKind> {
        Ok(self.firmware)
    }

    fn firmware_keys(&mut self) -> Result<FirmwareKeys> {
        Ok(self.firmware_keys)
    }

    fn memory_bytes(&mut self) -> Result<u64> {
        Ok(self.memory)
    }

    fn is_rotational(&mut self, disk: &str) -> Result<bool> {
        Ok(self.disk(disk)?.rotational)
    }

    fn block_info(&mut self, device: &str) -> Result<BlockInfo> {
        Ok(self
            .blocks
            .get(device)
            .map(|block| block.info.clone())
            .unwrap_or_default())
    }

    fn hardware(&mut self) -> Result<Hardware> {
        Ok(self.hardware.clone())
    }
}

impl Disks for Fake {
    fn disk_size(&mut self, disk: &str) -> Result<u64> {
        Ok(self.disk(disk)?.size)
    }

    fn table(&mut self, disk: &str) -> Result<Option<String>> {
        Ok(self.disk(disk)?.table.clone())
    }

    fn write_table(&mut self, disk: &str, script: &str) -> Result<()> {
        self.disk(disk)?;
        let prefix = format!("{disk}-part");
        if let Some(device) = self
            .blocks
            .keys()
            .find(|device| device.starts_with(&prefix) && self.busy(device))
        {
            return Err(SysError::new(
                format!("partition {disk}"),
                format!("{device} is in use"),
            ));
        }
        self.record(format!("partition {disk}\n{}", script.trim_end()))?;
        let epoch = self
            .blocks
            .values()
            .map(|block| block.epoch)
            .max()
            .unwrap_or(0)
            + 1;
        self.blocks.retain(|device, _| !device.starts_with(&prefix));
        self.sealed.retain(|device, _| !device.starts_with(&prefix));
        let partitions = script
            .lines()
            .filter(|line| line.contains("start="))
            .count();
        for number in 1..=partitions {
            self.blocks.insert(
                format!("{prefix}{number}"),
                Block {
                    epoch,
                    ..Block::default()
                },
            );
        }
        let written = self.disks.get_mut(disk).expect("checked above");
        written.table = Some(script.to_owned());
        written.boot_code = false;
        Ok(())
    }

    fn partition(&mut self, disk: &str, number: u32) -> Result<String> {
        let device = format!("{disk}-part{number}");
        self.block(&device)?;
        Ok(device)
    }
}

impl Crypt for Fake {
    fn luks_format(
        &mut self,
        device: &str,
        _passphrase: &Secret,
        params: &LuksParams,
    ) -> Result<()> {
        self.block(device)?;
        self.refuse_busy("luks-format", device)?;
        self.record(format!("luks-format {device} pbkdf={}", params.pbkdf))?;
        self.reformat(device, "crypto_LUKS", None)
    }

    fn luks_set_label(&mut self, device: &str, label: &str) -> Result<()> {
        if self.block(device)?.info.kind.as_deref() != Some("crypto_LUKS") {
            return Err(SysError::new(
                format!("luks-label {device}"),
                "not an encrypted container",
            ));
        }
        self.record(format!("luks-label {device} {label}"))?;
        self.block_mut(device)?.info.label = Some(label.to_owned());
        Ok(())
    }

    fn luks_open(
        &mut self,
        device: &str,
        name: &str,
        _passphrase: &Secret,
        params: &LuksParams,
    ) -> Result<String> {
        if self.block(device)?.info.kind.as_deref() != Some("crypto_LUKS") {
            return Err(SysError::new(
                format!("luks-open {device}"),
                "not an encrypted container",
            ));
        }
        if self.opened.contains_key(name) {
            return Err(SysError::new(
                format!("luks-open {device}"),
                format!("{name} is already open"),
            ));
        }
        let discards = if params.allow_discards {
            " discards"
        } else {
            ""
        };
        self.record(format!("luks-open {device} as {name}{discards}"))?;
        let mapped = format!("/dev/mapper/{name}");
        let inside = self.sealed.remove(device).unwrap_or_else(|| Block {
            epoch: self.counter,
            ..Block::default()
        });
        self.blocks.insert(mapped.clone(), inside);
        self.opened.insert(name.to_owned(), device.to_owned());
        Ok(mapped)
    }

    fn luks_opened(&mut self, name: &str) -> Result<Option<String>> {
        Ok(self
            .opened
            .contains_key(name)
            .then(|| format!("/dev/mapper/{name}")))
    }

    fn luks_close(&mut self, name: &str) -> Result<()> {
        let mapped = format!("/dev/mapper/{name}");
        let Some(device) = self.opened.get(name).cloned() else {
            return Err(SysError::new(format!("luks-close {name}"), "not open"));
        };
        self.refuse_busy("luks-close", &mapped)?;
        self.record(format!("luks-close {name}"))?;
        self.opened.remove(name);
        if let Some(inside) = self.blocks.remove(&mapped) {
            self.sealed.insert(device, inside);
        }
        Ok(())
    }
}

impl Fs for Fake {
    fn mkfs_fat32(&mut self, device: &str, label: &str) -> Result<()> {
        self.block(device)?;
        self.refuse_busy("mkfs.fat32", device)?;
        self.record(format!("mkfs.fat32 {device} label={label}"))?;
        self.reformat(device, "vfat", Some(label))
    }

    fn mkfs_btrfs(&mut self, device: &str, label: &str) -> Result<()> {
        self.block(device)?;
        self.refuse_busy("mkfs.btrfs", device)?;
        self.record(format!("mkfs.btrfs {device} label={label}"))?;
        self.reformat(device, "btrfs", Some(label))
    }

    fn create_subvolumes(&mut self, device: &str, names: &[String]) -> Result<()> {
        if self.block(device)?.info.kind.as_deref() != Some("btrfs") {
            return Err(SysError::new(format!("subvolumes {device}"), "not btrfs"));
        }
        self.record(format!("subvolumes {device} {}", names.join(" ")))?;
        self.block_mut(device)?
            .subvolumes
            .extend(names.iter().cloned());
        Ok(())
    }

    fn mount(&mut self, device: &str, target: &str, options: &str) -> Result<()> {
        let operation = format!("mount {device} {target}");
        let block = self.block(device)?;
        if !matches!(block.info.kind.as_deref(), Some("vfat" | "btrfs")) {
            return Err(SysError::new(operation, "no file system on the device"));
        }
        if let Some(subvolume) = option_value(options, "subvol")
            && !block.subvolumes.contains(subvolume)
        {
            return Err(SysError::new(
                operation,
                format!("no subvolume {subvolume}"),
            ));
        }
        if self.mounts.iter().any(|mount| mount.target == target) {
            return Err(SysError::new(
                operation,
                "something is mounted there already",
            ));
        }
        self.record(format!("{operation} {options}"))?;
        self.mounts.push(Mount {
            device: device.to_owned(),
            target: target.to_owned(),
            options: options.to_owned(),
        });
        Ok(())
    }

    fn mounts_under(&mut self, root: &str) -> Result<Vec<Mount>> {
        let mut found: Vec<Mount> = self
            .mounts
            .iter()
            .filter(|mount| is_under(&mount.target, root))
            .cloned()
            .collect();
        found.sort_by_key(|mount| mount.target.len());
        Ok(found)
    }

    fn unmount_under(&mut self, root: &str) -> Result<()> {
        let mut found = self.mounts_under(root)?;
        found.reverse();
        for mount in found {
            self.record(format!("umount {}", mount.target))?;
            self.mounts.retain(|other| other.target != mount.target);
        }
        Ok(())
    }

    fn make_swapfile(&mut self, path: &str, bytes: u64) -> Result<()> {
        // The space is taken first and signed last; a tool stopped half-way
        // leaves a file that is not a swap file yet.
        self.put(path, UNFINISHED_SWAP, false);
        self.record(format!("swapfile {path} bytes={bytes}"))?;
        // No two files start at the same place.
        self.counter += 1;
        let resume_offset = SWAP_OFFSET + 2048 * self.counter;
        let content = format!("{SWAP_MARK} {bytes} {resume_offset}");
        self.put(path, content.as_bytes(), false);
        Ok(())
    }

    fn swapfile(&mut self, path: &str) -> Result<Option<Swapfile>> {
        let Some(entry) = self.entry(path) else {
            return Ok(None);
        };
        let content = String::from_utf8_lossy(&entry.content);
        let mut fields = content.split(' ');
        if fields.next() != Some(SWAP_MARK) {
            return Ok(None);
        }
        let mut number = || fields.next().and_then(|field| field.parse().ok());
        Ok(number()
            .zip(number())
            .map(|(bytes, resume_offset)| Swapfile {
                bytes,
                resume_offset,
            }))
    }
}

impl Packages for Fake {
    fn install(&mut self, root: &str, repository: &str, packages: &[String]) -> Result<()> {
        if !self.mounts.iter().any(|mount| mount.target == root) {
            return Err(SysError::new(
                format!("packages {root}"),
                "nothing is mounted there",
            ));
        }
        // The package manager holds its lock while it works; one that is
        // stopped half-way leaves the lock behind.
        let lock = TargetPaths::new(root).package_lock();
        self.put(&lock, b"", false);
        self.record(format!(
            "packages {root} from {repository}: {}",
            packages.join(" ")
        ))?;
        self.files.remove(&lock);
        if packages.iter().any(|package| package == KERNEL_PACKAGE) {
            self.put(&TargetPaths::new(root).at(KERNEL_FILE), FRESH_KERNEL, false);
        }
        Ok(())
    }

    fn discard(&mut self, root: &str) -> Result<()> {
        self.record(format!("discard packages {root}"))?;
        let lock = TargetPaths::new(root).package_lock();
        self.files
            .retain(|path, _| !is_under(path, root) || *path == lock);
        Ok(())
    }
}

impl Chroot for Fake {
    fn run_in(&mut self, root: &str, argv: &[&str], _stdin: Option<&Secret>) -> Result<String> {
        self.record(format!("chroot {root}: {}", argv.join(" ")))?;
        if argv.first() == Some(&IMAGE_BUILDER) {
            self.build_image(root);
        }
        match self.chroot_hook {
            Some(hook) => hook(self, root, argv),
            None => Ok(String::new()),
        }
    }
}

impl Files for Fake {
    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .entry(path)
            .filter(|entry| !entry.link)
            .map(|entry| entry.content.clone()))
    }

    fn write(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()> {
        self.record(format!(
            "write {path} mode={mode:o} bytes={}",
            content.len()
        ))?;
        self.put(path, content, false);
        Ok(())
    }

    fn replace(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()> {
        self.record(format!(
            "replace {path} mode={mode:o} bytes={}",
            content.len()
        ))?;
        self.put(path, content, false);
        Ok(())
    }

    fn symlink(&mut self, target: &str, link: &str) -> Result<()> {
        self.record(format!("symlink {link} -> {target}"))?;
        self.put(link, target.as_bytes(), true);
        Ok(())
    }

    fn read_link(&mut self, link: &str) -> Result<Option<String>> {
        Ok(self
            .entry(link)
            .filter(|entry| entry.link)
            .map(|entry| String::from_utf8_lossy(&entry.content).into_owned()))
    }
}

impl Bootloader for Fake {
    fn install_uefi(&mut self, boot: &str) -> Result<()> {
        self.record(format!("bootloader {boot}"))?;
        self.put(
            &format!("{boot}/{LOADER_FILE}"),
            FRESH_LOADER.as_bytes(),
            false,
        );
        Ok(())
    }

    fn uefi_installed(&mut self, boot: &str) -> Result<bool> {
        Ok(self.entry(&format!("{boot}/{LOADER_FILE}")).is_some())
    }

    fn install_bios(&mut self, boot: &str, disk: &str) -> Result<()> {
        self.disk(disk)?;
        self.record(format!("bootloader-bios {boot} {disk}"))?;
        self.put(
            &format!("{boot}/{BIOS_LOADER_FILE}"),
            FRESH_LOADER.as_bytes(),
            false,
        );
        self.disks.get_mut(disk).expect("checked above").boot_code = true;
        Ok(())
    }

    fn bios_installed(&mut self, boot: &str, disk: &str) -> Result<bool> {
        let stage_there = self
            .entry(&format!("{boot}/{BIOS_LOADER_FILE}"))
            .is_some_and(|stage| !stage.content.is_empty());
        Ok(stage_there && self.disk(disk)?.boot_code)
    }

    fn pin_loader_config(&mut self, boot: &str) -> Result<()> {
        let operation = format!("loader-config-checksum {boot}");
        let loader = format!("{boot}/{LOADER_FILE}");
        let (Some(pinned), Some(_)) = (self.pinned_loader(boot), self.entry(&loader)) else {
            return Err(SysError::new(
                operation,
                "no boot loader or no configuration",
            ));
        };
        self.record(operation)?;
        self.put(&loader, pinned.as_bytes(), false);
        Ok(())
    }

    fn loader_config_pinned(&mut self, boot: &str) -> Result<bool> {
        let Some(pinned) = self.pinned_loader(boot) else {
            return Ok(false);
        };
        Ok(self
            .entry(&format!("{boot}/{LOADER_FILE}"))
            .is_some_and(|loader| loader.content.starts_with(pinned.as_bytes())))
    }
}

impl SecureBoot for Fake {
    fn signing_keys_exist(&mut self, root: &str) -> Result<bool> {
        Ok(self.signing_keys(root).is_some())
    }

    fn create_signing_keys(&mut self, root: &str) -> Result<()> {
        self.record(format!("signing-keys {root}"))?;
        if self.signing_keys(root).is_none() {
            let keys = self.next_id("keys");
            self.put(
                &TargetPaths::new(root).at(SIGNING_CERTIFICATE),
                keys.as_bytes(),
                false,
            );
        }
        Ok(())
    }

    fn sign(&mut self, root: &str, file: &str) -> Result<()> {
        let operation = format!("sign {root}: {file}");
        let path = TargetPaths::new(root).at(file);
        let (Some(signature), Some(entry)) = (self.signature(root), self.entry(&path)) else {
            return Err(SysError::new(operation, "no signing keys or no such file"));
        };
        let mut content = entry.content.clone();
        self.record(operation)?;
        if !content.ends_with(signature.as_bytes()) {
            content.extend_from_slice(signature.as_bytes());
            self.put(&path, &content, false);
        }
        Ok(())
    }

    fn signed(&mut self, root: &str, file: &str) -> Result<bool> {
        let Some(signature) = self.signature(root) else {
            return Ok(false);
        };
        Ok(self
            .entry(&TargetPaths::new(root).at(file))
            .is_some_and(|entry| entry.content.ends_with(signature.as_bytes())))
    }

    fn enroll_keys(&mut self, root: &str) -> Result<()> {
        let operation = format!("enroll-keys {root}");
        let Some(keys) = self.signing_keys(root) else {
            return Err(SysError::new(operation, "no signing keys"));
        };
        if !self.firmware_keys.setup_mode {
            return Err(SysError::new(
                operation,
                "the firmware is not in Setup Mode",
            ));
        }
        self.record(operation)?;
        // Signatures are checked from the next start on.
        self.firmware_keys.setup_mode = false;
        self.platform_key = Some(keys);
        Ok(())
    }

    fn keys_enrolled(&mut self, root: &str) -> Result<bool> {
        let keys = self.signing_keys(root);
        Ok(keys.is_some() && keys == self.platform_key)
    }

    fn create_policy_keys(&mut self, root: &str, private: &str, public: &str) -> Result<()> {
        let paths = TargetPaths::new(root);
        self.put(&paths.at(private), b"", false);
        self.record(format!("policy-keys {root}: {private} {public}"))?;
        self.put(&paths.at(private), PRIVATE_KEY_STAND_IN, false);
        self.put(&paths.at(public), PUBLIC_KEY_STAND_IN, false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISK: &str = "/dev/disk/by-id/fake";
    const TABLE: &str = "label: gpt\nstart=2048, size=100, type=A\nstart=4096, size=100, type=B\n";

    fn machine() -> Fake {
        Fake::new(FirmwareKind::Uefi, 8 << 30).with_disk(DISK, FakeDisk::new(64 << 30))
    }

    fn params() -> LuksParams {
        LuksParams {
            pbkdf: "argon2id".into(),
            allow_discards: true,
        }
    }

    fn encrypted_btrfs(fake: &mut Fake) -> String {
        fake.write_table(DISK, TABLE).unwrap();
        let root = fake.partition(DISK, 2).unwrap();
        fake.luks_format(&root, &Secret::new("pass"), &params())
            .unwrap();
        let mapped = fake
            .luks_open(&root, "root", &Secret::new("pass"), &params())
            .unwrap();
        fake.mkfs_btrfs(&mapped, "RACHI").unwrap();
        fake.create_subvolumes(&mapped, &["@".into(), "@home".into()])
            .unwrap();
        mapped
    }

    #[test]
    fn transcript_lists_changes_in_order_and_never_a_secret() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        fake.block_info(&mapped).unwrap();
        let transcript = fake.transcript().join("\n");
        assert!(!transcript.contains("pass"));
        assert_eq!(
            fake.transcript()[1..],
            [
                format!("luks-format {DISK}-part2 pbkdf=argon2id"),
                format!("luks-open {DISK}-part2 as root discards"),
                "mkfs.btrfs /dev/mapper/root label=RACHI".to_owned(),
                "subvolumes /dev/mapper/root @ @home".to_owned(),
                "mount /dev/mapper/root /mnt subvol=@".to_owned(),
            ]
        );
    }

    #[test]
    fn closed_container_hides_its_content_and_keeps_it() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.luks_close("root").unwrap();
        assert_eq!(fake.block_info(&mapped).unwrap(), BlockInfo::default());
        assert_eq!(
            fake.block_info(&format!("{DISK}-part2"))
                .unwrap()
                .kind
                .as_deref(),
            Some("crypto_LUKS")
        );
        let reopened = fake
            .luks_open(
                &format!("{DISK}-part2"),
                "root",
                &Secret::new("pass"),
                &params(),
            )
            .unwrap();
        assert_eq!(
            fake.block_info(&reopened).unwrap().label.as_deref(),
            Some("RACHI")
        );
        fake.mount(&reopened, "/mnt", "subvol=@home").unwrap();
    }

    #[test]
    fn files_live_on_the_file_system_they_were_written_to() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        fake.write("/mnt/marker", b"done", 0o644).unwrap();
        fake.write("/run/state", b"live", 0o600).unwrap();

        fake.unmount_under("/mnt").unwrap();
        assert_eq!(fake.read("/mnt/marker").unwrap(), None);
        assert_eq!(
            fake.read("/run/state").unwrap().as_deref(),
            Some(&b"live"[..])
        );

        fake.mount(&mapped, "/mnt", "subvol=@home").unwrap();
        assert_eq!(fake.read("/mnt/marker").unwrap(), None);
        fake.unmount_under("/mnt").unwrap();
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        assert_eq!(
            fake.read("/mnt/marker").unwrap().as_deref(),
            Some(&b"done"[..])
        );

        fake.unmount_under("/mnt").unwrap();
        fake.mkfs_btrfs(&mapped, "RACHI").unwrap();
        fake.create_subvolumes(&mapped, &["@".into()]).unwrap();
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        assert_eq!(fake.read("/mnt/marker").unwrap(), None);
    }

    #[test]
    fn busy_devices_and_missing_pieces_are_refused() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        assert!(fake.mkfs_btrfs(&mapped, "X").is_err());
        assert!(fake.luks_close("root").is_err());
        assert!(fake.write_table(DISK, TABLE).is_err());
        assert!(fake.mount(&mapped, "/other", "subvol=@missing").is_err());
        assert!(fake.mount(&format!("{DISK}-part1"), "/boot", "").is_err());
        assert!(fake.partition(DISK, 3).is_err());
    }

    #[test]
    fn a_swap_file_made_again_starts_elsewhere_and_a_half_made_one_is_none() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        assert_eq!(fake.swapfile("/mnt/swapfile").unwrap(), None);

        fake.fail_on("swapfile ");
        assert!(fake.make_swapfile("/mnt/swapfile", 4096).is_err());
        assert_eq!(fake.swapfile("/mnt/swapfile").unwrap(), None);
        assert!(fake.read("/mnt/swapfile").unwrap().is_some());

        fake.make_swapfile("/mnt/swapfile", 4096).unwrap();
        let first = fake.swapfile("/mnt/swapfile").unwrap().unwrap();
        assert_eq!(first.bytes, 4096);
        fake.make_swapfile("/mnt/swapfile", 8192).unwrap();
        let second = fake.swapfile("/mnt/swapfile").unwrap().unwrap();
        assert_eq!(second.bytes, 8192);
        assert_ne!(first.resume_offset, second.resume_offset);

        fake.unmount_under("/mnt").unwrap();
        assert_eq!(fake.swapfile("/mnt/swapfile").unwrap(), None);
    }

    #[test]
    fn unmounting_goes_innermost_first() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        fake.mount(&mapped, "/mnt/home", "subvol=@home").unwrap();
        fake.clear_transcript();
        fake.unmount_under("/mnt").unwrap();
        assert_eq!(fake.transcript(), ["umount /mnt/home", "umount /mnt"]);
    }

    #[test]
    fn an_injected_failure_happens_once_and_changes_nothing() {
        let mut fake = machine();
        fake.fail_on("partition");
        assert_eq!(
            fake.write_table(DISK, TABLE),
            Err(SysError::new(
                format!("partition {DISK}"),
                "injected failure"
            ))
        );
        assert_eq!(fake.table(DISK).unwrap(), None);
        fake.write_table(DISK, TABLE).unwrap();
        assert_eq!(fake.transcript().len(), 1);
    }

    #[test]
    fn the_bios_loader_goes_to_the_boot_partition_and_the_disk_it_starts_from() {
        let mut fake =
            Fake::new(FirmwareKind::Bios, 8 << 30).with_disk(DISK, FakeDisk::new(64 << 30));
        fake.write_table(DISK, TABLE).unwrap();
        let boot = fake.partition(DISK, 1).unwrap();
        fake.mkfs_fat32(&boot, "RACHI_BOOT").unwrap();
        fake.mount(&boot, "/mnt/boot", "umask=0077").unwrap();
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
        fake.clear_transcript();

        assert_eq!(
            fake.install_bios("/mnt/boot", "/dev/disk/by-id/absent"),
            Err(SysError::new("disk /dev/disk/by-id/absent", "no such disk"))
        );
        fake.fail_on("bootloader-bios");
        let refused = fake.install_bios("/mnt/boot", DISK).unwrap_err();
        assert_eq!(
            refused.operation,
            format!("bootloader-bios /mnt/boot {DISK}")
        );
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());

        fake.install_bios("/mnt/boot", DISK).unwrap();
        fake.install_bios("/mnt/boot", DISK).unwrap();
        assert!(fake.bios_installed("/mnt/boot", DISK).unwrap());
        assert!(!fake.uefi_installed("/mnt/boot").unwrap());
        assert_eq!(
            fake.transcript(),
            [
                format!("bootloader-bios /mnt/boot {DISK}"),
                format!("bootloader-bios /mnt/boot {DISK}"),
            ]
        );

        fake.unmount_under("/mnt").unwrap();
        fake.mkfs_fat32(&boot, "RACHI_BOOT").unwrap();
        fake.mount(&boot, "/mnt/boot", "umask=0077").unwrap();
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
    }

    #[test]
    fn the_bios_loader_is_there_only_with_its_file_and_the_first_sector() {
        let mut fake =
            Fake::new(FirmwareKind::Bios, 8 << 30).with_disk(DISK, FakeDisk::new(64 << 30));
        fake.write_table(DISK, TABLE).unwrap();
        let boot = fake.partition(DISK, 1).unwrap();
        fake.mkfs_fat32(&boot, "RACHI_BOOT").unwrap();
        fake.mount(&boot, "/mnt/boot", "umask=0077").unwrap();
        fake.install_bios("/mnt/boot", DISK).unwrap();
        assert!(fake.bios_installed("/mnt/boot", DISK).unwrap());

        fake.blank_first_sector(DISK);
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
        fake.install_bios("/mnt/boot", DISK).unwrap();

        fake.write("/mnt/boot/limine-bios.sys", b"", 0o644).unwrap();
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
        fake.install_bios("/mnt/boot", DISK).unwrap();

        fake.lose("/mnt/boot/limine-bios.sys");
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
        fake.install_bios("/mnt/boot", DISK).unwrap();
        assert!(fake.bios_installed("/mnt/boot", DISK).unwrap());

        // A new partition table is written over the first sector.
        fake.unmount_under("/mnt").unwrap();
        fake.write_table(DISK, TABLE).unwrap();
        assert!(!fake.bios_installed("/mnt/boot", DISK).unwrap());
    }

    #[test]
    fn the_kernel_package_puts_the_kernel_under_boot_of_the_target() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.mount(&mapped, "/mnt", "subvol=@").unwrap();
        fake.install("/mnt", "/live/repo", &["base".to_owned()])
            .unwrap();
        assert_eq!(fake.read("/mnt/boot/vmlinuz-linux").unwrap(), None);
        fake.install("/mnt", "/live/repo", &["linux".to_owned()])
            .unwrap();
        assert!(fake.read("/mnt/boot/vmlinuz-linux").unwrap().is_some());
    }

    #[test]
    fn a_replaced_file_is_the_old_one_until_it_is_the_new_one() {
        let mut fake = machine();
        fake.write("/mnt/boot/limine.conf", b"old", 0o644).unwrap();
        fake.clear_transcript();
        fake.fail_on("replace /mnt/boot/limine.conf");
        assert!(
            fake.replace("/mnt/boot/limine.conf", b"newer", 0o644)
                .is_err()
        );
        assert_eq!(
            fake.read("/mnt/boot/limine.conf").unwrap().as_deref(),
            Some(&b"old"[..])
        );
        fake.replace("/mnt/boot/limine.conf", b"newer", 0o644)
            .unwrap();
        assert_eq!(
            fake.read("/mnt/boot/limine.conf").unwrap().as_deref(),
            Some(&b"newer"[..])
        );
        assert_eq!(
            fake.transcript(),
            ["replace /mnt/boot/limine.conf mode=644 bytes=5"]
        );
    }

    #[test]
    fn building_puts_a_new_file_where_the_preset_of_either_layout_says() {
        use rachi_boot::{BootLayout, BootScheme};
        for (scheme, built) in [
            (BootScheme::Uefi, "/mnt/efi/EFI/Linux/rachios.efi"),
            (BootScheme::Bios, "/mnt/boot/initramfs-linux.img"),
        ] {
            let mut fake = machine();
            let preset = TargetPaths::kernel_preset_text(&BootLayout::of(scheme).image_in_system());
            fake.write(
                &TargetPaths::new("/mnt").kernel_preset(),
                preset.as_bytes(),
                0o644,
            )
            .unwrap();
            assert_eq!(fake.read(built).unwrap(), None);
            fake.run_in("/mnt", &["mkinitcpio", "--allpresets"], None)
                .unwrap();
            let first = fake.read(built).unwrap().expect("the build wrote it");
            fake.run_in("/mnt", &["mkinitcpio", "--allpresets"], None)
                .unwrap();
            assert_ne!(fake.read(built).unwrap(), Some(first), "{scheme:?}");
        }
    }

    #[test]
    fn a_new_table_destroys_what_was_on_the_disk() {
        let mut fake = machine();
        let mapped = encrypted_btrfs(&mut fake);
        fake.luks_close("root").unwrap();
        fake.write_table(DISK, TABLE).unwrap();
        assert_eq!(
            fake.block_info(&format!("{DISK}-part2")).unwrap(),
            BlockInfo::default()
        );
        assert_eq!(fake.block_info(&mapped).unwrap(), BlockInfo::default());
    }
}
