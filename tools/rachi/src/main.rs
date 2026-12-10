//! `rachi`: the command line of RachiOS. Wiring only; each command lives in its module.

mod config;
mod doctor;
mod errors;
mod state;
mod tx;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use rachi_agent::{AgentError, OutputFlags, Report, emit};
use rachi_paths::SystemPaths;
use serde_json::Value;

/// Where the system a command works on is.
pub struct Environment {
    pub system: SystemPaths,
}

#[derive(Parser)]
#[command(
    name = "rachi",
    version,
    about = "Inspects and changes a RachiOS system"
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    /// Work on the system under this directory (tests only, absent from a release build)
    #[cfg(debug_assertions)]
    #[arg(long, global = true, hide = true, value_name = "DIR")]
    root: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    #[cfg(debug_assertions)]
    fn root(&self) -> Option<PathBuf> {
        self.root.clone()
    }

    #[cfg(not(debug_assertions))]
    fn root(&self) -> Option<PathBuf> {
        None
    }

    fn environment(&self) -> Environment {
        Environment {
            system: self
                .root()
                .map_or_else(SystemPaths::default, SystemPaths::new),
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Describe the system: versions, hardware, how it was installed, failed units
    State,
    /// Check the system's health
    Doctor(doctor::Arguments),
    /// Open, keep or take back a transaction
    Tx {
        #[command(subcommand)]
        command: tx::Command,
    },
    /// Read and change RachiOS's own configuration
    Config {
        #[command(subcommand)]
        command: config::Command,
    },
    /// Print a JSON Schema: of a command's output or of the error ids
    Schema {
        #[arg(value_enum)]
        name: SchemaName,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
    Errors,
    State,
    Doctor,
    Tx,
    Config,
}

fn schema(name: SchemaName) -> Result<Report<Value>, AgentError> {
    let document = match name {
        SchemaName::Errors => errors::schema(),
        SchemaName::State => state::schema(),
        SchemaName::Doctor => doctor::schema(),
        SchemaName::Tx => tx::schema(),
        SchemaName::Config => config::schema(),
    }?;
    Ok(Report::ok(document, ""))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.output.json;
    let environment = cli.environment();
    let code = match &cli.command {
        Command::State => emit(state::run(&environment), json),
        Command::Doctor(arguments) => emit(doctor::run(arguments), json),
        Command::Tx { command } => emit(tx::run(command), json),
        Command::Config { command } => emit(config::run(command, &environment), json),
        Command::Schema { name } => match schema(*name) {
            Ok(report) => emit(Ok(report), true),
            failed => emit(failed, json),
        },
    };
    code.into()
}
