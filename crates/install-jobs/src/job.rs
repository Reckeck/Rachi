use std::collections::BTreeMap;

use install_sys::{Result, Secret, System};

/// The secrets an installation needs, read once from the files the answer
/// file points at. They are handed to steps and never written anywhere.
#[derive(Clone, Debug, Default)]
pub struct Secrets {
    pub disk_passphrase: Option<Secret>,
    /// Password hashes by user name.
    pub password_hashes: BTreeMap<String, Secret>,
}

/// What a step works with.
pub struct Context<'a> {
    pub system: &'a mut dyn System,
    pub secrets: &'a Secrets,
    /// Where the system being installed is mounted.
    pub target: &'a str,
}

/// One step of an installation.
///
/// `check` is the only source of truth about whether the step is done: it
/// looks at the disk, the open containers, the mounts and the files of the
/// target, changes nothing, and does not rely on any record of what ran
/// before. Resuming is walking the plan again and running the steps whose
/// `check` says "not done".
pub trait Job {
    /// The step's name in the plan, the log and the progress events.
    fn id(&self) -> &'static str;

    /// One line for the user: what the step is about to do.
    fn describe(&self) -> String;

    /// Whether the step's result is in place.
    fn check(&self, context: &mut Context<'_>) -> Result<bool>;

    fn run(&self, context: &mut Context<'_>) -> Result<()>;

    /// What the user has to be told once the installation is over, when the
    /// step left something for them to do.
    fn note(&self) -> Option<String> {
        None
    }

    /// Releases what the step holds: mounts, open containers. What it wrote
    /// to the disk stays. Called after a failure and after a finished
    /// installation, also for steps that never ran, so it must be harmless
    /// when there is nothing to release.
    fn cleanup(&self, _context: &mut Context<'_>) -> Result<()> {
        Ok(())
    }
}
