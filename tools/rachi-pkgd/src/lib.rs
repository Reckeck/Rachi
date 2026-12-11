//! What the two binaries of this package share: `rachi-pkgd`, the package
//! daemon of a user, and `rachi-pkg-helper`, the one process that changes
//! system packages as root.

pub mod daemon;
pub mod helper;
pub mod mailbox;
pub mod pacman;
