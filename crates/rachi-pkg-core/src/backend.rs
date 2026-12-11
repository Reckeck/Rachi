//! The trait every package backend implements.
//!
//! The same trait stands for a backend inside the daemon, for one in another
//! process and for the one in memory, and the same contract checks run over
//! all of them.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_agent::AgentError;
use rachi_caps::{Cap, CapSet};

use crate::types::{BackendId, PkgInfo, PkgRef, PkgUpdate, Progress, TxCtx};

pub type Result<Value> = std::result::Result<Value, AgentError>;

/// One changing call as the backend sees it: the transaction it belongs to,
/// where its progress goes and whether it was cancelled meanwhile.
pub struct Job<'call> {
    tx: TxCtx,
    progress: Option<&'call mut dyn FnMut(Progress)>,
    cancelled: Option<&'call AtomicBool>,
}

impl<'call> Job<'call> {
    /// A call nobody watches and nobody can cancel.
    pub fn new(tx: TxCtx) -> Self {
        Self {
            tx,
            progress: None,
            cancelled: None,
        }
    }

    pub fn with_progress(mut self, progress: &'call mut dyn FnMut(Progress)) -> Self {
        self.progress = Some(progress);
        self
    }

    /// The flag is set by another thread to ask the call to stop.
    pub fn with_cancel(mut self, cancelled: &'call AtomicBool) -> Self {
        self.cancelled = Some(cancelled);
        self
    }

    pub fn tx(&self) -> &TxCtx {
        &self.tx
    }

    pub fn dry_run(&self) -> bool {
        self.tx.dry_run
    }

    pub fn report(&mut self, progress: Progress) {
        if let Some(sink) = self.progress.as_mut() {
            sink(progress);
        }
    }

    /// The flag itself, for a callee that polls it (the port to the system
    /// steps); `None` when nobody can cancel this call.
    pub fn cancel_flag(&self) -> Option<&'call AtomicBool> {
        self.cancelled
    }

    /// Asked between steps: a backend stops at the next point where stopping
    /// leaves nothing half done.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }
}

/// The packages of one source.
///
/// The methods take `&mut self` because a backend holds a machine to run
/// commands on or the pipes of another process. A refusal is an
/// [`AgentError`] whose id is in `crate::errors` or in the shared catalogue.
pub trait PkgBackend {
    fn id(&self) -> BackendId;

    /// What this backend can do beyond the trait's minimum. A method that
    /// needs a capability the backend lacks answers `module.unsupported`
    /// (exit code 6) before doing anything; [`PkgBackend::require`] is that
    /// check.
    fn caps(&self) -> CapSet;

    /// The packages of the catalogue that match. Needs `pkg.search`.
    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>>;

    /// `pkg.not_found` when neither the system nor the source knows it.
    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo>;

    /// Installing what is installed already is a success that changes nothing.
    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()>;

    /// Removing what is not installed is a success that changes nothing.
    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()>;

    /// Brings every installed package to the version its source offers.
    fn update(&mut self, job: &mut Job<'_>) -> Result<()>;

    /// What a person asked for, without what came along as a dependency.
    fn list_installed(&mut self) -> Result<Vec<PkgInfo>>;

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>>;

    /// Refuses with `module.unsupported`, naming this backend as the module.
    fn require(&self, cap: Cap) -> Result<()> {
        self.caps().require(cap, &self.id().module())
    }
}
