//! `rachi-pkg-core`: packages from several sources behind one trait.
//!
//! A backend installs, removes and lists the packages of one source. The
//! engine compares the manifest with what the backends report and carries
//! out the difference; the transaction and the privileges live behind a
//! port, not here.
//!
//! A skeleton: the modules are declared and empty until their tasks fill
//! them (see the README).

pub mod backend;
pub mod contract;
pub mod diff;
pub mod engine;
pub mod errors;
pub mod manifest;
pub mod mem;
pub mod plan;
pub mod process;
pub mod protocol;
pub mod serve;
pub mod types;
