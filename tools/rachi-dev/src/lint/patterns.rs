//! The data of the isolation lint. This file is exempt from the lint: it has to
//! spell the very prefixes it forbids elsewhere.

/// An absolute system path starts with one of these.
pub const SYSTEM_PATH_PREFIXES: &[&str] = &[
    "/etc/",
    "/usr/share/",
    "/usr/lib/",
    "/var/lib/",
    "/boot/",
    "/run/",
];

/// The platform crates: the only places allowed to name system paths. A closed
/// list on purpose; adding to it is a design decision, not a lint fix.
pub const PLATFORM_CRATES: &[&str] = &[
    "crates/rachi-paths",
    "crates/rachi-snap",
    "crates/install-sys",
    "tools/rachi-snapboot-gen",
    "tools/rachi-pkgd",
];

/// The pattern table itself (this file).
pub const PATTERN_TABLE_FILE: &str = "tools/rachi-dev/src/lint/patterns.rs";
