//! `rachi-pkg-backend-oci`: serves the backend of containers on stdin and
//! stdout for the package daemon.

use std::io::{self, BufReader};
use std::process::ExitCode;

use clap::Parser;
use rachi_agent::{AgentError, OutputFlags, emit};
use rachi_host::RealHost;
use rachi_paths::UserPaths;
use rachi_pkg_backend_oci::OciBackend;
use rachi_pkg_core::serve::serve;

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
}

/// Where podman reads the quadlet files of a user: `containers/systemd`
/// under `$XDG_CONFIG_HOME`, or under `~/.config` without it.
fn quadlet_dir() -> Result<std::path::PathBuf, AgentError> {
    let paths = UserPaths::from_env()
        .ok_or_else(|| AgentError::internal("neither HOME nor XDG_CONFIG_HOME is set"))?;
    let config_home = paths.config_dir();
    let config_home = config_home.parent().unwrap_or(&config_home);
    Ok(config_home.join("containers").join("systemd"))
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let started = quadlet_dir().and_then(|dir| OciBackend::new(RealHost, dir));
    let mut backend = match started {
        Ok(backend) => backend,
        Err(refusal) => return emit::<()>(Err(refusal), cli.output.json).into(),
    };
    match serve(
        &mut backend,
        BufReader::new(io::stdin()),
        io::stdout().lock(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rachi-pkg-backend-oci: {error}");
            ExitCode::FAILURE
        }
    }
}
