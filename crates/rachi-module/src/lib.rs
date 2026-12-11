//! `rachi-module`: the variable parts of the system as modules.
//!
//! A module is one implementation of a kind (`pkg.flatpak`, `fs.btrfs`). It
//! ships a manifest; the system and the user each keep a list of the enabled
//! ones.
//!
//! `registry` reads what is installed, `enabled` the two lists of what is
//! on, `ops` plans an enable or a disable without doing it.

pub mod enabled;
pub mod errors;
pub mod manifest;
pub mod ops;
pub mod registry;
