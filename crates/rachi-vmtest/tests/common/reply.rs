//! A call of `rachi` in the guest and what it gave.

use std::time::Duration;

use rachi_vmtest::{Agent, ExecRequest};
use serde_json::Value;

/// A rollback builds a kernel image on the way.
pub const RACHI_LIMIT: Duration = Duration::from_secs(900);

/// What one call of `rachi` gave.
pub struct Reply {
    pub command: String,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Reply {
    /// The one JSON object `--json` promises on stdout, data or error.
    pub fn document(&self) -> Value {
        let parsed: Value = serde_json::from_str(self.stdout.trim()).unwrap_or_else(|cause| {
            panic!(
                "`{}` did not print one JSON document ({cause}): {self}",
                self.command
            )
        });
        assert!(parsed.is_object(), "not an object: {self}");
        parsed
    }

    /// The data of a call that must have succeeded.
    pub fn data(&self) -> Value {
        assert_eq!(self.code, Some(0), "{self}");
        self.document()
    }

    /// The error id of a call that must have been refused with `code`.
    pub fn refused(&self, code: i32) -> Value {
        assert_eq!(self.code, Some(code), "{self}");
        self.document()["error"].clone()
    }
}

impl std::fmt::Display for Reply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "`{}` exited with {:?}\nstdout: {}\nstderr: {}",
            self.command,
            self.code,
            self.stdout.trim(),
            self.stderr.trim()
        )
    }
}

/// Runs a command as root, as the guest agent runs everything: a service,
/// without a home directory in its environment.
pub fn run(agent: &mut Agent, argv: &[&str]) -> Reply {
    let mut request = ExecRequest::new(argv);
    request.timeout = RACHI_LIMIT;
    let output = agent.exec_with(request).expect("the agent runs rachi");
    Reply {
        command: argv.join(" "),
        code: output.exit_code,
        stdout: output.stdout_text(),
        stderr: output.stderr_text(),
    }
}
