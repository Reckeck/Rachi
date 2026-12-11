//! `rachi module`: the installed modules and which of them are enabled.
//!
//! A skeleton: the commands and their arguments are here; each answers
//! `module.deferred` until `rachi-module` can read a manifest.

use clap::Subcommand;
use rachi_agent::{AgentError, DryRunFlag, Report, ids};

/// The module every system has: named when a command is about no single one.
const ALWAYS_PRESENT: &str = "pkg.pacman";

#[derive(Subcommand)]
pub enum Command {
    /// List the installed modules and whether each is enabled
    List,
    /// Describe one module
    Info {
        /// The module, `<kind>.<id>`
        module: String,
    },
    /// Enable a module
    Enable {
        /// The module, `<kind>.<id>`
        module: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Disable a module; its data stays
    Disable {
        /// The module, `<kind>.<id>`
        module: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

pub fn run(command: &Command) -> Result<Report<()>, AgentError> {
    let module: &str = match command {
        Command::List => ALWAYS_PRESENT,
        Command::Info { module }
        | Command::Enable { module, .. }
        | Command::Disable { module, .. } => module,
    };
    Err(
        AgentError::new(ids::MODULE_DEFERRED, "rachi module is not written yet")
            .detail("module", module),
    )
}
