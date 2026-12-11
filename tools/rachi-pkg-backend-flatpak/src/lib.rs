//! The package backend `pkg.flatpak`: Flatpak applications of the user.
//!
//! [`FlatpakBackend`] implements `PkgBackend` over a `Host`, so the same code
//! runs over the real tool and over a model of it. Everything is in the user
//! installation (`--user`); the process refuses to run as root.
//!
//! - [`names`]: what may be given to the tool as an id, a branch, a remote;
//! - [`command`]: the command lines, nothing else;
//! - [`listing`]: the output of the reading commands, parsed;
//! - [`failure`]: what a failed command turned out to be;
//! - [`progress`]: the lines of a change as progress steps;
//! - [`backend`]: the trait over all of it.

pub mod backend;
pub mod command;
pub mod failure;
pub mod listing;
pub mod names;
pub mod progress;

pub use backend::FlatpakBackend;

use rachi_pkg_core::types::BackendId;

/// The id of this backend in every type of `rachi-pkg-core`.
pub const BACKEND: &str = "flatpak";

/// The remote used when the manifest names none.
pub const DEFAULT_REMOTE: &str = "flathub";

pub(crate) fn backend_id() -> BackendId {
    BackendId::new(BACKEND).expect("`flatpak` is a valid backend id")
}
