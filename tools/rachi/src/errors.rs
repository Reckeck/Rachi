//! The error ids of `rachi`, gathered in one catalogue.
//!
//! An id is declared in the crate that raises it; this is the one place that
//! lists them all, and `rachi schema errors` prints it.

use rachi_agent::{AgentError, ErrorCatalog, errors_schema, ids};
use serde_json::Value;

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core()
        .with(rachi_config::ERRORS)
        .with(rachi_snap::errors::ALL)
        .with(rachi_tx::errors::ALL)
}

/// The answer of a command that is declared but not written yet.
pub fn deferred(module: &str) -> AgentError {
    AgentError::new(
        ids::MODULE_DEFERRED,
        format!("{module} is not implemented yet"),
    )
    .detail("module", module)
}

pub fn schema() -> Result<Value, AgentError> {
    Ok(errors_schema(&catalog()))
}
