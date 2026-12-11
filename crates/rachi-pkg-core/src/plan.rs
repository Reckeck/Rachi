//! What follows from a [`Diff`]: the steps of `sync`, and the choice of a
//! source for a name. Pure functions; nothing here touches a system.

use std::collections::BTreeMap;

use rachi_agent::output_schema;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::{Diff, sort_packages};
use crate::types::{BackendId, PkgRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Install,
    Remove,
}

/// One call to one backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Step {
    pub backend: BackendId,
    pub action: Action,
    pub packages: Vec<PkgRef>,
}

/// What is not done, and why a person should know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Warning {
    /// Taken out of the manifest and still installed; only `--prune` removes it.
    ExtraKept { package: PkgRef },
    /// The section of a backend that is not enabled.
    Skipped { backend: BackendId, reason: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// Installs and the changes of what drifts first, then removals; inside
    /// each group the backends by priority.
    pub steps: Vec<Step>,
    pub warnings: Vec<Warning>,
}

impl Plan {
    /// Nothing to do: no transaction is opened and nobody is asked.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Brings the system to the manifest. What is unmanaged is never touched;
/// what is extra is removed only with `prune`.
pub fn sync(diff: &Diff, prune: bool) -> Plan {
    let mut installs: Vec<PkgRef> = diff.missing.clone();
    installs.extend(diff.drift.iter().map(|drift| drift.package.clone()));
    sort_packages(&mut installs);
    let mut steps = steps_of(Action::Install, installs);
    let mut warnings = Vec::new();
    if prune {
        steps.extend(steps_of(Action::Remove, diff.extra.clone()));
    } else {
        warnings.extend(diff.extra.iter().map(|package| Warning::ExtraKept {
            package: package.clone(),
        }));
    }
    warnings.extend(diff.skipped.iter().map(|skipped| Warning::Skipped {
        backend: skipped.backend.clone(),
        reason: skipped.reason.clone(),
    }));
    Plan { steps, warnings }
}

/// `packages` are sorted by priority already: one step per run of a backend.
fn steps_of(action: Action, packages: Vec<PkgRef>) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for package in packages {
        match steps.last_mut() {
            Some(step) if step.backend == package.backend => step.packages.push(package),
            _ => steps.push(Step {
                backend: package.backend.clone(),
                action,
                packages: vec![package],
            }),
        }
    }
    steps
}

/// Why no source could be chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChooseError {
    /// No source has anything of this name.
    NotFound,
    /// A person has to say which: the candidates, in priority order.
    Ambiguous(Vec<PkgRef>),
}

/// The source of `name` when no `--via` was given: of the backends that have
/// a package of exactly this name, the first by priority (pacman, flatpak,
/// aur, box, then the others by id). Several of that name inside one
/// backend, or no exact name anywhere but some hits, are not resolved by
/// guessing.
pub fn choose(name: &str, hits: &BTreeMap<BackendId, Vec<PkgRef>>) -> Result<PkgRef, ChooseError> {
    let mut ordered: Vec<&Vec<PkgRef>> = {
        let mut entries: Vec<(&BackendId, &Vec<PkgRef>)> = hits.iter().collect();
        entries.sort_by(|left, right| left.0.priority().cmp(&right.0.priority()));
        entries.into_iter().map(|(_, found)| found).collect()
    };
    ordered.retain(|found| !found.is_empty());
    for found in &ordered {
        let mut exact = found.iter().filter(|package| package.name == name);
        match (exact.next(), exact.next()) {
            (None, _) => {}
            (Some(only), None) => return Ok(only.clone()),
            (Some(_), Some(_)) => {
                return Err(ChooseError::Ambiguous(
                    found
                        .iter()
                        .filter(|package| package.name == name)
                        .cloned()
                        .collect(),
                ));
            }
        }
    }
    let candidates: Vec<PkgRef> = ordered.into_iter().flatten().cloned().collect();
    if candidates.is_empty() {
        Err(ChooseError::NotFound)
    } else {
        Err(ChooseError::Ambiguous(candidates))
    }
}

/// The JSON Schema of the output of `rachi pkg sync --dry-run`.
pub fn schema() -> Value {
    output_schema::<Plan>()
}
