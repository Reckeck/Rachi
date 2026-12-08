//! The harness error type.

use std::fmt;
use std::io;
use std::time::Duration;

#[derive(Debug)]
pub enum VmError {
    Io {
        context: String,
        source: io::Error,
    },
    /// QEMU answered a QMP command with `error`, or broke the QMP protocol.
    Qmp(String),
    /// The guest agent answered with an error outcome.
    Agent(String),
    /// A garbled or unexpected reply, a version or id mismatch.
    Protocol(String),
    Timeout {
        what: String,
        after: Duration,
    },
    /// A hypervisor's own tool failed.
    Tool {
        command: String,
        message: String,
    },
    /// The hypervisor cannot do what was asked.
    Unsupported(String),
    QemuExited {
        status: String,
        console_tail: String,
    },
}

pub type Result<T> = std::result::Result<T, VmError>;

impl VmError {
    /// Adapter for `map_err`: wraps an I/O error with what was being done.
    pub fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> VmError {
        let context = context.into();
        move |source| VmError::Io { context, source }
    }

    /// True for an I/O error caused by a read or write timeout.
    pub fn is_io_timeout(&self) -> bool {
        matches!(
            self,
            VmError::Io { source, .. }
                if matches!(source.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
        )
    }
}

impl fmt::Display for VmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VmError::Io { context, source } => write!(formatter, "{context}: {source}"),
            VmError::Qmp(message) => write!(formatter, "QMP: {message}"),
            VmError::Agent(message) => write!(formatter, "guest agent: {message}"),
            VmError::Protocol(message) => write!(formatter, "protocol violation: {message}"),
            VmError::Timeout { what, after } => {
                write!(formatter, "timed out after {after:?} waiting for {what}")
            }
            VmError::Tool { command, message } => write!(formatter, "{command}: {message}"),
            VmError::Unsupported(message) => write!(formatter, "not supported: {message}"),
            VmError::QemuExited {
                status,
                console_tail,
            } => write!(
                formatter,
                "QEMU exited ({status}); output tail:\n{console_tail}"
            ),
        }
    }
}

impl std::error::Error for VmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            VmError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
