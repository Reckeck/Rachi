//! What may be handed to `flatpak` as a name.
//!
//! A value from the manifest or from a person is checked here before it
//! becomes an argument: it is never empty, never starts with `-` and holds
//! only the characters its kind allows. The commands put `--` before the
//! names as well; the two together are the guard against an option in
//! disguise.

use rachi_agent::AgentError;

const MAX_LENGTH: usize = 255;

fn refuse(what: &str, value: &str, expected: &str) -> AgentError {
    AgentError::invalid_input(format!("`{value}` is not {what}"))
        .detail("value", value)
        .detail("expected", expected)
}

fn plain(value: &str, extra: &str) -> bool {
    let allowed = |symbol: char| symbol.is_ascii_alphanumeric() || extra.contains(symbol);
    !value.is_empty()
        && value.len() <= MAX_LENGTH
        && !value.starts_with(['-', '.'])
        && value.chars().all(allowed)
}

/// The id of an application: `org.example.App`.
pub fn application(value: &str) -> Result<&str, AgentError> {
    if plain(value, "_-.") && value.contains('.') {
        return Ok(value);
    }
    Err(refuse(
        "the id of an application",
        value,
        "dotted letters, digits and _ - , not starting with - or .",
    ))
}

/// A branch: `stable`, `24.08`.
pub fn branch(value: &str) -> Result<&str, AgentError> {
    if plain(value, "_-.+") {
        return Ok(value);
    }
    Err(refuse(
        "a branch",
        value,
        "letters, digits and . _ + - , not starting with - or .",
    ))
}

/// The name of a remote: `flathub`.
pub fn remote(value: &str) -> Result<&str, AgentError> {
    if plain(value, "_-.") {
        return Ok(value);
    }
    Err(refuse(
        "the name of a remote",
        value,
        "letters, digits and . _ - , not starting with - or .",
    ))
}

/// A search text: one line, not an option.
pub fn query(value: &str) -> Result<&str, AgentError> {
    let one_line = !value.chars().any(char::is_control);
    if !value.trim().is_empty() && value.len() <= MAX_LENGTH && !value.starts_with('-') && one_line
    {
        return Ok(value);
    }
    Err(refuse(
        "a search text",
        value,
        "one line, not empty, not starting with -",
    ))
}
