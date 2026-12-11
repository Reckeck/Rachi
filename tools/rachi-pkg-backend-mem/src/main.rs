//! `rachi-pkg-backend-mem`: packages in memory, for the tests of the daemon, as a process the package daemon
//! starts. A skeleton: it answers `module.deferred` and exits.

use std::process::ExitCode;

use clap::Parser;
use rachi_agent::{AgentError, OutputFlags, emit, ids};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let refusal = AgentError::new(ids::MODULE_DEFERRED, "this backend is not written yet")
        .detail("module", "pkg.mem");
    emit::<()>(Err(refusal), cli.output.json).into()
}
