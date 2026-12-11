//! `rachi pkg`: packages from every enabled source.
//!
//! A skeleton: the commands and their arguments are here so that scripts and
//! tests can be written against them; each answers `module.deferred` until
//! the engine behind it exists.

use clap::{Args, Subcommand};
use rachi_agent::{AgentError, DryRunFlag, Report, ids};

/// The backend every system has; the one a command means when none is named.
const DEFAULT_BACKEND: &str = "pacman";

#[derive(Args)]
pub struct Source {
    /// Use this source only: the id of an enabled package module
    #[arg(long, value_name = "ID")]
    pub via: Option<String>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Search the catalogues of the sources
    Search {
        query: String,
        #[command(flatten)]
        source: Source,
    },
    /// Describe one package
    Info {
        package: String,
        #[command(flatten)]
        source: Source,
    },
    /// List the installed packages
    List {
        #[command(flatten)]
        source: Source,
    },
    /// Show where the system differs from the manifest
    Diff {
        #[command(flatten)]
        source: Source,
    },
    /// Install packages and add them to the manifest
    Install {
        #[arg(required = true)]
        packages: Vec<String>,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Remove packages and drop them from the manifest
    Remove {
        #[arg(required = true)]
        packages: Vec<String>,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Update the installed packages
    Update {
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Bring the system to the manifest
    Sync {
        /// Also remove what was installed from the manifest and is no longer in it
        #[arg(long)]
        prune: bool,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

impl Command {
    fn source(&self) -> &Source {
        match self {
            Self::Search { source, .. }
            | Self::Info { source, .. }
            | Self::List { source }
            | Self::Diff { source }
            | Self::Install { source, .. }
            | Self::Remove { source, .. }
            | Self::Update { source, .. }
            | Self::Sync { source, .. } => source,
        }
    }
}

pub fn run(command: &Command) -> Result<Report<()>, AgentError> {
    let backend = command.source().via.as_deref().unwrap_or(DEFAULT_BACKEND);
    Err(
        AgentError::new(ids::MODULE_DEFERRED, "rachi pkg is not written yet")
            .detail("module", format!("pkg.{backend}")),
    )
}
