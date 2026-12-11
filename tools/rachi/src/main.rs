//! `rachi`: the command line of RachiOS. Wiring only; each command lives in its module.

mod config;
mod doctor;
mod errors;
mod module;
mod pkg;
#[cfg(debug_assertions)]
mod sandbox;
mod state;
mod tx;

#[cfg(debug_assertions)]
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use rachi_agent::{AgentError, OutputFlags, Report, emit};
use rachi_host::{Host, RealHost};
use rachi_paths::SystemPaths;
use rachi_snap::SnapshotFs;
use rachi_snap::btrfs::Btrfs;
use serde_json::Value;

/// Which snapshots a command works on (tests only).
#[cfg(debug_assertions)]
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FsChoice {
    /// The snapshots of the installed system
    Btrfs,
    /// Snapshots in memory, kept in a file under `--root`; no command of the machine is run
    Mem,
}

/// The system a command works on: where it is, and how it is reached.
pub struct Environment {
    pub system: SystemPaths,
    relocated: bool,
    sandboxed: bool,
    #[cfg(debug_assertions)]
    uid: Option<u32>,
}

impl Environment {
    /// A temporary root moves the files only: the snapshot tool and the
    /// other commands would still act on the machine itself. A command that
    /// needs them therefore wants the sandbox as well.
    fn refuse_half_a_sandbox(&self) -> Result<(), AgentError> {
        if self.relocated && !self.sandboxed {
            return Err(AgentError::invalid_input(
                "--root moves the files only; this command also needs --fs mem",
            )
            .detail("argument", "--root")
            .detail("expected", "--root <dir> --fs mem"));
        }
        Ok(())
    }

    /// The machine the commands run on and the files live on.
    pub fn host(&self) -> Result<Box<dyn Host>, AgentError> {
        self.refuse_half_a_sandbox()?;
        Ok(self.reader())
    }

    /// The machine for a command that only reads it. A temporary root alone
    /// moves the files and the questions still go to the machine; in the
    /// sandbox none does.
    pub fn reader(&self) -> Box<dyn Host> {
        #[cfg(debug_assertions)]
        if self.sandboxed {
            return Box::new(sandbox::SandboxHost::new(self.system.root(), self.uid));
        }
        Box::new(RealHost)
    }

    /// The snapshots of the system.
    pub fn snapshots(&self) -> Result<Box<dyn SnapshotFs>, AgentError> {
        self.refuse_half_a_sandbox()?;
        #[cfg(debug_assertions)]
        if self.sandboxed {
            return Ok(Box::new(sandbox::SandboxFs::new(self.system.root())));
        }
        Ok(Box::new(Btrfs::new(self.host()?, &self.system)))
    }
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
    /// The snapshots to work on (tests only, absent from a release build)
    #[cfg(debug_assertions)]
    #[arg(long, global = true, hide = true, value_enum, requires = "root")]
    fs: Option<FsChoice>,
    /// The uid the permission checks see (tests only, absent from a release build)
    #[cfg(debug_assertions)]
    #[arg(long, global = true, hide = true, value_name = "UID", requires = "fs")]
    euid: Option<u32>,
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    #[cfg(debug_assertions)]
    fn environment(&self) -> Environment {
        let root = self.root.clone();
        let sandboxed = self.fs == Some(FsChoice::Mem);
        Environment {
            relocated: root.is_some(),
            system: root.map_or_else(SystemPaths::default, SystemPaths::new),
            sandboxed,
            uid: self.euid.filter(|_| sandboxed),
        }
    }

    #[cfg(not(debug_assertions))]
    fn environment(&self) -> Environment {
        Environment {
            relocated: false,
            system: SystemPaths::default(),
            sandboxed: false,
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
    /// Search, install and remove packages; bring the system to the manifest
    Pkg {
        #[command(subcommand)]
        command: pkg::Command,
    },
    /// List, enable and disable modules
    Module {
        #[command(subcommand)]
        command: module::Command,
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
    Modules,
    Packages,
}

fn schema(name: SchemaName) -> Result<Report<Value>, AgentError> {
    let document = match name {
        SchemaName::Errors => errors::schema(),
        SchemaName::State => state::schema(),
        SchemaName::Doctor => doctor::schema(),
        SchemaName::Tx => tx::schema(),
        SchemaName::Config => config::schema(),
        SchemaName::Modules => module::schema(),
        SchemaName::Packages => pkg::schema(),
    }?;
    Ok(Report::ok(document, ""))
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let json = cli.output.json;
    let environment = cli.environment();
    let code = match &cli.command {
        Command::State => emit(state::run(&environment), json),
        Command::Doctor(arguments) => emit(doctor::run(arguments, &environment), json),
        Command::Tx { command } => emit(tx::run(command, &environment), json),
        Command::Config { command } => emit(config::run(command, &environment), json),
        Command::Pkg { command } => emit(pkg::run(command, &environment, json), json),
        Command::Module { command } => emit(module::run(command, &environment), json),
        Command::Schema { name } => match schema(*name) {
            Ok(report) => emit(Ok(report), true),
            failed => emit(failed, json),
        },
    };
    code.into()
}
