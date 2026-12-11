//! The backend over a [`Host`]: who it is, what it reads, and the part of
//! the errors every method shares. Changes are in `install`, `remove` and
//! `update`.

use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};
use rachi_host::Host;
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};

use crate::driver::Driver;
use crate::failure::{Cause, Problem};
use crate::images;
use crate::quadlet::Quadlet;
use crate::store::{Slot, Store};
use crate::validate::{check_image, check_name};

pub const BACKEND: &str = "oci";

/// A volume the service named in its file. It is never removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptVolume {
    pub package: String,
    pub volume: String,
}

/// What a removal leaves for the person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Removal {
    /// The volumes named in the files; none is deleted.
    pub volumes: Vec<KeptVolume>,
    /// Images that stay because this backend did not pull them (they may
    /// come from `podman load` and cannot be fetched again) or another file
    /// uses them. `podman rmi IMAGE` removes one.
    pub images: Vec<String>,
}

pub struct OciBackend<H: Host> {
    pub(crate) id: BackendId,
    pub(crate) driver: Driver<H>,
    pub(crate) store: Store,
}

impl<H: Host> OciBackend<H> {
    /// Refuses to run as root: the containers of this backend are rootless
    /// and belong to a user.
    pub fn new(host: H, quadlet_dir: PathBuf) -> Result<Self> {
        let id = BackendId::new(BACKEND)?;
        if host.effective_uid() == 0 {
            return Err(errors::failed(
                &id,
                "the oci backend runs as the user whose containers they are, never as root",
                false,
            ));
        }
        Ok(Self {
            id,
            driver: Driver::new(host),
            store: Store::new(quadlet_dir),
        })
    }

    pub(crate) fn unit(name: &str) -> String {
        format!("{name}.service")
    }

    /// `changed` is whether the machine differs from before the call.
    /// An unknown image of an untouched machine is `pkg.not_found`.
    pub(crate) fn refusal(&self, problem: Problem, package: &str, changed: bool) -> AgentError {
        if problem.cause == Cause::UnknownImage && !changed {
            return errors::not_found(&self.id, package);
        }
        errors::failed(&self.id, &problem.reason, changed)
    }

    pub(crate) fn untouched(&self, problem: Problem) -> AgentError {
        errors::failed(&self.id, &problem.reason, false)
    }

    pub(crate) fn foreign(&self, name: &str) -> AgentError {
        let path = self.store.path(name);
        errors::failed(
            &self.id,
            &format!(
                "{} was not written by this backend (a person wrote it); it is left as it is: \
                 rename or remove it yourself",
                path.display()
            ),
            false,
        )
    }

    fn info_of(&self, name: &str, file: &Quadlet) -> PkgInfo {
        PkgInfo {
            backend: self.id.clone(),
            name: name.to_owned(),
            version: file.image.as_deref().map(images::with_tag),
            requested: file.image.clone(),
            description: None,
            origin: None,
            size: None,
            installed: true,
        }
    }

    pub(crate) fn kept_volumes(name: &str, file: &Quadlet) -> Vec<KeptVolume> {
        file.volumes
            .iter()
            .map(|volume| KeptVolume {
                package: name.to_owned(),
                volume: volume.clone(),
            })
            .collect()
    }
}

impl<H: Host> PkgBackend for OciBackend<H> {
    fn id(&self) -> BackendId {
        self.id.clone()
    }

    /// Neither `pkg.search` nor `pkg.rollback`: images are not searched here
    /// and a container is not rolled back.
    fn caps(&self) -> CapSet {
        CapSet::new()
    }

    fn search(&mut self, _query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        Ok(Vec::new())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        let name = check_name(&package.name)?;
        match self.store.slot(self.driver.host(), name) {
            Ok(Slot::Ours(file)) => return Ok(self.info_of(name, &file)),
            Ok(Slot::Free) => {}
            Ok(Slot::Foreign) => return Err(errors::not_found(&self.id, name)),
            Err(problem) => return Err(self.untouched(problem)),
        }
        let Some(image) = package.version.as_deref() else {
            return Err(errors::not_found(&self.id, name));
        };
        let image = check_image(image)?;
        let known = match self.driver.image_present(image) {
            Ok(true) => Ok(()),
            Ok(false) => self.driver.probe_registry(image),
            Err(problem) => Err(problem),
        };
        known.map_err(|problem| self.refusal(problem, name, false))?;
        Ok(PkgInfo {
            backend: self.id.clone(),
            name: name.to_owned(),
            version: Some(images::with_tag(image)),
            requested: None,
            description: None,
            origin: None,
            size: None,
            installed: false,
        })
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.install_all(packages, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.remove_reporting(packages, job).map(drop)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.update_all(job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        let own = self
            .store
            .own(self.driver.host())
            .map_err(|problem| self.untouched(problem))?;
        Ok(own
            .iter()
            .map(|(name, file)| self.info_of(name, file))
            .collect())
    }

    /// Always empty: whether a registry has a newer image under the same tag
    /// is known only by pulling it, which changes the machine. `update` pulls.
    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        Ok(Vec::new())
    }
}
