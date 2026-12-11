//! Capabilities: what a module can do, asked before it is used.
//!
//! A module declares a set of capabilities; a caller that needs one asks for
//! it first and refuses with exit code 6 when it is missing. Nothing is tried
//! and rolled back: the refusal comes before any change.

use std::collections::BTreeSet;
use std::fmt;

use rachi_agent::{AgentError, ids};

/// One capability by its registry name, `<area>.<what>` in lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cap(&'static str);

impl Cap {
    /// # Panics
    /// When the name is not `<area>.<what>` in lowercase letters, digits and
    /// `_`: a misspelt capability would never match and never be noticed.
    pub const fn new(name: &'static str) -> Self {
        assert!(is_registry_name(name), "a capability is <area>.<what>");
        Self(name)
    }

    pub const fn name(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for Cap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

const fn is_registry_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let mut index = 0;
    let mut dots = 0;
    let mut segment_length = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'.' {
            if segment_length == 0 {
                return false;
            }
            dots += 1;
            segment_length = 0;
        } else if byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' {
            segment_length += 1;
        } else {
            return false;
        }
        index += 1;
    }
    dots == 1 && segment_length > 0
}

/// The longest id of a module, in bytes.
pub const MODULE_ID_MAX_BYTES: usize = 32;

/// Whether `text` can be the `<id>` of a module address `<kind>.<id>`.
///
/// The one rule for every id of a module, a package backend included: a
/// lowercase letter, then lowercase letters, digits and single `-` between
/// them, at most [`MODULE_ID_MAX_BYTES`] bytes. The id is a section name of a
/// manifest, a part of a process and a package name and the value of
/// `--via`, so it has no `.`, no `/`, no space and no leading `-`. It has no
/// `_` either: that is how words are joined in a capability
/// (`snapshot.file_restore`), and one spelling per id keeps `lvm-thin` and
/// `lvm_thin` from being two modules.
pub const fn is_module_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > MODULE_ID_MAX_BYTES || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut index = 1;
    while index < bytes.len() {
        let byte = bytes[index];
        let joins_two_words = byte == b'-' && bytes[index - 1] != b'-' && index + 1 < bytes.len();
        if !(byte.is_ascii_lowercase() || byte.is_ascii_digit() || joins_two_words) {
            return false;
        }
        index += 1;
    }
    true
}

/// What [`is_module_id`] accepts, for the message of a refusal.
pub const MODULE_ID_RULE: &str =
    "a lowercase letter, then lowercase letters, digits or single - between them, at most 32";

/// The capabilities one module declares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapSet(BTreeSet<Cap>);

impl CapSet {
    /// A module that can do nothing optional.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn of(caps: &[Cap]) -> Self {
        caps.iter().copied().collect()
    }

    pub fn with(mut self, cap: Cap) -> Self {
        self.0.insert(cap);
        self
    }

    pub fn without(mut self, cap: Cap) -> Self {
        self.0.remove(&cap);
        self
    }

    pub fn has(&self, cap: Cap) -> bool {
        self.0.contains(&cap)
    }

    /// The capabilities in the order of their names.
    pub fn iter(&self) -> impl Iterator<Item = Cap> + '_ {
        self.0.iter().copied()
    }

    /// Refuses with `module.unsupported` (exit code 6) when `module`, a
    /// `<kind>.<id>`, does not declare `cap`.
    pub fn require(&self, cap: Cap, module: &str) -> Result<(), AgentError> {
        if self.has(cap) {
            return Ok(());
        }
        Err(
            AgentError::new(ids::MODULE_UNSUPPORTED, format!("{module} cannot do {cap}"))
                .detail("module", module)
                .detail("cap", cap.name()),
        )
    }
}

impl FromIterator<Cap> for CapSet {
    fn from_iter<Caps: IntoIterator<Item = Cap>>(caps: Caps) -> Self {
        Self(caps.into_iter().collect())
    }
}

/// Capabilities of the modules of kind `fs`.
pub mod fs {
    use super::Cap;

    /// Snapshots can be compressed.
    pub const COMPRESS: Cap = Cap::new("snapshot.compress");
    /// A snapshot can be sent as a stream.
    pub const SEND: Cap = Cap::new("snapshot.send");
    /// Single files can be restored from a snapshot.
    pub const FILE_RESTORE: Cap = Cap::new("snapshot.file_restore");
    /// The system can be booted into a snapshot.
    pub const BOOT: Cap = Cap::new("snapshot.boot");

    /// Every capability of the kind, in the order of the registry.
    pub const ALL: [Cap; 4] = [COMPRESS, SEND, FILE_RESTORE, BOOT];
}

/// Capabilities of the way the machine starts: what the firmware and the
/// boot loader make possible. A machine has one of the two sets.
pub mod boot {
    use super::Cap;

    /// The kernel, its initramfs and its command line are one signed image.
    pub const UKI: Cap = Cap::new("boot.uki");
    /// The firmware checks signatures of what it starts.
    pub const SECUREBOOT: Cap = Cap::new("boot.secureboot");
    /// A disk key can be bound to the measurements of the start.
    pub const TPM: Cap = Cap::new("boot.tpm");
    /// The kernel and its initramfs are two files and the command line is
    /// in the boot loader's configuration; nothing is signed or measured.
    pub const BIOS: Cap = Cap::new("boot.bios");

    /// What a machine started by UEFI firmware has.
    pub const UEFI_SET: [Cap; 3] = [UKI, SECUREBOOT, TPM];
    /// What a machine started by BIOS firmware has.
    pub const BIOS_SET: [Cap; 1] = [BIOS];
}

/// Capabilities of the modules of kind `pkg`: the package backends.
pub mod pkg {
    use super::Cap;

    /// The backend can take an installation back by its own means; without
    /// it only a snapshot does.
    pub const ROLLBACK: Cap = Cap::new("pkg.rollback");
    /// The backend has a catalogue to search; without it the backend takes
    /// no part in a search over all sources.
    pub const SEARCH: Cap = Cap::new("pkg.search");

    /// Every capability of the kind, in the order of the registry.
    pub const ALL: [Cap; 2] = [ROLLBACK, SEARCH];
}

#[cfg(test)]
mod tests {
    use rachi_agent::ExitCode;

    use super::*;

    #[test]
    fn a_missing_capability_is_refused_as_unsupported() {
        let caps = CapSet::of(&[fs::COMPRESS, fs::BOOT]);
        let error = caps.require(fs::FILE_RESTORE, "fs.mem").unwrap_err();
        assert_eq!(error.id(), "module.unsupported");
        assert_eq!(error.code(), ExitCode::Unsupported);
        assert_eq!(error.code().as_u8(), 6);
        assert_eq!(error.details()["module"], "fs.mem");
        assert_eq!(error.details()["cap"], "snapshot.file_restore");
        assert!(error.missing_details().is_empty());
    }

    #[test]
    fn a_machine_that_starts_through_bios_is_refused_secure_boot() {
        let caps = CapSet::of(&boot::BIOS_SET);
        assert!(caps.has(boot::BIOS));
        let error = caps.require(boot::SECUREBOOT, "boot.limine").unwrap_err();
        assert_eq!(error.id(), "module.unsupported");
        assert_eq!(error.code().as_u8(), 6);
        assert_eq!(error.details()["cap"], "boot.secureboot");
        for cap in boot::UEFI_SET {
            assert!(!caps.has(cap), "{cap}");
        }
    }

    #[test]
    fn a_machine_that_starts_through_uefi_has_the_three_and_not_bios() {
        let caps = CapSet::of(&boot::UEFI_SET);
        let names: Vec<&str> = caps.iter().map(Cap::name).collect();
        assert_eq!(names, ["boot.secureboot", "boot.tpm", "boot.uki"]);
        assert!(caps.require(boot::BIOS, "boot.limine").is_err());
    }

    #[test]
    fn a_backend_without_a_catalogue_is_refused_a_search() {
        let caps = CapSet::of(&[pkg::ROLLBACK]);
        let error = caps.require(pkg::SEARCH, "pkg.mem").unwrap_err();
        assert_eq!(error.id(), "module.unsupported");
        assert_eq!(error.code().as_u8(), 6);
        assert_eq!(error.details()["module"], "pkg.mem");
        assert_eq!(error.details()["cap"], "pkg.search");
        assert!(error.missing_details().is_empty());
    }

    #[test]
    fn a_backend_that_cannot_take_back_is_refused_a_rollback() {
        let caps = CapSet::of(&[pkg::SEARCH]);
        assert_eq!(caps.require(pkg::SEARCH, "pkg.mem"), Ok(()));
        let error = caps.require(pkg::ROLLBACK, "pkg.mem").unwrap_err();
        assert_eq!(error.details()["cap"], "pkg.rollback");
    }

    #[test]
    fn the_package_capabilities_are_the_two_of_the_registry() {
        let names: Vec<&str> = pkg::ALL.iter().map(|cap| cap.name()).collect();
        assert_eq!(names, ["pkg.rollback", "pkg.search"]);
    }

    #[test]
    fn a_declared_capability_is_granted() {
        let caps = CapSet::of(&fs::ALL);
        for cap in fs::ALL {
            assert!(caps.has(cap));
            assert_eq!(caps.require(cap, "fs.btrfs"), Ok(()));
        }
    }

    #[test]
    fn an_empty_set_has_nothing() {
        let caps = CapSet::new();
        assert!(!caps.has(fs::SEND));
        assert!(caps.require(fs::SEND, "fs.mem").is_err());
    }

    #[test]
    fn with_and_without_change_one_capability() {
        let caps = CapSet::of(&fs::ALL).without(fs::SEND);
        assert!(!caps.has(fs::SEND));
        assert!(caps.has(fs::FILE_RESTORE));
        assert!(caps.with(fs::SEND).has(fs::SEND));
    }

    #[test]
    fn capabilities_are_listed_by_name() {
        let names: Vec<&str> = CapSet::of(&fs::ALL).iter().map(Cap::name).collect();
        assert_eq!(
            names,
            [
                "snapshot.boot",
                "snapshot.compress",
                "snapshot.file_restore",
                "snapshot.send"
            ]
        );
    }

    #[test]
    fn a_module_id_is_lowercase_words_joined_by_a_dash() {
        for good in ["pacman", "box2", "lvm-thin", "a", "a-b-c", &"a".repeat(32)] {
            assert!(is_module_id(good), "{good:?}");
        }
        for bad in [
            "",
            "Flatpak",
            "2box",
            "-rf",
            "a.b",
            "a/b",
            "a b",
            "_a",
            "my_source",
            "a-",
            "a--b",
            "\u{44f}",
            &"a".repeat(33),
        ] {
            assert!(!is_module_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn registry_names_are_area_dot_what() {
        assert!(is_registry_name("snapshot.file_restore"));
        assert!(!is_registry_name("snapshot"));
        assert!(!is_registry_name("Snapshot.send"));
        assert!(!is_registry_name("snapshot."));
        assert!(!is_registry_name(".send"));
        assert!(!is_registry_name("fs.snapshot.send"));
    }
}
