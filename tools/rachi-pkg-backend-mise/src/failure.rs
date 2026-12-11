//! What a failed command of `mise` turned out to be.
//!
//! Every failure is exit code 1 with the text on stderr, between progress
//! lines and warnings. The texts for a missing archive, a version nobody
//! has, a missing `url`, a bad checksum and a lost network are from the
//! recordings of experiment E3; `not found in mise tool registry` is from a
//! read-only `mise ls` of an unknown name; the text for no space is from
//! knowledge of the tool.

use rachi_agent::AgentError;
use rachi_host::Output;
use rachi_pkg_core::errors;

use crate::backend_id;

/// How many of the last lines of stderr go into the reason.
const REASON_LINES: usize = 5;
const LINE_LIMIT: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The name or its archive does not exist.
    NotFound,
    NoNetwork,
    NoSpace,
    Other,
}

fn text(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    )
}

pub fn kind_of(output: &Output) -> Failure {
    let text = text(output);
    let has = |needle: &str| text.contains(needle);
    if has("no versions found for")
        || has("local artifact not found")
        || has("not found in mise tool registry")
    {
        Failure::NotFound
    } else if has("No space left on device") {
        Failure::NoSpace
    } else if has("dns error")
        || has("error sending request")
        || has("Temporary failure in name resolution")
    {
        Failure::NoNetwork
    } else {
        Failure::Other
    }
}

/// The name in `Failed to install <tool>@<version>: …`, when there is one.
pub fn failed_tool(output: &Output) -> Option<String> {
    let text = text(output);
    let rest = text.split("Failed to install ").nth(1)?;
    let argument = rest.split_whitespace().next()?.trim_end_matches(':');
    Some(
        argument
            .rsplit_once('@')
            .map_or(argument, |(tool, _)| tool)
            .to_owned(),
    )
}

fn noise(line: &str) -> bool {
    line.is_empty()
        || line.contains('█')
        || line.starts_with("mise by ")
        || line.starts_with("mise ERROR Version:")
        || line.starts_with("mise ERROR Run with")
        || line.starts_with("mise ✗")
}

/// The last lines of the text of the tool, without the bar, the version
/// footer and the warnings that only precede an error.
pub fn last_lines(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let cleaned = |text: &str, with_warnings: bool| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|line| !noise(line) && (with_warnings || !line.starts_with("mise WARN")))
            .map(|line| {
                let line = line.strip_prefix("mise ERROR ").unwrap_or(line);
                line.chars().take(LINE_LIMIT).collect()
            })
            .collect()
    };
    let mut lines = cleaned(&stderr, false);
    if lines.is_empty() {
        lines = cleaned(&stderr, true);
    }
    if lines.is_empty() {
        lines = cleaned(&stdout, true);
    }
    let keep = lines.len().saturating_sub(REASON_LINES);
    let reason = lines[keep..].join("\n");
    if reason.is_empty() {
        format!("exit status {}", output.status)
    } else {
        reason
    }
}

/// The reason with what the failure left behind, when it left something.
pub fn with_left_behind(reason: &str, left_behind: &str) -> String {
    if left_behind.is_empty() {
        reason.to_owned()
    } else {
        format!("{reason}\nleft behind: {left_behind}")
    }
}

/// The error of a failed command that was given `requested` tools.
/// `left_behind` is empty when nothing changed.
pub fn error_of(output: &Output, requested: &[&str], left_behind: &str) -> AgentError {
    let changed = !left_behind.is_empty();
    let reason = last_lines(output);
    let told = match kind_of(output) {
        Failure::NotFound if !changed => {
            let named = failed_tool(output)
                .filter(|tool| requested.contains(&tool.as_str()))
                .or_else(|| requested.first().map(|tool| (*tool).to_owned()));
            if let Some(tool) = named {
                return errors::not_found(&backend_id(), &tool);
            }
            reason
        }
        Failure::NoNetwork => format!("no network, or the source is unreachable: {reason}"),
        Failure::NoSpace => format!("no space left on the disk: {reason}"),
        _ => reason,
    };
    errors::failed(
        &backend_id(),
        &with_left_behind(&told, left_behind),
        changed,
    )
}
