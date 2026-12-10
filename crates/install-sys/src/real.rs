//! The system's own tools behind the installer's traits.
//!
//! Every method is one tool run to completion. Nothing here decides what to
//! do: the steps do, and they can be tested against `Fake`. What can be
//! tested here without a disk is the reading of the tools' output.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hwprobe::{Hardware, PciDevice};

use crate::paths::TargetPaths;
use crate::secret::Secret;
use crate::traits::{
    BlockInfo, Bootloader, Chroot, Crypt, Disks, Files, FirmwareKeys, FirmwareKind, Fs, LuksParams,
    Mount, Packages, Probe, Result, SecureBoot, Swapfile, SysError,
};

const EFI_FIRMWARE_MARK: &str = "/sys/firmware/efi";
const MEMORY_TABLE: &str = "/proc/meminfo";
const PROCESSOR_TABLE: &str = "/proc/cpuinfo";
const PCI_BUS: &str = "/sys/bus/pci/devices";
const MOUNT_TABLE: &str = "/proc/self/mountinfo";
const MAPPER_DIR: &str = "/dev/mapper";
const LOADER_SOURCE: &str = "/usr/share/limine/BOOTX64.EFI";
const LOADER_FILE: &str = TargetPaths::LOADER_FILE;
const BIOS_LOADER_SOURCE: &str = "/usr/share/limine/limine-bios.sys";
const BIOS_LOADER_FILE: &str = TargetPaths::BIOS_LOADER_FILE;
/// How much of the first sector is the program the firmware starts; the
/// disk's identifier and the partition table come after it.
const BOOT_CODE_BYTES: usize = 440;
/// What a file is called while it is written beside the one it replaces.
const STAGED_SUFFIX: &str = ".tmp";
const LOADER_CONFIG: &str = "limine.conf";
/// The firmware's own variables, each a file: four bytes of attributes, then the value.
const FIRMWARE_VARIABLES: &str = "/sys/firmware/efi/efivars";
const GLOBAL_VARIABLE: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const VARIABLE_ATTRIBUTE_BYTES: usize = 4;
/// Where the signing tool keeps the machine's keys, inside the system.
const SIGNING_KEYS: &str = "var/lib/sbctl/keys";
const KEY_KINDS: &[&str] = &["PK", "KEK", "db"];
const PLATFORM_KEY: &str = "PK";
const SIGNATURE_KEY: &str = "db";
/// The lengths of a blake2b checksum in hexadecimal digits.
const CHECKSUM_DIGITS: usize = 128;
const SCRATCH_DIR: &str = "/run/rachi-install";
const OFFLINE_REPOSITORY: &str = "rachi-offline";
/// The last bytes of a swap area's first page, written when it is finished.
const SWAP_SIGNATURE: &[u8] = b"SWAPSPACE2";
const PAGE_BYTES: u64 = 4096;

/// Runs the system's tools. Needs root.
#[derive(Debug, Default)]
pub struct Real;

impl Real {
    /// Whether the process may do what an installation needs.
    pub fn is_root() -> bool {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").is_ok_and(|process| process.uid() == 0)
    }
}

fn failure(operation: &str, message: impl Into<String>) -> SysError {
    SysError::new(operation, message)
}

/// Runs a tool and returns its standard output. A non-zero exit is an error
/// carrying the end of what the tool wrote to standard error. `input`, when
/// given, is fed to the tool and appears nowhere else.
fn tool(program: &str, arguments: &[&str], input: Option<&[u8]>) -> Result<String> {
    let operation = format!("{program} {}", arguments.join(" "));
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failure(&operation, format!("cannot start: {error}")))?;
    if let Some(bytes) = input {
        let mut stdin = child.stdin.take().expect("stdin was requested as a pipe");
        // A tool that fails early closes its input; its exit status tells the story.
        let _ = stdin.write_all(bytes);
    }
    let output = child
        .wait_with_output()
        .map_err(|error| failure(&operation, error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(5).collect();
        let said: Vec<&str> = tail.into_iter().rev().collect();
        return Err(failure(
            &operation,
            format!("{}: {}", output.status, said.join(" | ")),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn io_failure(operation: &str, path: &str) -> impl FnOnce(std::io::Error) -> SysError {
    let operation = format!("{operation} {path}");
    move |error| SysError::new(operation, error.to_string())
}

fn block_info_of(export: &str) -> BlockInfo {
    let signature = hwprobe::signature(export);
    BlockInfo {
        kind: signature.kind,
        label: signature.label,
        uuid: signature.uuid,
    }
}

/// The devices on the PCI bus, each from the file the kernel keeps for it.
/// A machine without the bus has none.
fn pci_devices(bus: &Path) -> std::io::Result<Vec<PciDevice>> {
    let entries = match fs::read_dir(bus) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut devices = Vec::new();
    for entry in entries {
        let description = fs::read_to_string(entry?.path().join("uevent"))?;
        devices.extend(hwprobe::pci_device(&description));
    }
    Ok(devices)
}

/// Mounts at or under `root` from the kernel's mount table, outermost first.
/// The options are the file system's own, with btrfs's `subvol=/@` written
/// the way it is asked for, `subvol=@`.
fn parse_mounts(table: &str, root: &str) -> Vec<Mount> {
    let under = |target: &str| {
        target == root
            || root == "/"
            || target
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    let mut found: Vec<Mount> = table
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let target = before.split(' ').nth(4)?;
            let mut source = after.split(' ');
            let (_kind, device, options) = (
                source.next()?,
                source.next()?,
                source.next().unwrap_or_default(),
            );
            under(target).then(|| Mount {
                device: device.to_owned(),
                target: target.to_owned(),
                options: options.replace("subvol=/", "subvol="),
            })
        })
        .collect();
    found.sort_by_key(|mount| mount.target.len());
    found
}

/// The partitions of a disk in `lsblk -lnpo NAME,TYPE` output, in order.
/// The size of the swap area in the file at `path`; `None` when there is no
/// file or it does not carry the signature of a finished swap area.
fn signed_swap_bytes(path: &Path) -> std::io::Result<Option<u64>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let bytes = file.metadata()?.len();
    if bytes < PAGE_BYTES {
        return Ok(None);
    }
    let mut signature = [0; SWAP_SIGNATURE.len()];
    file.seek(SeekFrom::Start(PAGE_BYTES - SWAP_SIGNATURE.len() as u64))?;
    file.read_exact(&mut signature)?;
    Ok((signature == SWAP_SIGNATURE).then_some(bytes))
}

fn parse_partitions(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (name, kind) = (fields.next()?, fields.next()?);
            (kind == "part").then(|| name.to_owned())
        })
        .collect()
}

fn firmware_variable(name: &str) -> PathBuf {
    Path::new(FIRMWARE_VARIABLES).join(format!("{name}-{GLOBAL_VARIABLE}"))
}

/// The value of a firmware variable; `None` when the firmware has none.
fn firmware_value(name: &str) -> Result<Option<Vec<u8>>> {
    let path = firmware_variable(name);
    match fs::read(&path) {
        Ok(content) => Ok(Some(
            content
                .get(VARIABLE_ATTRIBUTE_BYTES..)
                .unwrap_or_default()
                .to_vec(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_failure("read", &path.to_string_lossy())(error)),
    }
}

/// Whether a firmware variable that is a single byte is set to one.
fn firmware_flag(name: &str) -> Result<bool> {
    Ok(firmware_value(name)?.is_some_and(|value| value.first() == Some(&1)))
}

/// The certificate in a PEM file as the bytes that are signed and stored:
/// what firmware variables and signatures carry of it.
fn certificate_bytes(pem: &str) -> Option<Vec<u8>> {
    let body: String = pem
        .lines()
        .skip_while(|line| !line.starts_with("-----BEGIN CERTIFICATE"))
        .skip(1)
        .take_while(|line| !line.starts_with("-----END"))
        .collect();
    let bytes = STANDARD.decode(body.trim()).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn number_at<const BYTES: usize>(program: &[u8], offset: usize) -> Option<usize> {
    let bytes: [u8; BYTES] = program.get(offset..offset + BYTES)?.try_into().ok()?;
    let mut wide = [0_u8; 8];
    wide[..BYTES].copy_from_slice(&bytes);
    usize::try_from(u64::from_le_bytes(wide)).ok()
}

/// The signatures an EFI program carries: its certificate table, which
/// lies outside of what a signature covers. Empty for an unsigned program,
/// `None` for a file that is not such a program.
fn signature_table(program: &[u8]) -> Option<&[u8]> {
    const HEADER_POINTER: usize = 0x3c;
    const OPTIONAL_HEADER: usize = 24;
    const SECURITY_ENTRY: usize = 4;
    const ENTRY_BYTES: usize = 8;
    let header = number_at::<4>(program, HEADER_POINTER)?;
    if program.get(header..header + 4)? != b"PE\0\0" {
        return None;
    }
    let optional = header + OPTIONAL_HEADER;
    let directories = optional
        + match number_at::<2>(program, optional)? {
            0x20b => 112,
            0x10b => 96,
            _ => return None,
        };
    let entry = directories + SECURITY_ENTRY * ENTRY_BYTES;
    let start = number_at::<4>(program, entry)?;
    let length = number_at::<4>(program, entry + 4)?;
    program.get(start..start.checked_add(length)?)
}

fn certificate_of(root: &str, kind: &str) -> Result<Option<Vec<u8>>> {
    let path = TargetPaths::new(root).at(&format!("{SIGNING_KEYS}/{kind}/{kind}.pem"));
    match fs::read_to_string(&path) {
        Ok(pem) => Ok(certificate_bytes(&pem)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_failure("read", &path)(error)),
    }
}

/// The checksum of the configuration the boot loader at `boot` is given,
/// the way the loader's own tool wants it.
fn loader_config_checksum(boot: &str) -> Result<String> {
    let config = format!("{boot}/{LOADER_CONFIG}");
    let printed = tool("b2sum", &[&config], None)?;
    let checksum = printed.split_whitespace().next().unwrap_or_default();
    if checksum.len() != CHECKSUM_DIGITS {
        return Err(failure(
            &format!("b2sum {config}"),
            format!("`{}` is not a checksum", printed.trim()),
        ));
    }
    Ok(checksum.to_owned())
}

impl Probe for Real {
    fn firmware_keys(&mut self) -> Result<FirmwareKeys> {
        Ok(FirmwareKeys {
            setup_mode: firmware_flag("SetupMode")?,
            secure_boot: firmware_flag("SecureBoot")?,
        })
    }

    fn firmware(&mut self) -> Result<FirmwareKind> {
        Ok(if Path::new(EFI_FIRMWARE_MARK).exists() {
            FirmwareKind::Uefi
        } else {
            FirmwareKind::Bios
        })
    }

    fn memory_bytes(&mut self) -> Result<u64> {
        let table = fs::read_to_string(MEMORY_TABLE).map_err(io_failure("read", MEMORY_TABLE))?;
        hwprobe::memory_bytes(&table).ok_or_else(|| failure("memory size", "no MemTotal line"))
    }

    fn is_rotational(&mut self, disk: &str) -> Result<bool> {
        Ok(tool("lsblk", &["-dno", "ROTA", disk], None)?.trim() == "1")
    }

    fn block_info(&mut self, device: &str) -> Result<BlockInfo> {
        if !Path::new(device).exists() {
            return Ok(BlockInfo::default());
        }
        // blkid exits with 2 when it recognises nothing: an empty device, not a failure.
        Ok(tool("blkid", &["-p", "-o", "export", device], None)
            .map(|export| block_info_of(&export))
            .unwrap_or_default())
    }

    fn hardware(&mut self) -> Result<Hardware> {
        let processors =
            fs::read_to_string(PROCESSOR_TABLE).map_err(io_failure("read", PROCESSOR_TABLE))?;
        let devices = pci_devices(Path::new(PCI_BUS)).map_err(io_failure("read", PCI_BUS))?;
        Ok(Hardware::from_parts(&processors, &devices))
    }
}

impl Disks for Real {
    fn disk_size(&mut self, disk: &str) -> Result<u64> {
        // Unlike `blockdev`, this needs no privileges, so a dry run works for anyone.
        let printed = tool(
            "lsblk",
            &[
                "--bytes",
                "--nodeps",
                "--noheadings",
                "--output",
                "SIZE",
                disk,
            ],
            None,
        )?;
        printed
            .trim()
            .parse()
            .map_err(|_| failure("disk size", format!("`{}` is not a size", printed.trim())))
    }

    fn table(&mut self, disk: &str) -> Result<Option<String>> {
        // A disk without a partition table makes sfdisk fail; that is "none", not an error.
        Ok(tool("sfdisk", &["--dump", disk], None).ok())
    }

    fn write_table(&mut self, disk: &str, script: &str) -> Result<()> {
        tool(
            "sfdisk",
            &["--wipe", "always", "--wipe-partitions", "always", disk],
            Some(script.as_bytes()),
        )?;
        tool("udevadm", &["settle"], None)?;
        Ok(())
    }

    fn partition(&mut self, disk: &str, number: u32) -> Result<String> {
        let listing = tool("lsblk", &["-lnpo", "NAME,TYPE", disk], None)?;
        let index = usize::try_from(number)
            .ok()
            .and_then(|number| number.checked_sub(1));
        index
            .and_then(|index| parse_partitions(&listing).into_iter().nth(index))
            .ok_or_else(|| {
                failure(
                    &format!("partition {number} of {disk}"),
                    "no such partition",
                )
            })
    }
}

impl Crypt for Real {
    fn luks_format(
        &mut self,
        device: &str,
        passphrase: &Secret,
        params: &LuksParams,
    ) -> Result<()> {
        let arguments = [
            "luksFormat",
            "--type",
            "luks2",
            "--pbkdf",
            &params.pbkdf,
            "--batch-mode",
            "--key-file=-",
            device,
        ];
        tool(
            "cryptsetup",
            &arguments,
            Some(passphrase.expose().as_bytes()),
        )
        .map(drop)
    }

    fn luks_set_label(&mut self, device: &str, label: &str) -> Result<()> {
        tool("cryptsetup", &["config", "--label", label, device], None).map(drop)
    }

    fn luks_open(
        &mut self,
        device: &str,
        name: &str,
        passphrase: &Secret,
        params: &LuksParams,
    ) -> Result<String> {
        let mut arguments = vec!["open", "--key-file=-"];
        if params.allow_discards {
            // Persistent: the flag is stored in the header, so the installed system opens it the same way.
            arguments.extend(["--allow-discards", "--persistent"]);
        }
        arguments.extend([device, name]);
        tool(
            "cryptsetup",
            &arguments,
            Some(passphrase.expose().as_bytes()),
        )?;
        Ok(format!("{MAPPER_DIR}/{name}"))
    }

    fn luks_opened(&mut self, name: &str) -> Result<Option<String>> {
        let mapped = format!("{MAPPER_DIR}/{name}");
        Ok(Path::new(&mapped).exists().then_some(mapped))
    }

    fn luks_close(&mut self, name: &str) -> Result<()> {
        tool("cryptsetup", &["close", name], None).map(drop)
    }
}

impl Fs for Real {
    fn mkfs_fat32(&mut self, device: &str, label: &str) -> Result<()> {
        tool("mkfs.fat", &["-F", "32", "-n", label, device], None).map(drop)
    }

    fn mkfs_btrfs(&mut self, device: &str, label: &str) -> Result<()> {
        tool("mkfs.btrfs", &["--force", "--label", label, device], None).map(drop)
    }

    fn create_subvolumes(&mut self, device: &str, names: &[String]) -> Result<()> {
        let top = format!("{SCRATCH_DIR}/top-level");
        tool(
            "mount",
            &["--mkdir", "-o", "subvolid=5", device, &top],
            None,
        )?;
        let made = (|| {
            for name in names {
                tool(
                    "btrfs",
                    &["subvolume", "create", &format!("{top}/{name}")],
                    None,
                )?;
            }
            Ok(())
        })();
        let unmounted = tool("umount", &[&top], None).map(drop);
        made.and(unmounted)
    }

    fn mount(&mut self, device: &str, target: &str, options: &str) -> Result<()> {
        let mut arguments = vec!["--mkdir"];
        if !options.is_empty() {
            arguments.extend(["-o", options]);
        }
        arguments.extend([device, target]);
        tool("mount", &arguments, None).map(drop)
    }

    fn mounts_under(&mut self, root: &str) -> Result<Vec<Mount>> {
        let table = fs::read_to_string(MOUNT_TABLE).map_err(io_failure("read", MOUNT_TABLE))?;
        Ok(parse_mounts(&table, root))
    }

    fn unmount_under(&mut self, root: &str) -> Result<()> {
        let mut found = self.mounts_under(root)?;
        found.reverse();
        for mount in found {
            tool("umount", &[&mount.target], None)?;
        }
        Ok(())
    }

    fn make_swapfile(&mut self, path: &str, bytes: u64) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure("remove", path)(error)),
        }
        tool(
            "btrfs",
            &[
                "filesystem",
                "mkswapfile",
                "--size",
                &bytes.to_string(),
                path,
            ],
            None,
        )?;
        Ok(())
    }

    fn swapfile(&mut self, path: &str) -> Result<Option<Swapfile>> {
        let Some(bytes) = signed_swap_bytes(Path::new(path)).map_err(io_failure("read", path))?
        else {
            return Ok(None);
        };
        let printed = tool(
            "btrfs",
            &["inspect-internal", "map-swapfile", "-r", path],
            None,
        )?;
        let resume_offset = printed.trim().parse().map_err(|_| {
            failure(
                "swap file offset",
                format!("`{}` is not an offset", printed.trim()),
            )
        })?;
        Ok(Some(Swapfile {
            bytes,
            resume_offset,
        }))
    }
}

impl Packages for Real {
    fn install(&mut self, root: &str, repository: &str, packages: &[String]) -> Result<()> {
        // The packages come from the directory on the live medium and from nowhere else:
        // an offline installation that quietly reaches for the network is not offline.
        let config = format!("{SCRATCH_DIR}/pacman-offline.conf");
        let content = format!(
            "[options]\nArchitecture = auto\nSigLevel = Never\n\n[{OFFLINE_REPOSITORY}]\nServer = file://{repository}\n"
        );
        self.write(&config, content.as_bytes(), 0o644)?;
        // An installer that was killed half-way leaves its lock and its
        // mounts in the target. Nothing else works on a target that is being
        // installed, so both are leftovers, and the next attempt clears them.
        // The lock goes last before the package manager starts: while it is
        // there, the step knows the target is not to be trusted.
        let paths = TargetPaths::new(root);
        for mount in paths.installer_mounts() {
            let _ = tool("umount", &["--recursive", &mount], None);
        }
        let lock = paths.package_lock();
        match fs::remove_file(&lock) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(io_failure("remove", &lock)(error));
            }
            _ => {}
        }
        let mut arguments = vec!["-K", "-C", config.as_str(), root];
        arguments.extend(packages.iter().map(String::as_str));
        // The repository is part of the live medium, so the medium is what is
        // trusted: its packages are not checked against a keyring a second
        // time. The target's own keyring starts empty (-K) and is filled here,
        // so that the installed system can verify what it downloads later.
        let installed = tool("pacstrap", &arguments, None)
            .and_then(|_| tool("arch-chroot", &[root, "pacman-key", "--populate"], None))
            .map(drop);
        // Creating the target's package keyring leaves a key agent running with
        // its home inside the target; it would keep the target from unmounting.
        let keyring = paths.package_keyring();
        let _ = tool("gpgconf", &["--homedir", &keyring, "--kill", "all"], None);
        installed
    }

    fn discard(&mut self, root: &str) -> Result<()> {
        let paths = TargetPaths::new(root);
        for mount in paths.installer_mounts() {
            let _ = tool("umount", &["--recursive", &mount], None);
        }
        let mounts = self.mounts_under(root)?;
        // Only the disks of the target are emptied. Anything else still
        // mounted there (the kernel's file systems of a killed installer
        // that would not unmount) is a reason to stop, not something to
        // walk into and delete from.
        if let Some(foreign) = foreign_mount(&mounts) {
            return Err(failure(
                &format!("empty {root}"),
                format!(
                    "{} is mounted at {}; it is not a disk of the target",
                    foreign.device, foreign.target
                ),
            ));
        }
        if !mounts.iter().any(|mount| mount.target == root) {
            return Err(failure(
                &format!("empty {root}"),
                "nothing is mounted there",
            ));
        }
        let mut stay: Vec<PathBuf> = mounts
            .iter()
            .map(|mount| PathBuf::from(&mount.target))
            .collect();
        let lock = PathBuf::from(paths.package_lock());
        stay.push(lock.clone());
        empty_tree(Path::new(root), &stay, &lock)
            .map_err(|error| failure(&format!("empty {root}"), error.to_string()))
    }
}

/// The first mount that is not a block device: not a disk of the target.
fn foreign_mount(mounts: &[Mount]) -> Option<&Mount> {
    mounts
        .iter()
        .find(|mount| !mount.device.starts_with("/dev/"))
}

/// Removes everything under `directory` except `kept` and the directories
/// that are in `stay` or lead to them. Links are removed, never followed.
fn empty_tree(directory: &Path, stay: &[PathBuf], kept: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path == kept {
            continue;
        }
        if fs::symlink_metadata(&path)?.is_dir() {
            empty_tree(&path, stay, kept)?;
            if !stay.iter().any(|staying| staying.starts_with(&path)) {
                fs::remove_dir(&path)?;
            }
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

impl Chroot for Real {
    fn run_in(&mut self, root: &str, argv: &[&str], stdin: Option<&Secret>) -> Result<String> {
        let mut arguments = vec![root];
        arguments.extend(argv);
        tool(
            "arch-chroot",
            &arguments,
            stdin.map(|secret| secret.expose().as_bytes()),
        )
    }
}

/// Writes `content` under another name beside `path` and flushes it to the
/// disk. The file at `path` is not touched.
fn stage(path: &str, content: &[u8], mode: u32) -> Result<PathBuf> {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent).map_err(io_failure("create the directory of", path))?;
    }
    let staged = PathBuf::from(format!("{path}{STAGED_SUFFIX}"));
    let mut file = fs::File::create(&staged).map_err(io_failure("write beside", path))?;
    file.write_all(content)
        .map_err(io_failure("write beside", path))?;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(io_failure("set the mode of", path))?;
    file.sync_all().map_err(io_failure("flush", path))?;
    Ok(staged)
}

/// The directory that holds `path`; for a bare name, the one the process
/// stands in.
fn directory_of(path: &str) -> &Path {
    match Path::new(path).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Gives the staged file the name `path` in one step, and flushes the
/// directory so that the step is on the disk.
fn put_in_place(staged: &Path, path: &str) -> Result<()> {
    fs::rename(staged, path).map_err(io_failure("replace", path))?;
    fs::File::open(directory_of(path))
        .and_then(|directory| directory.sync_all())
        .map_err(io_failure("flush the directory of", path))
}

impl Files for Real {
    fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        match fs::read(path) {
            Ok(content) => Ok(Some(content)),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(io_failure("read", path)(error)),
        }
    }

    fn write(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()> {
        if let Some(parent) = Path::new(path).parent() {
            fs::create_dir_all(parent).map_err(io_failure("create the directory of", path))?;
        }
        fs::write(path, content).map_err(io_failure("write", path))?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(io_failure("set the mode of", path))
    }

    fn replace(&mut self, path: &str, content: &[u8], mode: u32) -> Result<()> {
        let staged = stage(path, content, mode)?;
        put_in_place(&staged, path)
    }

    fn symlink(&mut self, target: &str, link: &str) -> Result<()> {
        if let Some(parent) = Path::new(link).parent() {
            fs::create_dir_all(parent).map_err(io_failure("create the directory of", link))?;
        }
        if fs::symlink_metadata(link).is_ok() {
            fs::remove_file(link).map_err(io_failure("replace", link))?;
        }
        symlink(target, link).map_err(io_failure("link", link))
    }

    fn read_link(&mut self, link: &str) -> Result<Option<String>> {
        Ok(fs::read_link(link)
            .ok()
            .map(|target| target.to_string_lossy().into_owned()))
    }
}

/// Whether the part of the first sector the firmware runs has anything in
/// it. A disk that was never started from has zeroes there.
fn first_sector_starts_something(disk: &str) -> Result<bool> {
    let mut code = [0_u8; BOOT_CODE_BYTES];
    fs::File::open(disk)
        .and_then(|mut device| device.read_exact(&mut code))
        .map_err(io_failure("read the first sector of", disk))?;
    Ok(code.iter().any(|byte| *byte != 0))
}

impl Bootloader for Real {
    fn install_uefi(&mut self, boot: &str) -> Result<()> {
        let loader = fs::read(LOADER_SOURCE).map_err(io_failure("read", LOADER_SOURCE))?;
        self.write(&format!("{boot}/{LOADER_FILE}"), &loader, 0o755)
    }

    fn uefi_installed(&mut self, boot: &str) -> Result<bool> {
        Ok(Path::new(&format!("{boot}/{LOADER_FILE}")).exists())
    }

    fn install_bios(&mut self, boot: &str, disk: &str) -> Result<()> {
        let stage = fs::read(BIOS_LOADER_SOURCE).map_err(io_failure("read", BIOS_LOADER_SOURCE))?;
        self.replace(&format!("{boot}/{BIOS_LOADER_FILE}"), &stage, 0o644)?;
        tool("limine", &["bios-install", disk], None).map(drop)
    }

    fn bios_installed(&mut self, boot: &str, disk: &str) -> Result<bool> {
        let stage_there = fs::metadata(format!("{boot}/{BIOS_LOADER_FILE}"))
            .is_ok_and(|stage| stage.is_file() && stage.len() > 0);
        Ok(stage_there && first_sector_starts_something(disk)?)
    }

    fn pin_loader_config(&mut self, boot: &str) -> Result<()> {
        let checksum = loader_config_checksum(boot)?;
        let loader = format!("{boot}/{LOADER_FILE}");
        tool("limine", &["enroll-config", &loader, &checksum], None).map(drop)
    }

    fn loader_config_pinned(&mut self, boot: &str) -> Result<bool> {
        let loader = format!("{boot}/{LOADER_FILE}");
        if !Path::new(&loader).exists() || !Path::new(&format!("{boot}/{LOADER_CONFIG}")).exists() {
            return Ok(false);
        }
        let checksum = loader_config_checksum(boot)?;
        let program = fs::read(&loader).map_err(io_failure("read", &loader))?;
        Ok(contains(&program, checksum.as_bytes()))
    }
}

impl SecureBoot for Real {
    fn signing_keys_exist(&mut self, root: &str) -> Result<bool> {
        let paths = TargetPaths::new(root);
        Ok(KEY_KINDS.iter().all(|kind| {
            ["pem", "key"].iter().all(|part| {
                Path::new(&paths.at(&format!("{SIGNING_KEYS}/{kind}/{kind}.{part}"))).exists()
            })
        }))
    }

    fn create_signing_keys(&mut self, root: &str) -> Result<()> {
        self.run_in(root, &["sbctl", "create-keys"], None).map(drop)
    }

    fn sign(&mut self, root: &str, file: &str) -> Result<()> {
        // Saved in the tool's list, so that its own hooks sign the file
        // again after it is replaced on the installed system.
        self.run_in(root, &["sbctl", "sign", "--save", file], None)
            .map(drop)
    }

    fn signed(&mut self, root: &str, file: &str) -> Result<bool> {
        let Some(certificate) = certificate_of(root, SIGNATURE_KEY)? else {
            return Ok(false);
        };
        let path = TargetPaths::new(root).at(file);
        let program = match fs::read(&path) {
            Ok(program) => program,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io_failure("read", &path)(error)),
        };
        Ok(signature_table(&program).is_some_and(|table| contains(table, &certificate)))
    }

    fn enroll_keys(&mut self, root: &str) -> Result<()> {
        self.run_in(root, &["sbctl", "enroll-keys", "--microsoft"], None)
            .map(drop)
    }

    fn keys_enrolled(&mut self, root: &str) -> Result<bool> {
        let Some(certificate) = certificate_of(root, PLATFORM_KEY)? else {
            return Ok(false);
        };
        Ok(firmware_value(PLATFORM_KEY)?.is_some_and(|held| contains(&held, &certificate)))
    }

    fn create_policy_keys(&mut self, root: &str, private: &str, public: &str) -> Result<()> {
        // The file is there with its mode before the key is written into it.
        self.run_in(
            root,
            &["install", "--mode", "600", "/dev/null", private],
            None,
        )?;
        self.run_in(root, &["openssl", "genrsa", "-out", private, "2048"], None)?;
        self.run_in(
            root,
            &["openssl", "rsa", "-in", private, "-pubout", "-out", public],
            None,
        )
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_becomes_what_the_steps_ask_about_a_device() {
        let export = "DEVNAME=/dev/vda2\nUUID=aa-bb\nLABEL=RACHI_ROOT\nTYPE=crypto_LUKS\n";
        assert_eq!(
            block_info_of(export),
            BlockInfo {
                kind: Some("crypto_LUKS".into()),
                label: Some("RACHI_ROOT".into()),
                uuid: Some("aa-bb".into())
            }
        );
        assert_eq!(block_info_of("DEVNAME=/dev/vda1\n"), BlockInfo::default());
    }

    #[test]
    fn the_bus_gives_every_device_that_describes_itself() {
        let scratch = tempfile::tempdir().unwrap();
        let describe = |slot: &str, description: &str| {
            let device = scratch.path().join(slot);
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("uevent"), description).unwrap();
        };
        describe(
            "0000:00:02.0",
            "DRIVER=i915\nPCI_CLASS=30000\nPCI_ID=8086:46A6\n",
        );
        describe("0000:00:1c.0", "DRIVER=pcieport\n");
        assert_eq!(
            pci_devices(scratch.path()).unwrap(),
            [PciDevice {
                class: 0x0300,
                vendor: 0x8086,
                device: 0x46a6
            }]
        );
        assert_eq!(pci_devices(&scratch.path().join("absent")).unwrap(), []);
    }

    #[test]
    fn mounts_under_a_root_come_outermost_first_with_plain_subvolume_names() {
        let table = "\
31 1 0:27 /@ / rw,noatime shared:1 - btrfs /dev/mapper/live rw,subvol=/@
90 31 0:40 /@home /mnt/home rw,noatime shared:5 - btrfs /dev/mapper/root rw,compress=zstd:1,subvolid=257,subvol=/@home
88 31 0:40 /@ /mnt rw,noatime shared:4 - btrfs /dev/mapper/root rw,compress=zstd:1,subvolid=256,subvol=/@
92 88 254:1 / /mnt/efi rw shared:6 - vfat /dev/vda1 rw,fmask=0077
95 31 0:50 / /mnt2 rw - tmpfs tmpfs rw
";
        let found = parse_mounts(table, "/mnt");
        let summary: Vec<(&str, &str)> = found
            .iter()
            .map(|mount| (mount.target.as_str(), mount.device.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("/mnt", "/dev/mapper/root"),
                ("/mnt/efi", "/dev/vda1"),
                ("/mnt/home", "/dev/mapper/root")
            ]
        );
        assert_eq!(found[0].options, "rw,compress=zstd:1,subvolid=256,subvol=@");
    }

    #[test]
    fn emptying_a_target_keeps_mount_points_and_the_lock_and_follows_no_link() {
        let scratch = tempfile::tempdir().unwrap();
        let outside = scratch.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious"), "").unwrap();
        let root = scratch.path().join("target");
        let log_mount = root.join("var/log");
        let lock = root.join("var/lib/pacman/db.lck");
        fs::create_dir_all(&log_mount).unwrap();
        fs::create_dir_all(root.join("var/lib/pacman/local/ncurses-6.6-2")).unwrap();
        fs::create_dir_all(root.join("usr/lib")).unwrap();
        fs::write(&lock, "").unwrap();
        fs::write(log_mount.join("pacman.log"), "half").unwrap();
        fs::write(root.join("usr/lib/libncurses.so"), "half").unwrap();
        symlink(&outside, root.join("usr/elsewhere")).unwrap();

        let stay = [root.clone(), log_mount.clone(), lock.clone()];
        empty_tree(&root, &stay, &lock).unwrap();

        let mut left: Vec<String> = Vec::new();
        let mut pending = vec![root.clone()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                left.push(path.strip_prefix(&root).unwrap().display().to_string());
                if path.is_dir() {
                    pending.push(path);
                }
            }
        }
        left.sort();
        assert_eq!(
            left,
            [
                "var",
                "var/lib",
                "var/lib/pacman",
                "var/lib/pacman/db.lck",
                "var/log"
            ]
        );
        assert!(outside.join("precious").exists());
    }

    #[test]
    fn a_mount_that_is_not_a_disk_stops_the_emptying() {
        let mount = |device: &str, target: &str| Mount {
            device: device.to_owned(),
            target: target.to_owned(),
            options: String::new(),
        };
        let disks = [
            mount("/dev/mapper/root", "/mnt"),
            mount("/dev/vda1", "/mnt/boot"),
        ];
        assert_eq!(foreign_mount(&disks), None);
        let leftover = [
            mount("/dev/mapper/root", "/mnt"),
            mount("efivarfs", "/mnt/sys/firmware/efi/efivars"),
        ];
        assert_eq!(
            foreign_mount(&leftover).map(|found| found.target.as_str()),
            Some("/mnt/sys/firmware/efi/efivars")
        );
    }

    /// An EFI program of the 64-bit kind with `table` as its certificate table.
    fn program_with(table: &[u8]) -> Vec<u8> {
        const HEADER: usize = 0x80;
        const BODY: usize = 0x200;
        let mut program = vec![0_u8; BODY];
        program[0x3c..0x40].copy_from_slice(&(HEADER as u32).to_le_bytes());
        program[HEADER..HEADER + 4].copy_from_slice(b"PE\0\0");
        let optional = HEADER + 24;
        program[optional..optional + 2].copy_from_slice(&0x20b_u16.to_le_bytes());
        if !table.is_empty() {
            let entry = optional + 112 + 4 * 8;
            program[entry..entry + 4].copy_from_slice(&(BODY as u32).to_le_bytes());
            program[entry + 4..entry + 8].copy_from_slice(&(table.len() as u32).to_le_bytes());
            program.extend_from_slice(table);
        }
        program
    }

    #[test]
    fn a_signature_is_looked_for_in_the_certificate_table_only() {
        let certificate = b"the certificate";
        let unsigned = program_with(b"");
        assert_eq!(signature_table(&unsigned), Some(&b""[..]));

        let signed = program_with(b"..the certificate..");
        assert!(contains(signature_table(&signed).unwrap(), certificate));
        let foreign = program_with(b"..another certificate..");
        assert!(!contains(signature_table(&foreign).unwrap(), certificate));

        // The same bytes in the program itself are not a signature.
        let mut mentions = program_with(b"");
        mentions.extend_from_slice(certificate);
        assert!(!contains(signature_table(&mentions).unwrap(), certificate));

        assert_eq!(signature_table(b"not a program"), None);
        let mut cut_short = program_with(b"signature");
        cut_short.truncate(cut_short.len() - 4);
        assert_eq!(signature_table(&cut_short), None);
        assert!(!contains(b"anything", b""));
    }

    #[test]
    fn a_certificate_is_read_from_its_text_form() {
        let pem =
            "-----BEGIN CERTIFICATE-----\ndGhlIGNlcnRp\nZmljYXRl\n-----END CERTIFICATE-----\n";
        assert_eq!(
            certificate_bytes(pem).as_deref(),
            Some(&b"the certificate"[..])
        );
        assert_eq!(certificate_bytes("-----BEGIN CERTIFICATE-----\n"), None);
        assert_eq!(certificate_bytes(""), None);
    }

    #[test]
    fn partitions_are_the_part_rows_in_order() {
        let listing = "/dev/vda  disk\n/dev/vda1 part\n/dev/vda2 part\n/dev/mapper/root crypt\n";
        assert_eq!(parse_partitions(listing), ["/dev/vda1", "/dev/vda2"]);
    }

    #[test]
    fn a_failing_tool_reports_its_status_and_its_last_words() {
        let error = tool("sh", &["-c", "echo first >&2; echo last >&2; exit 3"], None).unwrap_err();
        assert!(error.message.contains("exit status: 3"), "{error}");
        assert!(error.message.ends_with("first | last"), "{error}");
        assert_eq!(tool("cat", &[], Some(b"fed")).unwrap(), "fed");
    }

    #[test]
    fn only_a_file_with_the_signature_in_its_first_page_is_a_swap_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("swapfile");
        assert_eq!(signed_swap_bytes(&path).unwrap(), None);

        fs::write(&path, b"short").unwrap();
        assert_eq!(signed_swap_bytes(&path).unwrap(), None);

        let mut area = vec![0_u8; 2 * PAGE_BYTES as usize];
        fs::write(&path, &area).unwrap();
        assert_eq!(signed_swap_bytes(&path).unwrap(), None);

        let end = PAGE_BYTES as usize;
        area[end - SWAP_SIGNATURE.len()..end].copy_from_slice(SWAP_SIGNATURE);
        fs::write(&path, &area).unwrap();
        assert_eq!(signed_swap_bytes(&path).unwrap(), Some(2 * PAGE_BYTES));
    }

    #[test]
    fn a_replaced_file_is_whole_under_another_name_before_it_takes_the_place_of_the_old_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("limine/limine.conf");
        let path_text = path.to_string_lossy().into_owned();
        let mut real = Real;
        real.replace(&path_text, b"old", 0o644).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");

        let staged = stage(&path_text, b"the new configuration", 0o600).unwrap();
        assert_ne!(staged, path);
        assert_eq!(staged.parent(), path.parent());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read(&staged).unwrap(), b"the new configuration");

        put_in_place(&staged, &path_text).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"the new configuration");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!staged.exists());
        let left: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["limine.conf"]);
    }

    #[test]
    fn the_directory_flushed_after_a_rename_is_the_one_that_holds_the_file() {
        assert_eq!(
            directory_of("/mnt/boot/limine/limine.conf"),
            Path::new("/mnt/boot/limine")
        );
        assert_eq!(directory_of("limine.conf"), Path::new("."));
        assert_eq!(directory_of("/limine.conf"), Path::new("/"));
    }

    #[test]
    fn what_an_interrupted_replacement_left_does_not_stop_the_next_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("limine.conf");
        let path_text = path.to_string_lossy().into_owned();
        fs::write(&path, b"old").unwrap();
        let abandoned = stage(&path_text, b"cut sho", 0o644).unwrap();
        assert!(abandoned.exists());
        Real.replace(&path_text, b"new", 0o644).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!abandoned.exists());
    }

    #[test]
    fn a_replacement_that_cannot_be_written_says_why_and_leaves_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let blocker = directory.path().join("not-a-directory");
        fs::write(&blocker, b"a file").unwrap();
        let below = blocker.join("limine.conf").to_string_lossy().into_owned();
        let error = Real.replace(&below, b"new", 0o644).unwrap_err();
        assert!(error.operation.contains(&below), "{error}");
        assert!(!error.message.is_empty(), "{error}");
        assert_eq!(fs::read(&blocker).unwrap(), b"a file");
    }

    #[test]
    fn files_are_written_with_their_mode_and_links_replaced() {
        let directory = std::env::temp_dir().join(format!("install-sys-{}", std::process::id()));
        let path = directory.join("a/b/file").to_string_lossy().into_owned();
        let link = directory.join("a/link").to_string_lossy().into_owned();
        let mut real = Real;
        real.write(&path, b"content", 0o600).unwrap();
        assert_eq!(real.read(&path).unwrap().as_deref(), Some(&b"content"[..]));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(real.read(&format!("{path}/below")).unwrap(), None);
        real.symlink("one", &link).unwrap();
        real.symlink("two", &link).unwrap();
        assert_eq!(real.read_link(&link).unwrap().as_deref(), Some("two"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_bios_loader_is_there_with_its_file_and_a_first_sector_that_starts_something() {
        let directory = tempfile::tempdir().unwrap();
        let boot = directory.path().to_string_lossy().into_owned();
        let disk = directory.path().join("disk").to_string_lossy().into_owned();
        let stage = directory.path().join(BIOS_LOADER_FILE);
        let mut sectors = vec![0_u8; 2 * 512];
        // A partition table alone does not start anything.
        sectors[BOOT_CODE_BYTES..512].fill(0xff);
        fs::write(&disk, &sectors).unwrap();
        fs::write(&stage, b"stage").unwrap();
        let mut real = Real;
        assert!(!real.bios_installed(&boot, &disk).unwrap());

        sectors[0] = 0xeb;
        fs::write(&disk, &sectors).unwrap();
        assert!(real.bios_installed(&boot, &disk).unwrap());

        fs::write(&stage, b"").unwrap();
        assert!(!real.bios_installed(&boot, &disk).unwrap());
        fs::remove_file(&stage).unwrap();
        assert!(!real.bios_installed(&boot, &disk).unwrap());

        fs::write(&stage, b"stage").unwrap();
        let absent = directory
            .path()
            .join("absent")
            .to_string_lossy()
            .into_owned();
        let error = real.bios_installed(&boot, &absent).unwrap_err();
        assert!(error.operation.contains(&absent), "{error}");
    }
}
