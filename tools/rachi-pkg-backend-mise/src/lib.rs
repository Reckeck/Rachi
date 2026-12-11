//! The package backend `pkg.mise`: tools managed by `mise`, in the global
//! configuration of the user.
//!
//! [`MiseBackend`] implements `PkgBackend` over a `Host`, so the same code
//! runs over the real tool and over a model of it. It never runs as root.
//!
//! - [`names`] and [`spec`]: what may be given to the tool, and the tool
//!   argument `name[url=…,checksum=…]@version` built from a package;
//! - [`command`]: the command lines, nothing else;
//! - [`listing`]: the JSON of `mise ls` and `mise outdated`, parsed;
//! - [`failure`]: what a failed command turned out to be;
//! - [`progress`]: the lines of a change as progress steps;
//! - [`backend`]: the trait over all of it.

pub mod backend;
pub mod command;
pub mod failure;
pub mod listing;
pub mod names;
pub mod progress;
pub mod spec;

pub use backend::MiseBackend;

use rachi_pkg_core::types::BackendId;

/// The id of this backend in every type of `rachi-pkg-core`.
pub const BACKEND: &str = "mise";

pub(crate) fn backend_id() -> BackendId {
    BackendId::new(BACKEND).expect("`mise` is a valid backend id")
}
