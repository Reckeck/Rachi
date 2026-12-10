//! Snapshots behind one trait.
//!
//! Callers are written against the trait and tested against the in-memory
//! implementation; only the `btrfs` module knows the tools of one file system.

pub mod btrfs;
pub mod contract;
mod lineage;
mod mem;
mod types;

pub use mem::MemSnapshotFs;
/// Capabilities, for callers that ask `caps()` about one.
pub use rachi_caps as caps;
pub use types::{
    Change, ConfigId, Descent, Meta, MountPoint, Result, RollbackOutcome, Settled, SnapKind,
    Snapshot, SnapshotFs, SnapshotId, Timestamp, Usage, errors,
};
