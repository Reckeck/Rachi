//! The lines of `mise` as progress steps.
//!
//! All progress goes to stderr (experiment E3): a line `mise ✓ tool@version
//! 586ms` for each tool that was done, `mise ✗ …` for one that failed and a
//! bar line with block characters. Only the done lines are steps.

use rachi_host::Watch;
use rachi_pkg_core::backend::Job;
use rachi_pkg_core::types::{Phase, Progress};

/// The tool a `✓` line tells about; `None` for any other text.
pub fn done_tool(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("mise ✓ ")?;
    let argument = rest.split_whitespace().next()?;
    Some(argument.rsplit_once('@').map_or(argument, |(tool, _)| tool))
}

/// Gives a step per finished tool to the job and asks it whether to stop.
pub struct JobWatch<'job, 'call> {
    job: &'job mut Job<'call>,
    phase: Phase,
    total: u64,
    done: u64,
}

impl<'job, 'call> JobWatch<'job, 'call> {
    /// `total` is how many tools the command was given.
    pub fn new(job: &'job mut Job<'call>, phase: Phase, total: u64) -> Self {
        Self {
            job,
            phase,
            total,
            done: 0,
        }
    }
}

impl Watch for JobWatch<'_, '_> {
    fn line(&mut self, line: &str) {
        if let Some(tool) = done_tool(line) {
            self.done = (self.done + 1).min(self.total);
            let step = Progress::of(self.phase)
                .package(tool)
                .counted(self.done, self.total);
            self.job.report(step);
        }
    }

    fn cancelled(&self) -> bool {
        self.job.is_cancelled()
    }
}
