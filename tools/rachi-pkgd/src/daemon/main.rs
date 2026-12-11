//! `rachi-pkgd`: the package daemon of a user.

use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use rachi_agent::{AgentError, OutputFlags, emit};
use rachi_ipc::server::{Options, Server, Stopper};
use rachi_paths::{SystemPaths, UserPaths};
use rachi_pkgd::daemon::backends::SystemSources;
use rachi_pkgd::daemon::helper::Bus;
use rachi_pkgd::daemon::topics::{Daemon, SERVICE};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

const TICK: Duration = Duration::from_millis(500);

#[derive(Parser)]
#[command(
    name = "rachi-pkgd",
    version,
    about = "Runs package operations for the programs of one user"
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    /// Make the socket here instead of in the runtime directory of the user
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// The listening socket is standard input: the service manager made it
    #[arg(long, conflicts_with = "socket")]
    socket_on_stdin: bool,
    /// End when nobody was connected and nothing ran for this long
    #[arg(long, value_name = "SECONDS")]
    exit_when_idle: Option<u64>,
}

fn server(cli: &Cli, user: &UserPaths, daemon: &Daemon) -> Result<Server, AgentError> {
    let service = Arc::new(daemon.clone());
    if cli.socket_on_stdin {
        let listener = std::io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .map(UnixListener::from)
            .map_err(AgentError::internal)?;
        return Ok(Server::on(listener, service, Options::default()));
    }
    let path = match &cli.socket {
        Some(path) => path.clone(),
        None => user.socket(SERVICE).ok_or_else(|| {
            AgentError::invalid_input(
                "there is no runtime directory (XDG_RUNTIME_DIR): name the socket with --socket",
            )
        })?,
    };
    Server::bind(&path, service, Options::default())
        .map_err(|cause| AgentError::internal(format!("{}: {cause}", path.display())))
}

/// Ends the server once nothing runs any more.
fn stop_after_work(daemon: &Daemon, stopper: &Stopper) {
    daemon.stop();
    while daemon.is_working() {
        thread::sleep(TICK);
    }
    stopper.stop();
}

fn stop_when_idle(daemon: &Daemon, stopper: &Stopper, limit: Duration) {
    let mut since = Instant::now();
    while since.elapsed() < limit {
        thread::sleep(TICK.min(limit));
        if stopper.connections() > 0 || daemon.is_working() {
            since = Instant::now();
        }
    }
    stop_after_work(daemon, stopper);
}

fn run(cli: &Cli) -> Result<(), AgentError> {
    let user = UserPaths::from_env()
        .ok_or_else(|| AgentError::internal("the home directory is not known: HOME is not set"))?;
    let programs = std::env::current_exe()
        .ok()
        .and_then(|program| program.parent().map(PathBuf::from))
        .ok_or_else(|| AgentError::internal("the directory of this program is not known"))?;
    let may_ask = Arc::new(AtomicBool::new(false));
    let daemon = Daemon::new(
        SystemSources::new(
            SystemPaths::default(),
            user.clone(),
            programs,
            Bus::System,
            Arc::clone(&may_ask),
        ),
        may_ask,
    );
    let server = server(cli, &user, &daemon)?;
    daemon.publish_through(server.publisher());

    let mut signals = Signals::new([SIGINT, SIGTERM]).map_err(AgentError::internal)?;
    let (stopping, stopper) = (daemon.clone(), server.stopper());
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            stop_after_work(&stopping, &stopper);
        }
    });
    if let Some(seconds) = cli.exit_when_idle {
        let (daemon, stopper) = (daemon.clone(), server.stopper());
        thread::spawn(move || stop_when_idle(&daemon, &stopper, Duration::from_secs(seconds)));
    }
    server.run();
    Ok(())
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => emit::<()>(Err(error), cli.output.json).into(),
    }
}
