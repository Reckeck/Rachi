//! Rolling the root back: a writable copy of the snapshot is prepared under
//! a side name with a kernel of its own beside the one the boot loader
//! starts, then one exchange of two names makes it the root and the boot
//! loader is switched over ([`BootSwitch`]). What lies on the disk tells how far a rollback
//! got, so an interrupted one is completed or discarded without a journal.

use std::path::{Path, PathBuf};

use rachi_agent::{AgentError, ids};
use rachi_boot::{BootImage, BootLayout, BootScheme};
use rachi_caps::boot as boot_caps;
use rachi_host::{Host, Output};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::boot::{
    BootSwitch, Build, PairSwitch, SwitchState, UkiSwitch, image_kernel_version, kernel_version,
    pair_room,
};
use super::snapper::number_of;
use super::{Btrfs, NEXT_SUBVOLUME, ROOT_SUBVOLUME, internal, signature};
use crate::lineage::{self, History, Step};
use crate::types::{
    ConfigId, Descent, Result, RollbackOutcome, Settled, Snapshot, SnapshotFs, SnapshotId,
    Timestamp,
};

/// The error ids of the rollback, for the catalogue of the binary.
pub mod errors {
    use rachi_agent::{DetailField, ErrorSpec, ExitCode};

    pub const ROLLBACK_REFUSED: ErrorSpec = ErrorSpec {
        id: "rollback.refused",
        code: ExitCode::Failure,
        summary: "The root cannot be rolled back to this snapshot now; nothing was changed",
        details: &[DetailField::required(
            "reason",
            "snapshot_boot, reboot_pending, kernel_unreadable, modules_missing, image_unknown, loader_config, boot_space, secure_boot or measurement_keys",
        )],
    };

    pub const ROLLBACK_INTERRUPTED: ErrorSpec = ErrorSpec {
        id: "rollback.interrupted",
        code: ExitCode::Failure,
        summary: "A rollback of the root stopped half-way; the next changing command completes or discards it",
        details: &[],
    };

    pub const ALL: &[ErrorSpec] = &[ROLLBACK_REFUSED, ROLLBACK_INTERRUPTED];
}

const RECORD_SCHEMA: u32 = 1;
/// Between the name of the kernel image and the id of the rollback, in the
/// name of the image a rollback builds beside it.
const SIDE_IMAGE_INFIX: &str = ".rollback-";
const BACKUP_PREFIX: &str = "@backup-";
const CHROOT_DIRECTORY: &str = "next-root";
const PRESET: &str = "etc/mkinitcpio.d/linux.preset";
const SIGNING_CERTIFICATE: &str = "var/lib/sbctl/keys/db/db.pem";
const MEASUREMENT_KEY: &str = "etc/systemd/tpm2-pcr-public-key.pem";
const SECURE_BOOT_VARIABLE: &str =
    "sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const VARIABLE_ATTRIBUTE_BYTES: usize = 4;
const MODULES: &str = "usr/lib/modules";
const KERNEL_IN_MODULES: &str = "vmlinuz";
const PACKAGE_IN_MODULES: &str = "pkgbase";
/// The kernel package the preset `linux.preset` belongs to.
const KERNEL_PACKAGE: &str = "linux";
const MOUNT: [&str; 2] = ["mount", "--make-private"];

/// What a rollback of the root did. It lies in the root that was rolled back
/// to; while that root still has the side name, it is the mark that the copy
/// is this tool's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RollbackRecord {
    pub schema: u32,
    /// The id of this rollback.
    pub id: String,
    pub snapshot: SnapshotId,
    /// The id in the record of the root that was replaced, if it had one.
    pub previous: Option<String>,
    /// The name the replaced root has at the top level of the file system.
    pub backup: String,
    /// The kernel image the boot loader starts, as the root names it; the
    /// kernel alone where the initramfs is a file of its own.
    pub image: String,
    /// How the machine starts, which tells how the boot loader is switched
    /// over. Absent in the record of a machine that starts a unified kernel
    /// image, as every record was before there was a second way.
    #[serde(default, skip_serializing_if = "BootScheme::is_uefi")]
    pub scheme: BootScheme,
    pub created: Timestamp,
    /// A directory of kernel modules, relative to the root, that was copied
    /// from the replaced root so that its kernel image can still start this
    /// root; removed once another kernel runs.
    pub modules_copy: Option<String>,
    /// The number of the newest snapshot of the root there was when this
    /// rollback was made: what came after the snapshot it went back to and
    /// up to this one, the rollback took out of the root. Absent in a
    /// record written before the field existed.
    #[serde(default)]
    pub after: Option<u64>,
    /// Every rollback before this one, oldest first, carried over from the
    /// record of the root that was replaced. `null` or absent when they
    /// are not all known: that record could not be read or did not have
    /// them.
    #[serde(default)]
    pub earlier: Option<Vec<EarlierRollback>>,
}

/// One rollback of the past, as a later record keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EarlierRollback {
    pub snapshot: SnapshotId,
    /// As `after` of a record.
    pub after: u64,
}

impl RollbackRecord {
    /// The rollbacks up to and including this one, oldest first, as the
    /// record of the next rollback keeps them; `None` when this record
    /// does not know them all.
    fn chain(&self) -> Option<Vec<EarlierRollback>> {
        let mut chain = self.earlier.clone()?;
        chain.push(EarlierRollback {
            snapshot: self.snapshot.clone(),
            after: self.after?,
        });
        Some(chain)
    }

    /// The record, when it is one this version wrote. The id goes into
    /// the names of files on the boot partition, so a record whose id is
    /// not the hexadecimal number this tool writes is not read at all.
    fn parse(content: &[u8]) -> Option<Self> {
        let hexadecimal =
            |id: &str| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        serde_json::from_slice::<Self>(content)
            .ok()
            .filter(|record| record.schema == RECORD_SCHEMA && hexadecimal(&record.id))
    }

    fn side_image(&self) -> String {
        format!("{}{SIDE_IMAGE_INFIX}{}", self.image, self.id)
    }
}

/// What a subvolume says of the rollback that made it. A record that is
/// there but cannot be read (damaged, or written by a newer version of this
/// tool) is not the same as none: nothing may be concluded from it.
#[derive(Debug, PartialEq, Eq)]
enum Mark {
    Absent,
    Known(Box<RollbackRecord>),
    Unreadable,
}

impl Mark {
    fn of(content: Option<&[u8]>) -> Self {
        match content {
            None => Self::Absent,
            Some(content) => RollbackRecord::parse(content)
                .map_or(Self::Unreadable, |record| Self::Known(Box::new(record))),
        }
    }

    fn known(self) -> Option<RollbackRecord> {
        match self {
            Self::Known(record) => Some(*record),
            Self::Absent | Self::Unreadable => None,
        }
    }

    /// The id of the record, when it is certain what the id is: `None`
    /// inside means the subvolume certainly has no record.
    fn certain_id(&self) -> Option<Option<&str>> {
        match self {
            Self::Absent => Some(None),
            Self::Known(record) => Some(Some(&record.id)),
            Self::Unreadable => None,
        }
    }
}

/// The numbers btrfs gave the subvolumes at the top level. They only grow
/// and stay with the content through every rename: of two subvolumes the
/// one with the greater number was made later.
struct TopLevel(Vec<(String, u64)>);

impl TopLevel {
    fn parse(listed: &str) -> Self {
        let found = listed.lines().filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                ["ID", number, "gen", _, "top", "level", "5", "path", name] => {
                    Some((name.to_owned(), number.parse().ok()?))
                }
                _ => None,
            }
        });
        Self(found.collect())
    }

    fn number(&self, name: &str) -> Option<u64> {
        let found = self.0.iter().find(|(known, _)| known == name);
        found.map(|(_, number)| *number)
    }

    fn has(&self, name: &str) -> bool {
        self.number(name).is_some()
    }

    /// Whether `later` was certainly made after `earlier`.
    fn made_after(&self, later: &str, earlier: &str) -> bool {
        match (self.number(later), self.number(earlier)) {
            (Some(later), Some(earlier)) => later > earlier,
            _ => false,
        }
    }
}

pub(super) fn refused(reason: &str, message: impl Into<String>) -> AgentError {
    AgentError::new(errors::ROLLBACK_REFUSED, message).detail("reason", reason)
}

fn compact(time: Timestamp) -> String {
    let (year, month, day, hour, minute, second) = time.civil();
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

fn preset_value(preset: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(preset);
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value.trim().trim_matches(['"', '\'']);
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// The directory of one kernel's modules a record may name: directly under
/// the modules directory, nothing else.
fn modules_version(recorded: &str) -> Option<&str> {
    let version = recorded.strip_prefix(MODULES)?.strip_prefix('/')?;
    let plain = !version.is_empty()
        && version != "."
        && version != ".."
        && !version.contains('/')
        && !version.contains('\0');
    plain.then_some(version)
}

struct RunningRoot {
    device: String,
    subvolume: String,
    file_system: String,
}

/// Everything a rollback decides before it changes anything.
struct Plan {
    snapshot: SnapshotId,
    source: PathBuf,
    device: String,
    running: String,
    scheme: BootScheme,
    image_inside: String,
    /// What the image builder is told to build for.
    build_kernel: String,
    boot_mount: PathBuf,
    boot_inside: String,
    /// The modules, relative to a root, of the kernel that lies on the boot
    /// partition now, when the snapshot has none of its own for it.
    bridge_modules: Option<String>,
    certificate: Option<Vec<u8>>,
    previous: Option<String>,
    newest_snapshot: u64,
    earlier: Option<Vec<EarlierRollback>>,
    now: Timestamp,
}

#[derive(Default)]
struct Progress {
    copy_made: bool,
    /// The record of the rollback, from the moment its boot side is begun.
    record: Option<RollbackRecord>,
    exchanged: bool,
}

impl<H: Host> Btrfs<H> {
    fn run(&self, argv: &[&str]) -> Result<Output> {
        let output = self.host.borrow_mut().run(argv, None).map_err(internal)?;
        output.checked(argv).map_err(internal)
    }

    fn ask_host(&self, argv: &[&str]) -> Result<String> {
        let output = self.host.borrow_mut().query(argv).map_err(internal)?;
        Ok(output.checked(argv).map_err(internal)?.stdout_text())
    }

    fn read(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        self.host.borrow_mut().read(path).map_err(internal)
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        self.host.borrow_mut().exists(path).map_err(internal)
    }

    fn sync(&self, path: &Path) -> Result<()> {
        self.host.borrow_mut().sync(path).map_err(internal)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.host.borrow_mut().rename(from, to).map_err(internal)
    }

    fn ensure_directory(&self, path: &Path) -> Result<()> {
        if self.exists(path)? {
            return Ok(());
        }
        self.host.borrow_mut().create_dir(path).map_err(internal)
    }

    fn require_root(&self, action: &str) -> Result<()> {
        if self.host.borrow().effective_uid() == 0 {
            return Ok(());
        }
        Err(
            AgentError::new(ids::AUTH_REQUIRED, format!("{action} needs root"))
                .detail("action", action),
        )
    }

    fn in_root(&self, inside: &str) -> PathBuf {
        self.paths.root().join(inside.trim_start_matches('/'))
    }

    fn below_root(&self, path: &Path) -> PathBuf {
        path.strip_prefix(self.paths.root())
            .unwrap_or(path)
            .to_path_buf()
    }

    fn top(&self) -> PathBuf {
        self.paths.top_level_mount()
    }

    fn chroot(&self) -> PathBuf {
        self.paths.runtime_dir().join(CHROOT_DIRECTORY)
    }

    fn record_in(&self, subvolume: &Path) -> PathBuf {
        subvolume.join(self.below_root(&self.paths.rollback_record()))
    }

    fn mark_of(&self, subvolume: &Path) -> Result<Mark> {
        let content = self.read(&self.record_in(subvolume))?;
        Ok(Mark::of(content.as_deref()))
    }

    /// The record of the rollback that made the running root, if one did
    /// and its record can be read.
    pub fn last_rollback(&self) -> Result<Option<RollbackRecord>> {
        Ok(self.mark_of(self.paths.root())?.known())
    }

    fn write_record(&self, subvolume: &Path, record: &RollbackRecord) -> Result<()> {
        let content = serde_json::to_vec(record).map_err(AgentError::internal)?;
        let path = self.record_in(subvolume);
        let mut host = self.host.borrow_mut();
        host.write_atomic(&path, &content, 0o600).map_err(internal)
    }

    fn running_root(&self) -> Result<RunningRoot> {
        let root = self.paths.root().to_string_lossy().into_owned();
        let argv = ["findmnt", "-n", "-v", "-o", "SOURCE,FSROOT,FSTYPE", &root];
        let printed = self.ask_host(&argv)?;
        match printed.split_whitespace().collect::<Vec<_>>()[..] {
            [device, subvolume, file_system] => Ok(RunningRoot {
                device: device.to_owned(),
                subvolume: subvolume.trim_start_matches('/').to_owned(),
                file_system: file_system.to_owned(),
            }),
            _ => Err(AgentError::internal(format!(
                "findmnt printed a root that cannot be read: `{}`",
                printed.trim()
            ))),
        }
    }

    /// Asks for the restart. The flag carries the record of the rollback
    /// that waits for it, when one is known: that record lies in the new
    /// root, which nothing can read while the replaced root still runs.
    fn flag_reboot(&self, waiting: Option<&RollbackRecord>) -> Result<()> {
        let content = match waiting {
            Some(record) => serde_json::to_vec(record).map_err(AgentError::internal)?,
            None => Vec::new(),
        };
        let flag = self.paths.reboot_flag();
        let mut host = self.host.borrow_mut();
        host.write_atomic(&flag, &content, 0o644).map_err(internal)
    }

    /// The step a record stands for. A record written before `after`
    /// existed is placed by its time: nothing takes a snapshot for a
    /// transaction between the moment a rollback is planned and the
    /// restart, so a snapshot of the same second came before it.
    fn step_of(record: &RollbackRecord, listed: &[Snapshot]) -> Option<Step> {
        let to = number_of(&record.snapshot)?;
        let by_time = || {
            let before = listed
                .iter()
                .filter(|snapshot| snapshot.created <= record.created);
            let newest = before.filter_map(|snapshot| number_of(&snapshot.id)).max();
            newest.map_or(to, |newest| newest.max(to))
        };
        Some(Step {
            to,
            after: record.after.unwrap_or_else(by_time),
        })
    }

    fn history(&self, listed: &[Snapshot]) -> Result<History> {
        let mark = match self.read(&self.paths.reboot_flag())? {
            Some(waiting) => Mark::of(Some(&waiting)),
            None => self.mark_of(self.paths.root())?,
        };
        let record = match mark {
            Mark::Absent => return Ok(History::Whole(Vec::new())),
            Mark::Unreadable => return Ok(History::Unknown),
            Mark::Known(record) => record,
        };
        let Some(last) = Self::step_of(&record, listed) else {
            return Ok(History::Unknown);
        };
        let earlier = match (&record.after, &record.previous) {
            (None, None) => Some(Vec::new()),
            (None, Some(_)) => None,
            (Some(_), _) => record.earlier.clone(),
        };
        let earlier_steps = earlier.and_then(|rollbacks| {
            let steps = rollbacks.iter().map(|rollback| {
                Some(Step {
                    to: number_of(&rollback.snapshot)?,
                    after: rollback.after,
                })
            });
            steps.collect::<Option<Vec<Step>>>()
        });
        Ok(match earlier_steps {
            Some(mut steps) => {
                steps.push(last);
                History::Whole(steps)
            }
            None => History::Since(vec![last]),
        })
    }

    pub(super) fn descent_of(&self, config: &ConfigId) -> Result<Descent> {
        let listed = self.list(config)?;
        let history = if config == &ConfigId::root() {
            self.history(&listed)?
        } else {
            History::Whole(Vec::new())
        };
        let numbers: Vec<u64> = listed
            .iter()
            .filter_map(|snapshot| number_of(&snapshot.id))
            .collect();
        let answers = lineage::descent(&numbers, &history);
        let answer_of = |id: &SnapshotId| answers.get(&number_of(id)?).copied().flatten();
        Ok(Descent::new(
            listed
                .iter()
                .map(|snapshot| (snapshot.id.clone(), answer_of(&snapshot.id)))
                .collect(),
        ))
    }

    fn mount_top(&self, device: &str) -> Result<()> {
        let top = self.top();
        self.ensure_directory(&top)?;
        let top = top.to_string_lossy();
        self.run(&[MOUNT[0], MOUNT[1], "-o", "subvolid=5", device, &top])?;
        Ok(())
    }

    /// Unmounts whatever is mounted at or below the two mount points of a
    /// rollback, the deepest first.
    fn unmount_leftovers(&self) -> Result<()> {
        let printed = self.ask_host(&["findmnt", "-rn", "-o", "TARGET"])?;
        let (top, chroot) = (self.top(), self.chroot());
        let mut ours: Vec<&str> = printed
            .lines()
            .filter(|target| {
                let target = Path::new(target);
                target.starts_with(&top) || target.starts_with(&chroot)
            })
            .collect();
        ours.sort_by_key(|target| std::cmp::Reverse(target.len()));
        for target in ours {
            self.run(&["umount", target])?;
        }
        Ok(())
    }

    fn top_level(&self) -> Result<TopLevel> {
        let root = self.paths.root().to_string_lossy().into_owned();
        let printed = self.ask_host(&["btrfs", "subvolume", "list", &root])?;
        Ok(TopLevel::parse(&printed))
    }

    fn plan(&self, id: &SnapshotId, running: RunningRoot) -> Result<Plan> {
        let source = self.mount_ro(id)?.path().to_path_buf();
        let unknown_image = |what: &str| refused("image_unknown", what.to_owned());
        let elsewhere = || {
            unknown_image(
                "the snapshot builds its kernel image elsewhere than the running system; \
                 the boot loader would not start it",
            )
        };
        let preset = self.read(&self.in_root(PRESET))?.unwrap_or_default();
        let kept_preset = self.read(&source.join(PRESET))?.unwrap_or_default();
        let layout =
            BootLayout::from_preset(&String::from_utf8_lossy(&preset)).ok_or_else(|| {
                unknown_image("the kernel preset of the running system names no kernel image")
            })?;
        let (started, build_kernel) = match layout.image_in_system() {
            BootImage::Uki(_) => {
                let image = preset_value(&preset, "default_uki").ok_or_else(elsewhere)?;
                let kernel = preset_value(&kept_preset, "ALL_kver");
                let same = preset_value(&kept_preset, "default_uki").as_ref() == Some(&image);
                let (Some(kernel), true) = (kernel, same) else {
                    return Err(elsewhere());
                };
                (vec![image], kernel)
            }
            BootImage::Pair { kernel, initramfs } => {
                let built = |preset: &[u8]| preset_value(preset, "default_image");
                if built(&preset).as_ref() != Some(&initramfs) {
                    return Err(unknown_image(
                        "the kernel preset of the running system builds its initramfs \
                         elsewhere than the boot loader is told to look",
                    ));
                }
                if built(&kept_preset).as_ref() != Some(&initramfs) {
                    return Err(elsewhere());
                }
                (vec![kernel, initramfs], self.kernel_of(&source)?)
            }
        };
        let mut present = Vec::new();
        for file in &started {
            present.push(self.read(&self.in_root(file))?.ok_or_else(|| {
                unknown_image("the kernel image the running system was started from is not there")
            })?);
        }

        let bridge_modules = self.bridge_modules(&source, &started[0], &present)?;

        let image = self.in_root(&started[0]);
        let image_text = image.to_string_lossy().into_owned();
        let printed = self.ask_host(&["findmnt", "-n", "-o", "TARGET", "--target", &image_text])?;
        let boot_mount = PathBuf::from(printed.trim());
        let on_boot = |file: &String| self.in_root(file).starts_with(&boot_mount);
        if !started.iter().all(on_boot) || boot_mount == self.paths.root() {
            return Err(unknown_image(
                "the kernel image does not lie on a boot partition of its own",
            ));
        }
        let (needed, what) = match present.as_slice() {
            [_, initramfs] => {
                if let Some(why) = PairSwitch::config_refusal(&self.host, self.paths.root()) {
                    return Err(refused(
                        "loader_config",
                        format!(
                            "the configuration of the boot loader is not the one this system \
                             writes ({why}); it could not be pointed at the kernel of the snapshot"
                        ),
                    ));
                }
                let new_kernel = source.join(MODULES).join(&build_kernel);
                let new_kernel = self.read(&new_kernel.join(KERNEL_IN_MODULES))?;
                let config = self.read(&boot_mount.join(&layout.loader_config))?;
                let size = |content: Option<Vec<u8>>| content.map_or(0, |content| content.len());
                let room = pair_room(
                    size(new_kernel) as u64,
                    initramfs.len() as u64,
                    size(config) as u64,
                );
                (room, "a second kernel and initramfs need")
            }
            _ => (
                present[0].len() as u64 / 4 * 5,
                "a second kernel image needs",
            ),
        };
        let boot_text = boot_mount.to_string_lossy().into_owned();
        let printed = self.ask_host(&["df", "-B1", "--output=avail", &boot_text])?;
        let free: u64 = printed
            .lines()
            .last()
            .and_then(|line| line.trim().parse().ok())
            .ok_or_else(|| AgentError::internal("df printed no free space"))?;
        if free < needed {
            return Err(refused(
                "boot_space",
                format!("the boot partition has {free} bytes free; {what} {needed}"),
            ));
        }

        let caps = layout.caps();
        let certificate = if caps.has(boot_caps::SECUREBOOT) {
            self.signing_certificate(&source, &present[0])?
        } else {
            None
        };
        let measured = match caps.has(boot_caps::TPM) {
            true => self.read(&self.in_root(MEASUREMENT_KEY))?,
            false => None,
        };
        if measured.is_some() && self.read(&source.join(MEASUREMENT_KEY))? != measured {
            return Err(refused(
                "measurement_keys",
                "the snapshot holds other keys for the signed measurements of the kernel image \
                 than this machine uses; a disk key bound to them would stop unlocking",
            ));
        }
        let replaced = self.mark_of(self.paths.root())?;
        let earlier = match &replaced {
            Mark::Absent => Some(Vec::new()),
            Mark::Known(record) => record.chain(),
            Mark::Unreadable => None,
        };
        let previous = replaced.known().map(|record| record.id);
        let listed = self.list(&ConfigId::root())?;
        let newest_snapshot = listed
            .iter()
            .filter_map(|snapshot| number_of(&snapshot.id))
            .max()
            .unwrap_or(0);
        Ok(Plan {
            snapshot: id.clone(),
            source,
            device: running.device,
            running: running.subvolume,
            boot_inside: format!("/{}", self.below_root(&boot_mount).display()),
            scheme: layout.scheme,
            image_inside: started[0].clone(),
            build_kernel,
            boot_mount,
            bridge_modules,
            certificate,
            previous,
            newest_snapshot,
            earlier,
            now: (self.clock)(),
        })
    }

    /// The certificate the new image must be signed with; `None` on a
    /// machine that is not set up for Secure Boot. The snapshot must hold
    /// the same key: it signs every image the new root builds later.
    fn signing_certificate(&self, source: &Path, current_image: &[u8]) -> Result<Option<Vec<u8>>> {
        let own = self.read(&self.in_root(SIGNING_CERTIFICATE))?;
        let own = own.as_deref().and_then(signature::certificate_bytes);
        let variable = self.read(&self.in_root(SECURE_BOOT_VARIABLE))?;
        let enforced =
            variable.is_some_and(|value| value.get(VARIABLE_ATTRIBUTE_BYTES).copied() == Some(1));
        let Some(own) = own else {
            if enforced || signature::is_signed(current_image) {
                return Err(refused(
                    "secure_boot",
                    "the machine starts signed kernel images but has no signing keys in \
                     /var/lib/sbctl/keys: a new image could not be signed",
                ));
            }
            return Ok(None);
        };
        let kept = self.read(&source.join(SIGNING_CERTIFICATE))?;
        if kept
            .as_deref()
            .and_then(signature::certificate_bytes)
            .as_ref()
            != Some(&own)
        {
            return Err(refused(
                "secure_boot",
                "the snapshot does not hold this machine's Secure Boot signing keys: the images \
                 it builds would not be signed with a key the firmware accepts",
            ));
        }
        Ok(Some(own))
    }

    fn new_record(&self, plan: &Plan, modules_copy: Option<String>) -> Result<RollbackRecord> {
        let mut seconds = plan.now.unix();
        loop {
            let id = format!("{seconds:x}");
            let backup = format!("{BACKUP_PREFIX}{}-{id}", compact(plan.now));
            if plan.previous.as_ref() != Some(&id) && !self.exists(&self.top().join(&backup))? {
                return Ok(RollbackRecord {
                    schema: RECORD_SCHEMA,
                    id,
                    snapshot: plan.snapshot.clone(),
                    previous: plan.previous.clone(),
                    backup,
                    image: plan.image_inside.clone(),
                    scheme: plan.scheme,
                    created: plan.now,
                    modules_copy,
                    after: Some(plan.newest_snapshot),
                    earlier: plan.earlier.clone(),
                });
            }
            seconds += 1;
        }
    }

    /// The boot side of the rollback a record stands for. `certificate` is
    /// what a new unified image must be signed with, where one is built.
    fn switch_of(
        &self,
        record: &RollbackRecord,
        certificate: Option<Vec<u8>>,
    ) -> Box<dyn BootSwitch + '_> {
        let root = self.paths.root();
        match record.scheme {
            BootScheme::Uefi => {
                let switch = UkiSwitch::new(&self.host, root, &record.image, &record.side_image());
                Box::new(switch.signed_with(certificate))
            }
            BootScheme::Bios => Box::new(PairSwitch::new(&self.host, root, &record.id)),
        }
    }

    /// The modules that must be carried into the copy of the snapshot. A
    /// power cut between the exchange of the roots and the switch of the
    /// boot loader starts the new root with the kernel that lies on the
    /// boot partition now, whichever kernel runs: after an update of the
    /// kernel package that no restart followed they are not the same. Its
    /// release is read from the file itself (`present` is the unified
    /// image, or the kernel and the initramfs). `None` when the snapshot
    /// holds the modules of that kernel itself; otherwise they come from
    /// the root that is being left, and without them the rollback is
    /// refused.
    fn bridge_modules(
        &self,
        source: &Path,
        started: &str,
        present: &[Vec<u8>],
    ) -> Result<Option<String>> {
        let version = match present {
            [kernel, _] => kernel_version(kernel),
            [image] => image_kernel_version(image),
            _ => None,
        };
        let modules = version.map(|version| format!("{MODULES}/{version}"));
        let Some(modules) = modules.filter(|modules| modules_version(modules).is_some()) else {
            return Err(refused(
                "kernel_unreadable",
                format!(
                    "the version of the kernel in {started} cannot be read: it is not known \
                     which modules the snapshot would need if it were started with that kernel"
                ),
            ));
        };
        if self.exists(&source.join(&modules))? {
            return Ok(None);
        }
        if self.exists(&self.in_root(&modules))? {
            return Ok(Some(modules));
        }
        Err(refused(
            "modules_missing",
            format!(
                "neither the snapshot nor the running system holds /{modules}, the modules of \
                 the kernel in {started}: started with that kernel after an interruption, the \
                 snapshot could not load a module; reinstall the kernel package or restore the \
                 directory, then roll back"
            ),
        ))
    }

    /// The version of the kernel a snapshot would be started with where
    /// the kernel is a file of its own: the one directory of modules that
    /// holds a kernel of the package the preset is for. A directory the
    /// snapshot itself got from the root it replaced, to bridge one start,
    /// is not its kernel.
    fn kernel_of(&self, source: &Path) -> Result<String> {
        let directory = source.join(MODULES);
        let listed = self.host.borrow_mut().list(&directory).map_err(internal)?;
        let carried = self.mark_of(source)?.known();
        let carried = carried.and_then(|record| record.modules_copy);
        let carried = carried.as_deref().and_then(modules_version);
        let mut found = Vec::new();
        for version in listed.unwrap_or_default() {
            let package = self.read(&directory.join(&version).join(PACKAGE_IN_MODULES))?;
            let ours =
                package.is_some_and(|name| String::from_utf8_lossy(&name).trim() == KERNEL_PACKAGE);
            let whole = self.exists(&directory.join(&version).join(KERNEL_IN_MODULES))?;
            if ours && whole && carried != Some(version.as_str()) {
                found.push(version);
            }
        }
        match found.len() {
            1 => Ok(found.remove(0)),
            count => Err(refused(
                "image_unknown",
                format!(
                    "the snapshot holds {count} kernels of the package {KERNEL_PACKAGE} under \
                     /{MODULES}; exactly one can be started"
                ),
            )),
        }
    }

    fn carry_out(&self, plan: &Plan, progress: &mut Progress) -> Result<()> {
        let top = self.top();
        let (current, next) = (top.join(ROOT_SUBVOLUME), top.join(NEXT_SUBVOLUME));
        self.mount_top(&plan.device)?;
        if self.exists(&next)? {
            return Err(AgentError::internal(format!(
                "{} is in the way",
                next.display()
            )));
        }
        let (source_text, next_text) = (
            plan.source.to_string_lossy().into_owned(),
            next.to_string_lossy().into_owned(),
        );
        self.run(&["btrfs", "subvolume", "snapshot", &source_text, &next_text])?;
        progress.copy_made = true;

        let carried = match &plan.bridge_modules {
            Some(modules) if !self.exists(&next.join(modules))? => Some(modules.clone()),
            _ => None,
        };
        let record = self.new_record(plan, carried.clone())?;
        self.write_record(&next, &record)?;
        let open_transaction = next.join(self.below_root(&self.paths.tx_state_file()));
        if self.exists(&open_transaction)? {
            let mut host = self.host.borrow_mut();
            host.remove(&open_transaction).map_err(internal)?;
        }

        progress.record = Some(record.clone());
        let switch = self.switch_of(&record, plan.certificate.clone());
        switch.prepare(&Build {
            copy: next.clone(),
            chroot: self.chroot(),
            boot_mount: plan.boot_mount.clone(),
            boot_inside: plan.boot_inside.clone(),
            kernel: plan.build_kernel.clone(),
        })?;
        if let Some(modules) = &carried {
            let (from, to) = (top.join(&plan.running).join(modules), next.join(modules));
            let (from, to) = (
                from.to_string_lossy().into_owned(),
                to.to_string_lossy().into_owned(),
            );
            self.run(&["cp", "-a", "--reflink=always", &from, &to])?;
        }
        self.sync(&next)?;

        self.host
            .borrow_mut()
            .exchange(&current, &next)
            .map_err(internal)?;
        progress.exchanged = true;
        self.sync(&current)?;
        self.complete(&record)?;
        let top_text = top.to_string_lossy().into_owned();
        self.run(&["umount", &top_text])?;
        self.flag_reboot(Some(&record))
    }

    /// The steps after the exchange: the boot loader is made to start the
    /// new kernel under the usual names, then the replaced root gets its
    /// backup name. The side subvolume is renamed last, so while it is
    /// there the boot side is asked again.
    fn complete(&self, record: &RollbackRecord) -> Result<()> {
        let top = self.top();
        let switch = self.switch_of(record, None);
        switch.commit()?;
        switch.finish()?;
        let (next, backup) = (top.join(NEXT_SUBVOLUME), top.join(&record.backup));
        if self.exists(&next)? {
            self.rename(&next, &backup)?;
            self.sync(&backup)?;
        }
        Ok(())
    }

    fn delete_copy(&self, prepared: Option<&RollbackRecord>) -> Result<()> {
        if let Some(record) = prepared {
            self.switch_of(record, None).discard()?;
        }
        let top = self.top();
        let next = top.join(NEXT_SUBVOLUME).to_string_lossy().into_owned();
        self.run(&["btrfs", "subvolume", "delete", "--recursive", &next])?;
        self.sync(&top)
    }

    /// After a failure before the exchange: the running system is put back
    /// as it was. Each step is tried even when one before it failed; what
    /// stays is found by `settle`.
    fn abandon(&self, progress: &Progress) {
        let _ = self.unmount_leftovers();
        if progress.copy_made {
            if self.mount_top_again().is_ok() {
                let _ = self.delete_copy(progress.record.as_ref());
            }
            let _ = self.unmount_leftovers();
        }
    }

    fn mount_top_again(&self) -> Result<()> {
        let running = self.running_root()?;
        self.mount_top(&running.device)
    }

    pub(super) fn roll_back(&self, id: &SnapshotId) -> Result<RollbackOutcome> {
        self.require_root("rolling the root back")?;
        if id.config() != &ConfigId::root() {
            return Err(AgentError::invalid_input(format!(
                "{id} is not a snapshot of the root: only the root is rolled back whole"
            )));
        }
        self.mount_ro(id)?;
        if self.exists(&self.paths.snapboot_flag())? {
            return Err(refused(
                "snapshot_boot",
                "the system is booted from a snapshot",
            ));
        }
        self.settle_rollback()?;
        if self.exists(&self.paths.reboot_flag())? {
            return Err(refused(
                "reboot_pending",
                "the root was rolled back already; restart the system first",
            ));
        }
        let running = self.running_root()?;
        if running.file_system != "btrfs" || running.subvolume != ROOT_SUBVOLUME {
            return Err(refused(
                "snapshot_boot",
                format!(
                    "the running root is `{}` on {}, not the subvolume {ROOT_SUBVOLUME}",
                    running.subvolume, running.file_system
                ),
            ));
        }
        let plan = self.plan(id, running)?;
        let mut progress = Progress::default();
        match self.carry_out(&plan, &mut progress) {
            Ok(()) => Ok(RollbackOutcome::NeedsReboot),
            Err(error) if !progress.exchanged => {
                self.abandon(&progress);
                Err(error)
            }
            Err(error) => {
                let _ = self.unmount_leftovers();
                Err(AgentError::new(
                    errors::ROLLBACK_INTERRUPTED,
                    format!(
                        "the snapshot is the root for the next start, but the rollback did not \
                         finish: {}; the next changing command completes it",
                        error.message()
                    ),
                ))
            }
        }
    }

    /// Looks at the two names on the disk and tells which rollback they are
    /// the middle of. The side name is deleted only when all of this holds:
    /// its own record says it was made to replace exactly the root that is
    /// there, the record of that root can be read or is certainly absent,
    /// btrfs made the side subvolume after the root (a root a person used
    /// is older than the copy that replaced it), and it is not the root
    /// that runs. A record that cannot be read decides nothing; anything
    /// unclear is kept under a backup name.
    fn resolve(&self, running: &RunningRoot, listed: &TopLevel) -> Result<Settled> {
        let top = self.top();
        let (current, next) = (top.join(ROOT_SUBVOLUME), top.join(NEXT_SUBVOLUME));
        if !self.exists(&next)? {
            return Ok(Settled::Nothing);
        }
        let (of_current, of_next) = (self.mark_of(&current)?, self.mark_of(&next)?);
        let next_runs = running.subvolume == NEXT_SUBVOLUME;

        if let (Mark::Known(record), Some(replaced)) = (&of_current, of_next.certain_id())
            && record.previous.as_deref() == replaced
            && !self.exists(&top.join(&record.backup))?
        {
            self.complete(record)?;
            if self.last_rollback()?.map(|found| found.id).as_ref() != Some(&record.id) {
                self.flag_reboot(Some(record.as_ref()))?;
            }
            return Ok(Settled::Finished);
        }
        if let (Mark::Known(record), Some(replaces)) = (&of_next, of_current.certain_id())
            && record.previous.as_deref() == replaces
            && listed.made_after(NEXT_SUBVOLUME, ROOT_SUBVOLUME)
            && !next_runs
        {
            self.delete_copy(Some(record))?;
            return Ok(Settled::Discarded);
        }
        if next_runs {
            return Err(AgentError::new(
                errors::ROLLBACK_INTERRUPTED,
                format!(
                    "the running root is named {NEXT_SUBVOLUME} and no record that can be read \
                     tells why; nothing was touched"
                ),
            ));
        }
        let mut name = format!("{BACKUP_PREFIX}unknown-{}", compact((self.clock)()));
        while self.exists(&top.join(&name))? {
            name.push('x');
        }
        let kept = top.join(name);
        self.rename(&next, &kept)?;
        self.sync(&kept)?;
        Ok(Settled::Discarded)
    }

    /// With the root side of every rollback done: what the boot side of the
    /// rollback that made the running root still owes. If the boot partition
    /// lost what the last steps wrote, the boot loader may start the side
    /// names, side files nothing names may lie about, or the configuration
    /// it reads first may be gone.
    fn finish_switch(&self, running: &RunningRoot) -> Result<()> {
        if running.subvolume != ROOT_SUBVOLUME {
            return Ok(());
        }
        let Some(record) = self.last_rollback()? else {
            return Ok(());
        };
        let switch = self.switch_of(&record, None);
        match switch.state()? {
            SwitchState::Committed | SwitchState::Leftovers | SwitchState::Lost => switch.finish(),
            SwitchState::Settled | SwitchState::Prepared => Ok(()),
        }
    }

    /// With no rollback half done: asks for the restart a finished rollback
    /// still waits for, and removes the modules a rollback carried over once
    /// the new root has started with another kernel than theirs.
    fn tidy(&self, running: &RunningRoot) -> Result<()> {
        let flagged = self.exists(&self.paths.reboot_flag())?;
        if running.subvolume.starts_with(BACKUP_PREFIX) && !flagged {
            return self.flag_reboot(None);
        }
        let Some((mut record, directory)) = self.carried_over(running)? else {
            return Ok(());
        };
        if self.exists(&directory)? {
            let directory = directory.to_string_lossy().into_owned();
            self.run(&["rm", "-rf", "--one-file-system", &directory])?;
        }
        record.modules_copy = None;
        self.write_record(self.paths.root(), &record)
    }

    /// The modules the rollback that made the running root carried over,
    /// with its record, once they have bridged what they were for: the new
    /// root has been started (no restart is waited for) and another kernel
    /// than theirs runs. Only reads.
    fn carried_over(&self, running: &RunningRoot) -> Result<Option<(RollbackRecord, PathBuf)>> {
        if running.subvolume != ROOT_SUBVOLUME || self.exists(&self.paths.reboot_flag())? {
            return Ok(None);
        }
        let Some(record) = self.last_rollback()? else {
            return Ok(None);
        };
        let Some(recorded) = record.modules_copy.clone() else {
            return Ok(None);
        };
        let Some(version) = modules_version(&recorded) else {
            return Ok(None);
        };
        if version == self.ask_host(&["uname", "-r"])?.trim() {
            return Ok(None);
        }
        let directory = self.in_root(&recorded);
        Ok(Some((record, directory)))
    }

    /// The directory `settle` would remove now as modules that were carried
    /// over and are no longer needed; none while a rollback is half done.
    pub(super) fn spare_bridge(&self) -> Result<Option<PathBuf>> {
        let running = self.running_root()?;
        if running.file_system != "btrfs" || self.rollback_unsettled()? {
            return Ok(None);
        }
        let Some((_, directory)) = self.carried_over(&running)? else {
            return Ok(None);
        };
        Ok(self.exists(&directory)?.then_some(directory))
    }

    /// Whether `settle` has something to complete or discard. Only reads.
    /// Without root the subvolumes cannot be listed: then only a running
    /// root that still has the side name is seen.
    pub(super) fn rollback_unsettled(&self) -> Result<bool> {
        let running = self.running_root()?;
        if running.file_system != "btrfs" {
            return Ok(false);
        }
        if running.subvolume == NEXT_SUBVOLUME {
            return Ok(true);
        }
        if self.host.borrow().effective_uid() != 0 {
            return Ok(false);
        }
        Ok(self.top_level()?.has(NEXT_SUBVOLUME))
    }

    /// The side files on the boot partition that no rollback owns: a side
    /// image, or the side kernel, initramfs and configuration of a pair.
    /// While the side subvolume exists a rollback is half done and its
    /// files are `settle`'s to rename or delete: nothing is litter then,
    /// and a file a configuration of the boot loader names never is. Once it is
    /// gone nothing ever looks at a side image again: a rollback that
    /// finished has renamed its own, one that was discarded has deleted
    /// its own, a new one makes a new name. What is left was written by an
    /// image builder that outlived its rachi, or belongs to a rollback
    /// whose record nobody could read.
    ///
    /// Without root the side subvolume is not seen (`rollback_unsettled`),
    /// so a normal user may be told of an image a rollback still builds;
    /// `remove_stray_images` needs root and looks again.
    pub(super) fn stray_images(&self) -> Result<Vec<PathBuf>> {
        if self.rollback_unsettled()? {
            return Ok(Vec::new());
        }
        let preset = self.read(&self.in_root(PRESET))?.unwrap_or_default();
        let Some(layout) = BootLayout::from_preset(&String::from_utf8_lossy(&preset)) else {
            return Ok(Vec::new());
        };
        let closed = |error: rachi_host::HostError| {
            if error.is_denied() {
                AgentError::new(ids::AUTH_REQUIRED, "reading the boot partition needs root")
                    .detail("action", "read the boot partition")
            } else {
                internal(error)
            }
        };
        let beside = layout.side("");
        let on_boot = |file: &str| format!("/{}/{file}", layout.mount);
        let (side_starts, configs): (Vec<String>, Vec<String>) = match beside.image_in_system() {
            BootImage::Uki(_) => {
                let Some(image) = preset_value(&preset, "default_uki") else {
                    return Ok(Vec::new());
                };
                (vec![format!("{image}{SIDE_IMAGE_INFIX}")], Vec::new())
            }
            BootImage::Pair { kernel, initramfs } => {
                let mut configs = vec![on_boot(&layout.loader_config)];
                configs.extend(layout.fallback_config.as_deref().map(on_boot));
                (
                    vec![kernel, initramfs, on_boot(&beside.loader_config)],
                    configs,
                )
            }
        };
        let mut named = String::new();
        for config in configs {
            let content = self.host.borrow_mut().read(&self.in_root(&config));
            let content = content.map_err(closed)?.unwrap_or_default();
            named.push_str(&String::from_utf8_lossy(&content));
        }
        let mut stray = Vec::new();
        for side_start in side_starts {
            let side_start = self.in_root(&side_start);
            let (Some(directory), Some(side_prefix)) = (
                side_start.parent(),
                side_start.file_name().and_then(|name| name.to_str()),
            ) else {
                continue;
            };
            let listed = self.host.borrow_mut().list(directory).map_err(closed)?;
            let ours = |name: &String| {
                name.strip_prefix(side_prefix).is_some_and(|id| {
                    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            };
            let found = listed.unwrap_or_default();
            let found = found.iter().filter(|name| ours(name));
            let unnamed = found.filter(|name| !named.contains(name.as_str()));
            stray.extend(unnamed.map(|name| directory.join(name)));
        }
        stray.sort();
        Ok(stray)
    }

    pub(super) fn remove_stray_images(&self) -> Result<Vec<PathBuf>> {
        self.require_root("removing a stray kernel image")?;
        let stray = self.stray_images()?;
        for image in &stray {
            self.host.borrow_mut().remove(image).map_err(internal)?;
        }
        let mut directories: Vec<&Path> = stray.iter().filter_map(|file| file.parent()).collect();
        directories.dedup();
        for directory in directories {
            self.sync(directory)?;
        }
        Ok(stray)
    }

    pub(super) fn settle_rollback(&self) -> Result<Settled> {
        self.require_root("settling an interrupted rollback")?;
        self.unmount_leftovers()?;
        let running = self.running_root()?;
        if running.file_system != "btrfs" {
            return Ok(Settled::Nothing);
        }
        let listed = self.top_level()?;
        if !listed.has(NEXT_SUBVOLUME) {
            self.finish_switch(&running)?;
            self.tidy(&running)?;
            return Ok(Settled::Nothing);
        }
        self.mount_top(&running.device)?;
        let settled = self.resolve(&running, &listed);
        let unmounted = self.unmount_leftovers();
        let settled = settled?;
        unmounted?;
        Ok(settled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preset_names_the_image_and_the_kernel() {
        let preset = b"# comment\nALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
            default_uki='/efi/EFI/Linux/rachios.efi'\n";
        assert_eq!(
            preset_value(preset, "default_uki").as_deref(),
            Some("/efi/EFI/Linux/rachios.efi")
        );
        assert_eq!(
            preset_value(preset, "ALL_kver").as_deref(),
            Some("/boot/vmlinuz-linux")
        );
        assert_eq!(preset_value(preset, "fallback_uki"), None);
        assert_eq!(preset_value(b"default_uki=\"\"\n", "default_uki"), None);
    }

    #[test]
    fn only_one_kernels_directory_passes_for_a_modules_copy() {
        assert_eq!(
            modules_version("usr/lib/modules/7.3.7-arch1-1"),
            Some("7.3.7-arch1-1")
        );
        for hostile in [
            "usr/lib/modules",
            "usr/lib/modules/",
            "usr/lib/modules/..",
            "usr/lib/modules/a/b",
            "usr/lib/modules/../../etc",
            "/usr/lib/modules/x",
            "etc",
            "",
        ] {
            assert_eq!(modules_version(hostile), None, "{hostile}");
        }
    }

    #[test]
    fn a_record_whose_id_is_not_hexadecimal_cannot_be_read() {
        let text = |id: &str| {
            let record = RollbackRecord {
                schema: RECORD_SCHEMA,
                id: id.to_owned(),
                snapshot: "root/2".parse().unwrap(),
                previous: None,
                backup: "@backup-20261210T052931Z-6b1a2f3b".to_owned(),
                image: "/efi/EFI/Linux/rachios.efi".to_owned(),
                scheme: BootScheme::Uefi,
                created: Timestamp::from_unix(1_796_880_571),
                modules_copy: None,
                after: None,
                earlier: None,
            };
            serde_json::to_vec(&record).unwrap()
        };
        assert!(RollbackRecord::parse(&text("6b1a2f3b")).is_some());
        for hostile in [
            "",
            "../../etc/x",
            "6b1a/2f",
            "6b1a 2f",
            "mine",
            "6b1a2f3b\n",
        ] {
            assert_eq!(
                Mark::of(Some(&text(hostile))),
                Mark::Unreadable,
                "{hostile:?}"
            );
        }
    }

    #[test]
    fn a_record_of_another_schema_is_no_mark() {
        let record = RollbackRecord {
            schema: RECORD_SCHEMA,
            id: "6b1a2f3b".to_owned(),
            snapshot: "root/2".parse().unwrap(),
            previous: None,
            backup: "@backup-20261210T052931Z-6b1a2f3b".to_owned(),
            image: "/efi/EFI/Linux/rachios.efi".to_owned(),
            scheme: BootScheme::Uefi,
            created: Timestamp::from_unix(1_796_880_571),
            modules_copy: None,
            after: None,
            earlier: None,
        };
        let text = serde_json::to_string(&record).unwrap();
        assert_eq!(RollbackRecord::parse(text.as_bytes()), Some(record.clone()));
        assert_eq!(
            record.side_image(),
            "/efi/EFI/Linux/rachios.efi.rollback-6b1a2f3b"
        );
        assert!(!text.contains("scheme"), "{text}");
        let pair = RollbackRecord {
            scheme: BootScheme::Bios,
            image: "/boot/vmlinuz-linux".to_owned(),
            ..record.clone()
        };
        let pair_text = serde_json::to_string(&pair).unwrap();
        assert!(pair_text.contains("\"scheme\":\"bios\""), "{pair_text}");
        assert_eq!(RollbackRecord::parse(pair_text.as_bytes()), Some(pair));
        let newer = text.replace("\"schema\":1", "\"schema\":2");
        assert_eq!(RollbackRecord::parse(newer.as_bytes()), None);
        assert_eq!(RollbackRecord::parse(b"{}"), None);
    }
}
