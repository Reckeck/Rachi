//! `rachi-module`: the variable parts of the system as modules.
//!
//! A module is one implementation of a kind (`pkg.flatpak`, `fs.btrfs`). It
//! ships a manifest; the system and the user each keep a list of the enabled
//! ones.
//!
//! A skeleton: the modules are declared and empty until their tasks fill
//! them (see the README).

pub mod enabled;
pub mod manifest;
pub mod ops;
pub mod registry;
