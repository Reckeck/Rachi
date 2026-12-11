//! What the two binaries of this package share: `rachi-pkgd`, the package
//! daemon of a user, and `rachi-pkg-helper`, the one process that changes
//! system packages as root.

pub mod daemon;
pub mod helper;
pub mod pacman;

use std::process::ExitCode;

use clap::Parser;
use rachi_agent::{AgentError, OutputFlags, emit, ids};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
}

/// What the daemon does until it is written: refuse, in the contract's
/// own words, so that a caller sees "not yet" and not a crash.
pub fn answer_deferred() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let refusal = AgentError::new(
        ids::MODULE_DEFERRED,
        "package management is not written yet",
    )
    .detail("module", "pkg.pacman");
    emit::<()>(Err(refusal), cli.output.json).into()
}
