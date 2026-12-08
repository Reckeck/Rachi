use serde::{Deserialize, Deserializer};

use crate::ParseError;

/// What `blkid` recognises on a block device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signature {
    /// `vfat`, `btrfs`, `crypto_LUKS`, …
    pub kind: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
}

/// The `KEY=value` lines of `blkid -o export`. Nothing recognised is an
/// empty signature.
pub fn signature(export: &str) -> Signature {
    let value = |key: &str| {
        export
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(str::to_owned)
    };
    Signature {
        kind: value("TYPE"),
        label: value("LABEL"),
        uuid: value("UUID"),
    }
}

/// Older `lsblk` prints flags as `"0"` and `"1"`, newer as booleans.
fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Bool(bool),
        Text(String),
    }
    Ok(match Flag::deserialize(deserializer)? {
        Flag::Bool(value) => value,
        Flag::Text(text) => text == "1",
    })
}

/// A device of `lsblk --json --bytes --output NAME,PATH,TYPE,SIZE,ROTA,RM,…`.
/// Columns that were not asked for come out as their empty value.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    /// `disk`, `part`, `crypt`, `rom`, `loop`, …
    #[serde(rename = "type")]
    pub kind: String,
    /// In bytes.
    pub size: u64,
    #[serde(rename = "rota", default, deserialize_with = "flag")]
    pub rotational: bool,
    #[serde(rename = "rm", default, deserialize_with = "flag")]
    pub removable: bool,
    #[serde(default)]
    pub model: Option<String>,
    /// `nvme`, `sata`, `usb`, …
    #[serde(rename = "tran", default)]
    pub transport: Option<String>,
    #[serde(rename = "fstype", default)]
    pub filesystem: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub children: Vec<BlockDevice>,
}

impl BlockDevice {
    pub fn is_disk(&self) -> bool {
        self.kind == "disk"
    }
}

#[derive(Deserialize)]
struct Listing {
    blockdevices: Vec<BlockDevice>,
}

/// The top-level devices of `lsblk --json --bytes`, each with what is on it.
pub fn block_devices(listing: &str) -> Result<Vec<BlockDevice>, ParseError> {
    serde_json::from_str::<Listing>(listing)
        .map(|listing| listing.blockdevices)
        .map_err(|error| ParseError {
            source: "lsblk",
            message: error.to_string(),
        })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Partition {
    pub node: String,
    /// In sectors, like `size`.
    pub start: u64,
    pub size: u64,
    /// A GUID on `gpt`, a hexadecimal number on `dos`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub bootable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PartitionTable {
    /// `gpt` or `dos`.
    pub label: String,
    pub device: String,
    #[serde(rename = "sectorsize", default = "default_sector")]
    pub sector_bytes: u64,
    #[serde(default)]
    pub partitions: Vec<Partition>,
}

fn default_sector() -> u64 {
    512
}

impl PartitionTable {
    pub fn partition_bytes(&self, partition: &Partition) -> u64 {
        partition.size.saturating_mul(self.sector_bytes)
    }
}

#[derive(Deserialize)]
struct Dump {
    partitiontable: PartitionTable,
}

/// The partition table of `sfdisk --json <disk>`.
pub fn partition_table(dump: &str) -> Result<PartitionTable, ParseError> {
    serde_json::from_str::<Dump>(dump)
        .map(|dump| dump.partitiontable)
        .map_err(|error| ParseError {
            source: "sfdisk",
            message: error.to_string(),
        })
}
