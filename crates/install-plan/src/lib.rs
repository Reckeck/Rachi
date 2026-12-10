//! From "what the user asked for" to "what will be done".
//!
//! `plan` is a pure function: the same configuration on the same machine
//! gives the same list of steps, and the list can be shown, compared and
//! stored before anything touches the disk. What is only known once the
//! disk is written (file system identifiers, where the swap file starts) is
//! left for the steps to look up when they run.

mod hardware;
mod plan;
mod step;

pub use hardware::{hardware_packages, repository_packages};
pub use plan::{Facts, PlanError, booted_scheme, plan, swapfile_bytes, target_packages};
pub use step::{
    FirmwareAccess, FstabEntry, FstabSource, InstallPlan, Luks, MountSpec, PlannedUser, Step,
};
