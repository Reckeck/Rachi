//! The installer's model: what to install and how the disk is laid out.
//!
//! Nothing here touches the system. The answer file is parsed and validated,
//! the disk layout is computed and checked, and both can be tested without a
//! disk.

mod config;
mod issue;
mod layout;
mod validate;

pub use config::{
    Browsers, ConfigError, Disk, Encryption, Firmware, FsInner, InstallConfig, Mode,
    SCHEMA_VERSION, Scenario, Session, Sizes, Source, Storage, User,
};
pub use issue::{Issue, IssueKind};
pub use layout::{
    Content, DiskLayout, LayoutError, MIB, Op, PartKind, Partition, erase_layout,
    minimum_disk_bytes,
};
pub use validate::{Modules, validate};
