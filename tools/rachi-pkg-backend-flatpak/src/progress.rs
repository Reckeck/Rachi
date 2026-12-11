//! The lines of a change as progress steps.
//!
//! With `--noninteractive` `flatpak` prints no percentage, on a pipe or on a
//! terminal: only one `Installing`, `Updating` or `Uninstalling` line per
//! ref (experiment E3). Each of them is one step.

use rachi_host::Watch;
use rachi_pkg_core::backend::Job;
use rachi_pkg_core::types::{Phase, Progress};

/// The step a line stands for; `None` for any other text.
pub fn step_of(line: &str) -> Option<Progress> {
    let (verb, reference) = line.trim().split_once(' ')?;
    let phase = match verb {
        "Installing" | "Updating" => Phase::Install,
        "Uninstalling" => Phase::Remove,
        _ => return None,
    };
    let mut parts = reference.split('/');
    let (_kind, id) = (parts.next()?, parts.next()?);
    (!id.is_empty() && !reference.contains(' ')).then(|| Progress::of(phase).package(id))
}

/// Gives the steps to the job and asks it whether to stop.
pub struct JobWatch<'job, 'call> {
    job: &'job mut Job<'call>,
}

impl<'job, 'call> JobWatch<'job, 'call> {
    pub fn new(job: &'job mut Job<'call>) -> Self {
        Self { job }
    }
}

impl Watch for JobWatch<'_, '_> {
    fn line(&mut self, line: &str) {
        if let Some(step) = step_of(line) {
            self.job.report(step);
        }
    }

    fn cancelled(&self) -> bool {
        self.job.is_cancelled()
    }
}
