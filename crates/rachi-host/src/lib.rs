//! What rachi asks of the running system.
//!
//! Code that changes the system talks to [`Host`] only, so the same code runs
//! on a real machine ([`RealHost`]) and on a model of one ([`FakeHost`]) that
//! records every changing call. The order of those calls is what a test of an
//! interrupted operation needs to see.

mod fake;
mod follow;
mod real;

use std::any::Any;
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
    denied: bool,
}

impl HostError {
    pub fn new(operation: impl Into<String>, cause: impl fmt::Display) -> Self {
        Self {
            operation: operation.into(),
            cause: cause.to_string(),
            denied: false,
        }
    }

    /// The system refused because of who asked: root would get an answer.
    pub fn denied(operation: impl Into<String>, cause: impl fmt::Display) -> Self {
        Self {
            denied: true,
            ..Self::new(operation, cause)
        }
    }

    pub fn is_denied(&self) -> bool {
        self.denied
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

/// An exclusive lock on a file, held until this value is dropped or the
/// process ends, whichever comes first. A child process started by another
/// thread at that very moment keeps it from its fork to its exec, so a
/// program with threads may see the lock outlive the drop by an instant.
pub struct FileLock {
    _held: Box<dyn Any>,
}

impl FileLock {
    /// Wraps what keeps the lock; dropping it must release the lock.
    pub fn holding(held: impl Any) -> Self {
        Self {
            _held: Box::new(held),
        }
    }
}

impl fmt::Debug for FileLock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("FileLock")
    }
}

/// Whoever watches a command started by [`Host::follow`].
pub trait Watch {
    /// A whole line the command printed, on either stream, as it came.
    fn line(&mut self, line: &str);

    /// Whether the command should be stopped. Asked while it runs; once it
    /// turns true the command gets SIGINT and is then waited for.
    fn cancelled(&self) -> bool;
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

    /// Runs a command that changes the system and tells `watch` every line it
    /// prints as it comes. When the watch is cancelled the command is asked
    /// to stop with SIGINT, once, and waited for to its end: a stop is the
    /// command's own, its status is kept. Output is also collected.
    ///
    /// The default runs the command and then gives the lines of what it
    /// printed; a host that runs commands for real overrides it.
    fn follow(&mut self, argv: &[&str], watch: &mut dyn Watch) -> Result<Output> {
        let output = self.run(argv, None)?;
        follow::replay(&output, watch);
        Ok(output)
    }

    /// The content of a file; `None` when there is no such file.
    fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>>;

    /// Whether a file or directory is there.
    fn exists(&mut self, path: &Path) -> Result<bool>;

    /// The names in a directory, sorted; `None` when there is no such
    /// directory.
    fn list(&mut self, path: &Path) -> Result<Option<Vec<String>>>;

    /// Takes an exclusive lock on the file, making the file and its missing
    /// parents first, and does not wait: `None` means somebody else holds
    /// it. The lock is not a change of the system: it leaves no line in a
    /// transcript.
    fn lock(&mut self, path: &Path) -> Result<Option<FileLock>>;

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

macro_rules! forward_host {
    ($($pointer:ty),+) => {$(
        impl<H: Host + ?Sized> Host for $pointer {
            fn run(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
                (**self).run(argv, stdin)
            }

            fn query(&mut self, argv: &[&str]) -> Result<Output> {
                (**self).query(argv)
            }

            fn follow(&mut self, argv: &[&str], watch: &mut dyn Watch) -> Result<Output> {
                (**self).follow(argv, watch)
            }

            fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>> {
                (**self).read(path)
            }

            fn exists(&mut self, path: &Path) -> Result<bool> {
                (**self).exists(path)
            }

            fn list(&mut self, path: &Path) -> Result<Option<Vec<String>>> {
                (**self).list(path)
            }

            fn lock(&mut self, path: &Path) -> Result<Option<FileLock>> {
                (**self).lock(path)
            }

            fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> Result<()> {
                (**self).write_atomic(path, content, mode)
            }

            fn create_dir(&mut self, path: &Path) -> Result<()> {
                (**self).create_dir(path)
            }

            fn remove(&mut self, path: &Path) -> Result<()> {
                (**self).remove(path)
            }

            fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
                (**self).rename(from, to)
            }

            fn exchange(&mut self, first: &Path, second: &Path) -> Result<()> {
                (**self).exchange(first, second)
            }

            fn sync(&mut self, path: &Path) -> Result<()> {
                (**self).sync(path)
            }

            fn effective_uid(&self) -> u32 {
                (**self).effective_uid()
            }

            fn boot_id(&mut self) -> Result<String> {
                (**self).boot_id()
            }
        }
    )+};
}

forward_host!(&mut H, Box<H>);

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
