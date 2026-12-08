//! `rachi-vbox`: test machines in VirtualBox. Wiring only.

mod errors;
mod machine;
mod runner;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use rachi_agent::{
    AgentError, DryRunFlag, OutputFlags, Report, emit, errors_schema, output_schema,
};
use serde_json::Value;

use machine::{Check, Files, Snapshot, Spec, Typed, VboxOutput};
use runner::{Real, Recorder, Runner};

#[derive(Parser)]
#[command(name = "rachi-vbox", version, about = "Test machines in VirtualBox")]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    #[command(flatten)]
    dry_run: DryRunFlag,
    /// Name of the machine
    #[arg(long, global = true, default_value = "rachios-test")]
    name: String,
    /// Directory the machines live in; the machine's own folder is <dir>/<name>
    #[arg(long, global = true, env = "RACHI_VBOX_DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a machine with an empty disk, optionally with an image in its drive
    Create {
        /// Image to boot from (an .iso)
        #[arg(long)]
        image: Option<PathBuf>,
        #[arg(long, default_value_t = 4096)]
        memory_mb: u32,
        #[arg(long, default_value_t = 4)]
        cpus: u32,
        #[arg(long, default_value_t = 64)]
        disk_gb: u32,
        /// Turn 3D acceleration off
        #[arg(long)]
        no_3d: bool,
    },
    /// Put an image into the drive, or take it out to boot from the disk
    Image {
        /// The image; without it the drive is emptied
        path: Option<PathBuf>,
    },
    /// Start the machine
    Start {
        /// Without a window
        #[arg(long)]
        headless: bool,
    },
    /// Ask the guest to shut down
    Stop {
        /// Cut the power instead
        #[arg(long)]
        force: bool,
    },
    /// Show the machine's state
    Status,
    /// Save what is on the machine's screen as a PNG
    Screenshot { file: PathBuf },
    /// Type on the machine's keyboard
    Type {
        /// The text to type
        text: Option<String>,
        /// Type a file's content instead: for passphrases
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Press Enter afterwards
        #[arg(long)]
        enter: bool,
    },
    /// Send raw keyboard scancodes (set 1, hex), e.g. Super+T: e0 5b 14 94 e0 db
    Press {
        #[arg(required = true)]
        scancodes: Vec<String>,
    },
    /// Show the last lines of the guest's serial console
    Console {
        #[arg(long, default_value_t = 40)]
        lines: usize,
    },
    /// Take, restore or list snapshots of the machine
    Snapshot {
        #[arg(value_enum)]
        action: SnapshotAction,
        /// Name of the snapshot, for take and restore
        label: Option<String>,
    },
    /// Start the machine, wait for a text on its console, take a screenshot, power off
    Check {
        /// Text the guest must print on its serial console
        #[arg(long, default_value = "Graphical Interface")]
        expect: String,
        #[arg(long, default_value_t = 300)]
        seconds: u64,
        /// Seconds to let the session draw before the screenshot
        #[arg(long, default_value_t = 30)]
        settle: u64,
        /// Show the machine's window while it is checked
        #[arg(long)]
        window: bool,
        /// Where to save the screenshot
        #[arg(long)]
        screenshot: Option<PathBuf>,
        /// Leave the machine running afterwards
        #[arg(long)]
        keep_running: bool,
    },
    /// Delete the machine with its disk and snapshots
    Delete,
    /// Print the JSON Schema of the output, or of the error ids
    Schema {
        #[arg(value_enum)]
        name: SchemaName,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SnapshotAction {
    Take,
    Restore,
    List,
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
    Errors,
    Output,
}

fn directory(cli: &Cli) -> Result<PathBuf, AgentError> {
    cli.dir.clone().ok_or_else(|| {
        AgentError::new(
            errors::DIRECTORY_REQUIRED,
            "say where the machines live: --dir <dir> or RACHI_VBOX_DIR",
        )
    })
}

/// VirtualBox resolves relative paths against its own directory, not ours.
fn absolute(path: &std::path::Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn act(cli: &Cli, runner: &mut dyn Runner) -> Result<Report<VboxOutput>, AgentError> {
    let name = cli.name.as_str();
    match &cli.command {
        Command::Create {
            image,
            memory_mb,
            cpus,
            disk_gb,
            no_3d,
        } => {
            let spec = Spec {
                name: name.to_owned(),
                directory: absolute(&directory(cli)?),
                image: image.as_deref().map(absolute),
                memory_mb: *memory_mb,
                cpus: *cpus,
                disk_gb: *disk_gb,
                accelerate_3d: !no_3d,
            };
            machine::create(runner, &spec)
        }
        Command::Image { path } => {
            machine::image(runner, name, path.as_deref().map(absolute).as_deref())
        }
        Command::Start { headless } => machine::start(runner, name, *headless),
        Command::Stop { force } => machine::stop(runner, name, *force),
        Command::Status => machine::status(runner, name),
        Command::Screenshot { file } => machine::screenshot(runner, name, &absolute(file)),
        Command::Type { text, file, enter } => {
            let typed = match (text, file) {
                (Some(value), _) => Some(Typed::Text(value)),
                (None, Some(path)) => Some(Typed::File(path)),
                (None, None) => None,
            };
            machine::type_keys(runner, name, typed, *enter)
        }
        Command::Press { scancodes } => machine::press(runner, name, scancodes),
        Command::Console { lines } => {
            let file = Files::new(&directory(cli)?, name).console();
            machine::console(runner, name, &file, *lines)
        }
        Command::Snapshot { action, label } => {
            let label = || {
                label.as_deref().ok_or_else(|| {
                    AgentError::invalid_input("name the snapshot: snapshot take <label>")
                        .detail("argument", "label")
                })
            };
            let action = match action {
                SnapshotAction::Take => Snapshot::Take(label()?),
                SnapshotAction::Restore => Snapshot::Restore(label()?),
                SnapshotAction::List => Snapshot::List,
            };
            machine::snapshot(runner, name, action)
        }
        Command::Check {
            expect,
            seconds,
            settle,
            window,
            screenshot,
            keep_running,
        } => {
            let console = Files::new(&directory(cli)?, name).console();
            let request = Check {
                name,
                console: &console,
                expect,
                seconds: *seconds,
                settle: *settle,
                headless: !window,
                screenshot: screenshot.as_deref(),
                keep_running: *keep_running,
            };
            let mut read = |path: &std::path::Path| {
                std::fs::read(path)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default()
            };
            machine::check(runner, &request, &mut read, &mut std::thread::sleep)
        }
        Command::Delete => machine::delete(runner, name),
        Command::Schema { .. } => unreachable!("handled before a runner is made"),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.output.json;
    let code = match &cli.command {
        Command::Schema { name } => {
            let document = match name {
                SchemaName::Errors => errors_schema(&errors::catalog()),
                SchemaName::Output => output_schema::<VboxOutput>(),
            };
            let printed: Result<Report<Value>, AgentError> = Ok(Report::ok(document, ""));
            emit(printed, true)
        }
        _ if cli.dry_run.dry_run => emit(act(&cli, &mut Recorder::default()), json),
        _ => emit(act(&cli, &mut Real::default()), json),
    };
    code.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_ids_are_the_published_ones() {
        insta::assert_json_snapshot!(errors_schema(&errors::catalog()));
    }

    #[test]
    fn the_command_line_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
