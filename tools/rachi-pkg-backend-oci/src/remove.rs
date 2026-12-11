//! Removing services. The data stays: this backend never calls
//! `podman volume rm`, and a `Volume=` of the file is named in the answer.
//!
//! Per service: `stop`, see that it is not active, remove the file,
//! `daemon-reload`, see that systemd has forgotten the unit. The image is
//! removed (`rmi`) only when this backend pulled it, so it can be pulled
//! again, and no other file uses it; any other image stays and the answer
//! names it. A step that fails ends the call and says what is already gone.

use rachi_host::Host;
use rachi_pkg_core::backend::{Job, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{Phase, PkgRef, Progress};

use crate::backend::{OciBackend, Removal};
use crate::driver::Outcome;
use crate::failure::Problem;
use crate::quadlet::Quadlet;
use crate::store::Slot;
use crate::validate::check_name;

impl<H: Host> OciBackend<H> {
    /// What `remove` does, with the volumes it left in its answer.
    pub fn remove_reporting(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<Removal> {
        let mut found = Vec::new();
        for package in packages {
            let name = check_name(&package.name)?;
            match self.store.slot(self.driver.host(), name) {
                Ok(Slot::Foreign) => return Err(self.foreign(name)),
                Ok(Slot::Ours(file)) => found.push((name.to_owned(), file)),
                Ok(Slot::Free) => {}
                Err(problem) => return Err(self.untouched(problem)),
            }
        }
        let mut left = Removal::default();
        if job.dry_run() {
            return Ok(left);
        }
        let mut changed = false;
        for (name, file) in &found {
            if job.is_cancelled() {
                return Err(errors::failed(&self.id, "cancelled", changed));
            }
            job.report(Progress::of(Phase::Remove).package(name));
            let image_stays = self
                .take_away(name, file, &mut changed)
                .map_err(|problem| self.refusal(problem, name, changed))?;
            left.volumes.extend(Self::kept_volumes(name, file));
            left.images.extend(image_stays);
        }
        Ok(left)
    }

    /// The image that stays, if one does.
    fn take_away(
        &mut self,
        name: &str,
        file: &Quadlet,
        changed: &mut bool,
    ) -> Outcome<Option<String>> {
        let unit = Self::unit(name);
        let _ = self.driver.stop(&unit);
        if self.driver.is_active(&unit)? {
            return Err(Problem::other(format!(
                "{unit} is still active after the stop"
            )));
        }
        self.store.delete(self.driver.host(), name)?;
        *changed = true;
        self.driver.reload()?;
        let state = self.driver.load_state(&unit)?;
        if state == "loaded" {
            return Err(Problem::other(format!(
                "systemd still knows {unit} after its file was removed"
            )));
        }
        let Some(image) = file.image.as_deref() else {
            return Ok(None);
        };
        if !self.driver.image_present(image)?
            || self.store.shared(self.driver.host(), image, name)?
        {
            return Ok(None);
        }
        if !file.pulled {
            return Ok(Some(image.to_owned()));
        }
        self.driver.remove_image(image)?;
        Ok(None)
    }
}
