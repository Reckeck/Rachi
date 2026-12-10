use std::env;
use std::ffi::OsString;

use clap::Parser;
use clap::error::{ContextKind, ContextValue, Error, ErrorKind};

use crate::{AgentError, ExitCode, emit};

/// Whether the command line asks for JSON, read before it is parsed: a line
/// that cannot be parsed still has to be refused in the form it asked for.
fn asks_for_json(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .skip(1)
        .take_while(|argument| *argument != "--")
        .any(|argument| argument == "--json")
}

fn listed(value: &ContextValue) -> String {
    match value {
        ContextValue::Strings(values) => values.join(", "),
        other => other.to_string(),
    }
}

fn context(refusal: &Error, kinds: &[ContextKind]) -> Option<String> {
    kinds
        .iter()
        .find_map(|kind| refusal.get(*kind))
        .map(listed)
        .filter(|value| !value.is_empty())
}

fn message(refusal: &Error) -> String {
    if matches!(
        refusal.kind(),
        ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        return "a subcommand is required and none was given".to_owned();
    }
    let rendered = refusal.render().to_string();
    let first_line = rendered.lines().next().unwrap_or_default();
    first_line
        .strip_prefix("error: ")
        .unwrap_or(first_line)
        .to_owned()
}

/// What the parser refused, as the error every other invalid input is.
fn invalid_input(refusal: &Error) -> AgentError {
    let details = [
        ("argument", &[ContextKind::InvalidArg][..]),
        (
            "value",
            &[ContextKind::InvalidValue, ContextKind::InvalidSubcommand],
        ),
        (
            "expected",
            &[ContextKind::ValidValue, ContextKind::ValidSubcommand],
        ),
    ];
    let mut error = AgentError::invalid_input(message(refusal));
    for (name, kinds) in details {
        if let Some(value) = context(refusal, kinds) {
            error = error.detail(name, value);
        }
    }
    error
}

/// Parses the command line of the process, or says with which code to exit.
///
/// A line the parser refuses is invalid input like any other: under `--json`
/// stdout receives the error envelope with `input.invalid`, without it the
/// parser's own text and usage go to stderr; the code is 2 either way. Help
/// and the version are printed and are code 0.
///
/// # Errors
/// The exit code, when there is nothing to run: everything has been printed.
pub fn parse<Cli: Parser>() -> Result<Cli, ExitCode> {
    let arguments: Vec<OsString> = env::args_os().collect();
    let json = asks_for_json(&arguments);
    Cli::try_parse_from(arguments).map_err(|refusal| {
        if !refusal.use_stderr() {
            let _ = refusal.print();
            return ExitCode::Ok;
        }
        if json {
            return emit::<()>(Err(invalid_input(&refusal)), true);
        }
        let _ = refusal.print();
        ExitCode::InvalidInput
    })
}

#[cfg(test)]
mod tests {
    use clap::{Subcommand, ValueEnum};

    use super::*;
    use crate::OutputFlags;

    #[derive(Clone, Copy, ValueEnum)]
    enum Colour {
        Red,
        Green,
    }

    #[derive(Subcommand)]
    enum Action {
        Paint {
            #[arg(long, value_enum)]
            colour: Colour,
        },
    }

    #[derive(Parser)]
    #[command(name = "tool")]
    struct Cli {
        #[command(flatten)]
        output: OutputFlags,
        #[command(subcommand)]
        action: Action,
    }

    fn refused(arguments: &[&str]) -> AgentError {
        let refusal = Cli::try_parse_from(arguments)
            .err()
            .expect("the line is refused");
        invalid_input(&refusal)
    }

    fn line(arguments: &[&str]) -> Vec<OsString> {
        arguments.iter().map(OsString::from).collect()
    }

    #[test]
    fn json_is_asked_anywhere_before_the_end_of_the_options() {
        assert!(asks_for_json(&line(&["tool", "paint", "--json"])));
        assert!(asks_for_json(&line(&["tool", "--json", "--no-such"])));
        assert!(!asks_for_json(&line(&["tool", "paint"])));
        assert!(!asks_for_json(&line(&["tool", "paint", "--", "--json"])));
        assert!(!asks_for_json(&line(&["--json"])));
    }

    #[test]
    fn an_unknown_flag_names_the_argument() {
        let error = refused(&["tool", "paint", "--shade", "dark"]);
        assert_eq!(error.id(), "input.invalid");
        assert_eq!(error.code(), ExitCode::InvalidInput);
        assert_eq!(error.details()["argument"], "--shade");
        assert_eq!(error.message(), "unexpected argument '--shade' found");
    }

    #[test]
    fn a_value_outside_the_list_names_the_value_and_the_list() {
        let error = refused(&["tool", "paint", "--colour", "blue"]);
        assert_eq!(error.details()["argument"], "--colour <COLOUR>");
        assert_eq!(error.details()["value"], "blue");
        assert_eq!(error.details()["expected"], "red, green");
    }

    #[test]
    fn a_missing_argument_is_told_in_one_line() {
        let error = refused(&["tool", "paint"]);
        assert_eq!(error.details()["argument"], "--colour <COLOUR>");
        assert!(!error.message().contains('\n'));
    }

    #[test]
    fn an_unknown_and_a_missing_subcommand_are_invalid_input() {
        let unknown = refused(&["tool", "sing"]);
        assert_eq!(unknown.details()["value"], "sing");
        let missing = refused(&["tool"]);
        assert_eq!(
            missing.message(),
            "a subcommand is required and none was given"
        );
        assert!(missing.details().is_empty());
    }
}
