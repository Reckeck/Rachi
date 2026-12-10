//! Snapshots behind one trait.
//!
//! Callers are written against the trait and tested against the in-memory
//! implementation; only the `btrfs` module knows the tools of one file system.

pub mod btrfs;
pub mod contract;
mod mem;
mod types;

pub use mem::MemSnapshotFs;
pub use types::{
    Change, ConfigId, Meta, MountPoint, Result, RollbackOutcome, Settled, SnapKind, Snapshot,
    SnapshotFs, SnapshotId, Timestamp, Usage, errors,
};
