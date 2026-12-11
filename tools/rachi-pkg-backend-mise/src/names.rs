//! What may be handed to `mise` as a name, a version, an address.
//!
//! A tool argument is `name[url=…,checksum=…]@version`, so the characters
//! that structure it (`[`, `]`, `,`, `=`, `@`) are not allowed inside a
//! part, and no part starts with `-`: nothing from outside can become an
//! option of the tool or an option of the backend `http`.

use rachi_agent::AgentError;

const MAX_LENGTH: usize = 512;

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

/// A tool: `node`, `http:hello`, `aqua:jqlang/jq`, `cargo:ripgrep`.
pub fn tool(value: &str) -> Result<&str, AgentError> {
    if plain(value, "_-.+:/") {
        return Ok(value);
    }
    Err(refuse(
        "the name of a tool",
        value,
        "letters, digits and . _ + - : / , not starting with - or .",
    ))
}

/// A version or a request: `1.0.0`, `lts`, `20`, `latest`.
pub fn version(value: &str) -> Result<&str, AgentError> {
    if plain(value, "_-.+") {
        return Ok(value);
    }
    Err(refuse(
        "a version",
        value,
        "letters, digits and . _ + - , not starting with - or .",
    ))
}

/// The address of an archive for the backend `http`. A template such as
/// `…/hello-{{version}}.tar.gz` is allowed.
pub fn url(value: &str) -> Result<&str, AgentError> {
    let scheme = ["https://", "http://", "file://"]
        .iter()
        .any(|scheme| value.starts_with(scheme));
    let clean = !value.chars().any(|symbol| {
        symbol.is_control() || symbol.is_whitespace() && symbol != ' ' || "[],".contains(symbol)
    });
    if scheme && clean && value.len() <= MAX_LENGTH {
        return Ok(value);
    }
    Err(refuse(
        "an address",
        value,
        "starts with https://, http:// or file://, one line, no [ ] or ,",
    ))
}

/// A checksum: `sha256:<hex digits>`.
pub fn checksum(value: &str) -> Result<&str, AgentError> {
    let well_formed = value.split_once(':').is_some_and(|(algorithm, digits)| {
        !algorithm.is_empty()
            && algorithm
                .chars()
                .all(|symbol| symbol.is_ascii_alphanumeric())
            && !digits.is_empty()
            && digits.chars().all(|symbol| symbol.is_ascii_hexdigit())
    });
    if well_formed && value.len() <= MAX_LENGTH {
        return Ok(value);
    }
    Err(refuse("a checksum", value, "<algorithm>:<hex digits>"))
}
