//! `rachi-pkg-helper`: changes system packages as root. The system bus starts
//! it on the first call; it ends by itself when nobody calls any more.

use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use clap::Parser;
use rachi_agent::{AgentError, OutputFlags, emit};
use rachi_dbus::polkit::SystemAuthority;
use rachi_host::{Host, RealHost};
use rachi_paths::SystemPaths;
use rachi_pkgd::helper::service::{BUS_NAME, Helper, Keeper, OBJECT_PATH, RealSteps, leave};
use rachi_pkgd::mailbox::Mailbox;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use zbus::{Connection, block_on};

const TICK: Duration = Duration::from_secs(1);
const IDLE_LIMIT: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(
    name = "rachi-pkg-helper",
    version,
    about = "Changes system packages for rachi-pkgd; started by the system bus"
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
}

enum Wake {
    Tick,
    Stop,
}

/// What wakes the main loop: the clock and the signals, from their threads.
fn wakes() -> Result<Arc<Mailbox<Wake>>, AgentError> {
    let mailbox = Arc::new(Mailbox::default());
    let mut signals = Signals::new([SIGINT, SIGTERM]).map_err(AgentError::internal)?;
    let stops = Arc::clone(&mailbox);
    thread::spawn(move || {
        for _ in signals.forever() {
            stops.put(Wake::Stop);
        }
    });
    let ticks = Arc::clone(&mailbox);
    thread::spawn(move || {
        loop {
            thread::sleep(TICK);
            ticks.put(Wake::Tick);
        }
    });
    Ok(mailbox)
}

async fn until_not_needed(keeper: &Keeper, wakes: &Mailbox<Wake>) {
    loop {
        match wakes.take().await {
            Wake::Stop => return,
            Wake::Tick if keeper.idle() >= IDLE_LIMIT => return,
            Wake::Tick => {}
        }
    }
}

async fn serve() -> Result<(), AgentError> {
    let wakes = wakes()?;
    let connection = Connection::system().await.map_err(AgentError::internal)?;
    let helper = Helper::new(
        SystemAuthority::new(connection.clone()),
        Arc::new(|| Box::new(RealSteps::new(SystemPaths::default()))),
    );
    let keeper = helper.keeper();
    connection
        .object_server()
        .at(OBJECT_PATH, helper)
        .await
        .map_err(AgentError::internal)?;
    connection
        .request_name(BUS_NAME)
        .await
        .map_err(AgentError::internal)?;
    until_not_needed(&keeper, &wakes).await;
    keeper.stop();
    connection
        .release_name(BUS_NAME)
        .await
        .map_err(AgentError::internal)?;
    while keeper.is_working() {
        wakes.take().await;
    }
    leave::<SystemAuthority>(connection).await;
    Ok(())
}

fn run() -> Result<(), AgentError> {
    if RealHost.effective_uid() != 0 {
        return Err(AgentError::invalid_input(
            "the helper is started by the system bus as root, not by hand",
        ));
    }
    block_on(serve())
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => emit::<()>(Err(error), cli.output.json).into(),
    }
}
