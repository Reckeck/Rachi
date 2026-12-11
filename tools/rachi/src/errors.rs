//! The error ids of `rachi`, gathered in one catalogue.
//!
//! An id is declared in the crate that raises it; this is the one place that
//! lists them all, and `rachi schema errors` prints it.

use rachi_agent::{AgentError, ErrorCatalog, errors_schema};
use serde_json::Value;

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core()
        .with(rachi_config::ERRORS)
        .with(rachi_snap::errors::ALL)
        .with(rachi_snap::btrfs::errors::ALL)
        .with(rachi_tx::errors::ALL)
        .with(rachi_module::errors::ALL)
        .with(rachi_pkg_core::errors::ALL)
        .with(rachi_ipc::types::errors::ALL)
}

pub fn schema() -> Result<Value, AgentError> {
    Ok(errors_schema(&catalog()))
}
