//! `MemBackend` kept in a file, with the faults on order.

use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_caps::CapSet;
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::mem::{MemBackend, Snapshot};
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};

use crate::faults::Faults;
use crate::state;

/// The exit status of a process that died on order.
pub const DIED: i32 = 86;

pub struct FileBacked {
    memory: MemBackend,
    file: PathBuf,
    faults: Faults,
}

fn io_error(error: std::io::Error) -> AgentError {
    AgentError::internal(error)
}

impl FileBacked {
    /// The file is made from `seed` when it is not there.
    pub fn open(memory: MemBackend, file: PathBuf, seed: Snapshot, faults: Faults) -> Result<Self> {
        if !file.exists() {
            state::save(&file, &seed).map_err(io_error)?;
        }
        Ok(Self {
            memory,
            file,
            faults,
        })
    }

    /// Every call starts from the file: another process, or a test, may
    /// have changed it since.
    fn begin(&self) -> Result<()> {
        self.faults.on_call();
        if let Some(snapshot) = state::load(&self.file).map_err(io_error)? {
            self.memory.restore(snapshot);
        }
        Ok(())
    }

    fn keep(&self) -> Result<()> {
        state::save(&self.file, &self.memory.snapshot()).map_err(io_error)
    }

    /// A call that changes: from the file to the file.
    fn changing(&mut self, change: impl FnOnce(&mut MemBackend) -> Result<()>) -> Result<()> {
        self.begin()?;
        let outcome = change(&mut self.memory);
        self.keep()?;
        outcome
    }
}

impl PkgBackend for FileBacked {
    fn id(&self) -> BackendId {
        self.memory.id()
    }

    fn caps(&self) -> CapSet {
        self.memory.caps()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.begin()?;
        self.memory.search(query)
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.begin()?;
        self.memory.info(package)
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        if self.faults.die_in_install {
            let half = &packages[..packages.len() / 2];
            self.changing(|memory| memory.install(half, job))?;
            std::process::exit(DIED);
        }
        self.changing(|memory| memory.install(packages, job))
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.changing(|memory| memory.remove(packages, job))
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.changing(|memory| memory.update(job))
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.begin()?;
        self.memory.list_installed()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.begin()?;
        self.memory.list_updates()
    }
}
