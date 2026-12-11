//! `rachi-pkg-backend-mem`: packages in memory, for the tests of the
//! daemon, as a process the package daemon starts. It speaks the backend
//! protocol over the standard streams through `rachi_pkg_core::serve`.

mod backend;
mod faults;
mod state;

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use rachi_pkg_core::mem::{MemBackend, Offer, Snapshot};
use rachi_pkg_core::serve::serve;
use rachi_pkg_core::types::BackendId;

use backend::FileBacked;
use faults::Faults;

#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Where the packages that are installed and offered are kept; a new
    /// process sees what the last one did.
    #[arg(long, env = "RACHI_PKG_MEM_STATE")]
    state: PathBuf,

    /// The id the backend says it is.
    #[arg(long, default_value = "mem", env = "RACHI_PKG_MEM_ID")]
    id: String,

    /// A package the source offers, `name=version`; put in the state file
    /// when it is made, not later.
    #[arg(long = "offer", value_name = "NAME=VERSION", value_parser = parse_offer)]
    offers: Vec<(String, String)>,

    #[command(flatten)]
    faults: Faults,
}

fn parse_offer(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .filter(|(name, version)| !name.is_empty() && !version.is_empty())
        .map(|(name, version)| (name.to_owned(), version.to_owned()))
        .ok_or_else(|| "expected NAME=VERSION".to_owned())
}

fn seed(offers: Vec<(String, String)>) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for (name, version) in offers {
        let description = format!("the package {name} in memory");
        snapshot.offers.insert(
            name,
            Offer {
                version,
                description,
            },
        );
    }
    snapshot
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("rachi-pkg-backend-mem: {reason}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let id = BackendId::new(cli.id).map_err(|error| error.message().to_owned())?;
    let mut backend = FileBacked::open(
        MemBackend::new(id).with_caps(rachi_caps::CapSet::of(&rachi_caps::pkg::ALL)),
        cli.state,
        seed(cli.offers),
        cli.faults,
    )
    .map_err(|error| error.message().to_owned())?;
    serve(&mut backend, BufReader::new(io::stdin()), io::stdout())
        .map_err(|error| format!("{error:?}"))
}
