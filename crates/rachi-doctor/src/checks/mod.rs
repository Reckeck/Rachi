//! The checks themselves, one file each.

mod boot;
mod journal;
mod snapshots;
mod space;
mod tx;
mod units;

pub use boot::{BootPartition, FALLBACK_CONFIG, LOADER_CONFIG, RESUME_OFFSET};
pub use journal::{JOURNAL_ERRORS, Journal};
pub use snapshots::{
    NO_CONFIG, ROLLBACK_DONE, ROLLBACK_INTERRUPTED, ROLLBACK_SPARE_MODULES, ROLLBACK_STRAY_IMAGE,
    RootRollback, SNAPSHOT_SPACE_LOW, SnapshotConfig, SnapshotSpace, StrayImage,
};
pub use space::{ROOT_LOW, RootSpace};
pub use tx::{
    COMMIT_UNFINISHED, OPEN_STALE, ORPHAN_SNAPSHOT, REBOOT_PENDING, SNAPSHOT_BOOT, SystemFlags,
    Transaction,
};
pub use units::{UNITS_FAILED, Units};

use crate::Check;

/// Every check, in the order `rachi doctor` runs them. The rollback comes
/// before the transaction: a rollback that is settled first may leave no
/// transaction to complain about. What a rollback left behind comes after
/// the rollback: only a settled one has leftovers nobody owns.
pub fn all() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(SystemFlags),
        Box::new(SnapshotConfig),
        Box::new(RootRollback),
        Box::new(StrayImage),
        Box::new(Transaction),
        Box::new(BootPartition),
        Box::new(SnapshotSpace),
        Box::new(Units),
        Box::new(RootSpace),
        Box::new(Journal),
    ]
}
