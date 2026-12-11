//! A backend that is another process.
//!
//! The daemon talks to it over two streams. When the process dies, hangs or
//! breaks the protocol the call under way fails with `pkg.backend_failed`,
//! what is left of the process is ended, and the next call starts it again.

use std::io::{self, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};
use rachi_ipc::codec::{self, CodecError};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::backend::{Job, PkgBackend, Result};
use crate::errors;
use crate::protocol::{self, Answer, Call, Event, Handshake, Method};
use crate::types::{BackendId, PkgInfo, PkgRef, PkgUpdate, TxCtx};

/// How often a call looks whether it was cancelled meanwhile.
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// A process that was started: its streams and the way to end it.
pub struct Started {
    pub input: Box<dyn Write + Send>,
    pub output: Box<dyn Read + Send>,
    /// Ends the process and waits for it; called once, also for one that
    /// has ended by itself.
    pub end: Box<dyn FnOnce() + Send>,
}

/// Starts the process; called again after every failure.
pub type Starter = Box<dyn FnMut() -> io::Result<Started> + Send>;

/// How long the daemon waits for a backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patience {
    /// From the start to the first line.
    pub handshake: Duration,
    /// For the whole answer of a call that only reads.
    pub reading: Duration,
    /// Between two messages of a call that changes something. A backend
    /// whose tool is silent for longer repeats its last progress.
    pub silence: Duration,
    /// From a cancel to the end of the call.
    pub cancel: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(10),
            reading: Duration::from_secs(30),
            silence: Duration::from_secs(120),
            cancel: Duration::from_secs(30),
        }
    }
}

/// What the reader thread passes on; the stream is over after an error.
type Received = std::result::Result<Answer, String>;

struct Link {
    input: Box<dyn Write + Send>,
    answers: Receiver<Received>,
    end: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // The closed input is the polite request to end.
        self.input = Box::new(io::sink());
        if let Some(end) = self.end.take() {
            end();
        }
    }
}

pub struct ProcessBackend {
    id: BackendId,
    caps: CapSet,
    start: Starter,
    link: Option<Link>,
    calls: u64,
    patience: Patience,
}

/// How long a call may take.
#[derive(Clone, Copy)]
enum Limit {
    Whole(Duration),
    Silence(Duration),
}

impl ProcessBackend {
    /// Starts the process and hears what it is. Refuses with
    /// `pkg.backend_failed` one that does not start, speaks another version
    /// of the protocol, is another backend or declares a capability outside
    /// the registry.
    pub fn start(id: BackendId, start: Starter, patience: Patience) -> Result<Self> {
        let mut backend = Self {
            id,
            caps: CapSet::new(),
            start,
            link: None,
            calls: 0,
            patience,
        };
        backend.connect()?;
        Ok(backend)
    }

    /// Whether the process of the last call still stands; `false` after a
    /// failure, until the next call.
    pub fn is_running(&self) -> bool {
        self.link.is_some()
    }

    fn broken(&self, reason: &str) -> AgentError {
        errors::backend_failed(&self.id, reason)
    }

    fn connect(&mut self) -> Result<()> {
        let started = (self.start)()
            .map_err(|cause| self.broken(&format!("it could not be started: {cause}")))?;
        let (first_sender, first) = mpsc::channel();
        let (sender, answers) = mpsc::channel();
        let link = Link {
            input: started.input,
            answers,
            end: Some(started.end),
        };
        let output = started.output;
        thread::Builder::new()
            .name("backend".to_owned())
            .spawn(move || {
                let mut output = BufReader::new(output);
                let handshake = codec::read_document::<Handshake>(&mut output);
                let well = matches!(handshake, Ok(Some(_)));
                if first_sender.send(handshake).is_err() || !well {
                    return;
                }
                loop {
                    let answer = match codec::read_document::<Answer>(&mut output) {
                        Ok(Some(answer)) => Ok(answer),
                        Ok(None) => Err("it ended".to_owned()),
                        Err(error) => Err(reason_of(&error)),
                    };
                    let over = answer.is_err();
                    if sender.send(answer).is_err() || over {
                        return;
                    }
                }
            })
            .map_err(|cause| self.broken(&format!("no thread to read it: {cause}")))?;

        let handshake = match first.recv_timeout(self.patience.handshake) {
            Ok(Ok(Some(handshake))) => handshake,
            Ok(Ok(None)) => return Err(self.broken("it ended before it said what it is")),
            Ok(Err(error)) => return Err(self.broken(&reason_of(&error))),
            Err(_) => return Err(self.broken("it did not say what it is in time")),
        };
        self.caps = handshake
            .accept(&self.id)
            .map_err(|reason| self.broken(&reason))?;
        self.link = Some(link);
        Ok(())
    }

    /// One call to its end. A failure of the process drops the link, which
    /// ends the process.
    fn call<Returned: DeserializeOwned>(
        &mut self,
        method: Method,
        limit: Limit,
        job: Option<&mut Job<'_>>,
    ) -> Result<Returned> {
        if self.link.is_none() {
            self.connect()?;
        }
        self.calls += 1;
        let id = self.calls;
        let Some(mut link) = self.link.take() else {
            return Err(self.broken("it is not running"));
        };
        let patience = self.patience;
        let outcome = exchange(&mut link, Call { id, method }, limit, patience, job);
        match outcome {
            Ok(Ok(value)) => match protocol::value_of(value) {
                Ok(returned) => {
                    self.link = Some(link);
                    Ok(returned)
                }
                Err(reason) => Err(self.broken(&reason)),
            },
            Ok(Err(body)) => {
                self.link = Some(link);
                Err(protocol::error_of(&self.id, body))
            }
            Err(reason) => Err(self.broken(&reason)),
        }
    }

    fn read<Returned: DeserializeOwned>(&mut self, method: Method) -> Result<Returned> {
        self.call(method, Limit::Whole(self.patience.reading), None)
    }

    fn change(&mut self, method: Method, job: &mut Job<'_>) -> Result<()> {
        // A cancel sent behind the call could lose the race against it.
        if job.is_cancelled() {
            return Err(errors::failed(&self.id, "cancelled", false));
        }
        self.call(method, Limit::Silence(self.patience.silence), Some(job))
    }
}

fn reason_of(error: &CodecError) -> String {
    match error {
        CodecError::Io(cause) => format!("its output cannot be read: {cause}"),
        CodecError::Protocol(error) => format!("it broke the protocol: {}", error.message()),
    }
}

type Outcome = std::result::Result<std::result::Result<Value, rachi_agent::ErrorBody>, String>;

/// Sends the call and waits for its result. `Err` is a reason to give the
/// process up.
fn exchange(
    link: &mut Link,
    call: Call,
    limit: Limit,
    patience: Patience,
    mut job: Option<&mut Job<'_>>,
) -> Outcome {
    let id = call.id;
    write_call(link, &call)?;
    let mut deadline = match limit {
        Limit::Whole(limit) | Limit::Silence(limit) => Instant::now() + limit,
    };
    let mut cancelled = false;
    loop {
        if !cancelled && job.as_ref().is_some_and(|job| job.is_cancelled()) {
            cancelled = true;
            let cancel = Method::Cancel { target: id };
            write_call(
                link,
                &Call {
                    id: 0,
                    method: cancel,
                },
            )?;
            deadline = Instant::now() + patience.cancel;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(if cancelled {
                "it did not stop when it was asked to".to_owned()
            } else {
                "it did not answer in time".to_owned()
            });
        }
        let answer = match link.answers.recv_timeout(left.min(CANCEL_CHECK)) {
            Ok(answer) => answer?,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Err("it ended".to_owned()),
        };
        if answer.id() != id {
            continue;
        }
        match answer {
            Answer::Result { result, .. } => return Ok(Ok(result)),
            Answer::Error { error, .. } => return Ok(Err(error)),
            Answer::Event {
                event: Event::Progress(progress),
                ..
            } => {
                if let Some(job) = job.as_mut() {
                    job.report(progress);
                }
            }
            Answer::Other { .. } => {}
        }
        if let (Limit::Silence(silence), false) = (limit, cancelled) {
            deadline = Instant::now() + silence;
        }
    }
}

fn write_call(link: &mut Link, call: &Call) -> std::result::Result<(), String> {
    codec::write_document(&mut link.input, call).map_err(|error| match error {
        CodecError::Io(_) => "it ended".to_owned(),
        CodecError::Protocol(error) => error.message().to_owned(),
    })
}

fn context_of(job: &Job<'_>) -> TxCtx {
    job.tx().clone()
}

impl PkgBackend for ProcessBackend {
    fn id(&self) -> BackendId {
        self.id.clone()
    }

    /// What the process declared when it was last started.
    fn caps(&self) -> CapSet {
        self.caps.clone()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        self.read(Method::Search {
            query: query.to_owned(),
        })
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.read(Method::Info {
            package: package.clone(),
        })
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let method = Method::Install {
            packages: packages.to_vec(),
            context: context_of(job),
        };
        self.change(method, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let method = Method::Remove {
            packages: packages.to_vec(),
            context: context_of(job),
        };
        self.change(method, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        let method = Method::Update {
            context: context_of(job),
        };
        self.change(method, job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.read(Method::ListInstalled {})
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.read(Method::ListUpdates {})
    }
}
