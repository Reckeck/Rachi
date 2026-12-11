//! The agent contract shared by every RachiOS binary.
//!
//! An agent reads the exit code first and the error `id` second; it never parses
//! prose. This crate is the single implementation of that surface: the exit code
//! table, the error envelope printed under `--json`, the catalogue of error ids
//! and the published schemas. A binary that invents its own exit code or its own
//! error shape breaks the contract for every caller.

mod catalog;
mod error;
mod exit;
mod flags;
mod output;
mod parse;
mod schema;
pub mod testing;

pub use catalog::{CORE_ERRORS, DetailField, ErrorCatalog, ErrorSpec, ids};
pub use error::{AgentError, ErrorBody, ErrorEnvelope};
pub use exit::ExitCode;
pub use flags::{DryRunFlag, OutputFlags};
pub use output::{Report, emit, emit_to};
pub use parse::parse;
pub use schema::{errors_schema, output_schema};
