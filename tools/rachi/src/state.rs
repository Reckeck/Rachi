//! `rachi state`: what the system is, for an agent that is about to change it.

use rachi_agent::{AgentError, Report};
use serde_json::Value;

use crate::errors::deferred;

const MODULE: &str = "rachi.state";

pub fn run() -> Result<Report<Value>, AgentError> {
    Err(deferred(MODULE))
}

pub fn schema() -> Result<Value, AgentError> {
    Err(deferred(MODULE))
}
