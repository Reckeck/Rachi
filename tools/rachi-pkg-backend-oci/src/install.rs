//! Installing services: the image first, then the file, then the unit.
//!
//! Order, so that a failure leaves nothing half done:
//! 1. every name and image is checked, every file already there is looked at
//!    (a person's file refuses the whole call);
//! 2. every image is made present (`pull`); an unknown one ends the call
//!    before a file is written;
//! 3. per package: write the file, `daemon-reload`, see that systemd knows
//!    the unit, `start`, see that it is active. Whatever fails, the files of
//!    this call are put back as they were (or removed), the units stopped
//!    and reloaded, and what could not be put back is named in the answer.
//!
//! Images pulled by a call that then fails stay in the storage of podman:
//! they are a cache, not an installed package.

use rachi_agent::AgentError;
use rachi_host::Host;
use rachi_pkg_core::backend::{Job, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{Phase, PkgRef, Progress};

use crate::backend::OciBackend;
use crate::driver::Outcome;
use crate::failure::Problem;
use crate::quadlet;
use crate::store::Slot;
use crate::validate::{Spec, spec_of};
use crate::volumes::{self, Volume};

/// A file of this call: what stood there before, so it can be put back.
struct Written {
    name: String,
    previous: Option<Vec<u8>>,
}

struct Wanted {
    spec: Spec,
    previous: Option<Vec<u8>>,
    volumes: Vec<Volume>,
    pulled: bool,
}

impl<H: Host> OciBackend<H> {
    fn specs(packages: &[PkgRef]) -> Result<Vec<Spec>> {
        let specs = packages.iter().map(spec_of).collect::<Result<Vec<_>>>()?;
        for (index, spec) in specs.iter().enumerate() {
            if specs[..index]
                .iter()
                .any(|earlier| earlier.name == spec.name)
            {
                return Err(AgentError::invalid_input(format!(
                    "`{}` is named twice in one call",
                    spec.name
                ))
                .detail("value", spec.name.as_str())
                .detail("expected", "every name once"));
            }
        }
        Ok(specs)
    }

    /// What has to be done: a package already as asked is left out; a file
    /// of a person refuses.
    fn wanted(&mut self, specs: Vec<Spec>) -> Result<Vec<Wanted>> {
        let mut wanted = Vec::new();
        for spec in specs {
            match self.store.slot(self.driver.host(), &spec.name) {
                Ok(Slot::Foreign) => return Err(self.foreign(&spec.name)),
                Ok(Slot::Ours(file)) if file.image.as_deref() == Some(spec.image.as_str()) => {}
                Ok(Slot::Ours(file)) => wanted.push(Wanted {
                    spec,
                    previous: Some(file.raw),
                    volumes: Vec::new(),
                    pulled: false,
                }),
                Ok(Slot::Free) => wanted.push(Wanted {
                    spec,
                    previous: None,
                    volumes: Vec::new(),
                    pulled: false,
                }),
                Err(problem) => return Err(self.untouched(problem)),
            }
        }
        Ok(wanted)
    }

    pub(crate) fn install_all(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let mut wanted = self.wanted(Self::specs(packages)?)?;
        if job.is_cancelled() {
            return Err(self.untouched(Problem::cancelled()));
        }
        if job.dry_run() {
            return self.check_images_exist(&wanted);
        }
        let mut pulled_here = Vec::new();
        for item in &mut wanted {
            job.report(Progress::of(Phase::Resolve).package(&item.spec.name));
            self.prepare(item, job, &mut pulled_here)
                .map_err(|problem| self.refusal(problem, &item.spec.name, false))?;
        }
        let mut written = Vec::new();
        for item in &wanted {
            if let Err(problem) = self.bring_up(item, job, &mut written) {
                return Err(self.take_back(written, problem));
            }
        }
        Ok(())
    }

    fn check_images_exist(&mut self, wanted: &[Wanted]) -> Result<()> {
        for item in wanted {
            let image = &item.spec.image;
            let known = match self.driver.image_present(image) {
                Ok(true) => Ok(()),
                Ok(false) => self.driver.probe_registry(image),
                Err(problem) => Err(problem),
            };
            known.map_err(|problem| self.refusal(problem, &item.spec.name, false))?;
        }
        Ok(())
    }

    /// Makes the image present and reads the volumes it declares; nothing
    /// is written yet, so an image that cannot be written safely refuses
    /// the call here.
    /// `pulled_here` holds the images this call pulled: a second package of
    /// the call with the same image shares the fact.
    fn prepare(
        &mut self,
        item: &mut Wanted,
        job: &mut Job<'_>,
        pulled_here: &mut Vec<String>,
    ) -> Outcome<()> {
        if self.make_present(&item.spec, job)? {
            pulled_here.push(item.spec.image.clone());
        }
        item.pulled = pulled_here.contains(&item.spec.image);
        let json = self.driver.image_volumes(&item.spec.image)?;
        item.volumes = volumes::declared(&item.spec.name, &json).map_err(Problem::other)?;
        Ok(())
    }

    /// Pulls what is not stored, and looks again: a pull that exits with 0
    /// and leaves no image is no success. Tells whether it pulled.
    fn make_present(&mut self, spec: &Spec, job: &mut Job<'_>) -> Outcome<bool> {
        if self.driver.image_present(&spec.image)? {
            return Ok(false);
        }
        job.report(Progress::of(Phase::Download).package(&spec.name));
        self.driver.pull(&spec.image, &|| job.is_cancelled())?;
        if self.driver.image_present(&spec.image)? {
            return Ok(true);
        }
        Err(Problem::other(format!(
            "podman pulled `{}` and the image is still not in the storage",
            spec.image
        )))
    }

    fn bring_up(
        &mut self,
        item: &Wanted,
        job: &mut Job<'_>,
        written: &mut Vec<Written>,
    ) -> Outcome<()> {
        let name = &item.spec.name;
        let unit = Self::unit(name);
        if job.is_cancelled() {
            return Err(Problem::cancelled());
        }
        job.report(Progress::of(Phase::Install).package(name));
        written.push(Written {
            name: name.clone(),
            previous: item.previous.clone(),
        });
        self.store.write(
            self.driver.host(),
            name,
            quadlet::render(&item.spec, &item.volumes, item.pulled).as_bytes(),
        )?;
        self.driver.reload()?;
        let state = self.driver.load_state(&unit)?;
        if state != "loaded" {
            return Err(Problem::other(format!(
                "systemd does not know {unit} after the file was written (state `{state}`): \
                 the quadlet generator did not accept it"
            )));
        }
        job.report(Progress::of(Phase::Configure).package(name));
        let cancelled = || job.is_cancelled();
        if item.previous.is_some() {
            self.driver.restart(&unit, &cancelled)?;
        } else {
            self.driver.start(&unit, &cancelled)?;
        }
        if !self.driver.is_active(&unit)? {
            return Err(Problem::other(format!(
                "{unit} is not active after the start"
            )));
        }
        Ok(())
    }

    /// Puts the files of this call back, last first; names what stays.
    fn take_back(&mut self, written: Vec<Written>, problem: Problem) -> AgentError {
        let mut left = Vec::new();
        for entry in written.into_iter().rev() {
            if let Err(failure) = self.put_back(&entry) {
                left.push(format!("{}: {}", entry.name, failure.reason));
            }
        }
        let mut reason = problem.reason;
        if !left.is_empty() {
            reason.push_str(&format!("; left behind: {}", left.join("; ")));
        }
        errors::failed(&self.id, &reason, !left.is_empty())
    }

    fn put_back(&mut self, entry: &Written) -> Outcome<()> {
        let unit = Self::unit(&entry.name);
        match &entry.previous {
            Some(content) => {
                self.store.write(self.driver.host(), &entry.name, content)?;
                self.driver.reload()?;
                self.driver.restart(&unit, &|| false)
            }
            None => {
                let _ = self.driver.stop(&unit);
                self.store.delete(self.driver.host(), &entry.name)?;
                self.driver.reload()
            }
        }
    }
}
