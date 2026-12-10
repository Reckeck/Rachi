//! What the installer asks of the system.
//!
//! The steps of an installation talk to these traits only. `Fake` answers
//! from a model of a machine and records every changing call as a line of a
//! transcript, so a whole installation can be run and inspected without a
//! disk; the real implementation runs the system's own tools.

mod fake;
mod paths;
mod real;
mod secret;
mod traits;

pub use fake::{Fake, FakeDisk};
pub use hwprobe::{CpuVendor, GpuVendor, Hardware};
pub use paths::{LivePaths, TargetPaths};
pub use real::Real;
pub use secret::Secret;
pub use traits::{
    BlockInfo, Bootloader, Chroot, Crypt, Disks, Files, FirmwareKeys, FirmwareKind, Fs, LuksParams,
    Mount, Packages, Probe, Result, SecureBoot, Swapfile, SysError, System,
};
