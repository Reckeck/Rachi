//! What went wrong with a command, in the words of what the experiment
//! recorded (E4) and, where it recorded nothing, of what `podman` is known
//! to say. The rest is passed on as the last lines of what it printed.

use rachi_host::{HostError, Output};

const TAIL_LINES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// `image not known` is from the recordings; `manifest unknown` and the
    /// like are from knowledge of the registries.
    UnknownImage,
    NoNetwork,
    NoSpace,
    Cancelled,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub cause: Cause,
    pub reason: String,
}

impl Problem {
    pub fn other(reason: impl Into<String>) -> Self {
        Self {
            cause: Cause::Other,
            reason: reason.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            cause: Cause::Cancelled,
            reason: "cancelled".to_owned(),
        }
    }

    pub fn of_command(command: &str, output: &Output) -> Self {
        let text = text_of(output);
        let (cause, label) = classify(&text);
        let tail = tail_of(&text);
        let reason = match label {
            Some(label) => format!("{label}: {tail}"),
            None => format!("`{command}` exited with {}: {tail}", output.status),
        };
        Self { cause, reason }
    }
}

impl From<HostError> for Problem {
    fn from(error: HostError) -> Self {
        Self::other(error.to_string())
    }
}

fn text_of(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        stderr.into_owned()
    }
}

fn classify(text: &str) -> (Cause, Option<&'static str>) {
    let lower = text.to_lowercase();
    let says = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if says(&["no space left on device"]) {
        (Cause::NoSpace, Some("no space left on the disk"))
    } else if says(&[
        "image not known",
        "manifest unknown",
        "name unknown",
        "repository does not exist",
        "requested access to the resource is denied",
    ]) {
        (Cause::UnknownImage, Some("the image is unknown"))
    } else if says(&[
        "no such host",
        "network is unreachable",
        "connection refused",
        "i/o timeout",
        "temporary failure in name resolution",
        "dial tcp",
    ]) {
        (Cause::NoNetwork, Some("no network"))
    } else {
        (Cause::Other, None)
    }
}

fn tail_of(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let from = lines.len().saturating_sub(TAIL_LINES);
    lines[from..].join(" | ")
}
