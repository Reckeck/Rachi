//! Running `VBoxManage`, or only writing down what would be run.

use std::io::ErrorKind;
use std::process::Command;

use rachi_agent::AgentError;

use crate::errors;

pub const TOOL: &str = "VBoxManage";

pub trait Runner {
    /// Runs one `VBoxManage` command and returns what it printed.
    fn run(&mut self, arguments: &[String]) -> Result<String, AgentError>;
    /// Every command so far, as a shell would show it.
    fn commands(&self) -> &[String];
    /// False when commands are only written down.
    fn is_real(&self) -> bool;
}

fn shown(arguments: &[String]) -> String {
    let mut line = TOOL.to_owned();
    for argument in arguments {
        line.push(' ');
        if argument.is_empty() || argument.contains([' ', '"', '\'', '$', '\\']) {
            line.push_str(&format!("'{}'", argument.replace('\'', "'\\''")));
        } else {
            line.push_str(argument);
        }
    }
    line
}

#[derive(Default)]
pub struct Real {
    commands: Vec<String>,
}

impl Runner for Real {
    fn run(&mut self, arguments: &[String]) -> Result<String, AgentError> {
        let line = shown(arguments);
        self.commands.push(line.clone());
        let output = Command::new(TOOL)
            .args(arguments)
            .output()
            .map_err(|error| {
                if error.kind() == ErrorKind::NotFound {
                    AgentError::new(
                        errors::NOT_INSTALLED,
                        format!("{TOOL} was not found: install VirtualBox first"),
                    )
                    .detail("cause", error.to_string())
                } else {
                    AgentError::new(errors::COMMAND_FAILED, format!("{line}: {error}"))
                        .detail("command", line.clone())
                        .detail("cause", error.to_string())
                }
            })?;
        if !output.status.success() {
            let cause = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(
                AgentError::new(errors::COMMAND_FAILED, format!("{line} failed: {cause}"))
                    .detail("command", line)
                    .detail("cause", cause),
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn commands(&self) -> &[String] {
        &self.commands
    }

    fn is_real(&self) -> bool {
        true
    }
}

/// Writes commands down and answers with what it was told to. For
/// `--dry-run` and for tests.
#[derive(Default)]
pub struct Recorder {
    commands: Vec<String>,
    answers: Vec<(String, String)>,
}

impl Recorder {
    /// A command starting with `prefix` (after the tool's name) prints `output`.
    #[cfg(test)]
    pub fn answer(mut self, prefix: &str, output: &str) -> Self {
        self.answers.push((prefix.to_owned(), output.to_owned()));
        self
    }
}

impl Runner for Recorder {
    fn run(&mut self, arguments: &[String]) -> Result<String, AgentError> {
        self.commands.push(shown(arguments));
        let joined = arguments.join(" ");
        let answer = self
            .answers
            .iter()
            .find(|(prefix, _)| joined.starts_with(prefix));
        Ok(answer.map(|(_, output)| output.clone()).unwrap_or_default())
    }

    fn commands(&self) -> &[String] {
        &self.commands
    }

    fn is_real(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_with_spaces_are_quoted_when_shown() {
        let arguments = [
            "controlvm".to_owned(),
            "a b".to_owned(),
            "it's".to_owned(),
            String::new(),
        ];
        assert_eq!(
            shown(&arguments),
            "VBoxManage controlvm 'a b' 'it'\\''s' ''"
        );
    }
}
