//! The way to `rachi-pkgd`.
//!
//! The daemon of the session answers on its socket. Where there is none (root,
//! a system without a session) a daemon is started for this command on a
//! socket of its own; it ends by itself soon after.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use rachi_agent::{AgentError, ErrorEnvelope};
use rachi_ipc::client::{Client, ClientError};
use rachi_paths::UserPaths;
use rachi_pkg_core::service::{self, About, How};
use serde_json::Value;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use tempfile::TempDir;

use super::progress::Progress;
use super::prompt::Prompt;
use crate::Environment;
use crate::config::home_in_user_database;

const PROGRAM: &str = "rachi-pkgd";
const IDLE_SECONDS: &str = "1";
/// The exit code of a program a second Ctrl-C ends.
const INTERRUPTED: i32 = 130;

pub struct Daemon {
    client: Client,
    socket: PathBuf,
    /// Holds the socket of a daemon of our own.
    _directory: Option<TempDir>,
}

impl Daemon {
    pub fn reach(environment: &Environment, json: bool) -> Result<Self, AgentError> {
        if environment.relocated {
            return Err(AgentError::invalid_input(
                "rachi pkg asks the package daemon, which works on the running system: \
                 --root cannot move it",
            )
            .detail("argument", "--root"));
        }
        let session = UserPaths::from_env().and_then(|user| user.socket(service::SERVICE));
        if let Some(socket) = session {
            match Client::connect(&socket) {
                Ok(client) => {
                    return Ok(Self {
                        client,
                        socket,
                        _directory: None,
                    });
                }
                // Nobody listens, or it is the daemon of another user.
                Err(ClientError::Connection(_) | ClientError::Closed) => {}
                Err(error) => return Err(refusal(error)),
            }
        }
        Self::start(environment, json)
    }

    fn start(environment: &Environment, json: bool) -> Result<Self, AgentError> {
        let directory = tempfile::Builder::new()
            .prefix("rachi-pkg-")
            .tempdir()
            .map_err(not_started)?;
        let socket = directory.path().join("pkgd.sock");
        let listener = UnixListener::bind(&socket).map_err(not_started)?;
        let mut command = Command::new(beside_this_program()?);
        command
            .args(["--socket-on-stdin", "--exit-when-idle", IDLE_SECONDS])
            .stdin(Stdio::from(OwnedFd::from(listener)))
            .stdout(Stdio::null())
            // A Ctrl-C is for this program, which asks the daemon to stop.
            .process_group(0);
        if json {
            command.stderr(Stdio::null());
        }
        if std::env::var_os("HOME").is_none()
            && let Some(home) = home_in_user_database(environment)
        {
            command.env("HOME", home);
        }
        command.spawn().map_err(not_started)?;
        // The command holds the listening socket: drop it, so that a daemon
        // that ends at once is a closed connection and not a silent one.
        drop(command);
        let client = Client::connect(&socket).map_err(refusal)?;
        Ok(Self {
            client,
            socket,
            _directory: Some(directory),
        })
    }

    pub fn read(&mut self, topic: &str, data: Value) -> Result<Value, AgentError> {
        self.client.request(topic, data).map_err(refusal)
    }

    /// Asks for a change, shows its steps and turns a Ctrl-C into a cancel.
    pub fn change(
        &mut self,
        topic: &str,
        data: &dyn Fn(How) -> Value,
        dry_run: bool,
        json: bool,
    ) -> Result<Value, AgentError> {
        let prompt = if dry_run || json {
            None
        } else {
            self.client
                .request(service::DAEMON, Value::Null)
                .ok()
                .and_then(|about| serde_json::from_value::<About>(about).ok())
                .and_then(|about| Prompt::start(about.pid))
        };
        let data = data(How {
            dry_run,
            ask: prompt.is_some(),
        });
        cancel_on_signal(&self.socket)?;
        let mut progress = Progress::new(!json);
        if !json {
            self.client
                .subscribe(&[service::PROGRESS])
                .map_err(refusal)?;
        }
        self.client
            .request_with(topic, data, &mut |event| progress.show(event))
            .map_err(refusal)
    }
}

/// The first signal asks the daemon to stop, and the answer of the operation
/// says what it left; the second leaves without waiting.
fn cancel_on_signal(socket: &Path) -> Result<(), AgentError> {
    let mut signals = Signals::new([SIGINT, SIGTERM]).map_err(AgentError::internal)?;
    let socket = socket.to_owned();
    let asked = Arc::new(AtomicBool::new(false));
    thread::spawn(move || {
        for _ in signals.forever() {
            if asked.swap(true, Ordering::SeqCst) {
                std::process::exit(INTERRUPTED);
            }
            eprintln!("stopping; once more to leave without waiting");
            let socket = socket.clone();
            thread::spawn(move || {
                if let Ok(mut client) = Client::connect(&socket) {
                    let _ = client.request(service::CANCEL, Value::Null);
                }
            });
        }
    });
    Ok(())
}

fn beside_this_program() -> Result<PathBuf, AgentError> {
    let program = std::env::current_exe().map_err(not_started)?;
    Ok(program.with_file_name(PROGRAM))
}

fn not_started(cause: io::Error) -> AgentError {
    AgentError::internal(format!("{PROGRAM} cannot be started: {cause}"))
}

fn refusal(error: ClientError) -> AgentError {
    match error {
        ClientError::Refused(body) => {
            AgentError::from_envelope(ErrorEnvelope { error: body }, &crate::errors::catalog())
        }
        ClientError::Protocol(error) => error,
        ClientError::Closed => AgentError::internal(format!("{PROGRAM} ended before it answered")),
        ClientError::Connection(cause) => {
            AgentError::internal(format!("the connection to {PROGRAM} broke: {cause}"))
        }
    }
}
