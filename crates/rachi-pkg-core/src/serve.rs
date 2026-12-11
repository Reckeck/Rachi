//! The loop of a backend process: calls in, answers out.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;

use rachi_agent::AgentError;
use rachi_ipc::codec::{self, CodecError};
use serde::Serialize;
use serde_json::Value;

use crate::backend::{Job, PkgBackend, Result};
use crate::protocol::{Answer, Call, Event, Handshake, Method};
use crate::types::{Progress, TxCtx};

/// The calls not answered yet and the flag that cancels each.
type Pending = Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>;

fn locked(pending: &Pending) -> MutexGuard<'_, HashMap<u64, Arc<AtomicBool>>> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves `backend` until `input` ends: says what it is, then carries out
/// one call after the other. `input` is read by a thread of its own, so that
/// a cancel is heard during a call. Once the daemon is gone the call under
/// way is cancelled, because nobody is left to hear how it ends.
///
/// Fails when the daemon broke the protocol or cannot be written to; the
/// process is to end then.
pub fn serve(
    backend: &mut dyn PkgBackend,
    input: impl BufRead + Send + 'static,
    mut output: impl Write,
) -> std::result::Result<(), CodecError> {
    let handshake = Handshake::of(&backend.id(), &backend.caps());
    codec::write_document(&mut output, &handshake)?;

    let pending = Pending::default();
    let (sender, calls) = mpsc::channel();
    let heard = Arc::clone(&pending);
    thread::Builder::new()
        .name("calls".to_owned())
        .spawn(move || {
            let end = read_calls(input, &heard, &sender);
            for cancelled in locked(&heard).values() {
                cancelled.store(true, Ordering::SeqCst);
            }
            let _ = sender.send(Err(end));
        })?;

    for call in calls {
        let (call, cancelled) = match call {
            Ok(call) => call,
            Err(end) => return end,
        };
        let id = call.id;
        let mut broken = None;
        let result = {
            let mut progress = |progress| {
                if broken.is_none() {
                    let event = Answer::Event {
                        id,
                        event: Event::Progress(progress),
                    };
                    broken = codec::write_document(&mut output, &event).err();
                    if broken.is_some() {
                        cancelled.store(true, Ordering::SeqCst);
                    }
                }
            };
            carry_out(backend, call.method, &mut progress, &cancelled)
        };
        locked(&pending).remove(&id);
        if let Some(broken) = broken {
            return Err(broken);
        }
        let refusal = |error: &AgentError| Answer::Error {
            id,
            error: error.envelope().error,
        };
        let answer = match result {
            Ok(result) => Answer::Result { id, result },
            Err(error) => refusal(&error),
        };
        match codec::write_document(&mut output, &answer) {
            // An answer longer than a line is told instead of sent.
            Err(CodecError::Protocol(error)) => {
                codec::write_document(&mut output, &refusal(&error))?;
            }
            written => written?,
        }
    }
    Ok(())
}

type Heard = std::result::Result<(Call, Arc<AtomicBool>), std::result::Result<(), CodecError>>;

fn read_calls(
    mut input: impl BufRead,
    pending: &Pending,
    sender: &mpsc::Sender<Heard>,
) -> std::result::Result<(), CodecError> {
    while let Some(call) = codec::read_document::<Call>(&mut input)? {
        if let Method::Cancel { target } = call.method {
            if let Some(cancelled) = locked(pending).get(&target) {
                cancelled.store(true, Ordering::SeqCst);
            }
            continue;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        locked(pending).insert(call.id, Arc::clone(&cancelled));
        if sender.send(Ok((call, cancelled))).is_err() {
            break;
        }
    }
    Ok(())
}

fn job<'call>(
    context: TxCtx,
    progress: &'call mut dyn FnMut(Progress),
    cancelled: &'call AtomicBool,
) -> Job<'call> {
    Job::new(context)
        .with_progress(progress)
        .with_cancel(cancelled)
}

fn carry_out(
    backend: &mut dyn PkgBackend,
    method: Method,
    progress: &mut dyn FnMut(Progress),
    cancelled: &AtomicBool,
) -> Result<Value> {
    match method {
        Method::Search { query } => backend.search(&query).and_then(json),
        Method::Info { package } => backend.info(&package).and_then(json),
        Method::Install { packages, context } => backend
            .install(&packages, &mut job(context, progress, cancelled))
            .and_then(json),
        Method::Remove { packages, context } => backend
            .remove(&packages, &mut job(context, progress, cancelled))
            .and_then(json),
        Method::Update { context } => backend
            .update(&mut job(context, progress, cancelled))
            .and_then(json),
        Method::ListInstalled {} => backend.list_installed().and_then(json),
        Method::ListUpdates {} => backend.list_updates().and_then(json),
        Method::Cancel { .. } => Ok(Value::Null),
    }
}

fn json(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(AgentError::internal)
}
