//! Making the boot loader start the kernel of a root that was rolled back
//! to. A unified kernel image is switched by renaming one file; a kernel
//! and an initramfs are switched by renaming the configuration that names
//! them. Both are the same four steps to a rollback: [`BootSwitch`].
//!
//! Every step looks at the boot partition before it acts and does only what
//! is still missing, so a step that was interrupted is simply called again.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_boot::{BootLayout, BootScheme, limine};
use rachi_host::Host;

use super::rollback::refused;
use super::{internal, signature};
use crate::types::Result;

const MOUNT: [&str; 2] = ["mount", "--make-private"];
const MODULES: &str = "usr/lib/modules";
const KERNEL_IN_MODULES: &str = "vmlinuz";
const CHECKSUM: [&str; 2] = ["b2sum", "--"];
const CHECKSUM_DIGITS: usize = 128;
const FILE_MODE: u32 = 0o644;

const PROGRAM_HEADER_POINTER: usize = 0x3c;
const PROGRAM_MARK: &[u8] = b"PE\0\0";
const SECTION_COUNT_AT: usize = 6;
const OPTIONAL_HEADER_SIZE_AT: usize = 20;
const OPTIONAL_HEADER_AT: usize = 24;
const SECTION_ENTRY_BYTES: usize = 40;
const SECTION_NAME_BYTES: usize = 8;
const SECTION_SIZE_AT: usize = 8;
const SECTION_STORED_SIZE_AT: usize = 16;
const SECTION_CONTENT_AT: usize = 20;
const COMMAND_LINE_SECTION: &[u8] = b".cmdline";
const KERNEL_VERSION_SECTION: &[u8] = b".uname";
const KERNEL_SECTION: &[u8] = b".linux";

/// The header of an x86 kernel file, boot protocol 2.00 and later
/// (`Documentation/arch/x86/boot.rst` of the kernel): the mark `HdrS`, and
/// the field `kernel_version`, which points, less 0x200, at a text that
/// ends with a zero byte and begins with the release of the kernel.
const SETUP_MARK_AT: usize = 0x202;
const SETUP_MARK: &[u8] = b"HdrS";
const VERSION_POINTER_AT: usize = 0x20e;
const VERSION_POINTER_BASE: usize = 0x200;
/// More than any release is long; a text without an end is not read on.
const VERSION_TEXT_LIMIT: usize = 256;

fn section<'program>(program: &'program [u8], name: &[u8]) -> Option<&'program [u8]> {
    let header = signature::number_at::<4>(program, PROGRAM_HEADER_POINTER)?;
    if program.get(header..header.checked_add(PROGRAM_MARK.len())?)? != PROGRAM_MARK {
        return None;
    }
    let count = signature::number_at::<2>(program, header.checked_add(SECTION_COUNT_AT)?)?;
    let optional_size =
        signature::number_at::<2>(program, header.checked_add(OPTIONAL_HEADER_SIZE_AT)?)?;
    let table = header
        .checked_add(OPTIONAL_HEADER_AT)?
        .checked_add(optional_size)?;
    (0..count).find_map(|index| {
        let entry = table.checked_add(index.checked_mul(SECTION_ENTRY_BYTES)?)?;
        let named = program.get(entry..entry.checked_add(SECTION_NAME_BYTES)?)?;
        let named = named.split(|byte| *byte == 0).next()?;
        if named != name {
            return None;
        }
        let size = signature::number_at::<4>(program, entry + SECTION_SIZE_AT)?;
        let stored = signature::number_at::<4>(program, entry + SECTION_STORED_SIZE_AT)?;
        let start = signature::number_at::<4>(program, entry + SECTION_CONTENT_AT)?;
        let length = if size == 0 { stored } else { size.min(stored) };
        program.get(start..start.checked_add(length)?)
    })
}

/// The kernel command line a unified kernel image carries: its `.cmdline`
/// section. `None` for an image without one and for a file that is not
/// such an image.
pub fn embedded_command_line(image: &[u8]) -> Option<String> {
    let content = section(image, COMMAND_LINE_SECTION)?;
    let text = String::from_utf8_lossy(content);
    Some(text.trim_matches(['\0', '\n', ' ']).to_owned())
}

/// The release of a kernel file, as `uname -r` prints it once that kernel
/// runs: read from the header of the file. `None` for a file that is no
/// x86 kernel or names no version.
pub fn kernel_version(kernel: &[u8]) -> Option<String> {
    let mark = SETUP_MARK_AT..SETUP_MARK_AT + SETUP_MARK.len();
    if kernel.get(mark)? != SETUP_MARK {
        return None;
    }
    let pointer = signature::number_at::<2>(kernel, VERSION_POINTER_AT)?;
    if pointer == 0 {
        return None;
    }
    let text = kernel.get(pointer.checked_add(VERSION_POINTER_BASE)?..)?;
    let text = &text[..text.len().min(VERSION_TEXT_LIMIT)];
    let end = text.iter().position(|byte| *byte == 0)?;
    release(&text[..end])
}

/// The release of the kernel a unified kernel image carries: its `.uname`
/// section, or where the image has none, the header of the kernel in its
/// `.linux` section. `None` for a file that is not such an image.
pub fn image_kernel_version(image: &[u8]) -> Option<String> {
    let named = section(image, KERNEL_VERSION_SECTION).and_then(release);
    named.or_else(|| kernel_version(section(image, KERNEL_SECTION)?))
}

/// The first word of `text` when it can be the name of one directory of
/// modules.
fn release(text: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(text).ok()?;
    let word = text.trim_matches(['\0', '\n', ' ']).split(' ').next()?;
    let plain = !word.is_empty()
        && word != "."
        && word != ".."
        && word
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'/');
    plain.then(|| word.to_owned())
}

/// A kernel file just large enough to name its `version`, for the model of
/// a machine in a test.
pub fn kernel_naming(version: &str) -> Vec<u8> {
    const TEXT_AT: usize = 0x210;
    let mut kernel = vec![0_u8; TEXT_AT];
    kernel[SETUP_MARK_AT..SETUP_MARK_AT + SETUP_MARK.len()].copy_from_slice(SETUP_MARK);
    let pointer = (TEXT_AT - VERSION_POINTER_BASE) as u16;
    kernel[VERSION_POINTER_AT..VERSION_POINTER_AT + 2].copy_from_slice(&pointer.to_le_bytes());
    kernel.extend_from_slice(format!("{version} (model@machine) #1 SMP\0").as_bytes());
    kernel
}

/// An image just large enough to carry `command_line`, for the model of a
/// machine in a test.
pub fn image_carrying(command_line: &str) -> Vec<u8> {
    const HEADER: usize = 0x40;
    const OPTIONAL_HEADER_BYTES: usize = 240;
    const WIDE_PROGRAM: u16 = 0x20b;
    const STORED_IN_BLOCKS_OF: usize = 512;
    let sections: [(&[u8], &[u8]); 2] = [
        (b".osrel", b"ID=rachios\n"),
        (COMMAND_LINE_SECTION, command_line.as_bytes()),
    ];
    let table = HEADER + OPTIONAL_HEADER_AT + OPTIONAL_HEADER_BYTES;
    let mut image = vec![0_u8; table + sections.len() * SECTION_ENTRY_BYTES];
    let put = |image: &mut Vec<u8>, at: usize, bytes: &[u8]| {
        image[at..at + bytes.len()].copy_from_slice(bytes);
    };
    let four = |number: usize| u32::try_from(number).unwrap_or(u32::MAX).to_le_bytes();
    put(&mut image, 0, b"MZ");
    put(&mut image, PROGRAM_HEADER_POINTER, &four(HEADER));
    put(&mut image, HEADER, PROGRAM_MARK);
    put(&mut image, HEADER + SECTION_COUNT_AT, &2_u16.to_le_bytes());
    put(
        &mut image,
        HEADER + OPTIONAL_HEADER_SIZE_AT,
        &240_u16.to_le_bytes(),
    );
    put(
        &mut image,
        HEADER + OPTIONAL_HEADER_AT,
        &WIDE_PROGRAM.to_le_bytes(),
    );
    for (index, (name, content)) in sections.into_iter().enumerate() {
        let entry = table + index * SECTION_ENTRY_BYTES;
        let start = image.len().next_multiple_of(STORED_IN_BLOCKS_OF);
        let stored = content.len().next_multiple_of(STORED_IN_BLOCKS_OF);
        image.resize(start + stored, 0);
        put(&mut image, start, content);
        put(&mut image, entry, name);
        put(&mut image, entry + SECTION_SIZE_AT, &four(content.len()));
        put(&mut image, entry + SECTION_STORED_SIZE_AT, &four(stored));
        put(&mut image, entry + SECTION_CONTENT_AT, &four(start));
    }
    image
}

/// What file systems round a file up to, counted once for every file the
/// switch of a pair writes.
const ROOM_FOR_ROUNDING: u64 = 1 << 20;

/// The free room on the boot partition the switch of a pair needs at its
/// fullest moment. `prepare` puts the new kernel, the new initramfs and
/// their configuration beside the old ones; `finish` then replaces the
/// usual files one at a time, each through a temporary copy that lies
/// beside all of those until it is renamed. The new initramfs is not built
/// yet when this is asked: it is taken as the present one and a quarter.
pub fn pair_room(new_kernel: u64, present_initramfs: u64, config: u64) -> u64 {
    let new_initramfs = present_initramfs / 4 * 5;
    let side = new_kernel + new_initramfs + config;
    let temporary = new_kernel.max(new_initramfs).max(config);
    side + temporary + ROOM_FOR_ROUNDING
}

/// What building the new generation needs to know of the rollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// The copy of the snapshot that becomes the root.
    pub copy: PathBuf,
    /// Where the copy is bound while the initramfs is built inside it.
    pub chroot: PathBuf,
    /// The boot partition as the running system has it mounted.
    pub boot_mount: PathBuf,
    /// The same place as the copy names it.
    pub boot_inside: String,
    /// The kernel the image builder is told to build for (its `-k`).
    pub kernel: String,
}

/// How far the switch of one rollback got, as the boot partition tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchState {
    /// Nothing of this rollback is on the boot partition.
    Settled,
    /// The new generation lies beside the old one, which is still started.
    Prepared,
    /// The boot loader starts the new generation under its side names.
    Committed,
    /// The boot loader starts the usual names; side files of this rollback
    /// that nothing names are still there.
    Leftovers,
    /// The configuration the boot loader reads first is not there: it
    /// starts what its spare configuration names.
    Lost,
}

/// The boot side of a rollback of the root.
///
/// The order is `prepare`, the exchange of the root, `commit`, `finish`.
/// Before the exchange the way back is `discard`; after it `commit` and
/// `finish` are called until they succeed. `prepare` returns only when the
/// new generation is whole and flushed, and `finish` relies on that.
pub trait BootSwitch {
    /// Builds the new generation under side names. What the boot loader
    /// starts is not touched.
    fn prepare(&self, build: &Build) -> Result<()>;

    /// Makes the boot loader start the new generation: one rename.
    fn commit(&self) -> Result<()>;

    /// Gives the new generation the usual names and removes the side ones.
    fn finish(&self) -> Result<()>;

    /// Removes what `prepare` made. Refuses once the boot loader starts it.
    fn discard(&self) -> Result<()>;

    /// Only reads.
    fn state(&self) -> Result<SwitchState>;
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn run<H: Host>(host: &RefCell<H>, argv: &[&str]) -> Result<()> {
    let output = host.borrow_mut().run(argv, None).map_err(internal)?;
    output.checked(argv).map_err(internal)?;
    Ok(())
}

fn read<H: Host>(host: &RefCell<H>, path: &Path) -> Result<Option<Vec<u8>>> {
    host.borrow_mut().read(path).map_err(internal)
}

fn exists<H: Host>(host: &RefCell<H>, path: &Path) -> Result<bool> {
    host.borrow_mut().exists(path).map_err(internal)
}

/// Runs the image builder inside the copy, with the boot partition and the
/// kernel's own file systems mounted there for as long as it runs.
fn build_in_copy<H: Host>(host: &RefCell<H>, build: &Build, builder: &[&str]) -> Result<()> {
    if !exists(host, &build.chroot)? {
        let mut host = host.borrow_mut();
        host.create_dir(&build.chroot).map_err(internal)?;
    }
    let inside = |below: &str| text_of(&build.chroot.join(below.trim_start_matches('/')));
    let (chroot, copy, boot_mount) = (
        text_of(&build.chroot),
        text_of(&build.copy),
        text_of(&build.boot_mount),
    );
    let (process, system, devices, scratch, boot) = (
        inside("proc"),
        inside("sys"),
        inside("dev"),
        inside("tmp"),
        inside(&build.boot_inside),
    );
    let mounts: [&[&str]; 6] = [
        &["--bind", &copy, &chroot],
        &["-t", "proc", "proc", &process],
        &["-t", "sysfs", "-o", "ro", "sys", &system],
        &["-t", "devtmpfs", "dev", &devices],
        &["-t", "tmpfs", "tmp", &scratch],
        &["--bind", &boot_mount, &boot],
    ];
    for words in mounts {
        let mut argv = MOUNT.to_vec();
        argv.extend(words);
        run(host, &argv)?;
    }
    let mut argv = vec!["chroot", &chroot];
    argv.extend(builder);
    run(host, &argv)?;
    for target in [&boot, &scratch, &devices, &system, &process, &chroot] {
        run(host, &["umount", target])?;
    }
    Ok(())
}

/// The switch of a unified kernel image: the image is built beside the one
/// the boot loader starts and renamed over it. The rename is the whole
/// commit, so nothing is left for `finish`.
pub struct UkiSwitch<'host, H: Host> {
    host: &'host RefCell<H>,
    image: PathBuf,
    side: PathBuf,
    side_inside: String,
    certificate: Option<Vec<u8>>,
}

impl<'host, H: Host> UkiSwitch<'host, H> {
    /// The switch from `image` to `side_image`, both as the root names
    /// them, on the system under `root`.
    pub fn new(host: &'host RefCell<H>, root: &Path, image: &str, side_image: &str) -> Self {
        let in_root = |inside: &str| root.join(inside.trim_start_matches('/'));
        Self {
            host,
            image: in_root(image),
            side: in_root(side_image),
            side_inside: side_image.to_owned(),
            certificate: None,
        }
    }

    /// With Secure Boot: the certificate the new image must be signed with
    /// before it may become the one the firmware is given.
    pub fn signed_with(mut self, certificate: Option<Vec<u8>>) -> Self {
        self.certificate = certificate;
        self
    }

    fn ensure_signed(&self) -> Result<()> {
        let missing = || AgentError::internal("the new kernel image was not written");
        let Some(certificate) = &self.certificate else {
            read(self.host, &self.side)?.ok_or_else(missing)?;
            return Ok(());
        };
        let built = read(self.host, &self.side)?.ok_or_else(missing)?;
        if signature::signed_with(&built, certificate) {
            return Ok(());
        }
        run(self.host, &["sbctl", "sign", &text_of(&self.side)])?;
        let signed = read(self.host, &self.side)?.ok_or_else(missing)?;
        if signature::signed_with(&signed, certificate) {
            return Ok(());
        }
        Err(refused(
            "secure_boot",
            "the new kernel image could not be signed with this machine's Secure Boot key; \
             the firmware would refuse it",
        ))
    }
}

impl<H: Host> BootSwitch for UkiSwitch<'_, H> {
    fn prepare(&self, build: &Build) -> Result<()> {
        let builder = ["mkinitcpio", "-k", &build.kernel, "-U", &self.side_inside];
        build_in_copy(self.host, build, &builder)?;
        self.ensure_signed()?;
        self.host.borrow_mut().sync(&self.side).map_err(internal)
    }

    fn commit(&self) -> Result<()> {
        if !exists(self.host, &self.side)? {
            return Ok(());
        }
        let mut host = self.host.borrow_mut();
        host.rename(&self.side, &self.image).map_err(internal)?;
        host.sync(&self.image).map_err(internal)
    }

    fn finish(&self) -> Result<()> {
        Ok(())
    }

    fn discard(&self) -> Result<()> {
        if !exists(self.host, &self.side)? {
            return Ok(());
        }
        let mut host = self.host.borrow_mut();
        host.remove(&self.side).map_err(internal)?;
        match self.side.parent() {
            Some(directory) => host.sync(directory).map_err(internal),
            None => Ok(()),
        }
    }

    fn state(&self) -> Result<SwitchState> {
        Ok(if exists(self.host, &self.side)? {
            SwitchState::Prepared
        } else {
            SwitchState::Settled
        })
    }
}

/// The files of one generation of a pair, in the running system, and the
/// two files as the boot loader's configuration names them.
struct PairFiles {
    kernel: PathBuf,
    initramfs: PathBuf,
    initramfs_inside: String,
    kernel_named: String,
    initramfs_named: String,
}

impl PairFiles {
    fn of(layout: &BootLayout, mount: &Path) -> Option<Self> {
        let [kernel, initramfs] = layout.image.files()[..] else {
            return None;
        };
        let limine::EntryBoot::Linux {
            kernel: kernel_named,
            initramfs: initramfs_named,
            ..
        } = layout.entry("")
        else {
            return None;
        };
        Some(Self {
            kernel: mount.join(kernel),
            initramfs: mount.join(initramfs),
            initramfs_inside: format!("/{}/{initramfs}", layout.mount),
            kernel_named: kernel_named.path,
            initramfs_named: initramfs_named.path,
        })
    }

    fn named_by(&self, boot: &limine::EntryBoot) -> bool {
        matches!(boot, limine::EntryBoot::Linux { kernel, initramfs, .. }
            if kernel.path == self.kernel_named && initramfs.path == self.initramfs_named)
    }
}

fn names(config: &limine::Config, pair: &PairFiles) -> bool {
    config
        .entries
        .iter()
        .any(|entry| pair.named_by(&entry.boot))
}

/// The configuration with every entry that starts `from` starting `to`
/// instead; the command line stays.
fn pointed(
    config: &limine::Config,
    from: &PairFiles,
    to: (limine::FileRef, limine::FileRef),
) -> limine::Config {
    let mut pointed = config.clone();
    for entry in &mut pointed.entries {
        if !from.named_by(&entry.boot) {
            continue;
        }
        if let limine::EntryBoot::Linux {
            kernel, initramfs, ..
        } = &mut entry.boot
        {
            (*kernel, *initramfs) = to.clone();
        }
    }
    pointed
}

/// The switch of a kernel and an initramfs the boot loader is told about in
/// its configuration: the layout of an installation on BIOS.
///
/// The pointer is the configuration. The new pair is written under side
/// names with a configuration of its own that names it with its checksums;
/// renaming that configuration over the main one is the commit. Afterwards
/// the pair is copied to the usual names and both configurations are
/// written for those. The spare configuration names the usual pair at
/// every moment.
pub struct PairSwitch<'host, H: Host> {
    host: &'host RefCell<H>,
    mount: PathBuf,
    config: PathBuf,
    spare_config: PathBuf,
    side_config: PathBuf,
    usual: PairFiles,
    side: PairFiles,
}

impl<'host, H: Host> PairSwitch<'host, H> {
    /// The switch of the rollback `id` on the system under `root`.
    pub fn new(host: &'host RefCell<H>, root: &Path, id: &str) -> Self {
        let layout = BootLayout::of(BootScheme::Bios);
        let beside = layout.side(id);
        let mount = root.join(layout.mount);
        let pair = |layout: &BootLayout| {
            PairFiles::of(layout, &mount).expect("the BIOS layout starts a pair")
        };
        let spare = layout.fallback_config.as_deref();
        Self {
            host,
            config: mount.join(&layout.loader_config),
            spare_config: mount.join(spare.expect("the BIOS layout has a spare configuration")),
            side_config: mount.join(&beside.loader_config),
            usual: pair(&layout),
            side: pair(&beside),
            mount,
        }
    }

    fn read_text(&self, path: &Path) -> Result<Option<String>> {
        let content = read(self.host, path)?;
        Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
    }

    /// The main configuration, when it is there and can be read as one.
    fn main_config(&self) -> Result<Option<limine::Config>> {
        let text = self.read_text(&self.config)?;
        Ok(text.and_then(|text| limine::parse(&text).ok()))
    }

    /// The main configuration as text and as read, when it is the one
    /// this system writes and starts the usual pair; otherwise why not.
    fn installed_config(&self) -> std::result::Result<(String, limine::Config), String> {
        let text = self
            .read_text(&self.config)
            .map_err(|error| error.message().to_owned())?
            .ok_or("it is not there")?;
        let config = limine::parse(&text).map_err(|error| error.to_string())?;
        if limine::render(&config) != text {
            return Err("it holds more than the system wrote".to_owned());
        }
        if !names(&config, &self.usual) {
            return Err("no entry starts the kernel of the system".to_owned());
        }
        Ok((text, config))
    }

    /// Why `prepare` would refuse the configuration of the boot loader on
    /// the system under `root`, if it would. Only reads.
    pub fn config_refusal(host: &'host RefCell<H>, root: &Path) -> Option<String> {
        Self::new(host, root, "").installed_config().err()
    }

    fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        let mut host = self.host.borrow_mut();
        host.write_atomic(path, content, FILE_MODE)
            .map_err(internal)
    }

    fn checksum(&self, file: &Path) -> Result<String> {
        let file_text = text_of(file);
        let argv = [CHECKSUM[0], CHECKSUM[1], &file_text];
        let output = self.host.borrow_mut().query(&argv).map_err(internal)?;
        let printed = output.checked(&argv).map_err(internal)?.stdout_text();
        let digits = printed.split_whitespace().next().unwrap_or_default();
        let whole = digits.len() == CHECKSUM_DIGITS
            && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        if !whole {
            return Err(AgentError::internal(format!(
                "b2sum printed no checksum of {}",
                file.display()
            )));
        }
        Ok(digits.to_ascii_lowercase())
    }

    /// With the main configuration gone the boot loader reads the spare
    /// one, which names the usual pair: while `finish` replaces that pair
    /// file by file, it would start a kernel with the initramfs of another.
    /// So the main configuration is first written again for the side pair,
    /// with its checksums, when that pair is whole. Returns what it wrote.
    fn point_at_side_pair(&self, spare: Option<&str>) -> Result<Option<String>> {
        let whole =
            exists(self.host, &self.side.kernel)? && exists(self.host, &self.side.initramfs)?;
        let spare = spare.and_then(|text| limine::parse(text).ok());
        let Some(spare) = spare.filter(|config| whole && names(config, &self.usual)) else {
            return Ok(None);
        };
        let to = (
            limine::FileRef::new(&self.side.kernel_named)
                .with_blake2b(self.checksum(&self.side.kernel)?),
            limine::FileRef::new(&self.side.initramfs_named)
                .with_blake2b(self.checksum(&self.side.initramfs)?),
        );
        let text = limine::render(&pointed(&spare, &self.usual, to));
        self.write(&self.config, text.as_bytes())?;
        Ok(Some(text))
    }

    fn remove_side_files(&self) -> Result<()> {
        let mut removed = false;
        for file in [&self.side_config, &self.side.initramfs, &self.side.kernel] {
            if exists(self.host, file)? {
                self.host.borrow_mut().remove(file).map_err(internal)?;
                removed = true;
            }
        }
        if removed {
            self.host.borrow_mut().sync(&self.mount).map_err(internal)?;
        }
        Ok(())
    }
}

impl<H: Host> BootSwitch for PairSwitch<'_, H> {
    fn prepare(&self, build: &Build) -> Result<()> {
        let kernel_source = build
            .copy
            .join(MODULES)
            .join(&build.kernel)
            .join(KERNEL_IN_MODULES);
        let kernel = read(self.host, &kernel_source)?.ok_or_else(|| {
            AgentError::internal(format!(
                "the snapshot has no kernel at {}",
                kernel_source.display()
            ))
        })?;
        let (_, config) = self.installed_config().map_err(|why| {
            AgentError::internal(format!(
                "{} is not the configuration this system writes ({why}); nothing was changed",
                self.config.display()
            ))
        })?;

        let builder = [
            "mkinitcpio",
            "-k",
            &build.kernel,
            "-g",
            &self.side.initramfs_inside,
        ];
        build_in_copy(self.host, build, &builder)?;
        if !exists(self.host, &self.side.initramfs)? {
            return Err(AgentError::internal("the new initramfs was not written"));
        }
        self.write(&self.side.kernel, &kernel)?;
        let mut host = self.host.borrow_mut();
        host.sync(&self.side.initramfs).map_err(internal)?;
        drop(host);

        let to = (
            limine::FileRef::new(&self.side.kernel_named)
                .with_blake2b(self.checksum(&self.side.kernel)?),
            limine::FileRef::new(&self.side.initramfs_named)
                .with_blake2b(self.checksum(&self.side.initramfs)?),
        );
        let side_config = limine::render(&pointed(&config, &self.usual, to));
        self.write(&self.side_config, side_config.as_bytes())
    }

    fn commit(&self) -> Result<()> {
        if !exists(self.host, &self.side_config)? {
            return Ok(());
        }
        let mut host = self.host.borrow_mut();
        host.rename(&self.side_config, &self.config)
            .map_err(internal)?;
        host.sync(&self.config).map_err(internal)
    }

    fn finish(&self) -> Result<()> {
        let spare = self.read_text(&self.spare_config)?;
        let main = match self.read_text(&self.config)? {
            Some(main) => Some(main),
            None => self.point_at_side_pair(spare.as_deref())?,
        };
        let parsed = main.as_deref().and_then(|text| limine::parse(text).ok());
        let started = parsed
            .as_ref()
            .is_some_and(|config| names(config, &self.side));
        let side_pair = (
            read(self.host, &self.side.kernel)?,
            read(self.host, &self.side.initramfs)?,
        );
        let copies = match side_pair {
            (Some(kernel), Some(initramfs)) if started || main.is_none() => vec![
                (&self.usual.kernel, kernel),
                (&self.usual.initramfs, initramfs),
            ],
            _ if started => {
                return Err(AgentError::internal(format!(
                    "{} names a kernel or an initramfs that is not there",
                    self.config.display()
                )));
            }
            _ => Vec::new(),
        };
        let usual_text = match (&parsed, &spare) {
            (Some(config), _) => {
                let to = (
                    limine::FileRef::new(&self.usual.kernel_named),
                    limine::FileRef::new(&self.usual.initramfs_named),
                );
                limine::render(&pointed(config, &self.side, to))
            }
            (None, Some(spare)) => spare.clone(),
            (None, None) => {
                return Err(AgentError::internal(format!(
                    "neither {} nor {} can be read: there is nothing to write the boot \
                     loader's configuration from",
                    self.config.display(),
                    self.spare_config.display()
                )));
            }
        };

        for (usual, content) in copies {
            if read(self.host, usual)?.as_ref() != Some(&content) {
                self.write(usual, &content)?;
            }
        }
        if main.as_ref() != Some(&usual_text) {
            self.write(&self.config, usual_text.as_bytes())?;
        }
        if spare.as_ref() != Some(&usual_text) {
            self.write(&self.spare_config, usual_text.as_bytes())?;
        }
        self.remove_side_files()
    }

    fn discard(&self) -> Result<()> {
        match self.read_text(&self.config)? {
            Some(text) => {
                let started = limine::parse(&text).is_ok_and(|config| names(&config, &self.side));
                if started {
                    return Err(AgentError::internal(format!(
                        "{} already starts the kernel of this rollback: it is completed, not \
                         discarded",
                        self.config.display()
                    )));
                }
            }
            None => {
                if let Some(spare) = self.read_text(&self.spare_config)? {
                    self.write(&self.config, spare.as_bytes())?;
                }
            }
        }
        self.remove_side_files()
    }

    fn state(&self) -> Result<SwitchState> {
        if !exists(self.host, &self.config)? {
            return Ok(SwitchState::Lost);
        }
        if self
            .main_config()?
            .is_some_and(|config| names(&config, &self.side))
        {
            return Ok(SwitchState::Committed);
        }
        if exists(self.host, &self.side_config)? {
            return Ok(SwitchState::Prepared);
        }
        let leftovers =
            exists(self.host, &self.side.kernel)? || exists(self.host, &self.side.initramfs)?;
        Ok(if leftovers {
            SwitchState::Leftovers
        } else {
            SwitchState::Settled
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMAND_LINE: &str =
        "root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume_offset=533760";

    #[test]
    fn the_room_for_a_pair_counts_the_side_files_and_the_largest_temporary_copy() {
        const MEBIBYTE: u64 = 1 << 20;
        let (kernel, initramfs, config) = (16 * MEBIBYTE, 40 * MEBIBYTE, 4096);
        let side = kernel + 50 * MEBIBYTE + config;
        assert_eq!(
            pair_room(kernel, initramfs, config),
            side + 50 * MEBIBYTE + MEBIBYTE
        );
        assert_eq!(
            pair_room(60 * MEBIBYTE, 8 * MEBIBYTE, 0),
            60 * MEBIBYTE + 10 * MEBIBYTE + 60 * MEBIBYTE + MEBIBYTE,
            "a kernel larger than the initramfs is the largest copy"
        );
    }

    #[test]
    fn the_command_line_of_an_image_is_read_out_of_its_section() {
        let image = image_carrying(COMMAND_LINE);
        assert_eq!(embedded_command_line(&image).as_deref(), Some(COMMAND_LINE));
        assert_eq!(section(&image, b".osrel"), Some(&b"ID=rachios\n"[..]));
        assert_eq!(section(&image, b".linux"), None);
    }

    #[test]
    fn padding_and_a_final_newline_are_not_part_of_the_command_line() {
        let image = image_carrying(&format!("{COMMAND_LINE}\n\0\0"));
        assert_eq!(embedded_command_line(&image).as_deref(), Some(COMMAND_LINE));

        let mut unsized_section = image_carrying(COMMAND_LINE);
        let entry = 0x40 + OPTIONAL_HEADER_AT + 240 + SECTION_ENTRY_BYTES;
        unsized_section[entry + SECTION_SIZE_AT..entry + SECTION_SIZE_AT + 4].fill(0);
        assert_eq!(
            embedded_command_line(&unsized_section).as_deref(),
            Some(COMMAND_LINE),
            "a section that gives only its stored size ends where its padding begins"
        );
    }

    #[test]
    fn a_file_that_is_no_image_or_is_cut_short_carries_no_command_line() {
        let image = image_carrying(COMMAND_LINE);
        assert_eq!(embedded_command_line(b""), None);
        assert_eq!(embedded_command_line(&[0_u8; 4096]), None);
        assert_eq!(embedded_command_line(b"MZ not a program"), None);
        for kept in [0x40, 0x100, 0x180, image.len() - 600] {
            assert_eq!(embedded_command_line(&image[..kept]), None, "{kept}");
        }
        let signed = signature::program(b"uki", &[]);
        assert_eq!(embedded_command_line(&signed), None);
    }
}
