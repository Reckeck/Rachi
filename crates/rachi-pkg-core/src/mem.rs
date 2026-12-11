//! A backend in memory: the contract checks run over it, and the engine, the
//! daemon and the command line are tested with it instead of a real source.
//!
//! Every clone is the same source and the same machine, so a test keeps one
//! to look at what another process of the code did.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};

use crate::backend::{Job, PkgBackend, Result};
use crate::errors;
use crate::types::{BackendId, Phase, PkgInfo, PkgRef, PkgUpdate, Progress};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Offer {
    pub version: String,
    pub description: String,
}

/// What the machine holds of an installed package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    #[serde(default)]
    pub requested: Option<String>,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

/// The source and the machine as plain data: a process that keeps them in a
/// file lets the next process see what the last one did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub offers: BTreeMap<String, Offer>,
    #[serde(default)]
    pub installed: BTreeMap<String, Installed>,
}

impl Installed {
    fn bare(version: &str) -> Self {
        Self {
            version: version.to_owned(),
            requested: None,
            settings: Map::new(),
        }
    }
}

#[derive(Debug, Default)]
struct State {
    offers: BTreeMap<String, Offer>,
    installed: BTreeMap<String, Installed>,
    changes_before_failure: Option<usize>,
    delay: Duration,
}

#[derive(Clone)]
pub struct MemBackend {
    id: BackendId,
    caps: CapSet,
    state: Arc<Mutex<State>>,
}

/// One package a changing call touches: `result` is `None` for a removal.
struct Step {
    name: String,
    result: Option<Installed>,
}

impl MemBackend {
    /// An empty source that can be searched.
    pub fn new(id: BackendId) -> Self {
        Self {
            id,
            caps: CapSet::of(&[pkg::SEARCH]),
            state: Arc::default(),
        }
    }

    /// The same source declaring other capabilities: the branches for what
    /// a backend lacks are run with it.
    pub fn with_caps(mut self, caps: CapSet) -> Self {
        self.caps = caps;
        self
    }

    /// The source offers `name` at `version` from now on, instead of any
    /// other version of it.
    pub fn offer(&self, name: &str, version: &str) {
        self.state().offers.insert(
            name.to_owned(),
            Offer {
                version: version.to_owned(),
                description: format!("the package {name} in memory"),
            },
        );
    }

    /// Somebody installed it past this backend.
    pub fn put(&self, name: &str, version: &str) {
        self.state()
            .installed
            .insert(name.to_owned(), Installed::bare(version));
    }

    /// What is installed, with the version.
    pub fn installed(&self) -> BTreeMap<String, String> {
        self.state()
            .installed
            .iter()
            .map(|(name, held)| (name.clone(), held.version.clone()))
            .collect()
    }

    /// The settings an installed package was installed with.
    pub fn settings_of(&self, name: &str) -> Option<Map<String, Value>> {
        self.state()
            .installed
            .get(name)
            .map(|held| held.settings.clone())
    }

    /// The next changing call fails after `changes` packages were changed.
    pub fn fail_after(&self, changes: usize) {
        self.state().changes_before_failure = Some(changes);
    }

    /// Every changed package takes this long.
    pub fn slow_down(&self, delay: Duration) {
        self.state().delay = delay;
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        Snapshot {
            offers: state.offers.clone(),
            installed: state.installed.clone(),
        }
    }

    /// Replaces what the source offers and what is installed; the failures
    /// and delays on order stay.
    pub fn restore(&self, snapshot: Snapshot) {
        let mut state = self.state();
        state.offers = snapshot.offers;
        state.installed = snapshot.installed;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn offered(&self, package: &PkgRef) -> Result<Offer> {
        self.state()
            .offers
            .get(&package.name)
            .filter(|offer| {
                package
                    .version
                    .as_ref()
                    .is_none_or(|wanted| *wanted == offer.version)
            })
            .cloned()
            .ok_or_else(|| errors::not_found(&self.id, &package.name))
    }

    fn failed(&self, reason: &str, changed: bool) -> AgentError {
        errors::failed(&self.id, reason, changed)
    }

    fn carry_out(&self, steps: &[Step], phase: Phase, job: &mut Job<'_>) -> Result<()> {
        if job.dry_run() {
            return Ok(());
        }
        let (failure, delay) = {
            let mut state = self.state();
            (state.changes_before_failure.take(), state.delay)
        };
        let total = u64::try_from(steps.len()).unwrap_or(u64::MAX);
        for (position, step) in (0_u64..).zip(steps) {
            let changed = position > 0;
            if job.is_cancelled() {
                return Err(self.failed("cancelled", changed));
            }
            if failure.is_some_and(|after| u64::try_from(after) == Ok(position)) {
                return Err(self.failed("asked to fail", changed));
            }
            thread::sleep(delay);
            let mut state = self.state();
            match &step.result {
                Some(held) => state.installed.insert(step.name.clone(), held.clone()),
                None => state.installed.remove(&step.name),
            };
            drop(state);
            job.report(
                Progress::of(phase)
                    .package(&step.name)
                    .counted(position + 1, total),
            );
        }
        if failure.is_some() {
            return Err(self.failed("asked to fail", !steps.is_empty()));
        }
        Ok(())
    }

    fn info_of(&self, name: &str) -> Option<PkgInfo> {
        let state = self.state();
        let offer = state.offers.get(name);
        let installed = state.installed.get(name);
        let version = installed
            .map(|held| &held.version)
            .or(offer.map(|offer| &offer.version))?;
        Some(PkgInfo {
            backend: self.id.clone(),
            name: name.to_owned(),
            version: Some(version.clone()),
            requested: installed.and_then(|held| held.requested.clone()),
            description: offer.map(|offer| offer.description.clone()),
            origin: None,
            size: None,
            installed: installed.is_some(),
        })
    }
}

impl PkgBackend for MemBackend {
    fn id(&self) -> BackendId {
        self.id.clone()
    }

    fn caps(&self) -> CapSet {
        self.caps.clone()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        Ok(self
            .state()
            .offers
            .iter()
            .filter(|(name, _)| name.contains(query))
            .map(|(name, offer)| PkgRef::new(self.id.clone(), name).at(&offer.version))
            .collect())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.info_of(&package.name)
            .ok_or_else(|| errors::not_found(&self.id, &package.name))
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let mut steps = Vec::new();
        for package in packages {
            let offer = self.offered(package)?;
            let there = self.state().installed.get(&package.name).cloned();
            let same_version = there.as_ref().is_some_and(|held| {
                package
                    .version
                    .as_ref()
                    .is_none_or(|wanted| *wanted == held.version)
            });
            let same_settings = there
                .as_ref()
                .is_some_and(|held| held.settings == package.settings);
            if same_version && same_settings {
                continue;
            }
            steps.push(Step {
                name: package.name.clone(),
                result: Some(Installed {
                    version: offer.version,
                    requested: package.version.clone(),
                    settings: package.settings.clone(),
                }),
            });
        }
        self.carry_out(&steps, Phase::Install, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let steps: Vec<Step> = {
            let state = self.state();
            packages
                .iter()
                .filter(|package| state.installed.contains_key(&package.name))
                .map(|package| Step {
                    name: package.name.clone(),
                    result: None,
                })
                .collect()
        };
        self.carry_out(&steps, Phase::Remove, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        let steps: Vec<Step> = self
            .list_updates()?
            .into_iter()
            .map(|update| Step {
                result: self
                    .state()
                    .installed
                    .get(&update.name)
                    .map(|held| Installed {
                        version: update.to,
                        ..held.clone()
                    }),
                name: update.name,
            })
            .collect();
        self.carry_out(&steps, Phase::Install, job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        Ok(self
            .installed()
            .keys()
            .filter_map(|name| self.info_of(name))
            .collect())
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        let state = self.state();
        Ok(state
            .installed
            .iter()
            .filter_map(|(name, held)| {
                let to = &state.offers.get(name)?.version;
                (*to != held.version).then(|| PkgUpdate {
                    backend: self.id.clone(),
                    name: name.clone(),
                    from: held.version.clone(),
                    to: to.clone(),
                })
            })
            .collect())
    }
}
