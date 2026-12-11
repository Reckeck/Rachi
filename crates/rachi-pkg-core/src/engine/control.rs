//! What an operation is given besides what it works on, and the cell that
//! lets one changing operation run at a time.

use std::sync::atomic::{AtomicBool, Ordering};

use rachi_agent::AgentError;

use super::report::Event;
use crate::backend::{Job, Result};
use crate::errors;
use crate::types::{BackendId, Progress, TxCtx};

/// How a changing operation is run: in which transaction (or as a dry
/// run), where progress goes and whether it was cancelled.
pub struct Control<'run> {
    tx: TxCtx,
    progress: Option<&'run mut dyn FnMut(Event)>,
    cancelled: Option<&'run AtomicBool>,
}

impl<'run> Control<'run> {
    /// Nobody watches and nobody can cancel; no transaction.
    pub fn new(tx: TxCtx) -> Self {
        Self {
            tx,
            progress: None,
            cancelled: None,
        }
    }

    pub fn outside() -> Self {
        Self::new(TxCtx::outside())
    }

    pub fn with_progress(mut self, progress: &'run mut dyn FnMut(Event)) -> Self {
        self.progress = Some(progress);
        self
    }

    /// The flag is set by another thread to ask the operation to stop.
    pub fn with_cancel(mut self, cancelled: &'run AtomicBool) -> Self {
        self.cancelled = Some(cancelled);
        self
    }

    pub fn dry_run(&self) -> bool {
        self.tx.dry_run
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// One call to `backend` with a job that passes its progress on under
    /// its id.
    pub(crate) fn call<Returned>(
        &mut self,
        backend: &BackendId,
        run: impl FnOnce(&mut Job<'_>) -> Result<Returned>,
    ) -> Result<Returned> {
        let cancelled = self.cancelled;
        let tx = self.tx.clone();
        let sink = &mut self.progress;
        let mut forward = |progress: Progress| {
            if let Some(sink) = sink.as_mut() {
                sink(Event {
                    backend: backend.clone(),
                    progress,
                });
            }
        };
        let mut job = Job::new(tx).with_progress(&mut forward);
        if let Some(flag) = cancelled {
            job = job.with_cancel(flag);
        }
        run(&mut job)
    }
}

/// Whether a changing operation runs.
#[derive(Debug, Default)]
pub(crate) struct Cell(AtomicBool);

/// The right to change; given back when dropped, whatever ended the work.
pub(crate) struct Running<'cell>(&'cell AtomicBool);

impl Cell {
    pub(crate) fn is_running(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// `pkg.busy` at once when another operation runs.
    pub(crate) fn enter(&self) -> std::result::Result<Running<'_>, AgentError> {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| AgentError::new(errors::BUSY, "another operation is changing packages"))?;
        Ok(Running(&self.0))
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
