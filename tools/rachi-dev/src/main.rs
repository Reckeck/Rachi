//! `rachi-dev`: developer tooling of the monorepo. Wiring only; each command
//! lives in its own module.

mod affected;
mod deps;
mod errors;
mod lint;
mod testmap;
mod vcs;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use rachi_agent::{AgentError, OutputFlags, Report, emit, errors_schema, output_schema};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = "rachi-dev",
    version,
    about = "Developer tooling of the RachiOS monorepo"
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check that libraries do not depend on tools and tools not on tools
    Deps {
        /// Cargo.toml of the workspace (default: the current directory's)
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
    /// Find literal system paths outside the platform crates
    Lint {
        /// Repository root holding `crates/` and `tools/` (default: current directory)
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// List the workspace packages a change can affect
    Affected {
        /// Revision to compare with (default: trunk() for jj, origin/development for git)
        #[arg(long)]
        base: Option<String>,
        /// Changed files, instead of asking the VCS
        #[arg(long, num_args = 1..)]
        files: Vec<String>,
        /// Cargo.toml of the workspace (default: the current directory's)
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
    /// Print the JSON Schema of a command's output, or of the error ids
    Schema {
        #[arg(value_enum)]
        name: SchemaName,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
    Errors,
    Deps,
    Lint,
    Affected,
}

fn schema(name: SchemaName) -> Value {
    match name {
        SchemaName::Errors => errors_schema(&errors::catalog()),
        SchemaName::Deps => output_schema::<deps::DepsOutput>(),
        SchemaName::Lint => output_schema::<lint::LintOutput>(),
        SchemaName::Affected => output_schema::<affected::AffectedOutput>(),
    }
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let json = cli.output.json;
    let code = match cli.command {
        Command::Deps { manifest_path } => emit(deps::run(manifest_path.as_deref()), json),
        Command::Lint { root } => emit(lint::run(root.as_deref()), json),
        Command::Affected {
            base,
            files,
            manifest_path,
        } => {
            let args = affected::AffectedArgs {
                base: base.as_deref(),
                files: &files,
                manifest_path: manifest_path.as_deref(),
            };
            emit(affected::run(&args), json)
        }
        Command::Schema { name } => {
            let printed: Result<Report<Value>, AgentError> = Ok(Report::ok(schema(name), ""));
            emit(printed, true)
        }
    };
    code.into()
}
