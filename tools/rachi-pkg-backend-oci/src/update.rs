//! Updating: every image of an own service is pulled again. A service whose
//! image changed under the same tag gets its file written again (the image
//! may declare other volumes now) and is restarted; when that fails the old
//! file is put back.

use rachi_host::Host;
use rachi_pkg_core::backend::{Job, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{Phase, Progress};

use crate::backend::OciBackend;
use crate::driver::Outcome;
use crate::failure::Problem;
use crate::quadlet;
use crate::validate::Spec;
use crate::volumes;

struct Renewal {
    spec: Spec,
    old: Vec<u8>,
    new: Vec<u8>,
}

impl<H: Host> OciBackend<H> {
    pub(crate) fn update_all(&mut self, job: &mut Job<'_>) -> Result<()> {
        let own = self
            .store
            .own(self.driver.host())
            .map_err(|problem| self.untouched(problem))?;
        if job.dry_run() {
            return Ok(());
        }
        let mut renewals = Vec::new();
        for (name, file) in own {
            let Some(image) = file.image else { continue };
            if job.is_cancelled() {
                return Err(self.untouched(Problem::cancelled()));
            }
            job.report(Progress::of(Phase::Download).package(&name));
            let spec = Spec { name, image };
            let renewal = self
                .pull_again(spec, file.raw, job)
                .map_err(|problem| self.untouched(problem))?;
            renewals.extend(renewal);
        }
        for renewal in &renewals {
            job.report(Progress::of(Phase::Configure).package(&renewal.spec.name));
            if let Err(problem) = self.apply(renewal, job) {
                let mut reason = problem.reason;
                if let Err(left) = self.put_old_back(renewal) {
                    reason.push_str(&format!(
                        "; the old file could not be put back: {}",
                        left.reason
                    ));
                }
                return Err(errors::failed(&self.id, &reason, true));
            }
        }
        Ok(())
    }

    /// The renewal of a service whose image id changed under its tag.
    fn pull_again(&mut self, spec: Spec, old: Vec<u8>, job: &Job<'_>) -> Outcome<Option<Renewal>> {
        let before = self.driver.image_id(&spec.image)?;
        self.driver.pull(&spec.image, &|| job.is_cancelled())?;
        if before == self.driver.image_id(&spec.image)? {
            return Ok(None);
        }
        let json = self.driver.image_volumes(&spec.image)?;
        let declared = volumes::declared(&spec.name, &json).map_err(Problem::other)?;
        let new = quadlet::render(&spec, &declared, true).into_bytes();
        Ok(Some(Renewal { spec, old, new }))
    }

    fn apply(&mut self, renewal: &Renewal, job: &Job<'_>) -> Outcome<()> {
        let name = &renewal.spec.name;
        let unit = Self::unit(name);
        if renewal.new != renewal.old {
            self.store.write(self.driver.host(), name, &renewal.new)?;
            self.driver.reload()?;
        }
        self.driver.restart(&unit, &|| job.is_cancelled())?;
        if self.driver.is_active(&unit)? {
            Ok(())
        } else {
            Err(Problem::other(format!(
                "{unit} is not active after the restart"
            )))
        }
    }

    fn put_old_back(&mut self, renewal: &Renewal) -> Outcome<()> {
        if renewal.new == renewal.old {
            return Ok(());
        }
        let name = &renewal.spec.name;
        self.store.write(self.driver.host(), name, &renewal.old)?;
        self.driver.reload()?;
        self.driver.restart(&Self::unit(name), &|| false)
    }
}
