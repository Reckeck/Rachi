//! `rachi-pkg-backend-mise`: tools managed by mise, as a process the package daemon starts.
//! It speaks the backend protocol on stdin and stdout until the daemon closes its end.

use std::io::{BufReader, stdin, stdout};
use std::process::ExitCode;

use clap::Parser;
use rachi_agent::{OutputFlags, emit};
use rachi_host::RealHost;
use rachi_pkg_backend_mise::MiseBackend;
use rachi_pkg_core::serve::serve;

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
    let mut backend = match MiseBackend::new(RealHost) {
        Ok(backend) => backend,
        Err(refusal) => return emit::<()>(Err(refusal), cli.output.json).into(),
    };
    match serve(&mut backend, BufReader::new(stdin()), stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rachi-pkg-backend-mise: {error}");
            ExitCode::FAILURE
        }
    }
}
