//! A model of an installed machine for the tests of [`Btrfs`]: snapper, the
//! subvolumes of the root file system, mounts, the kernel image and its
//! signature, on top of a [`FakeHost`].
//!
//! The disk is the directory where the top level gets mounted: its entries
//! are the subvolumes, there whether mounted or not. The running root is a
//! second copy of one of them under the system root; the model carries what
//! was written there to the disk when the top level is mounted and when the
//! machine restarts. Snapshots lie where snapper shows them, the boot
//! partition where the layout of the machine mounts it: `efi` with a unified
//! kernel image, `boot` with a kernel and an initramfs the configuration of
//! the boot loader names.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rachi_boot::{BootImage, BootLayout, BootScheme, limine};
use rachi_host::{FakeHost, FakeTree, Output};
use rachi_paths::SystemPaths;
use serde::Serialize;

use super::boot::{image_kernel_version, kernel_naming, kernel_version};
use super::signature;
use super::{Btrfs, ROOT_SUBVOLUME, RollbackRecord};
use crate::types::Timestamp;

/// A file at the top of every subvolume of the model: its number, which
/// stays with the content when the name changes.
const IDENTITY: &str = ".subvolume-id";
const OUTSIDE_THE_ROOT: [&str; 2] = ["run", ".snapshots"];
const PAIR_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\n";
const BOOT_VOLUME: &str = "boot():/";
const KERNEL_PACKAGE: &str = "linux\n";
const CHECKSUM_DIGITS: usize = 128;
const DEVICE: &str = "/dev/mapper/rachi-root";
const IMAGE: &str = "efi/EFI/Linux/rachios.efi";
const PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n";
const COMMAND_LINE: &str = "root=/dev/mapper/rachi-root rootflags=subvol=@ rw";
const SIGNING_CERTIFICATE: &str = "var/lib/sbctl/keys/db/db.pem";
const FIRST_KERNEL: &str = "7.3.7-arch1-1";
const FIRST_SNAPSHOT_TIME: u64 = 1_796_876_971;
const GET_CONFIG: &str = include_str!("../../tests/fixtures/snapper/get-config-json.stdout");
const USER_LIST_CONFIGS: &str =
    include_str!("../../tests/fixtures/snapper/user-list-configs-json.stdout");
const USER_LIST_CONFIGS_COMPLAINT: &[u8] =
    include_bytes!("../../tests/fixtures/snapper/user-list-configs.stderr");
const USER_CONFIG_NOT_FOUND: &str =
    include_str!("../../tests/fixtures/snapper/user-config-root.stderr");
const SNAPPER_CONFIG: &str = "etc/snapper/configs/root";
const GIBIBYTE: u64 = 1 << 30;

struct Listed {
    number: u64,
    kind: &'static str,
    pre_number: Option<u64>,
    date: Timestamp,
    description: String,
    userdata: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize)]
struct Row<'listed> {
    subvolume: &'static str,
    number: u64,
    default: bool,
    active: bool,
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "pre-number")]
    pre_number: Option<u64>,
    date: String,
    user: &'static str,
    #[serde(rename = "used-space")]
    used_space: Option<u64>,
    cleanup: &'static str,
    description: &'listed str,
    userdata: Option<&'listed std::collections::BTreeMap<String, String>>,
}

struct State {
    root: PathBuf,
    top: PathBuf,
    /// Mount points, and what a bind mount shows.
    mounts: Vec<(PathBuf, Option<PathBuf>)>,
    snapshots: Vec<Listed>,
    last_number: u64,
    clock: u64,
    last_subvolume: u64,
    running: u64,
    kernel: String,
    firmware_certificate: Option<Vec<u8>>,
    signing_hook: bool,
    signing_works: bool,
    boot_free: u64,
    boots: u64,
    layout: BootLayout,
    /// The commands come from a normal user: snapper reads no configuration.
    normal_user: bool,
}

fn copy_tree(tree: &mut FakeTree, from: &Path, to: &Path, skip: &dyn Fn(&Path) -> bool) {
    let inside: Vec<PathBuf> = tree
        .paths()
        .filter(|known| known.starts_with(from))
        .map(Path::to_path_buf)
        .collect();
    tree.put_dir(to);
    for known in inside {
        let below = known
            .strip_prefix(from)
            .expect("selected by this prefix")
            .to_path_buf();
        if below.as_os_str().is_empty() || skip(&below) {
            continue;
        }
        let target = to.join(&below);
        match tree.file(&known).map(<[u8]>::to_vec) {
            Some(content) => {
                let mode = tree.mode(&known).unwrap_or(0o644);
                tree.put_file(target, content, mode);
            }
            None => tree.put_dir(target),
        }
    }
}

fn outside_the_root(boot: &'static str) -> impl Fn(&Path) -> bool {
    move |below| {
        below == Path::new(IDENTITY)
            || below.starts_with(boot)
            || OUTSIDE_THE_ROOT
                .iter()
                .any(|outside| below.starts_with(outside))
    }
}

/// What the model's checksum tool prints for a file: as long as a real
/// BLAKE2B checksum and different for different content.
pub fn checksum(content: &[u8]) -> String {
    let folded = content.iter().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{folded:016x}").repeat(CHECKSUM_DIGITS / 16)
}

fn pair_kernel(version: &str) -> Vec<u8> {
    kernel_naming(version)
}

/// A unified kernel image as the builder of the model makes it: the kernel
/// `version` named in the section the real builder writes.
fn unified_image(version: &str, command_line: &str, certificates: &[&[u8]]) -> Vec<u8> {
    const BEFORE_VERSION: &str = "uki kernel=";
    let named_at = signature::SECTION_ENTRY_BYTES + BEFORE_VERSION.len();
    let mut body = signature::section_entry(b".uname", named_at, version.len());
    body.extend_from_slice(format!("{BEFORE_VERSION}{version} cmdline={command_line}").as_bytes());
    signature::program(&body, certificates)
}

fn pair_initramfs(version: &str) -> String {
    format!("initramfs for {version}")
}

fn put_modules(tree: &mut FakeTree, root: &Path, version: &str, with_kernel: bool) {
    let directory = root.join("usr/lib/modules").join(version);
    tree.put_file(directory.join("modules.dep"), "", 0o644);
    if with_kernel {
        tree.put_file(directory.join("vmlinuz"), pair_kernel(version), 0o644);
        tree.put_file(directory.join("pkgbase"), KERNEL_PACKAGE, 0o644);
    }
}

fn is_identity(below: &Path) -> bool {
    below.file_name().is_some_and(|name| name == IDENTITY)
}

fn text(tree: &FakeTree, path: &Path) -> Option<String> {
    tree.file(path)
        .map(|content| String::from_utf8_lossy(content).trim().to_owned())
}

fn refused(status: i32, message: &str) -> Option<Output> {
    Some(Output::failed(status, format!("{message}\n")))
}

fn done() -> Option<Output> {
    Some(Output::ok(""))
}

fn kernel_of(image: &[u8]) -> Option<String> {
    image_kernel_version(image)
}

impl State {
    fn subvolumes(&self, tree: &FakeTree) -> Vec<(String, u64)> {
        let mut found: Vec<(String, u64)> = tree
            .paths()
            .filter_map(|known| {
                let below = known.strip_prefix(&self.top).ok()?;
                let mut parts = below.components();
                let name = parts.next()?.as_os_str().to_str()?.to_owned();
                (parts.next()?.as_os_str() == IDENTITY && parts.next().is_none()).then_some(())?;
                let number = text(tree, known)?.parse().ok()?;
                Some((name, number))
            })
            .collect();
        found.sort();
        found
    }

    fn path_of(&self, tree: &FakeTree, number: u64) -> Option<PathBuf> {
        self.subvolumes(tree)
            .into_iter()
            .find(|(_, known)| *known == number)
            .map(|(name, _)| self.top.join(name))
    }

    fn name_of_running(&self, tree: &FakeTree) -> String {
        self.path_of(tree, self.running)
            .and_then(|path| Some(path.file_name()?.to_str()?.to_owned()))
            .unwrap_or_else(|| ROOT_SUBVOLUME.to_owned())
    }

    fn new_identity(&mut self, tree: &mut FakeTree, subvolume: &Path) -> u64 {
        self.last_subvolume += 1;
        tree.put_file(
            subvolume.join(IDENTITY),
            self.last_subvolume.to_string(),
            0o600,
        );
        self.last_subvolume
    }

    /// What the running system wrote reaches the disk.
    fn flush(&mut self, tree: &mut FakeTree) {
        let Some(subvolume) = self.path_of(tree, self.running) else {
            return;
        };
        tree.remove(&subvolume);
        copy_tree(
            tree,
            &self.root.clone(),
            &subvolume,
            &outside_the_root(self.layout.mount),
        );
        tree.put_file(subvolume.join(IDENTITY), self.running.to_string(), 0o600);
    }

    fn is_mounted(&self, target: &Path) -> bool {
        self.mounts.iter().any(|(known, _)| known == target)
    }

    fn live(&self, inside: &str) -> PathBuf {
        self.root.join(inside.trim_start_matches('/'))
    }

    fn snapshot_tree(&self, number: u64) -> PathBuf {
        if number == 0 {
            return self.root.clone();
        }
        self.root
            .join(".snapshots")
            .join(number.to_string())
            .join("snapshot")
    }

    fn list_json(&self) -> String {
        let current = Row {
            subvolume: "/",
            number: 0,
            default: false,
            active: false,
            kind: "single",
            pre_number: None,
            date: String::new(),
            user: "root",
            used_space: None,
            cleanup: "",
            description: "current",
            userdata: None,
        };
        let mut rows = vec![current];
        rows.extend(self.snapshots.iter().map(|listed| {
            let (year, month, day, hour, minute, second) = listed.date.civil();
            Row {
                subvolume: "/",
                number: listed.number,
                default: false,
                active: false,
                kind: listed.kind,
                pre_number: listed.pre_number,
                date: format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"),
                user: "root",
                used_space: None,
                cleanup: "",
                description: &listed.description,
                userdata: listed.userdata.as_ref(),
            }
        }));
        let by_config = std::collections::BTreeMap::from([("root", rows)]);
        let mut printed = serde_json::to_string_pretty(&by_config).expect("rows are plain data");
        printed.push('\n');
        printed
    }

    fn take_snapshot(
        &mut self,
        tree: &mut FakeTree,
        kind: &'static str,
        pre_number: Option<u64>,
        description: &str,
        userdata: Option<&str>,
    ) -> u64 {
        self.last_number += 1;
        self.clock += 60;
        let number = self.last_number;
        let target = self.snapshot_tree(number);
        copy_tree(
            tree,
            &self.root.clone(),
            &target,
            &outside_the_root(self.layout.mount),
        );
        let pairs: std::collections::BTreeMap<String, String> = userdata
            .unwrap_or_default()
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(_, value)| !value.is_empty())
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        self.snapshots.push(Listed {
            number,
            kind,
            pre_number,
            date: Timestamp::from_unix(self.clock),
            description: description.to_owned(),
            userdata: (!pairs.is_empty()).then_some(pairs),
        });
        number
    }

    fn known(&self, word: &str) -> Result<u64, Output> {
        let Ok(number) = word.parse::<u64>() else {
            return Err(Output::failed(1, format!("Invalid snapshot '{word}'.\n")));
        };
        if number == 0 || self.snapshots.iter().any(|listed| listed.number == number) {
            Ok(number)
        } else {
            Err(Output::failed(
                1,
                format!("Snapshot '{number}' not found.\n"),
            ))
        }
    }

    fn status(&self, tree: &FakeTree, from: u64, to: u64) -> String {
        let entries = |number: u64| -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
            let base = self.snapshot_tree(number);
            let mut found = std::collections::BTreeMap::new();
            for known in tree.paths() {
                let Ok(below) = known.strip_prefix(&base) else {
                    continue;
                };
                if below.as_os_str().is_empty()
                    || (number == 0 && outside_the_root(self.layout.mount)(below))
                {
                    continue;
                }
                for ancestor in below.ancestors().skip(1) {
                    if !ancestor.as_os_str().is_empty() {
                        found.entry(ancestor.to_path_buf()).or_insert(None);
                    }
                }
                found.insert(below.to_path_buf(), tree.file(known).map(<[u8]>::to_vec));
            }
            found
        };
        let (first, second) = (entries(from), entries(to));
        let mut lines = Vec::new();
        for (path, content) in &second {
            match first.get(path) {
                None => lines.push((path.clone(), '+')),
                Some(before) if before != content => lines.push((path.clone(), 'c')),
                Some(_) => {}
            }
        }
        for path in first.keys().filter(|path| !second.contains_key(*path)) {
            lines.push((path.clone(), '-'));
        }
        lines.sort();
        lines
            .iter()
            .map(|(path, flag)| format!("{flag}..... /{}\n", path.display()))
            .collect()
    }

    fn snapper(&mut self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        let mut words = argv[1..].iter().copied().peekable();
        let mut config = None;
        while let Some(word) = words.peek().copied() {
            match word {
                "--no-dbus" | "--utc" | "--jsonout" => {
                    words.next();
                }
                "-c" => {
                    words.next();
                    config = words.next();
                }
                _ => break,
            }
        }
        let command = words.next()?;
        let rest: Vec<&str> = words.collect();
        if self.normal_user {
            return Some(if command == "list-configs" {
                let mut listed = Output::ok(USER_LIST_CONFIGS);
                listed.stderr = USER_LIST_CONFIGS_COMPLAINT.to_vec();
                listed
            } else {
                Output::failed(1, USER_CONFIG_NOT_FOUND)
            });
        }
        if command == "list-configs" {
            return Some(Output::ok(
                "{\n  \"configs\": [\n    {\n      \"config\": \"root\",\n      \"subvolume\": \"/\"\n    }\n  ]\n}\n",
            ));
        }
        let config = config.unwrap_or("root");
        if config != "root" {
            return refused(1, &format!("Config '{config}' not found."));
        }
        let option = |name: &str| {
            rest.iter()
                .position(|word| *word == name)
                .and_then(|at| rest.get(at + 1).copied())
        };
        match command {
            "list" => Some(Output::ok(self.list_json())),
            "get-config" => Some(Output::ok(GET_CONFIG)),
            "create" => {
                let (kind, pre_number) = match option("--type").unwrap_or("single") {
                    "pre" => ("pre", None),
                    "post" => match self.known(option("--pre-number").unwrap_or_default()) {
                        Ok(number) => ("post", Some(number)),
                        Err(refusal) => return Some(refusal),
                    },
                    _ => ("single", None),
                };
                let number = self.take_snapshot(
                    tree,
                    kind,
                    pre_number,
                    option("--description").unwrap_or_default(),
                    option("--userdata"),
                );
                Some(Output::ok(format!("{number}\n")))
            }
            "delete" => {
                let number = match self.known(rest.first().copied().unwrap_or_default()) {
                    Ok(number) => number,
                    Err(refusal) => return Some(refusal),
                };
                if number == 0 {
                    return Some(Output {
                        status: 0,
                        stdout: Vec::new(),
                        stderr: b"Cannot delete snapshot 0 since it is the current system.\n"
                            .to_vec(),
                    });
                }
                let directory = self.snapshot_tree(number);
                tree.remove(directory.parent().expect("a snapshot has a directory"));
                self.snapshots.retain(|listed| listed.number != number);
                done()
            }
            "status" | "undochange" => {
                let (first, second) = rest.first()?.split_once("..")?;
                let (from, to) = match (self.known(first), self.known(second)) {
                    (Ok(from), Ok(to)) => (from, to),
                    (Err(refusal), _) | (_, Err(refusal)) => return Some(refusal),
                };
                if command == "status" {
                    if from == to {
                        return refused(1, "Identical snapshots.");
                    }
                    return Some(Output::ok(self.status(tree, from, to)));
                }
                for file in &rest[1..] {
                    let kept = self.snapshot_tree(from).join(file.trim_start_matches('/'));
                    let live = self.live(file);
                    match tree.file(&kept).map(<[u8]>::to_vec) {
                        Some(content) => tree.put_file(live, content, 0o644),
                        None => tree.remove(&live),
                    }
                }
                done()
            }
            _ => None,
        }
    }

    fn build_image(&mut self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        let [_, inside, _, "-k", kernel, form @ ("-U" | "-g"), image] = argv else {
            return None;
        };
        let inside = PathBuf::from(inside);
        let Some(source) = self
            .mounts
            .iter()
            .find(|(target, _)| *target == inside)
            .and_then(|(_, shown)| shown.clone())
        else {
            return refused(125, "chroot: cannot change root directory");
        };
        for needed in ["proc", "sys", "dev", "tmp", self.layout.mount] {
            if !self.is_mounted(&inside.join(needed)) {
                return refused(1, &format!("==> ERROR: /{needed} must be mounted!"));
            }
        }
        if *form == "-g" {
            let modules = source.join("usr/lib/modules").join(kernel);
            if !tree.exists(&modules.join("vmlinuz")) {
                return refused(1, &format!("==> ERROR: invalid kernel specified: {kernel}"));
            }
            let built = pair_initramfs(kernel);
            if built.len() as u64 > self.boot_free {
                return refused(1, "==> ERROR: No space left on device");
            }
            self.boot_free -= built.len() as u64;
            tree.put_file(self.live(image), built, 0o600);
            return done();
        }
        let Some(version) = text(tree, &source.join(kernel.trim_start_matches('/'))) else {
            return refused(1, &format!("==> ERROR: invalid kernel specified: {kernel}"));
        };
        if !tree.exists(&source.join("usr/lib/modules").join(&version)) {
            return refused(
                1,
                &format!(
                    "==> ERROR: '/lib/modules/{version}' is not a valid kernel module directory"
                ),
            );
        }
        let command_line = text(tree, &source.join("etc/kernel/cmdline")).unwrap_or_default();
        if let Some(settings) = text(tree, &source.join("etc/kernel/uki.conf")) {
            let private = settings
                .lines()
                .find_map(|line| line.strip_prefix("PCRPrivateKey="));
            if let Some(private) = private
                && !tree.exists(&source.join(private.trim_start_matches('/')))
            {
                return refused(1, "==> ERROR: UKI generation failed: no such key");
            }
        }
        let certificate = text(tree, &source.join(SIGNING_CERTIFICATE))
            .filter(|_| self.signing_hook)
            .and_then(|pem| signature::certificate_bytes(pem.as_bytes()));
        let certificates: Vec<&[u8]> = certificate.iter().map(Vec::as_slice).collect();
        let built = unified_image(&version, &command_line, &certificates);
        if built.len() as u64 > self.boot_free {
            return refused(1, "==> ERROR: No space left on device");
        }
        self.boot_free -= built.len() as u64;
        tree.put_file(self.live(image), built, 0o700);
        done()
    }

    fn sign(&mut self, tree: &mut FakeTree, file: &str) -> Option<Output> {
        let Some(pem) = text(tree, &self.live(SIGNING_CERTIFICATE)) else {
            return refused(1, "failed to load key hierarchy");
        };
        if !self.signing_works {
            return done();
        }
        let path = PathBuf::from(file);
        let Some(image) = tree.file(&path).map(<[u8]>::to_vec) else {
            return refused(1, &format!("{file} does not exist"));
        };
        let certificate = signature::certificate_bytes(pem.as_bytes())?;
        if !signature::signed_with(&image, &certificate) {
            let body = signature::payload(&image)?.to_vec();
            tree.put_file(path, signature::program(&body, &[&certificate]), 0o700);
        }
        done()
    }

    fn mount(&mut self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        let target = PathBuf::from(argv.last()?);
        let shown_by_a_mount = self
            .mounts
            .iter()
            .any(|(known, _)| *known != target && target.starts_with(known));
        if !tree.is_dir(&target) && !shown_by_a_mount {
            return refused(
                32,
                &format!("mount: {}: mount point does not exist.", target.display()),
            );
        }
        if argv.contains(&"subvolid=5") {
            self.flush(tree);
            self.mounts.push((target, None));
        } else if argv.contains(&"--bind") {
            let shown = PathBuf::from(argv[argv.len() - 2]);
            self.mounts.push((target, Some(shown)));
        } else {
            self.mounts.push((target, None));
        }
        done()
    }

    fn unmount(&mut self, target: &Path) -> Option<Output> {
        if self
            .mounts
            .iter()
            .any(|(known, _)| known != target && known.starts_with(target))
        {
            return refused(
                32,
                &format!("umount: {}: target is busy.", target.display()),
            );
        }
        match self.mounts.iter().rposition(|(known, _)| known == target) {
            Some(at) => {
                self.mounts.remove(at);
                done()
            }
            None => refused(32, &format!("umount: {}: not mounted.", target.display())),
        }
    }

    fn subvolume(&mut self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        match argv {
            [_, _, "list", _] => {
                let lines: String = self
                    .subvolumes(tree)
                    .iter()
                    .map(|(name, number)| {
                        format!("ID {} gen 30 top level 5 path {name}\n", 255 + number)
                    })
                    .collect();
                Some(Output::ok(lines))
            }
            [_, _, "snapshot", source, target] => {
                let (source, target) = (PathBuf::from(source), PathBuf::from(target));
                if tree.exists(&target) {
                    return refused(1, "ERROR: target path already exists");
                }
                if !tree.is_dir(&source) || !self.is_mounted(&self.top) {
                    return refused(1, "ERROR: cannot access source or target");
                }
                copy_tree(tree, &source, &target, &is_identity);
                self.new_identity(tree, &target);
                done()
            }
            [_, _, "delete", rest @ ..] => {
                let target = PathBuf::from(rest.last()?);
                let nested = tree.paths().any(|known| {
                    is_identity(known)
                        && known.starts_with(&target)
                        && known != target.join(IDENTITY)
                });
                if nested && !rest.contains(&"--recursive") {
                    return refused(
                        1,
                        "ERROR: Could not destroy subvolume/snapshot: Directory not empty",
                    );
                }
                if !tree.exists(&target.join(IDENTITY)) {
                    return refused(1, "ERROR: not a subvolume");
                }
                tree.remove(&target);
                done()
            }
            _ => None,
        }
    }

    fn find_mount(&self, tree: &FakeTree, argv: &[&str]) -> Option<Output> {
        match argv {
            [_, "-rn", "-o", "TARGET"] => {
                let lines: String = self
                    .mounts
                    .iter()
                    .map(|(target, _)| format!("{}\n", target.display()))
                    .collect();
                Some(Output::ok(format!("{}\n{lines}", self.root.display())))
            }
            [_, "-n", "-o", "TARGET", "--target", _] => Some(Output::ok(format!(
                "{}\n",
                self.live(self.layout.mount).display()
            ))),
            [_, "-n", "-v", "-o", "SOURCE,FSROOT,FSTYPE", _] => Some(Output::ok(format!(
                "{DEVICE} /{} btrfs\n",
                self.name_of_running(tree)
            ))),
            _ => None,
        }
    }

    /// The version of the kernel the boot loader would start now, or why
    /// the machine would not come up.
    fn started_kernel(&self, tree: &FakeTree) -> Result<String, String> {
        let boot = self.live(self.layout.mount);
        let BootImage::Uki(image) = &self.layout.image else {
            return self.started_pair(tree, &boot);
        };
        let image = tree
            .file(&boot.join(image))
            .ok_or("the boot loader finds no kernel image")?;
        let version = kernel_of(image).ok_or("the kernel image is damaged")?;
        if let Some(certificate) = &self.firmware_certificate
            && !signature::signed_with(image, certificate)
        {
            return Err(
                "the firmware refuses the kernel image: no signature of its key".to_owned(),
            );
        }
        Ok(version)
    }

    /// As the boot loader reads its configuration: the main one, the spare
    /// one only when the main one is not there; a named file must be there
    /// and must have the checksum the configuration gives.
    fn started_pair(&self, tree: &FakeTree, boot: &Path) -> Result<String, String> {
        let spare = self.layout.fallback_config.as_deref();
        let config = tree
            .file(&boot.join(&self.layout.loader_config))
            .or_else(|| tree.file(&boot.join(spare?)))
            .ok_or("the boot loader finds no configuration")?;
        let config = limine::parse(&String::from_utf8_lossy(config))
            .map_err(|error| format!("the boot loader cannot read its configuration: {error}"))?;
        let entry = config.entries.first().ok_or("the menu is empty")?;
        let limine::EntryBoot::Linux {
            kernel, initramfs, ..
        } = &entry.boot
        else {
            return Err("the menu entry starts no kernel".to_owned());
        };
        let content_of = |file: &limine::FileRef| {
            let below = file.path.strip_prefix(BOOT_VOLUME);
            let content = below.and_then(|below| tree.file(&boot.join(below)));
            let content = content.ok_or(format!("{} is named and is not there", file.path))?;
            match &file.blake2b {
                Some(expected) if *expected != checksum(content) => {
                    Err(format!("{} has another checksum than named", file.path))
                }
                _ => Ok(content.to_vec()),
            }
        };
        let (kernel, initramfs) = (content_of(kernel)?, content_of(initramfs)?);
        let version = kernel_version(&kernel).ok_or("the kernel is damaged")?;
        if initramfs != pair_initramfs(&version).into_bytes() {
            return Err(format!(
                "the initramfs was not built for the kernel {version}: the root is not found"
            ));
        }
        Ok(version)
    }

    fn command(&mut self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        match argv {
            ["snapper", ..] => self.snapper(tree, argv),
            ["btrfs", "subvolume", ..] => self.subvolume(tree, argv),
            ["mount", ..] => self.mount(tree, argv),
            ["umount", target] => self.unmount(Path::new(target)),
            ["findmnt", ..] => self.find_mount(tree, argv),
            ["uname", "-r"] => Some(Output::ok(format!("{}\n", self.kernel))),
            ["chroot", _, "mkinitcpio", ..] => self.build_image(tree, argv),
            ["sbctl", "sign", file] => self.sign(tree, file),
            ["b2sum", "--", file] => {
                let content = tree.file(Path::new(file))?;
                Some(Output::ok(format!("{}  {file}\n", checksum(content))))
            }
            ["df", "-B1", "--output=avail", _] => {
                Some(Output::ok(format!("     Avail\n{}\n", self.boot_free)))
            }
            ["df", "-B1", "--output=size,used,avail", _] => Some(Output::ok(format!(
                "   1B-blocks       Used       Avail\n{} {} {}\n",
                24 * GIBIBYTE,
                8 * GIBIBYTE,
                16 * GIBIBYTE
            ))),
            ["cp", "-a", "--reflink=always", source, target] => {
                if !tree.is_dir(Path::new(source)) {
                    return refused(1, &format!("cp: cannot stat '{source}'"));
                }
                copy_tree(tree, Path::new(source), Path::new(target), &|_| false);
                done()
            }
            ["rm", "-rf", "--one-file-system", target] => {
                tree.remove(Path::new(target));
                done()
            }
            _ => None,
        }
    }
}

/// An installed machine in memory.
pub struct Machine {
    host: FakeHost,
    paths: SystemPaths,
    state: Rc<RefCell<State>>,
}

fn fixed_clock() -> Timestamp {
    Timestamp::from_unix(FIRST_SNAPSHOT_TIME + 3600)
}

impl Machine {
    /// A machine as the installer leaves it: root subvolume `@`, one kernel,
    /// its image on the boot partition, snapshot 1, no Secure Boot.
    pub fn installed() -> Self {
        Self::installed_on(BootScheme::Uefi)
    }

    /// The same machine as the installer leaves it for `scheme`. Where the
    /// firmware is BIOS the boot partition is `boot` and holds the kernel,
    /// the initramfs and both configurations of the boot loader; the
    /// kernel's own copy lies with its modules.
    pub fn installed_on(scheme: BootScheme) -> Self {
        let layout = BootLayout::of(scheme);
        let boot = layout.mount;
        let paths = SystemPaths::new("/sysroot");
        let root = paths.root().to_path_buf();
        let top = paths.top_level_mount();
        let host = FakeHost::new();
        let state = Rc::new(RefCell::new(State {
            root: root.clone(),
            top: top.clone(),
            mounts: Vec::new(),
            snapshots: Vec::new(),
            last_number: 0,
            clock: FIRST_SNAPSHOT_TIME - 60,
            last_subvolume: 0,
            running: 1,
            kernel: FIRST_KERNEL.to_owned(),
            firmware_certificate: None,
            signing_hook: true,
            signing_works: true,
            boot_free: 2 * GIBIBYTE,
            boots: 1,
            layout: layout.clone(),
            normal_user: false,
        }));
        // The boot partition is mounted for root alone.
        host.set_root_only(root.join(boot));
        host.tree_mut(|tree| {
            tree.put_file(root.join(SNAPPER_CONFIG), "SUBVOLUME=\"/\"\n", 0o640);
            let preset = root.join("etc/mkinitcpio.d/linux.preset");
            match &layout.image {
                BootImage::Uki(image) => {
                    tree.put_file(preset, PRESET, 0o644);
                    tree.put_file(root.join("etc/kernel/cmdline"), COMMAND_LINE, 0o644);
                    tree.put_file(root.join("boot/vmlinuz-linux"), FIRST_KERNEL, 0o644);
                    put_modules(tree, &root, FIRST_KERNEL, false);
                    tree.put_file(
                        root.join(boot).join(image),
                        unified_image(FIRST_KERNEL, COMMAND_LINE, &[]),
                        0o700,
                    );
                }
                BootImage::Pair { kernel, initramfs } => {
                    tree.put_file(preset, PAIR_PRESET, 0o644);
                    put_modules(tree, &root, FIRST_KERNEL, true);
                    let on_boot = root.join(boot);
                    tree.put_file(on_boot.join(kernel), pair_kernel(FIRST_KERNEL), 0o644);
                    tree.put_file(on_boot.join(initramfs), pair_initramfs(FIRST_KERNEL), 0o600);
                    let menu = limine::render(&limine::Config {
                        timeout: 3,
                        serial: false,
                        entries: vec![limine::Entry {
                            name: "RachiOS".to_owned(),
                            boot: layout.entry(COMMAND_LINE),
                        }],
                    });
                    let spare = layout.fallback_config.as_deref();
                    for config in [Some(layout.loader_config.as_str()), spare] {
                        tree.put_file(on_boot.join(config.expect("two")), menu.clone(), 0o644);
                    }
                }
            }
            tree.put_dir(root.join("run"));
            let mut state = state.borrow_mut();
            state.new_identity(tree, &top.join(ROOT_SUBVOLUME));
            state.flush(tree);
            state.take_snapshot(tree, "single", None, "fresh installation", None);
        });
        let shared = Rc::clone(&state);
        host.handle(Box::new(move |tree, argv, _| {
            shared.borrow_mut().command(tree, argv)
        }));
        Self { host, paths, state }
    }

    /// From now on the commands come from a normal user (or from root
    /// again): snapper then lists no configuration and calls the one that
    /// exists not found, as the real one does.
    pub fn set_normal_user(&self, normal_user: bool) {
        self.state.borrow_mut().normal_user = normal_user;
        self.host
            .set_effective_uid(if normal_user { 1000 } else { 0 });
    }

    /// A second handle to the machine, for its transcript and its files.
    pub fn host(&self) -> FakeHost {
        self.host.clone()
    }

    pub fn paths(&self) -> &SystemPaths {
        &self.paths
    }

    /// The implementation under test on this machine, with a clock that
    /// stands still.
    pub fn btrfs(&self) -> Btrfs<FakeHost> {
        Btrfs::new(self.host.clone(), &self.paths).with_clock(fixed_clock)
    }

    fn live(&self, path: &Path) -> PathBuf {
        let below = path.strip_prefix("/").unwrap_or(path);
        self.paths.root().join(below)
    }

    /// Writes a file of the running system, named as the system names it.
    pub fn write(&self, path: &Path, content: &[u8]) {
        let live = self.live(path);
        self.host
            .tree_mut(|tree| tree.put_file(live, content, 0o644));
    }

    pub fn remove(&self, path: &Path) {
        let live = self.live(path);
        self.host.tree_mut(|tree| tree.remove(&live));
    }

    pub fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.host.file(self.live(path))
    }

    /// The names at the top level of the disk.
    pub fn subvolumes(&self) -> Vec<String> {
        let state = self.state.borrow();
        let names = state.subvolumes(&self.host.tree());
        names.into_iter().map(|(name, _)| name).collect()
    }

    /// The number that stays with a subvolume's content when it is renamed.
    pub fn identity(&self, name: &str) -> Option<u64> {
        let state = self.state.borrow();
        let found = state.subvolumes(&self.host.tree());
        found
            .into_iter()
            .find(|(known, _)| known == name)
            .map(|(_, number)| number)
    }

    /// The record of a rollback inside a subvolume on the disk.
    pub fn rollback_record_of(&self, name: &str) -> Option<RollbackRecord> {
        let below = self.paths.rollback_record();
        let below = below.strip_prefix(self.paths.root()).ok()?;
        let content = self.host.file(self.subvolume(name).join(below))?;
        serde_json::from_slice(&content).ok()
    }

    /// Where a subvolume lies on the disk.
    pub fn subvolume(&self, name: &str) -> PathBuf {
        self.paths.top_level_mount().join(name)
    }

    /// Makes a directory inside a subvolume a subvolume of its own, as
    /// systemd does in the root.
    pub fn nest_subvolume(&self, inside: &Path) {
        let mut state = self.state.borrow_mut();
        self.host.tree_mut(|tree| state.new_identity(tree, inside));
    }

    /// The mount points that are in use now.
    pub fn mounts(&self) -> Vec<PathBuf> {
        let state = self.state.borrow();
        state
            .mounts
            .iter()
            .map(|(target, _)| target.clone())
            .collect()
    }

    /// The image the boot loader starts.
    pub fn image(&self) -> PathBuf {
        self.paths.root().join(IMAGE)
    }

    /// Every file of the boot partition's image directory, by name.
    pub fn images(&self) -> Vec<String> {
        let directory = self.image().parent().expect("in a directory").to_path_buf();
        self.host
            .tree()
            .paths()
            .filter_map(|known| {
                known
                    .strip_prefix(&directory)
                    .ok()?
                    .to_str()
                    .map(str::to_owned)
            })
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// Where the boot partition is mounted.
    pub fn boot_partition(&self) -> PathBuf {
        let state = self.state.borrow();
        self.paths.root().join(state.layout.mount)
    }

    /// Every file of the boot partition, named from its top.
    pub fn boot_files(&self) -> Vec<String> {
        let boot = self.boot_partition();
        let tree = self.host.tree();
        let mut files: Vec<String> = tree
            .paths()
            .filter(|known| tree.file(known).is_some())
            .filter_map(|known| known.strip_prefix(&boot).ok()?.to_str().map(str::to_owned))
            .collect();
        files.sort();
        files
    }

    /// The version of the kernel the boot loader would start now.
    ///
    /// # Errors
    /// With the reason when it would start none.
    pub fn started_kernel(&self) -> Result<String, String> {
        self.state.borrow().started_kernel(&self.host.tree())
    }

    /// The version of the kernel that runs.
    pub fn running_kernel(&self) -> String {
        self.state.borrow().kernel.clone()
    }

    pub fn set_boot_free(&self, bytes: u64) {
        self.state.borrow_mut().boot_free = bytes;
    }

    /// Replaces the kernel of the running root by another version, the way
    /// a package update does, image included.
    pub fn update_kernel(&self, version: &str) {
        let root = self.paths.root().to_path_buf();
        let mut state = self.state.borrow_mut();
        let signed_with = state.firmware_certificate.clone();
        let layout = state.layout.clone();
        self.host.tree_mut(|tree| {
            tree.remove(&root.join("usr/lib/modules"));
            let on_boot = root.join(layout.mount);
            match &layout.image {
                BootImage::Uki(image) => {
                    put_modules(tree, &root, version, false);
                    tree.put_file(root.join("boot/vmlinuz-linux"), version, 0o644);
                    let certificates: Vec<&[u8]> = signed_with.iter().map(Vec::as_slice).collect();
                    tree.put_file(
                        on_boot.join(image),
                        unified_image(version, COMMAND_LINE, &certificates),
                        0o700,
                    );
                }
                BootImage::Pair { kernel, initramfs } => {
                    put_modules(tree, &root, version, true);
                    tree.put_file(on_boot.join(kernel), pair_kernel(version), 0o644);
                    tree.put_file(on_boot.join(initramfs), pair_initramfs(version), 0o600);
                }
            }
        });
        state.signing_hook = true;
    }

    /// Sets the machine up for Secure Boot the way the installer does: the
    /// keys in the root, the image signed, the firmware holding the key and
    /// refusing anything else.
    pub fn set_up_secure_boot(&self, certificate_pem: &str) {
        let root = self.paths.root().to_path_buf();
        let certificate = signature::certificate_bytes(certificate_pem.as_bytes())
            .expect("the test gives a certificate");
        self.host.tree_mut(|tree| {
            tree.put_file(root.join(SIGNING_CERTIFICATE), certificate_pem, 0o644);
            let image = tree.file(&root.join(IMAGE)).expect("installed").to_vec();
            let body = signature::payload(&image).expect("built here").to_vec();
            tree.put_file(
                root.join(IMAGE),
                signature::program(&body, &[&certificate]),
                0o700,
            );
        });
        self.state.borrow_mut().firmware_certificate = Some(certificate);
    }

    /// Whether building an image signs it, as the signing tool's hook does.
    pub fn set_signing_hook(&self, present: bool) {
        self.state.borrow_mut().signing_hook = present;
    }

    /// Whether the signing tool signs when asked; when not, it says nothing
    /// and leaves the file as it was.
    pub fn set_signing_works(&self, works: bool) {
        self.state.borrow_mut().signing_works = works;
    }

    /// Whether the image carries a signature the firmware of this machine
    /// accepts; `true` on a machine without Secure Boot.
    pub fn firmware_accepts(&self, image: &Path) -> bool {
        let state = self.state.borrow();
        match (&state.firmware_certificate, self.host.file(image)) {
            (None, Some(_)) => true,
            (Some(certificate), Some(content)) => signature::signed_with(&content, certificate),
            (_, None) => false,
        }
    }

    /// Restarts the machine from its disk, as after a power cut: mounts and
    /// volatile files are gone, the subvolume `@` becomes the running root.
    ///
    /// # Errors
    /// With the reason when the machine would not come up.
    pub fn reboot(&self) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        let (root, top) = (state.root.clone(), state.top.clone());
        let boot = state.layout.mount;
        self.host.tree_mut(|tree| state.flush(tree));
        let tree = self.host.tree();
        let next_root = top.join(ROOT_SUBVOLUME);
        let identity = text(&tree, &next_root.join(IDENTITY))
            .and_then(|number| number.parse::<u64>().ok())
            .ok_or("there is no subvolume @: the root cannot be mounted")?;
        let version = state.started_kernel(&tree)?;
        if !tree.exists(&next_root.join("usr/lib/modules").join(&version)) {
            return Err(format!(
                "emergency mode: the root has no modules of the kernel {version}"
            ));
        }
        state.boots += 1;
        self.host.set_boot_id(&format!("boot-{:04}", state.boots));
        self.host.tree_mut(|tree| {
            let stale: Vec<PathBuf> = tree
                .paths()
                .filter(|known| {
                    known.strip_prefix(&root).is_ok_and(|below| {
                        !below.as_os_str().is_empty()
                            && !known.starts_with(&top)
                            && !top.starts_with(known)
                            && !below.starts_with(".snapshots")
                            && !below.starts_with(boot)
                    })
                })
                .map(Path::to_path_buf)
                .collect();
            for known in stale {
                tree.remove(&known);
            }
            copy_tree(tree, &next_root, &root, &is_identity);
            tree.put_dir(root.join("run"));
        });
        state.running = identity;
        state.kernel = version;
        state.mounts.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rachi_host::Host;

    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/snapper/", $name))
        };
    }

    fn ask(machine: &Machine, argv: &[&str]) -> Output {
        machine.host().run(argv, None).unwrap()
    }

    #[test]
    fn a_fresh_machine_lists_what_the_real_snapper_listed() {
        let machine = Machine::installed();
        let listed = ask(
            &machine,
            &[
                "snapper",
                "--no-dbus",
                "--utc",
                "--jsonout",
                "-c",
                "root",
                "list",
            ],
        );
        assert_eq!(listed.stdout_text(), fixture!("list-before-json.stdout"));
        let configs = ask(
            &machine,
            &["snapper", "--no-dbus", "--jsonout", "list-configs"],
        );
        assert_eq!(configs.stdout_text(), fixture!("list-configs-json.stdout"));
    }

    #[test]
    fn refusals_are_the_real_ones() {
        let machine = Machine::installed();
        let cases: [(&[&str], i32, &str); 6] = [
            (
                &["-c", "root", "delete", "999"],
                1,
                fixture!("err-unknown-number-delete.stderr"),
            ),
            (
                &["-c", "root", "delete", "abc"],
                1,
                fixture!("err-bad-number.stderr"),
            ),
            (
                &["--jsonout", "-c", "nosuch", "list"],
                1,
                fixture!("err-unknown-config-list.stderr"),
            ),
            (
                &["-c", "root", "status", "1..1"],
                1,
                "Identical snapshots.\n",
            ),
            (
                &[
                    "-c",
                    "root",
                    "create",
                    "--type",
                    "post",
                    "--pre-number",
                    "999",
                    "--print-number",
                ],
                1,
                fixture!("err-unknown-number-delete.stderr"),
            ),
            (
                &["-c", "root", "delete", "0"],
                0,
                "Cannot delete snapshot 0 since it is the current system.\n",
            ),
        ];
        for (words, status, stderr) in cases {
            let mut argv = vec!["snapper", "--no-dbus"];
            argv.extend(words);
            let output = ask(&machine, &argv);
            assert_eq!(output.status, status, "{argv:?}");
            assert_eq!(String::from_utf8_lossy(&output.stderr), stderr, "{argv:?}");
            assert!(output.stdout.is_empty(), "{argv:?}");
        }
        assert_eq!(fixture!("status-same.stderr"), "Identical snapshots.\n");
    }

    #[test]
    fn status_prints_flags_and_paths_as_the_real_one() {
        let machine = Machine::installed();
        machine.write(Path::new("/etc/t2-modified"), b"state A");
        machine.write(Path::new("/etc/t2-deleted"), b"gone later");
        let create = [
            "snapper",
            "--no-dbus",
            "-c",
            "root",
            "create",
            "--print-number",
        ];
        assert_eq!(ask(&machine, &create).stdout_text(), "2\n");
        machine.write(Path::new("/etc/t2-created"), b"new");
        machine.write(Path::new("/etc/t2-dir/inner"), b"new");
        machine.write(Path::new("/etc/t2-modified"), b"state B");
        machine.remove(Path::new("/etc/t2-deleted"));
        assert_eq!(ask(&machine, &create).stdout_text(), "3\n");
        let status = ask(
            &machine,
            &["snapper", "--no-dbus", "-c", "root", "status", "2..3"],
        );
        let real: String = fixture!("status-pre-post.stdout")
            .lines()
            .filter(|line| line.contains("/etc/"))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_eq!(status.stdout_text(), real);
    }

    #[test]
    fn userdata_with_an_empty_value_is_dropped_in_silence() {
        let machine = Machine::installed();
        let create = [
            "snapper",
            "--no-dbus",
            "-c",
            "root",
            "create",
            "--print-number",
            "--userdata",
            "key=value with space,empty=",
        ];
        assert_eq!(ask(&machine, &create).stdout_text(), "2\n");
        let listed = ask(&machine, &["snapper", "--jsonout", "-c", "root", "list"]).stdout_text();
        assert!(listed.contains("\"key\": \"value with space\""), "{listed}");
        assert!(!listed.contains("empty"), "{listed}");
    }

    #[test]
    fn a_restart_runs_what_the_name_of_the_root_holds() {
        let machine = Machine::installed();
        machine.write(Path::new("/etc/marker"), b"written while running");
        machine.reboot().unwrap();
        assert_eq!(
            machine.read(Path::new("/etc/marker")).as_deref(),
            Some(&b"written while running"[..])
        );
        assert_eq!(machine.subvolumes(), ["@"]);
        let host = machine.host();
        host.tree_mut(|tree| tree.remove(&machine.subvolume("@")));
        assert!(machine.reboot().unwrap_err().contains("no subvolume @"));
    }
}
