//! Runs the steps of an installation in order.
//!
//! The engine keeps no record of what is done. Every run walks the whole
//! plan and asks each step whether its result is in place; a step that says
//! yes is skipped. That is what makes resuming after a failure the same
//! walk as a first run.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use install_jobs::{Context, Job};
use install_sys::SysError;

/// What happens during a run, in order. A user interface draws progress from
/// these; the log is these, one per line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The step's result was already in place.
    Skipped {
        id: &'static str,
        index: usize,
        total: usize,
    },
    Started {
        id: &'static str,
        index: usize,
        total: usize,
        what: String,
    },
    Finished {
        id: &'static str,
    },
    Failed {
        id: &'static str,
        error: SysError,
    },
    Released {
        id: &'static str,
    },
    /// Releasing failed; the run goes on releasing the rest.
    ReleaseFailed {
        id: &'static str,
        error: SysError,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// A step failed. What the steps held has been released.
    Step { id: &'static str, error: SysError },
    /// Stopped between two steps on request. What the steps held has been released.
    Cancelled { before: &'static str },
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step { id, error } => write!(formatter, "step `{id}` failed: {error}"),
            Self::Cancelled { before } => write!(formatter, "cancelled before step `{before}`"),
        }
    }
}

impl std::error::Error for EngineError {}

/// How a run ended when no step failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub ran: usize,
    pub skipped: usize,
}

/// Releases what the steps hold, last step first. A step that cannot release
/// is reported and does not stop the others.
fn release(jobs: &[Box<dyn Job>], context: &mut Context<'_>, events: &mut dyn FnMut(Event)) {
    for job in jobs.iter().rev() {
        match job.cleanup(context) {
            Ok(()) => events(Event::Released { id: job.id() }),
            Err(error) => events(Event::ReleaseFailed {
                id: job.id(),
                error,
            }),
        }
    }
}

/// Walks the plan: skips the steps that are done, runs the rest. Whatever
/// the outcome, what the steps hold (mounts, open containers) is released
/// before returning, so the disk can be taken away or the run repeated.
pub fn run(
    jobs: &[Box<dyn Job>],
    context: &mut Context<'_>,
    cancel: &AtomicBool,
    events: &mut dyn FnMut(Event),
) -> Result<Summary, EngineError> {
    let total = jobs.len();
    let mut summary = Summary { ran: 0, skipped: 0 };
    let mut outcome = Ok(());
    for (index, job) in jobs.iter().enumerate() {
        let id = job.id();
        if cancel.load(Ordering::SeqCst) {
            outcome = Err(EngineError::Cancelled { before: id });
            break;
        }
        let step = job.check(context).and_then(|done| {
            if done {
                events(Event::Skipped { id, index, total });
                summary.skipped += 1;
                return Ok(());
            }
            events(Event::Started {
                id,
                index,
                total,
                what: job.describe(),
            });
            job.run(context)?;
            events(Event::Finished { id });
            summary.ran += 1;
            Ok(())
        });
        if let Err(error) = step {
            events(Event::Failed {
                id,
                error: error.clone(),
            });
            outcome = Err(EngineError::Step { id, error });
            break;
        }
    }
    release(jobs, context, events);
    outcome.map(|()| summary)
}

#[cfg(test)]
mod tests {
    use install_jobs::Secrets;
    use install_sys::{Fake, FirmwareKind};

    use super::*;

    /// A step whose result is a file, and which holds a second file while
    /// the installation runs.
    struct Touch {
        id: &'static str,
    }

    impl Touch {
        fn result(&self) -> String {
            format!("/disk/{}", self.id)
        }

        fn held(&self) -> String {
            format!("/held/{}", self.id)
        }
    }

    impl Job for Touch {
        fn id(&self) -> &'static str {
            self.id
        }

        fn describe(&self) -> String {
            format!("touch {}", self.id)
        }

        fn check(&self, context: &mut Context<'_>) -> install_sys::Result<bool> {
            Ok(context.system.read(&self.result())?.is_some()
                && context.system.read(&self.held())?.is_some())
        }

        fn run(&self, context: &mut Context<'_>) -> install_sys::Result<()> {
            context.system.write(&self.held(), b"held", 0o600)?;
            context.system.write(&self.result(), b"done", 0o644)
        }

        fn cleanup(&self, context: &mut Context<'_>) -> install_sys::Result<()> {
            if context.system.read(&self.held())?.is_some() {
                context.system.write(&self.held(), b"", 0o600)?;
            }
            Ok(())
        }
    }

    fn plan() -> Vec<Box<dyn Job>> {
        ["one", "two", "three"]
            .into_iter()
            .map(|id| Box::new(Touch { id }) as Box<dyn Job>)
            .collect()
    }

    fn walk(fake: &mut Fake, cancel: bool) -> (Result<Summary, EngineError>, Vec<String>) {
        let secrets = Secrets::default();
        let mut context = Context {
            system: fake,
            secrets: &secrets,
            target: "/mnt",
        };
        let mut seen = Vec::new();
        let outcome = run(
            &plan(),
            &mut context,
            &AtomicBool::new(cancel),
            &mut |event| {
                seen.push(match event {
                    Event::Skipped { id, .. } => format!("skip {id}"),
                    Event::Started {
                        id, index, total, ..
                    } => format!("start {id} {}/{total}", index + 1),
                    Event::Finished { id } => format!("finish {id}"),
                    Event::Failed { id, .. } => format!("fail {id}"),
                    Event::Released { id } => format!("release {id}"),
                    Event::ReleaseFailed { id, .. } => format!("release-failed {id}"),
                });
            },
        );
        (outcome, seen)
    }

    #[test]
    fn a_clean_run_does_every_step_and_releases_in_reverse() {
        let mut fake = Fake::new(FirmwareKind::Uefi, 0);
        let (outcome, seen) = walk(&mut fake, false);
        assert_eq!(outcome, Ok(Summary { ran: 3, skipped: 0 }));
        assert_eq!(
            seen,
            [
                "start one 1/3",
                "finish one",
                "start two 2/3",
                "finish two",
                "start three 3/3",
                "finish three",
                "release three",
                "release two",
                "release one"
            ]
        );
    }

    #[test]
    fn a_failure_stops_the_run_and_releases_everything() {
        let mut fake = Fake::new(FirmwareKind::Uefi, 0);
        fake.fail_on("write /disk/two");
        let (outcome, seen) = walk(&mut fake, false);
        assert!(matches!(outcome, Err(EngineError::Step { id: "two", .. })));
        assert_eq!(
            seen[2..],
            [
                "start two 2/3",
                "fail two",
                "release three",
                "release two",
                "release one"
            ]
        );
    }

    #[test]
    fn a_release_that_fails_does_not_stop_the_others() {
        let mut fake = Fake::new(FirmwareKind::Uefi, 0);
        walk(&mut fake, false).0.unwrap();
        fake.fail_on("write /held/two");
        let (outcome, seen) = walk(&mut fake, false);
        assert_eq!(outcome, Ok(Summary { ran: 0, skipped: 3 }));
        assert_eq!(
            seen[3..],
            ["release three", "release-failed two", "release one"]
        );
    }

    #[test]
    fn cancelling_runs_nothing_and_still_releases() {
        let mut fake = Fake::new(FirmwareKind::Uefi, 0);
        let (outcome, seen) = walk(&mut fake, true);
        assert_eq!(outcome, Err(EngineError::Cancelled { before: "one" }));
        assert_eq!(seen, ["release three", "release two", "release one"]);
        assert!(fake.transcript().is_empty());
    }
}
