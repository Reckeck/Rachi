//! `rachi tx`: a change to the system that can be taken back as a whole.

use clap::{Subcommand, ValueEnum};
use rachi_agent::{AgentError, DryRunFlag, Report};
use serde_json::Value;

use crate::errors::deferred;

const MODULE: &str = "rachi.tx";

#[derive(Clone, Copy, ValueEnum)]
pub enum Who {
    User,
    Agent,
    App,
}

#[derive(Subcommand)]
pub enum Command {
    /// Open a transaction: snapshot the system before it is changed
    Begin {
        /// Who opens the transaction
        #[arg(long, value_enum, default_value = "user")]
        who: Who,
        /// What the transaction is for
        #[arg(long, default_value = "")]
        description: String,
        /// Take the home directories into the transaction as well
        #[arg(long)]
        home: bool,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Keep the changes of the open transaction
    Commit {
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Take back the open transaction, or a closed one named by its id
    Rollback {
        id: Option<String>,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// List the transactions the snapshots still remember
    List,
}

pub fn run(_command: &Command) -> Result<Report<Value>, AgentError> {
    Err(deferred(MODULE))
}

pub fn schema() -> Result<Value, AgentError> {
    Err(deferred(MODULE))
}
