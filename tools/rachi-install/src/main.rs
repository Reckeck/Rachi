//! `rachi-install`: the installer without a user interface. Wiring only.

mod errors;
mod install;

use std::fs::OpenOptions;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clap::{Parser, Subcommand, ValueEnum};
use install_model::InstallConfig;
use install_sys::{LivePaths, Real};
use rachi_agent::{
    AgentError, DryRunFlag, OutputFlags, Report, emit, errors_schema, ids, output_schema,
};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = "rachi-install",
    version,
    about = "Installs RachiOS from an answer file",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    #[command(flatten)]
    dry_run: DryRunFlag,
    /// The answer file (TOML); its schema: `rachi-install schema answers`
    #[arg(long)]
    answers: Option<String>,
    /// Confirm that the target disk is erased
    #[arg(long)]
    yes: bool,
    /// Go on with the installation that failed or was stopped in this live session
    #[arg(long)]
    resume: bool,
    /// Package repository to install from (default: the one on the live medium)
    #[arg(long)]
    repository: Option<String>,
    /// Extra kernel argument of the installed system, e.g. a serial console on a test machine; repeatable
    #[arg(long = "kernel-arg", value_name = "ARG")]
    kernel_args: Vec<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List the packages an installation may put on the disk; the live medium is built from this
    Packages,
    /// Print a JSON Schema: of the answer file, the output, the state file or the error ids
    Schema {
        #[arg(value_enum)]
        name: SchemaName,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
    Errors,
    Answers,
    Install,
    State,
}

fn schema(name: SchemaName) -> Value {
    match name {
        SchemaName::Errors => errors_schema(&errors::catalog()),
        SchemaName::Answers => output_schema::<InstallConfig>(),
        SchemaName::Install => output_schema::<install::InstallOutput>(),
        SchemaName::State => output_schema::<install::State>(),
    }
}

fn install(cli: &Cli) -> Result<Report<install::InstallOutput>, AgentError> {
    let request = install::Request {
        answers: cli.answers.clone(),
        yes: cli.yes,
        dry_run: cli.dry_run.dry_run,
        resume: cli.resume,
        repository: cli.repository.clone(),
        target: None,
        kernel_args: cli.kernel_args.clone(),
    };
    let writes = !request.dry_run && request.yes;
    if writes && !Real::is_root() {
        return Err(AgentError::new(
            ids::AUTH_REQUIRED,
            "an installation needs root: run it with sudo",
        ));
    }
    let mut log: Box<dyn Write> = if writes {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(LivePaths::log_file());
        Box::new(file.map_err(AgentError::internal)?)
    } else {
        Box::new(std::io::sink())
    };
    // Ctrl-C or a polite kill stop the installation at the next step instead
    // of tearing it down mid-write; what is mounted is released on the way out.
    let cancel = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&cancel)).map_err(AgentError::internal)?;
    }
    install::run(&request, &mut Real, &cancel, &mut log)
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let json = cli.output.json;
    let code = match &cli.command {
        Some(Command::Schema { name }) => {
            let printed: Result<Report<Value>, AgentError> = Ok(Report::ok(schema(*name), ""));
            emit(printed, true)
        }
        Some(Command::Packages) => {
            let packages = install_plan::repository_packages(&install_model::Session::default().wm);
            let text = packages.join("\n");
            emit(Ok::<_, AgentError>(Report::ok(packages, text)), json)
        }
        None => emit(install(&cli), json),
    };
    code.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_ids_are_the_published_ones() {
        insta::assert_json_snapshot!(schema(SchemaName::Errors));
    }
}
