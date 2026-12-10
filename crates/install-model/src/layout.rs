use std::fmt;

use rachi_boot::{BootLayout, BootScheme};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::issue::Issue;

pub const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const SECTOR: u64 = 512;
/// Partitions start and end on this boundary.
const ALIGN: u64 = MIB;
/// Room at both ends of the disk for the two copies of the partition table.
const TABLE_RESERVE: u64 = MIB;
/// The boot partition of an install that owns the whole disk: it holds the
/// kernel images of the current system and of its bootable snapshots.
const ESP_OWN_DISK: u64 = 2 * GIB;
const ESP_MINIMUM: u64 = GIB;
/// Where the firmware has no file system to read, the boot partition holds
/// one kernel and its initramfs, and a second pair while a rollback is
/// under way.
const BOOT_BESIDE_LOADER: u64 = GIB;
/// The boot loader's second stage, which BIOS firmware cannot find as a file.
const BIOS_BOOT: u64 = MIB;

const BOOT_NAME: &str = "RACHI_BOOT";
const ROOT_NAME: &str = "RACHI_ROOT";
const BIOS_BOOT_NAME: &str = "RACHI_BIOS";

const TYPE_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const TYPE_BIOS_BOOT: &str = "21686148-6449-6E6F-744E-656564454649";
const TYPE_LINUX: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";

/// What the partition table says a partition is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    Esp,
    BiosBoot,
    Linux,
}

impl PartKind {
    fn type_guid(self) -> &'static str {
        match self {
            Self::Esp => TYPE_ESP,
            Self::BiosBoot => TYPE_BIOS_BOOT,
            Self::Linux => TYPE_LINUX,
        }
    }

    fn from_type_guid(guid: &str) -> Option<Self> {
        [Self::Esp, Self::BiosBoot, Self::Linux]
            .into_iter()
            .find(|kind| kind.type_guid().eq_ignore_ascii_case(guid))
    }
}

/// What gets written into a partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    /// Left as it is.
    Keep,
    Fat32,
    Btrfs,
}

/// Offsets and sizes are in bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Partition {
    pub start: u64,
    pub size: u64,
    pub kind: PartKind,
    /// The name in the partition table, by which the installed system finds it.
    pub name: String,
    pub content: Content,
    /// The content sits inside an encrypted container.
    pub encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<String>,
}

impl Partition {
    fn end(&self) -> u64 {
        self.start + self.size
    }
}

/// A change to the layout. `index` counts partitions in their order on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Create {
        start: u64,
        size: u64,
        kind: PartKind,
        name: String,
    },
    Delete {
        index: usize,
    },
    Resize {
        index: usize,
        size: u64,
    },
    Format {
        index: usize,
        content: Content,
    },
    Encrypt {
        index: usize,
    },
    SetMount {
        index: usize,
        mount: Option<String>,
    },
    SetFlags {
        index: usize,
        kind: PartKind,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    DiskTooSmall { needed: u64, available: u64 },
    NoSuchPartition { index: usize },
    Script(String),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DiskTooSmall { needed, available } => write!(
                formatter,
                "the disk is too small: {} MiB needed, {} MiB available",
                needed / MIB,
                available / MIB
            ),
            Self::NoSuchPartition { index } => write!(formatter, "there is no partition {index}"),
            Self::Script(message) => write!(formatter, "not a partition script: {message}"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// One disk as the installer intends it to be. Partitions are kept in their
/// order on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiskLayout {
    pub size: u64,
    pub partitions: Vec<Partition>,
}

fn align_down(value: u64) -> u64 {
    value / ALIGN * ALIGN
}

/// What comes before the root on a disk the installation owns: the kind,
/// the name and the size of each partition, the boot partition last.
fn lead(scheme: BootScheme) -> Vec<(PartKind, &'static str, u64)> {
    match scheme {
        BootScheme::Uefi => vec![(PartKind::Esp, BOOT_NAME, ESP_OWN_DISK)],
        // The boot partition keeps the type of the UEFI one: BIOS firmware
        // reads no types, and the same partition can take a UEFI loader later.
        BootScheme::Bios => vec![
            (PartKind::BiosBoot, BIOS_BOOT_NAME, BIOS_BOOT),
            (PartKind::Esp, BOOT_NAME, BOOT_BESIDE_LOADER),
        ],
    }
}

/// The smallest disk the erase scenario fits on, given the room the root
/// partition needs.
pub fn minimum_disk_bytes(root_bytes: u64, scheme: BootScheme) -> u64 {
    let lead_bytes: u64 = lead(scheme).iter().map(|(_, _, size)| size).sum();
    2 * TABLE_RESERVE + lead_bytes + root_bytes.div_ceil(ALIGN) * ALIGN
}

/// The layout of an install that takes the whole disk: what the firmware
/// needs to start the system, then an encrypted btrfs to the end.
pub fn erase_layout(
    disk_bytes: u64,
    root_minimum_bytes: u64,
    scheme: BootScheme,
) -> Result<DiskLayout, LayoutError> {
    let needed = minimum_disk_bytes(root_minimum_bytes, scheme);
    if disk_bytes < needed {
        return Err(LayoutError::DiskTooSmall {
            needed,
            available: disk_bytes,
        });
    }
    let boot_mount = format!("/{}", BootLayout::of(scheme).mount);
    let mut partitions = Vec::new();
    let mut start = TABLE_RESERVE;
    for (kind, name, size) in lead(scheme) {
        let holds_files = kind == PartKind::Esp;
        partitions.push(Partition {
            start,
            size,
            kind,
            name: name.to_owned(),
            content: if holds_files {
                Content::Fat32
            } else {
                Content::Keep
            },
            encrypted: false,
            mount: holds_files.then(|| boot_mount.clone()),
        });
        start += size;
    }
    partitions.push(Partition {
        start,
        size: align_down(disk_bytes - TABLE_RESERVE) - start,
        kind: PartKind::Linux,
        name: ROOT_NAME.to_owned(),
        content: Content::Btrfs,
        encrypted: true,
        mount: Some("/".to_owned()),
    });
    Ok(DiskLayout {
        size: disk_bytes,
        partitions,
    })
}

impl DiskLayout {
    pub fn empty(size: u64) -> Self {
        Self {
            size,
            partitions: Vec::new(),
        }
    }

    /// The number the partition table gives the partition mounted at
    /// `mount`: partitions are numbered from 1 in their order on disk.
    pub fn number_mounted_at(&self, mount: &str) -> Option<u32> {
        let index = self
            .partitions
            .iter()
            .position(|partition| partition.mount.as_deref() == Some(mount))?;
        u32::try_from(index + 1).ok()
    }

    fn partition_mut(&mut self, index: usize) -> Result<&mut Partition, LayoutError> {
        self.partitions
            .get_mut(index)
            .ok_or(LayoutError::NoSuchPartition { index })
    }

    /// Applies one change. The result may be invalid: `validate` says so, and
    /// a user interface can show a half-edited table with its problems.
    pub fn apply(&mut self, op: Op) -> Result<(), LayoutError> {
        match op {
            Op::Create {
                start,
                size,
                kind,
                name,
            } => {
                self.partitions.push(Partition {
                    start,
                    size,
                    kind,
                    name,
                    content: Content::Keep,
                    encrypted: false,
                    mount: None,
                });
                self.partitions.sort_by_key(|partition| partition.start);
            }
            Op::Delete { index } => {
                self.partition_mut(index)?;
                self.partitions.remove(index);
            }
            Op::Resize { index, size } => self.partition_mut(index)?.size = size,
            Op::Format { index, content } => self.partition_mut(index)?.content = content,
            Op::Encrypt { index } => self.partition_mut(index)?.encrypted = true,
            Op::SetMount { index, mount } => self.partition_mut(index)?.mount = mount,
            Op::SetFlags { index, kind } => self.partition_mut(index)?.kind = kind,
        }
        Ok(())
    }

    /// Checks geometry and the rules of an install with a btrfs root.
    pub fn validate(&self) -> Vec<Issue> {
        let mut issues = Vec::new();
        let usable_end = self.size.saturating_sub(TABLE_RESERVE);
        let mut previous_end = TABLE_RESERVE;
        for (index, partition) in self.partitions.iter().enumerate() {
            let field = format!("disk.layout.{index}");
            if partition.size == 0 {
                issues.push(Issue::invalid(&field, "the partition has no size"));
            }
            if partition.start % ALIGN != 0 || partition.size % ALIGN != 0 {
                issues.push(Issue::invalid(
                    &field,
                    "the partition is not aligned to 1 MiB",
                ));
            }
            if partition.start < previous_end {
                issues.push(Issue::invalid(
                    &field,
                    "the partition overlaps the one before it or the partition table",
                ));
            }
            if partition.end() > usable_end {
                issues.push(Issue::invalid(
                    &field,
                    "the partition does not fit on the disk",
                ));
            }
            previous_end = previous_end.max(partition.end());
        }

        let roots: Vec<&Partition> = self
            .partitions
            .iter()
            .filter(|partition| partition.mount.as_deref() == Some("/"))
            .collect();
        match roots.as_slice() {
            [] => issues.push(Issue::invalid(
                "disk.layout",
                "no partition is mounted as the root",
            )),
            [root] => {
                if root.content != Content::Btrfs {
                    issues.push(Issue::invalid("disk.layout", "the root must be btrfs"));
                }
                if !root.encrypted {
                    issues.push(Issue::invalid("disk.layout", "the root must be encrypted"));
                }
            }
            _ => issues.push(Issue::invalid(
                "disk.layout",
                "more than one partition is mounted as the root",
            )),
        }
        let boot_ok = self.partitions.iter().any(|partition| {
            partition.kind == PartKind::Esp
                && partition.content == Content::Fat32
                && partition.size >= ESP_MINIMUM
        });
        if !boot_ok {
            issues.push(Issue::invalid(
                "disk.layout",
                "the system needs a FAT32 boot partition of at least 1 GiB",
            ));
        }
        let loader_only = |partition: &Partition| {
            partition.content == Content::Keep && partition.mount.is_none() && !partition.encrypted
        };
        if self
            .partitions
            .iter()
            .any(|partition| partition.kind == PartKind::BiosBoot && !loader_only(partition))
        {
            issues.push(Issue::invalid(
                "disk.layout",
                "the BIOS boot partition holds the boot loader and no file system",
            ));
        }
        issues
    }

    /// The partition table as an `sfdisk` script.
    pub fn to_sfdisk(&self) -> String {
        let mut script = format!("label: gpt\nunit: sectors\nsector-size: {SECTOR}\n\n");
        for partition in &self.partitions {
            script.push_str(&format!(
                "start={}, size={}, type={}, name=\"{}\"\n",
                partition.start / SECTOR,
                partition.size / SECTOR,
                partition.kind.type_guid(),
                partition.name
            ));
        }
        script
    }

    /// Reads back what `to_sfdisk` wrote, and what `sfdisk --dump` prints for
    /// a table made from it. A script says nothing about contents and mount
    /// points, so those come back as "keep" and "none".
    pub fn from_sfdisk(script: &str, disk_bytes: u64) -> Result<Self, LayoutError> {
        let mut layout = Self::empty(disk_bytes);
        for line in script
            .lines()
            .map(str::trim)
            .filter(|line| line.contains("start="))
        {
            let fields = line.split_once(" : ").map_or(line, |(_, fields)| fields);
            let mut start = None;
            let mut size = None;
            let mut kind = None;
            let mut name = String::new();
            for field in fields.split(',') {
                let Some((key, value)) = field.split_once('=') else {
                    continue;
                };
                let value = value.trim();
                let number = || {
                    value
                        .parse::<u64>()
                        .map_err(|_| LayoutError::Script(format!("`{value}` is not a number")))
                };
                match key.trim() {
                    "start" => start = Some(number()? * SECTOR),
                    "size" => size = Some(number()? * SECTOR),
                    "type" => kind = PartKind::from_type_guid(value),
                    "name" => name = value.trim_matches('"').to_owned(),
                    _ => {}
                }
            }
            let (Some(start), Some(size), Some(kind)) = (start, size, kind) else {
                return Err(LayoutError::Script(format!(
                    "`{line}` lacks a start, a size or a known type"
                )));
            };
            layout.apply(Op::Create {
                start,
                size,
                kind,
                name,
            })?;
        }
        Ok(layout)
    }

    /// The layout with contents and mount points dropped: what a partition
    /// table alone can express.
    pub fn geometry(&self) -> Self {
        let mut bare = self.clone();
        for partition in &mut bare.partitions {
            partition.content = Content::Keep;
            partition.encrypted = false;
            partition.mount = None;
        }
        bare
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const ROOT_MINIMUM: u64 = 16 * GIB;

    #[test]
    fn erase_layout_of_a_64_gib_disk() {
        let layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi).unwrap();
        assert_eq!(layout.validate(), vec![]);
        insta::assert_snapshot!(layout.to_sfdisk(), @r#"
        label: gpt
        unit: sectors
        sector-size: 512

        start=2048, size=4194304, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="RACHI_BOOT"
        start=4196352, size=130019328, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="RACHI_ROOT"
        "#);
    }

    #[test]
    fn a_disk_below_the_minimum_is_refused_with_both_sizes() {
        for scheme in [BootScheme::Uefi, BootScheme::Bios] {
            let needed = minimum_disk_bytes(ROOT_MINIMUM, scheme);
            assert_eq!(
                erase_layout(needed - 1, ROOT_MINIMUM, scheme),
                Err(LayoutError::DiskTooSmall {
                    needed,
                    available: needed - 1
                })
            );
            assert!(erase_layout(needed, ROOT_MINIMUM, scheme).is_ok());
        }
    }

    #[test]
    fn erase_layout_of_a_64_gib_disk_on_bios() {
        let layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Bios).unwrap();
        assert_eq!(layout.validate(), vec![]);
        insta::assert_snapshot!(layout.to_sfdisk(), @r#"
        label: gpt
        unit: sectors
        sector-size: 512

        start=2048, size=2048, type=21686148-6449-6E6F-744E-656564454649, name="RACHI_BIOS"
        start=4096, size=2097152, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="RACHI_BOOT"
        start=2101248, size=132114432, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="RACHI_ROOT"
        "#);
        let stage = &layout.partitions[0];
        assert_eq!(
            (stage.content, stage.mount.as_deref()),
            (Content::Keep, None)
        );
        let boot = &layout.partitions[1];
        assert_eq!(
            (boot.content, boot.mount.as_deref(), boot.size),
            (Content::Fat32, Some("/boot"), GIB)
        );
        assert_eq!(layout.partitions[2].mount.as_deref(), Some("/"));
    }

    #[test]
    fn partitions_are_numbered_from_one_in_their_order_on_disk() {
        let uefi = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi).unwrap();
        assert_eq!(uefi.number_mounted_at("/efi"), Some(1));
        assert_eq!(uefi.number_mounted_at("/"), Some(2));
        let bios = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Bios).unwrap();
        assert_eq!(bios.number_mounted_at("/boot"), Some(2));
        assert_eq!(bios.number_mounted_at("/"), Some(3));
        assert_eq!(bios.number_mounted_at("/efi"), None);
    }

    #[test]
    fn a_bios_boot_partition_with_a_file_system_is_an_issue() {
        let mut layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Bios).unwrap();
        layout
            .apply(Op::Format {
                index: 0,
                content: Content::Fat32,
            })
            .unwrap();
        let messages: Vec<String> = layout
            .validate()
            .into_iter()
            .map(|issue| issue.message)
            .collect();
        assert_eq!(
            messages,
            ["the BIOS boot partition holds the boot loader and no file system"]
        );
    }

    #[test]
    fn an_unencrypted_or_non_btrfs_root_is_an_issue() {
        let mut layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi).unwrap();
        layout.partitions[1].encrypted = false;
        layout
            .apply(Op::Format {
                index: 1,
                content: Content::Fat32,
            })
            .unwrap();
        let messages: Vec<String> = layout
            .validate()
            .into_iter()
            .map(|issue| issue.message)
            .collect();
        assert_eq!(
            messages,
            ["the root must be btrfs", "the root must be encrypted"]
        );
    }

    #[test]
    fn overlap_misalignment_and_overflow_are_issues() {
        let mut layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi).unwrap();
        layout
            .apply(Op::Resize {
                index: 0,
                size: 3 * GIB + 1,
            })
            .unwrap();
        layout
            .apply(Op::Resize {
                index: 1,
                size: 64 * GIB,
            })
            .unwrap();
        let messages: Vec<String> = layout
            .validate()
            .into_iter()
            .map(|issue| issue.message)
            .collect();
        assert_eq!(
            messages,
            [
                "the partition is not aligned to 1 MiB",
                "the partition overlaps the one before it or the partition table",
                "the partition does not fit on the disk",
            ]
        );
    }

    #[test]
    fn deleting_the_boot_partition_is_an_issue_and_a_missing_index_an_error() {
        let mut layout = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi).unwrap();
        layout.apply(Op::Delete { index: 0 }).unwrap();
        assert_eq!(layout.validate().len(), 1);
        assert_eq!(
            layout.apply(Op::Delete { index: 7 }),
            Err(LayoutError::NoSuchPartition { index: 7 })
        );
    }

    #[test]
    fn a_dump_of_the_real_tool_reads_back() {
        let dump = "label: gpt\nlabel-id: 0A0B\ndevice: /dev/vda\nunit: sectors\nfirst-lba: 2048\n\n\
                    /dev/vda1 : start=        2048, size=     4194304, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, uuid=AA, name=\"RACHI_BOOT\"\n\
                    /dev/vda2 : start=     4196352, size=   130019328, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, uuid=BB, name=\"RACHI_ROOT\"\n";
        let expected = erase_layout(64 * GIB, ROOT_MINIMUM, BootScheme::Uefi)
            .unwrap()
            .geometry();
        assert_eq!(DiskLayout::from_sfdisk(dump, 64 * GIB).unwrap(), expected);
    }

    proptest! {
        #[test]
        fn erase_layout_is_valid_on_any_disk_that_is_big_enough(extra in 0u64..(4096 * GIB)) {
            for scheme in [BootScheme::Uefi, BootScheme::Bios] {
                let disk = minimum_disk_bytes(ROOT_MINIMUM, scheme) + extra;
                let layout = erase_layout(disk, ROOT_MINIMUM, scheme).unwrap();
                prop_assert_eq!(layout.validate(), vec![]);
                let root = layout.partitions.last().unwrap();
                prop_assert!(root.size >= ROOT_MINIMUM);
                prop_assert!(disk - root.end() < TABLE_RESERVE + ALIGN);
            }
        }

        #[test]
        fn layout_survives_the_trip_through_a_partition_script(
            sizes in proptest::collection::vec(1u64..(64 * 1024), 1..8),
            gaps in proptest::collection::vec(0u64..1024, 8),
        ) {
            let mut layout = DiskLayout::empty(u64::MAX / 2);
            let mut cursor = TABLE_RESERVE;
            for (index, size) in sizes.iter().enumerate() {
                cursor += gaps[index] * MIB;
                let kind = [PartKind::Esp, PartKind::Linux, PartKind::BiosBoot][index % 3];
                layout.apply(Op::Create { start: cursor, size: size * MIB, kind, name: format!("P{index}") }).unwrap();
                cursor += size * MIB;
            }
            let back = DiskLayout::from_sfdisk(&layout.to_sfdisk(), layout.size).unwrap();
            prop_assert_eq!(back, layout);
        }
    }
}
