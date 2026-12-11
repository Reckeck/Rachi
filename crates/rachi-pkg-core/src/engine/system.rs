//! The port to the steps that need root.
//!
//! The system backend does not run `pacman` itself: it asks this port, and
//! what stands behind it (the helper with its transaction and its polkit
//! question) lives in another crate. Only the words are here.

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
    /// The whole system: single packages are not upgraded alone.
    Update,
    /// Packages built elsewhere and installed from files.
    InstallFiles {
        files: Vec<String>,
    },
}

/// What a call of the port did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemOutcome {
    pub changed: bool,
    /// What became of the packages, for a person to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// The transaction that holds the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<String>,
    /// The transaction was open before and still is: whoever opened it
    /// decides.
    pub joined: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemPackage {
    pub name: String,
    pub version: String,
}

/// What an operation would do, worked out without the right to do it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemPlan {
    pub install: Vec<SystemPackage>,
    pub remove: Vec<SystemPackage>,
    /// Installed already as a dependency, and now asked for.
    pub mark: Vec<String>,
    /// `false` for an update: the databases are refreshed first, and only
    /// then is it known what there is to upgrade.
    pub complete: bool,
}

impl SystemPlan {
    pub fn is_empty(&self) -> bool {
        self.complete && self.install.is_empty() && self.remove.is_empty() && self.mark.is_empty()
    }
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
