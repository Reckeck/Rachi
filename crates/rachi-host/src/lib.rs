//! What rachi asks of the running system.
//!
//! Code that changes the system talks to [`Host`] only, so the same code runs
//! on a real machine ([`RealHost`]) and on a model of one ([`FakeHost`]) that
//! records every changing call. The order of those calls is what a test of an
//! interrupted operation needs to see.

mod fake;
mod real;

use std::fmt;
use std::path::Path;

pub use fake::{FakeHost, FakeTree, Handler};
pub use real::RealHost;

pub type Result<T> = std::result::Result<T, HostError>;

/// A request the system did not carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError {
    operation: String,
    cause: String,
}

impl HostError {
    pub fn new(operation: impl Into<String>, cause: impl fmt::Display) -> Self {
        Self {
            operation: operation.into(),
            cause: cause.to_string(),
        }
    }

    /// What was being asked, in the words of the transcript.
    pub fn operation(&self) -> &str {
        &self.operation
    }

    pub fn cause(&self) -> &str {
        &self.cause
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.cause)
    }
}

impl std::error::Error for HostError {}

/// What a finished command left behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// The exit status; `128 + signal` for a command killed by a signal.
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// A command that succeeded and printed `stdout`.
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    /// A command that exited with `status` and printed `stderr`.
    pub fn failed(status: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    pub fn success(&self) -> bool {
        self.status == 0
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Turns a non-zero exit status of the command `argv` into an error that
    /// carries what the command printed to stderr.
    pub fn checked(self, argv: &[&str]) -> Result<Self> {
        if self.success() {
            return Ok(self);
        }
        let stderr = String::from_utf8_lossy(&self.stderr);
        Err(HostError::new(
            command_line(argv),
            format!("exit status {}: {}", self.status, stderr.trim()),
        ))
    }
}

/// The running system, as far as rachi needs it.
///
/// A command that finishes is `Ok` whatever its exit status: the caller reads
/// [`Output::status`] or calls [`Output::checked`]. `Err` means the request
/// itself could not be made.
pub trait Host {
    /// Runs a command that changes the system.
    fn run(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> Result<Output>;

    /// Runs a command that only reads the system.
    fn query(&mut self, argv: &[&str]) -> Result<Output>;

    /// The content of a file; `None` when there is no such file.
    fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>>;

    /// Whether a file or directory is there.
    fn exists(&mut self, path: &Path) -> Result<bool>;

    /// Replaces a file so that a reader, and a machine that loses power, sees
    /// the old content or the new, never a part: temporary file, flush,
    /// rename, flush of the directory. Missing parent directories are made.
    fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> Result<()>;

    /// Makes a directory and its missing parents.
    fn create_dir(&mut self, path: &Path) -> Result<()>;

    /// Removes a file; a file that is not there is not an error.
    fn remove(&mut self, path: &Path) -> Result<()>;

    /// Renames within one file system and flushes the directory of `to`.
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()>;

    /// Swaps two names in one step: at no moment is either of them missing.
    fn exchange(&mut self, first: &Path, second: &Path) -> Result<()>;

    /// Flushes the file system that holds `path` to the disk.
    fn sync(&mut self, path: &Path) -> Result<()>;

    fn effective_uid(&self) -> u32;

    /// An id that is the same for the whole uptime and differs after a reboot.
    fn boot_id(&mut self) -> Result<String>;
}

fn command_line(argv: &[&str]) -> String {
    argv.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successful_command_passes_the_check() {
        let output = Output::ok("done\n");
        assert_eq!(output.clone().checked(&["true"]), Ok(output));
    }

    #[test]
    fn a_failed_command_becomes_an_error_with_its_stderr() {
        let error = Output::failed(3, "no such snapshot\n")
            .checked(&["tool", "delete", "7"])
            .unwrap_err();
        assert_eq!(error.operation(), "tool delete 7");
        assert_eq!(error.cause(), "exit status 3: no such snapshot");
        assert_eq!(
            error.to_string(),
            "tool delete 7: exit status 3: no such snapshot"
        );
    }
}
