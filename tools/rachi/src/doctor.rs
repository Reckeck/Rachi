//! `rachi doctor`: checks of the system's health and, on request, their fixes.

use clap::Args;
use rachi_agent::{AgentError, DryRunFlag, Report};
use serde_json::Value;

use crate::errors::deferred;

const MODULE: &str = "rachi.doctor";

#[derive(Args)]
pub struct Arguments {
    /// Apply the fixes that are safe to apply without asking
    #[arg(long)]
    pub fix: bool,
    #[command(flatten)]
    pub dry_run: DryRunFlag,
}

pub fn run(_arguments: &Arguments) -> Result<Report<Value>, AgentError> {
    Err(deferred(MODULE))
}

pub fn schema() -> Result<Value, AgentError> {
    Err(deferred(MODULE))
}
