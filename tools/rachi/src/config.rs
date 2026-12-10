//! `rachi config`: RachiOS's own configuration files, read and changed by key.

use clap::Subcommand;
use rachi_agent::{AgentError, DryRunFlag, Report};
use serde_json::Value;

use crate::errors::deferred;

const MODULE: &str = "rachi.config";

#[derive(Subcommand)]
pub enum Command {
    /// Print the value of a key
    Get { key: String },
    /// Set a key in the user's layer
    Set {
        key: String,
        value: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Check every configuration file against its schema
    Validate,
    /// Show where the user's layer differs from the defaults
    Diff,
    /// Drop a key, or everything, from the user's layer
    Reset {
        key: Option<String>,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

pub fn run(_command: &Command) -> Result<Report<Value>, AgentError> {
    Err(deferred(MODULE))
}

pub fn schema() -> Result<Value, AgentError> {
    Err(deferred(MODULE))
}
