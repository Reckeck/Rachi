//! Updating: every image of an own service is pulled again; a service whose
//! image changed under the same tag is restarted.

use rachi_host::Host;
use rachi_pkg_core::backend::{Job, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{Phase, Progress};

use crate::backend::OciBackend;
use crate::driver::Outcome;
use crate::failure::Problem;
use crate::validate::Spec;

impl<H: Host> OciBackend<H> {
    pub(crate) fn update_all(&mut self, job: &mut Job<'_>) -> Result<()> {
        let own = self
            .store
            .own(self.driver.host())
            .map_err(|problem| self.untouched(problem))?;
        if job.dry_run() {
            return Ok(());
        }
        let mut renewed = Vec::new();
        for (name, file) in own {
            let Some(image) = file.image else { continue };
            if job.is_cancelled() {
                return Err(self.untouched(Problem::cancelled()));
            }
            job.report(Progress::of(Phase::Download).package(&name));
            let spec = Spec { name, image };
            let before = self
                .driver
                .image_id(&spec.image)
                .map_err(|problem| self.untouched(problem))?;
            self.driver
                .pull(&spec.image, &|| job.is_cancelled())
                .map_err(|problem| self.untouched(problem))?;
            let after = self
                .driver
                .image_id(&spec.image)
                .map_err(|problem| self.untouched(problem))?;
            if before != after {
                renewed.push(spec.name);
            }
        }
        for name in renewed {
            job.report(Progress::of(Phase::Configure).package(&name));
            self.restart_active(&name, job)
                .map_err(|problem| errors::failed(&self.id, &problem.reason, true))?;
        }
        Ok(())
    }

    fn restart_active(&mut self, name: &str, job: &Job<'_>) -> Outcome<()> {
        let unit = Self::unit(name);
        self.driver.restart(&unit, &|| job.is_cancelled())?;
        if self.driver.is_active(&unit)? {
            Ok(())
        } else {
            Err(Problem::other(format!(
                "{unit} is not active after the restart"
            )))
        }
    }
}
