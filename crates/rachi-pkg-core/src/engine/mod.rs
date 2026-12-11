//! The operations over the set of enabled backends.
//!
//! # Concurrency
//!
//! The trait takes `&mut self`: a backend is one machine or one pair of
//! pipes, and calls to it go one after the other. A read must not wait for
//! a change that may take minutes, so each enabled backend is given as two
//! handles to the same source, one that only reads and one that changes
//! (the daemon starts two processes, or opens two connections). Every
//! operation takes `&self`, the handles sit behind their own locks, and the
//! host is locked only for the moment a file is read or written, never for
//! the length of a call to a backend.
//!
//! One changing operation runs at a time; the next is `pkg.busy` at once.
//!
//! # Order of a change
//!
//! The action comes first, then the manifest, then the record of what was
//! applied (`packages.applied.toml`), each written as soon as its turn has
//! come. A failure leaves the system ahead of the files, never behind, and
//! repeating the command ends the same. A manifest that is not valid
//! refuses every changing operation before any backend is called.

mod change;
mod control;
mod report;
mod resolve;
mod system;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rachi_agent::AgentError;
use rachi_host::Host;

pub use change::{InstallRequest, RemoveRequest, UpdateRequest};
pub use control::Control;
pub use report::{
    Answered, Change, Compared, Done, EngineError, Event, Failure, Planned, Unavailable, Verb,
    schemas,
};
pub use system::{SystemOp, SystemOutcome, SystemPackage, SystemPlan, SystemSteps};

use crate::backend::{PkgBackend, Result};
use crate::diff::{self, Diff};
use crate::errors;
use crate::manifest::{Applied, Manifest};
use crate::plan;
use crate::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};
use control::Cell;

/// A backend as the engine holds it.
pub type Boxed = Box<dyn PkgBackend + Send>;

struct Slot {
    reader: Mutex<Boxed>,
    changer: Mutex<Boxed>,
}

/// What the enabled backends report as installed, and who could not.
pub(crate) struct Installed {
    pub(crate) packages: Vec<PkgInfo>,
    pub(crate) answered: BTreeSet<BackendId>,
    pub(crate) unavailable: Vec<Unavailable>,
}

pub struct Engine<H> {
    host: Mutex<H>,
    manifest: PathBuf,
    applied: PathBuf,
    backends: BTreeMap<BackendId, Slot>,
    cell: Cell,
}

pub(crate) fn locked<Guarded>(mutex: &Mutex<Guarded>) -> MutexGuard<'_, Guarded> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<H: Host> Engine<H> {
    /// An engine with no backend yet: `manifest` is `packages.toml`,
    /// `applied` the record of what was applied.
    pub fn new(host: H, manifest: impl Into<PathBuf>, applied: impl Into<PathBuf>) -> Self {
        Self {
            host: Mutex::new(host),
            manifest: manifest.into(),
            applied: applied.into(),
            backends: BTreeMap::new(),
            cell: Cell::default(),
        }
    }

    /// Enables a backend given as two handles to one source: `reader` for
    /// what only reads, `changer` for what changes. Refused when they are
    /// not the same backend or it is enabled already.
    pub fn enable(&mut self, reader: Boxed, changer: Boxed) -> Result<()> {
        let id = reader.id();
        if changer.id() != id || self.backends.contains_key(&id) {
            return Err(AgentError::invalid_input(format!(
                "the backend `{id}` is enabled twice or its handles differ"
            ))
            .detail("value", id.as_str()));
        }
        self.backends.insert(
            id,
            Slot {
                reader: Mutex::new(reader),
                changer: Mutex::new(changer),
            },
        );
        Ok(())
    }

    /// A backend whose clones are one machine (`MemBackend`): both handles
    /// are clones.
    pub fn enable_shared<Shared>(&mut self, backend: Shared) -> Result<()>
    where
        Shared: PkgBackend + Clone + Send + 'static,
    {
        self.enable(Box::new(backend.clone()), Box::new(backend))
    }

    /// The enabled backends, by priority.
    pub fn enabled(&self) -> Vec<BackendId> {
        let mut ids: Vec<BackendId> = self.backends.keys().cloned().collect();
        ids.sort_by(|left, right| left.priority().cmp(&right.priority()));
        ids
    }

    /// Whether a changing operation runs.
    pub fn is_busy(&self) -> bool {
        self.cell.is_running()
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest
    }

    pub fn applied_path(&self) -> &Path {
        &self.applied
    }

    /// Packages of the catalogues that match, over all backends or one.
    pub fn search(&self, query: &str, via: Option<&BackendId>) -> Result<Answered<PkgRef>> {
        let asked = self.ask(via, |backend| backend.search(query))?;
        answered(asked, |_| false)
    }

    /// What the backends know of a package. A backend that does not know it
    /// is no warning while another does.
    pub fn info(&self, name: &str, via: Option<&BackendId>) -> Result<Answered<PkgInfo>> {
        let asked = self.ask(via, |backend| {
            let package = PkgRef::new(backend.id(), name);
            backend.info(&package).map(|info| vec![info])
        })?;
        answered(asked, |error| error.id() == errors::NOT_FOUND.id)
    }

    pub fn list_installed(&self, via: Option<&BackendId>) -> Result<Answered<PkgInfo>> {
        let asked = self.ask(via, |backend| backend.list_installed())?;
        answered(asked, |_| false)
    }

    pub fn list_updates(&self, via: Option<&BackendId>) -> Result<Answered<PkgUpdate>> {
        let asked = self.ask(via, |backend| backend.list_updates())?;
        answered(asked, |_| false)
    }

    /// What differs between the manifest and the system.
    pub fn diff(&self) -> Result<Compared> {
        let (manifest, applied) = self.load()?;
        let installed = self.installed();
        Ok(Compared {
            diff: self.compare(&manifest, &applied, &installed),
            unavailable: installed.unavailable,
        })
    }

    /// What `sync` would do; nothing is changed.
    pub fn plan(&self, prune: bool) -> Result<Planned> {
        let compared = self.diff()?;
        Ok(Planned {
            plan: plan::sync(&compared.diff, prune),
            unavailable: compared.unavailable,
        })
    }

    pub(crate) fn host(&self) -> MutexGuard<'_, H> {
        locked(&self.host)
    }

    /// The manifest and the record, as they are on the disk now.
    pub(crate) fn load(&self) -> Result<(Manifest, Applied)> {
        let mut host = self.host();
        let manifest = Manifest::read(&mut *host, &self.manifest)?;
        let applied = Applied::read(&mut *host, &self.applied)?;
        Ok((manifest, applied))
    }

    /// The backends a read goes to, by priority. `via` that is not enabled
    /// is `input.invalid`.
    pub(crate) fn targets(&self, via: Option<&BackendId>) -> Result<Vec<BackendId>> {
        let Some(via) = via else {
            return Ok(self.enabled());
        };
        if self.backends.contains_key(via) {
            return Ok(vec![via.clone()]);
        }
        let enabled: Vec<String> = self.enabled().iter().map(ToString::to_string).collect();
        Err(
            AgentError::invalid_input(format!("the backend `{via}` is not enabled"))
                .detail("argument", "via")
                .detail("value", via.as_str())
                .detail("expected", enabled),
        )
    }

    fn ask<Item>(
        &self,
        via: Option<&BackendId>,
        call: impl Fn(&mut dyn PkgBackend) -> Result<Vec<Item>>,
    ) -> Result<Vec<(BackendId, Result<Vec<Item>>)>> {
        let targets = self.targets(via)?;
        Ok(self.gather(&targets, call))
    }

    /// The same question to each backend through its reading handle.
    pub(crate) fn gather<Answer>(
        &self,
        targets: &[BackendId],
        call: impl Fn(&mut dyn PkgBackend) -> Result<Answer>,
    ) -> Vec<(BackendId, Result<Answer>)> {
        targets
            .iter()
            .filter_map(|id| self.backends.get(id).map(|slot| (id, slot)))
            .map(|(id, slot)| (id.clone(), call(&mut **locked(&slot.reader))))
            .collect()
    }

    pub(crate) fn changer(&self, backend: &BackendId) -> Result<MutexGuard<'_, Boxed>> {
        self.backends
            .get(backend)
            .map(|slot| locked(&slot.changer))
            .ok_or_else(|| AgentError::internal(format!("`{backend}` is not enabled")))
    }

    pub(crate) fn installed(&self) -> Installed {
        let mut installed = Installed {
            packages: Vec::new(),
            answered: BTreeSet::new(),
            unavailable: Vec::new(),
        };
        for (backend, answer) in self.gather(&self.enabled(), |backend| backend.list_installed()) {
            match answer {
                Ok(packages) => {
                    installed.answered.insert(backend);
                    installed
                        .packages
                        .extend(packages.into_iter().filter(|info| info.installed));
                }
                Err(error) => installed
                    .unavailable
                    .push(Unavailable::new(&backend, &error)),
            }
        }
        installed
    }

    /// The comparison over the backends that answered; a section of one
    /// that did not is not a difference to act on, and one that is enabled
    /// is not "skipped".
    pub(crate) fn compare(
        &self,
        manifest: &Manifest,
        applied: &Applied,
        installed: &Installed,
    ) -> Diff {
        let mut diff = diff::compare(manifest, &installed.packages, applied, &installed.answered);
        diff.skipped
            .retain(|skipped| !self.backends.contains_key(&skipped.backend));
        diff
    }
}

/// Every answer, the failures as warnings; the first error when nobody
/// answered. `tolerated` errors are neither.
fn answered<Item>(
    asked: Vec<(BackendId, Result<Vec<Item>>)>,
    tolerated: impl Fn(&AgentError) -> bool,
) -> Result<Answered<Item>> {
    let mut items = Vec::new();
    let mut unavailable = Vec::new();
    let mut first_error = None;
    let mut any_answer = false;
    for (backend, answer) in asked {
        match answer {
            Ok(found) => {
                any_answer = true;
                items.extend(found);
            }
            Err(error) => {
                if !tolerated(&error) {
                    unavailable.push(Unavailable::new(&backend, &error));
                }
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        Some(error) if !any_answer => Err(error),
        _ => Ok(Answered { items, unavailable }),
    }
}
