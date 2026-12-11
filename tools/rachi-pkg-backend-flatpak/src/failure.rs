//! What a failed command of `flatpak` turned out to be.
//!
//! Every failure is exit code 1 with the text on stderr. The texts for a
//! missing name, a missing runtime and an application that is not installed
//! are from the recordings of experiment E3; the texts for no network and no
//! space are from knowledge of `flatpak` and `libostree`: no recording has
//! them.

use rachi_agent::AgentError;
use rachi_host::Output;
use rachi_pkg_core::errors;

use crate::backend_id;

/// How many of the last lines of stderr go into the reason.
const REASON_LINES: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// `Nothing matches X in remote Y`: carries X.
    NotFound(String),
    /// `No installed refs found for ‘X’`: carries X.
    NotInstalled(String),
    RuntimeMissing,
    NoNetwork,
    NoSpace,
    Other,
}

/// What the command printed, told apart.
pub fn kind_of(output: &Output) -> Failure {
    let text = String::from_utf8_lossy(&output.stderr);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("error: Nothing matches ")
            && let Some((name, _)) = rest.split_once(" in remote")
        {
            return Failure::NotFound(name.to_owned());
        }
        if let Some(rest) = line.strip_prefix("error: No installed refs found for ") {
            let name = rest.trim_matches(|symbol| matches!(symbol, '‘' | '’' | '\'' | '`'));
            return Failure::NotInstalled(name.to_owned());
        }
    }
    let has = |needle: &str| text.contains(needle);
    if has("which was not found") {
        Failure::RuntimeMissing
    } else if has("No space left on device") || has("Not enough disk space") {
        Failure::NoSpace
    } else if has("Unable to load summary from remote")
        || has("Could not resolve host")
        || has("Failed to connect")
        || has("Network is unreachable")
        || has("Connection timed out")
        || has("Temporary failure in name resolution")
    {
        Failure::NoNetwork
    } else {
        Failure::Other
    }
}

/// The last lines of stderr, without the `bwrap` noise an unprivileged
/// container prints; the lines of stdout when stderr says nothing.
pub fn last_lines(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let meaningful = |text: &'_ str| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("bwrap:"))
            .map(str::to_owned)
            .collect()
    };
    let mut lines = meaningful(&stderr);
    if lines.is_empty() {
        lines = meaningful(&stdout);
    }
    let keep = lines.len().saturating_sub(REASON_LINES);
    let text = lines[keep..].join("\n");
    if text.is_empty() {
        format!("exit status {}", output.status)
    } else {
        text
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

/// The error of a failed command. `left_behind` says what changed before
/// the failure and is empty when nothing did.
pub fn error_of(output: &Output, left_behind: &str) -> AgentError {
    let changed = !left_behind.is_empty();
    let reason = last_lines(output);
    let told = match kind_of(output) {
        Failure::NotFound(name) | Failure::NotInstalled(name) if !changed => {
            return errors::not_found(&backend_id(), &name);
        }
        Failure::NoNetwork => format!("no network, or the remote is unreachable: {reason}"),
        Failure::NoSpace => format!("no space left on the disk: {reason}"),
        _ => reason,
    };
    errors::failed(
        &backend_id(),
        &with_left_behind(&told, left_behind),
        changed,
    )
}
