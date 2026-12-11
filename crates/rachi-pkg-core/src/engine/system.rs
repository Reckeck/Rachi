//! The port to the steps that need root.
//!
//! The system backend does not run `pacman` itself: it asks this port, and
//! what stands behind it (the helper with its transaction and its polkit
//! question) lives in another crate. Only the words are here.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::backend::Result;
use crate::types::Progress;

/// What is asked of the system.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SystemOp {
    Install {
        names: Vec<String>,
    },
    Remove {
        names: Vec<String>,
    },
    /// No names: every package that has an update.
    Update {
        names: Vec<String>,
    },
    /// Packages built elsewhere and installed from files.
    InstallFiles {
        files: Vec<PathBuf>,
    },
}

/// What a call of the port did, as far as it can tell.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemOutcome {
    /// Whether the set of installed packages is another one now.
    pub changed: bool,
    /// The transaction the change ran in, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<String>,
    /// Whether a failed change was taken back by rolling the transaction back.
    pub rolled_back: bool,
    /// Whether the change takes effect only after a restart.
    pub reboot: bool,
}

/// What the helper would do, worked out without the right to do it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemPlan {
    /// The exact packages that would be installed, removed or updated.
    pub targets: Vec<String>,
}

pub trait SystemSteps {
    /// Works out what `op` would change and changes nothing. Refuses what
    /// cannot be done (an unknown name, broken dependencies) before any
    /// transaction is open.
    fn plan(&mut self, op: &SystemOp) -> Result<SystemPlan>;

    /// Carries `op` out. `progress` hears the steps; `cancel` is set by
    /// another thread to ask the call to stop at the next safe point. An
    /// operation that was cancelled and did part of its work is a failure.
    fn apply(
        &mut self,
        op: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome>;
}
