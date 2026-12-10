//! The error ids of `rachi`, declared once and registered in one catalogue.

use rachi_agent::{AgentError, ErrorCatalog, ids};
use serde_json::Value;

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core()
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
    let _ = catalog();
    Err(deferred("rachi.schema"))
}
