//! The changing operations: `install`, `remove`, `sync`, `update`.
//!
//! One [`Session`] carries an operation: it holds the manifest and the
//! record read when it began, makes the calls to the backends and writes
//! the files after each call that succeeded.

use std::collections::{BTreeMap, BTreeSet};

use rachi_agent::AgentError;
use rachi_host::Host;
use serde_json::{Map, Value};

use super::report::{Change, Done, EngineError, Unavailable, Verb};
use super::resolve;
use super::{Control, Engine, Installed};
use crate::backend::{Job, PkgBackend, Result};
use crate::errors;
use crate::manifest::{Applied, Manifest, Shape};
use crate::plan::{self, Action, Warning};
use crate::types::{BackendId, PkgRef};

/// `install`: the names, the source, and what the manifest is to say of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallRequest {
    pub names: Vec<String>,
    /// The source; without it the catalogues say (`plan::choose`).
    pub via: Option<BackendId>,
    /// The version, tag or channel for every name.
    pub version: Option<String>,
    /// Settings for every name (`remote`, `url`). A section of the manifest
    /// of the `packages` shape has settings of its own; these must be the
    /// same or none.
    pub settings: Map<String, Value>,
    /// How a section that is not in the manifest yet is written.
    pub shape: Option<Shape>,
}

impl InstallRequest {
    pub fn of(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            names: names.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn via(mut self, backend: BackendId) -> Self {
        self.via = Some(backend);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoveRequest {
    pub names: Vec<String>,
    pub via: Option<BackendId>,
}

/// Without names every backend (or the one `via`) is updated. A backend
/// updates everything it has: the names only choose which backends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateRequest {
    pub names: Vec<String>,
    pub via: Option<BackendId>,
}

struct Session<'op, 'run, H> {
    engine: &'op Engine<H>,
    control: &'op mut Control<'run>,
    manifest: Manifest,
    applied: Applied,
    written: Applied,
    installed: Installed,
    done: Vec<Done>,
}

impl<'op, 'run, H: Host> Session<'op, 'run, H> {
    /// Reads the files (a manifest that is not valid ends the operation
    /// here, before any call) and forgets the records that are neither
    /// wanted nor installed any more: a package put there by hand later
    /// must not turn into something `--prune` removes.
    fn open(
        engine: &'op Engine<H>,
        control: &'op mut Control<'run>,
    ) -> std::result::Result<Self, EngineError> {
        let (manifest, mut applied) = engine.load()?;
        let installed = engine.installed();
        let written = applied.clone();
        for record in applied.packages() {
            let judged = installed.answered.contains(&record.backend);
            let wanted = manifest
                .wanted(&record.backend)
                .iter()
                .any(|package| package.name == record.name);
            let there = installed
                .packages
                .iter()
                .any(|info| info.backend == record.backend && info.name == record.name);
            if judged && !wanted && !there {
                applied.forget(&record);
            }
        }
        Ok(Self {
            engine,
            control,
            manifest,
            applied,
            written,
            installed,
            done: Vec::new(),
        })
    }

    fn fail(&self, error: AgentError) -> EngineError {
        EngineError::after(error, &self.done)
    }

    /// One call to the changing handle of `backend`. A cancel is heard
    /// before it, not in the middle: that is the backend's to hear.
    fn step(
        &mut self,
        backend: &BackendId,
        verb: Verb,
        packages: Vec<PkgRef>,
        call: impl FnOnce(&mut dyn PkgBackend, &mut Job<'_>) -> Result<()>,
    ) -> std::result::Result<(), EngineError> {
        if self.control.is_cancelled() {
            return Err(self.fail(errors::failed(backend, "cancelled", !self.done.is_empty())));
        }
        let mut changer = self
            .engine
            .changer(backend)
            .map_err(|error| self.fail(error))?;
        let result = self.control.call(backend, |job| call(&mut **changer, job));
        drop(changer);
        result.map_err(|error| self.fail(error))?;
        self.done.push(Done {
            backend: backend.clone(),
            verb,
            packages,
        });
        Ok(())
    }

    fn save_manifest(&mut self) -> std::result::Result<(), EngineError> {
        if self.control.dry_run() {
            return Ok(());
        }
        let result = self.manifest.write(&mut *self.engine.host());
        result.map_err(|error| self.fail(error))
    }

    fn save_applied(&mut self) -> std::result::Result<(), EngineError> {
        if self.control.dry_run() || self.applied == self.written {
            return Ok(());
        }
        let result = self.applied.write(&mut *self.engine.host());
        result.map_err(|error| self.fail(error))?;
        self.written = self.applied.clone();
        Ok(())
    }

    /// After an install: the manifest says it, then the record does. What
    /// the record holds is what the manifest wants now, so that the two
    /// never drift apart.
    fn record_install(
        &mut self,
        packages: &[PkgRef],
        shape: Option<Shape>,
    ) -> std::result::Result<(), EngineError> {
        let mut changed = false;
        for package in packages {
            let shape = shape.unwrap_or_else(|| Shape::usual(&package.backend));
            changed |= self.manifest.add(package, shape);
        }
        if changed {
            self.save_manifest()?;
        }
        let wanted: Vec<PkgRef> = packages
            .iter()
            .map(|package| {
                self.manifest
                    .wanted(&package.backend)
                    .into_iter()
                    .find(|known| known.name == package.name)
                    .unwrap_or_else(|| package.clone())
            })
            .collect();
        self.record_applied(&wanted)
    }

    fn record_applied(&mut self, packages: &[PkgRef]) -> std::result::Result<(), EngineError> {
        for package in packages {
            self.applied.record(package);
        }
        self.save_applied()
    }

    fn forget(
        &mut self,
        packages: &[PkgRef],
        from_manifest: bool,
    ) -> std::result::Result<(), EngineError> {
        let mut changed = false;
        for package in packages {
            if from_manifest {
                changed |= self.manifest.remove(package);
            }
            self.applied.forget(package);
        }
        if changed {
            self.save_manifest()?;
        }
        self.save_applied()
    }

    /// Writes what is left to write and tells what was done and what still
    /// differs.
    fn finish(mut self, warnings: Vec<Warning>) -> std::result::Result<Change, EngineError> {
        self.save_applied()?;
        let after = self.engine.installed();
        let diff = self.engine.compare(&self.manifest, &self.applied, &after);
        let changed = !self.control.dry_run()
            && self
                .done
                .iter()
                .any(|step| made_a_difference(step, &self.installed, &after));
        let mut unavailable = self.installed.unavailable;
        for late in after.unavailable {
            if !unavailable.contains(&late) {
                unavailable.push(late);
            }
        }
        Ok(Change {
            changed,
            done: self.done,
            warnings,
            unavailable,
            diff,
        })
    }
}

/// Name, version, and the version as it was asked for.
type Listed = (String, Option<String>, Option<String>);

/// Whether a call left another system behind. An installation of what is
/// there already does not: the backend lists the same packages as before.
/// Where that cannot be told, it did: an update also changes packages nobody
/// asked for, and a setting is not in the list.
fn made_a_difference(step: &Done, before: &Installed, after: &Installed) -> bool {
    let listed = |installed: &Installed| -> Option<BTreeSet<Listed>> {
        installed.answered.contains(&step.backend).then(|| {
            installed
                .packages
                .iter()
                .filter(|info| info.backend == step.backend)
                .map(|info| {
                    (
                        info.name.clone(),
                        info.version.clone(),
                        info.requested.clone(),
                    )
                })
                .collect()
        })
    };
    let told = step.verb != Verb::Update
        && step
            .packages
            .iter()
            .all(|package| package.settings.is_empty());
    match (listed(before), listed(after)) {
        (Some(before), Some(after)) if told => before != after,
        _ => true,
    }
}

fn by_backend(packages: Vec<PkgRef>) -> Vec<(BackendId, Vec<PkgRef>)> {
    let mut groups: BTreeMap<BackendId, Vec<PkgRef>> = BTreeMap::new();
    for package in packages {
        groups
            .entry(package.backend.clone())
            .or_default()
            .push(package);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by(|left, right| left.0.priority().cmp(&right.0.priority()));
    groups
}

impl<H: Host> Engine<H> {
    /// Installs the names, one call per backend in priority order. After
    /// each call the packages are in the manifest and in the record.
    pub fn install(
        &self,
        request: &InstallRequest,
        control: &mut Control<'_>,
    ) -> std::result::Result<Change, EngineError> {
        let _running = self.cell.enter()?;
        let mut session = Session::open(self, control)?;
        let (packages, silent) = resolve::install_targets(self, &session.manifest, request)
            .map_err(|error| session.fail(error))?;
        for source in silent {
            if !session.installed.unavailable.contains(&source) {
                session.installed.unavailable.push(source);
            }
        }
        for (backend, group) in by_backend(packages) {
            let call_packages = group.clone();
            session.step(&backend, Verb::Install, group.clone(), |target, job| {
                target.install(&call_packages, job)
            })?;
            session.record_install(&group, request.shape)?;
        }
        session.finish(Vec::new())
    }

    /// Removes the names, then takes them out of the manifest and the record.
    pub fn remove(
        &self,
        request: &RemoveRequest,
        control: &mut Control<'_>,
    ) -> std::result::Result<Change, EngineError> {
        let _running = self.cell.enter()?;
        let mut session = Session::open(self, control)?;
        let packages = resolve::removal_targets(
            self,
            &session.manifest,
            &session.applied,
            &session.installed,
            request,
        )
        .map_err(|error| session.fail(error))?;
        for (backend, group) in by_backend(packages) {
            let call_packages = group.clone();
            session.step(&backend, Verb::Remove, group.clone(), |target, job| {
                target.remove(&call_packages, job)
            })?;
            session.forget(&group, true)?;
        }
        session.finish(Vec::new())
    }

    /// Brings the system to the manifest. The manifest is never written; the
    /// record is, after every step. An empty plan calls no backend.
    pub fn sync(
        &self,
        prune: bool,
        control: &mut Control<'_>,
    ) -> std::result::Result<Change, EngineError> {
        let _running = self.cell.enter()?;
        let mut session = Session::open(self, control)?;
        let diff = self.compare(&session.manifest, &session.applied, &session.installed);
        let plan = plan::sync(&diff, prune);
        for step in &plan.steps {
            let packages = step.packages.clone();
            match step.action {
                Action::Install => {
                    session.step(
                        &step.backend,
                        Verb::Install,
                        packages.clone(),
                        |target, job| target.install(&packages, job),
                    )?;
                    session.record_applied(&step.packages)?;
                }
                Action::Remove => {
                    session.step(
                        &step.backend,
                        Verb::Remove,
                        packages.clone(),
                        |target, job| target.remove(&packages, job),
                    )?;
                    session.forget(&step.packages, false)?;
                }
            }
        }
        session.finish(plan.warnings)
    }

    /// Brings what is installed to what the sources offer. Changes neither
    /// the manifest nor the versions in it.
    pub fn update(
        &self,
        request: &UpdateRequest,
        control: &mut Control<'_>,
    ) -> std::result::Result<Change, EngineError> {
        let _running = self.cell.enter()?;
        let mut session = Session::open(self, control)?;
        let targets = resolve::update_targets(self, &session.installed, request)
            .map_err(|error| session.fail(error))?;
        let mut unavailable = Vec::new();
        for backend in targets {
            let offered = self
                .gather(std::slice::from_ref(&backend), |target| {
                    target.list_updates()
                })
                .into_iter()
                .next()
                .map(|(_, answer)| answer);
            let packages = match offered {
                Some(Ok(updates)) if updates.is_empty() => continue,
                Some(Ok(updates)) => updates
                    .into_iter()
                    .map(|update| PkgRef::new(update.backend, update.name).at(update.to))
                    .collect(),
                Some(Err(error)) => {
                    unavailable.push(Unavailable::new(&backend, &error));
                    Vec::new()
                }
                None => continue,
            };
            session.step(&backend, Verb::Update, packages, |target, job| {
                target.update(job)
            })?;
        }
        session.installed.unavailable.extend(unavailable);
        session.finish(Vec::new())
    }
}
