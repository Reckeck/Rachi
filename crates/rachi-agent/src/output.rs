use std::io::{self, Write};

use serde::Serialize;

use crate::{AgentError, ExitCode};

/// What a command hands back on success.
///
/// `data` is the `--json` output and has a published schema; `text` is what a
/// human sees. `code` is `Ok` unless the command worked and found problems.
#[derive(Clone, Debug, PartialEq)]
pub struct Report<T> {
    pub data: T,
    pub text: String,
    pub code: ExitCode,
}

impl<T> Report<T> {
    pub fn ok(data: T, text: impl Into<String>) -> Self {
        Self {
            data,
            text: text.into(),
            code: ExitCode::Ok,
        }
    }

    /// The command ran to the end and has findings to show (exit code 4).
    pub fn problems(data: T, text: impl Into<String>) -> Self {
        Self {
            data,
            text: text.into(),
            code: ExitCode::ProblemsFound,
        }
    }
}

/// Prints a command's result to the process streams and returns its exit code.
pub fn emit<T: Serialize>(result: Result<Report<T>, AgentError>, json: bool) -> ExitCode {
    emit_to(
        result,
        json,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

/// [`emit`] with explicit streams.
///
/// Under `--json` stdout receives exactly one JSON document: the data on
/// success, the error envelope on failure. Without it, text goes to stdout and
/// an error to stderr. A closed pipe is not an error of the command.
pub fn emit_to<T: Serialize>(
    result: Result<Report<T>, AgentError>,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    match result {
        Ok(report) => {
            if json {
                match serde_json::to_string(&report.data) {
                    Ok(document) => {
                        let _ = writeln!(stdout, "{document}");
                    }
                    Err(cause) => {
                        return emit_to::<()>(
                            Err(AgentError::internal(cause)),
                            json,
                            stdout,
                            stderr,
                        );
                    }
                }
            } else if !report.text.is_empty() {
                let _ = writeln!(stdout, "{}", report.text.trim_end_matches('\n'));
            }
            report.code
        }
        Err(error) => {
            if json {
                let document = serde_json::to_string(&error.envelope())
                    .expect("an error envelope holds only JSON values");
                let _ = writeln!(stdout, "{document}");
            } else {
                let _ = writeln!(stderr, "error: {error}");
            }
            error.code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids;

    fn run<T: Serialize>(
        result: Result<Report<T>, AgentError>,
        json: bool,
    ) -> (ExitCode, String, String) {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let code = emit_to(result, json, &mut stdout, &mut stderr);
        (
            code,
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    #[test]
    fn json_success_is_one_document_on_stdout() {
        let (code, stdout, stderr) = run(Ok(Report::ok(vec![1, 2], "two items")), true);
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (ExitCode::Ok, "[1,2]\n", "")
        );
    }

    #[test]
    fn text_success_prints_text_only() {
        let (code, stdout, stderr) = run(Ok(Report::problems(vec![1], "one finding\n")), false);
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (ExitCode::ProblemsFound, "one finding\n", "")
        );
    }

    #[test]
    fn json_error_is_the_envelope_and_its_code_is_the_exit_code() {
        let error =
            AgentError::new(ids::MODULE_DEFERRED, "after v1.0").detail("module", "wm.hyprland");
        let (code, stdout, stderr) = run::<()>(Err(error), true);
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1);
        assert_eq!(document["error"]["code"], u64::from(code.as_u8()));
        assert_eq!(document["error"]["id"], "module.deferred");
        assert_eq!(stderr, "");
    }

    #[test]
    fn text_error_goes_to_stderr() {
        let (code, stdout, stderr) =
            run::<()>(Err(AgentError::invalid_input("no such crate")), false);
        assert_eq!(code, ExitCode::InvalidInput);
        assert_eq!(stdout, "");
        assert_eq!(stderr, "error: no such crate [input.invalid]\n");
    }
}
