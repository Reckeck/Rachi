//! The steps of an operation, a line each, on standard error.

use rachi_ipc::types::Message;
use rachi_pkg_core::engine::Event;
use rachi_pkg_core::service::PROGRESS;
use rachi_pkg_core::types::{BackendId, Phase};
use serde_json::Value;

pub struct Progress {
    shown: bool,
    last: Option<(BackendId, Phase, Option<String>)>,
}

impl Progress {
    pub fn new(shown: bool) -> Self {
        Self { shown, last: None }
    }

    pub fn show(&mut self, message: Message) {
        if !self.shown || message.topic != PROGRESS {
            return;
        }
        if let Some(line) = self.line(&message.data["step"]) {
            eprintln!("{line}");
        }
    }

    /// A new line for a new phase or package; the counts in between are not
    /// worth one.
    fn line(&mut self, step: &Value) -> Option<String> {
        let Event { backend, progress } = serde_json::from_value(step.clone()).ok()?;
        let now = (backend, progress.phase, progress.package);
        if self.last.as_ref() == Some(&now) {
            return None;
        }
        let (backend, phase, package) = &now;
        let doing = match phase {
            Phase::Resolve => "resolving",
            Phase::Download => "downloading",
            Phase::Build => "building",
            Phase::Install => "installing",
            Phase::Remove => "removing",
            Phase::Configure => "configuring",
            Phase::Other => "working",
        };
        let line = match package {
            Some(package) => format!("{backend}: {doing} {package}"),
            None => format!("{backend}: {doing}"),
        };
        self.last = Some(now);
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn counts_of_the_same_step_are_one_line() {
        let mut progress = Progress::new(true);
        let step = |phase: &str, package: &str, done: u64| {
            json!({
                "backend": "pacman",
                "progress": {"phase": phase, "package": package, "done": done, "total": 2},
            })
        };
        assert_eq!(
            progress.line(&step("install", "editor", 1)).as_deref(),
            Some("pacman: installing editor")
        );
        assert_eq!(progress.line(&step("install", "editor", 2)), None);
        assert_eq!(
            progress.line(&step("install", "viewer", 2)).as_deref(),
            Some("pacman: installing viewer")
        );
        assert_eq!(
            progress.line(&step("polishing", "viewer", 2)).as_deref(),
            Some("pacman: working viewer")
        );
    }
}
