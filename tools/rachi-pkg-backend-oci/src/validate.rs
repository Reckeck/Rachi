//! What comes from outside, checked before anything is built from it.
//!
//! A name becomes a file name and a unit name, an image becomes a line of
//! the quadlet file and an argument of `podman`: neither may hold anything
//! that is read as an option, ends the line, or means something to systemd
//! (`%`, quotes, spaces).

use rachi_agent::AgentError;
use rachi_pkg_core::types::PkgRef;
use serde_json::{Map, Value};

const NAME_LIMIT: usize = 64;
const IMAGE_LIMIT: usize = 255;
/// The one setting of the section `[[oci]]` the plan names.
pub const QUADLET: &str = "quadlet";

/// A package of this backend as it can be acted on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    pub image: String,
}

fn refusal(what: &str, value: &str, expected: &str) -> AgentError {
    AgentError::invalid_input(format!("`{}` is not {what}", printable(value)))
        .detail("value", printable(value))
        .detail("expected", expected)
}

fn printable(value: &str) -> String {
    value.escape_default().to_string()
}

/// The name of the container and of its quadlet file.
pub fn check_name(name: &str) -> Result<&str, AgentError> {
    let allowed = |symbol: char| symbol.is_ascii_lowercase() || symbol.is_ascii_digit();
    let tail = |symbol: char| allowed(symbol) || symbol == '-' || symbol == '_';
    let mut symbols = name.chars();
    let starts_well = symbols.next().is_some_and(allowed);
    if starts_well && symbols.all(tail) && name.len() <= NAME_LIMIT {
        return Ok(name);
    }
    Err(refusal(
        "the name of a container",
        name,
        "lower-case letters, digits, - and _, starting with a letter or a digit, at most 64",
    ))
}

/// An image reference: `registry/path/name:tag` or `name@sha256:digest`.
pub fn check_image(image: &str) -> Result<&str, AgentError> {
    let allowed = |symbol: char| symbol.is_ascii_alphanumeric() || "._/:@+-".contains(symbol);
    let starts_well = image
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric());
    if starts_well && image.chars().all(allowed) && image.len() <= IMAGE_LIMIT {
        return Ok(image);
    }
    Err(refusal(
        "an image reference",
        image,
        "letters, digits and . _ / : @ + -, starting with a letter or a digit, at most 255",
    ))
}

/// Only `quadlet = true` is known: every package of this backend is a
/// service, and nothing else is told to `podman` or written to the file.
fn check_settings(settings: &Map<String, Value>) -> Result<(), AgentError> {
    for (key, value) in settings {
        if key != QUADLET {
            return Err(AgentError::invalid_input(format!(
                "the oci backend does not know the setting `{}`",
                printable(key)
            ))
            .detail("value", printable(key))
            .detail("expected", "quadlet"));
        }
        if value != &Value::Bool(true) {
            return Err(AgentError::invalid_input(
                "`quadlet` can only be true: a container of this backend is always a service",
            )
            .detail("value", value.to_string())
            .detail("expected", "true"));
        }
    }
    Ok(())
}

/// A package to install: name, image (the `version` of the reference) and
/// settings, all checked.
pub fn spec_of(package: &PkgRef) -> Result<Spec, AgentError> {
    let name = check_name(&package.name)?;
    let image = package.version.as_deref().ok_or_else(|| {
        AgentError::invalid_input(format!("`{name}` has no image: write `image = \"…\"`"))
            .detail("value", name)
            .detail("expected", "an image reference")
    })?;
    check_settings(&package.settings)?;
    Ok(Spec {
        name: name.to_owned(),
        image: check_image(image)?.to_owned(),
    })
}
