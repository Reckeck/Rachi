//! The D-Bus interface over the core.
//!
//! Any process may call it. Before a person has confirmed, root does nothing
//! for the caller but read the request: the question names what was asked,
//! and what that would bring is worked out by the caller's own daemon, which
//! needs no rights for it (`pacman::plan`).
//!
//! One operation runs at a time, on a thread of its own: the method waits for
//! it without blocking, so the bus hears `Cancel` and passes `Progress` on.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rachi_agent::{AgentError, ErrorCatalog, ids};
use rachi_dbus::error::BusError;
use rachi_dbus::polkit::{Authority, Question};
use rachi_host::RealHost;
use rachi_paths::SystemPaths;
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::Progress;
use rachi_snap::btrfs::Btrfs;
use rachi_tx::Who;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use zbus::Connection;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use super::core::Core;
use crate::mailbox::Mailbox;
use crate::pacman::{plan, query};

pub const BUS_NAME: &str = "dev.rachios.Pkg1";
pub const OBJECT_PATH: &str = "/dev/rachios/Pkg1";
pub const ACTION: &str = "org.rachi.pkg.system";

/// Every error the interface answers with: what a client reads them by.
pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core()
        .with(errors::ALL)
        .with(rachi_snap::errors::ALL)
        .with(rachi_snap::btrfs::errors::ALL)
        .with(rachi_tx::errors::ALL)
}

/// Makes the steps for one operation, on the thread that runs it.
pub type MakeSteps = Arc<dyn Fn() -> Box<dyn SystemSteps> + Send + Sync>;

/// The steps of this process over the running system.
pub struct RealSteps {
    paths: SystemPaths,
}

impl RealSteps {
    pub fn new(paths: SystemPaths) -> Self {
        Self { paths }
    }
}

impl SystemSteps for RealSteps {
    fn plan(&mut self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        plan::plan(&mut RealHost, operation)
    }

    fn apply(
        &mut self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        let snapshots = Btrfs::new(RealHost, &self.paths);
        Core::new(&snapshots, RealHost, &self.paths).apply(operation, Who::User, progress, &|| {
            cancel.load(Ordering::SeqCst)
        })
    }
}

/// What `GetState` answers: a client that comes late starts from this and
/// goes on with the signals.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct State {
    pub running: Option<Running>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Running {
    pub operation: SystemOp,
    /// The last step heard of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
}

struct Slot {
    caller: String,
    running: Running,
    cancel: Arc<AtomicBool>,
}

struct Activity {
    unfinished: usize,
    last: Instant,
}

struct Shared {
    slot: Mutex<Option<Slot>>,
    activity: Mutex<Activity>,
    stopping: AtomicBool,
}

fn locked<Guarded>(mutex: &Mutex<Guarded>) -> MutexGuard<'_, Guarded> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Event {
    Progress(Progress),
    Done(Result<SystemOutcome, AgentError>),
}

/// Work that is not finished, a call or an operation on its thread: the
/// process does not exit meanwhile.
struct Work(Arc<Shared>);

impl Work {
    fn new(shared: &Arc<Shared>) -> Self {
        locked(&shared.activity).unfinished += 1;
        Self(Arc::clone(shared))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let mut activity = locked(&self.0.activity);
        activity.unfinished -= 1;
        activity.last = Instant::now();
    }
}

/// How the process that serves the interface asks whether it may end.
#[derive(Clone)]
pub struct Keeper(Arc<Shared>);

impl Keeper {
    /// How long nobody has called; zero while there is work.
    pub fn idle(&self) -> Duration {
        let activity = locked(&self.0.activity);
        if activity.unfinished > 0 {
            Duration::ZERO
        } else {
            activity.last.elapsed()
        }
    }

    pub fn is_working(&self) -> bool {
        locked(&self.0.activity).unfinished > 0
    }

    /// Refuses new operations and asks the running one to stop at its next
    /// safe point.
    pub fn stop(&self) {
        self.0.stopping.store(true, Ordering::SeqCst);
        if let Some(slot) = &*locked(&self.0.slot) {
            slot.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// Ends the connection once the answers on their way have left. The end comes
/// when nobody holds the connection any more, and the interface does, through
/// its authority: it goes first.
pub async fn leave<Asked>(connection: Connection)
where
    Asked: Authority + Send + Sync + 'static,
{
    // Nothing to remove is the same end.
    let _ = connection
        .object_server()
        .remove::<Helper<Asked>, _>(OBJECT_PATH)
        .await;
    connection.graceful_shutdown().await;
}

pub struct Helper<Asked> {
    authority: Asked,
    steps: MakeSteps,
    shared: Arc<Shared>,
}

impl<Asked: Authority> Helper<Asked> {
    pub fn new(authority: Asked, steps: MakeSteps) -> Self {
        Self {
            authority,
            steps,
            shared: Arc::new(Shared {
                slot: Mutex::new(None),
                activity: Mutex::new(Activity {
                    unfinished: 0,
                    last: Instant::now(),
                }),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    pub fn keeper(&self) -> Keeper {
        Keeper(Arc::clone(&self.shared))
    }

    fn refuse_busy(&self, slot: &Option<Slot>) -> Result<(), AgentError> {
        if self.shared.stopping.load(Ordering::SeqCst) {
            return Err(AgentError::new(errors::BUSY, "the service is stopping"));
        }
        if slot.is_some() {
            return Err(AgentError::new(
                errors::BUSY,
                "another operation is changing the system's packages",
            ));
        }
        Ok(())
    }

    async fn confirm(
        &self,
        caller: &str,
        operation: &SystemOp,
        ask: bool,
    ) -> Result<(), AgentError> {
        let question = Question::new(caller, ACTION, ask).detail("operation", spoken(operation));
        self.authority
            .check(&question)
            .await?
            .into_result(&question.action)
    }

    /// Takes the one place there is and starts the operation on a thread.
    fn start(&self, caller: &str, operation: SystemOp) -> Result<Arc<Mailbox<Event>>, AgentError> {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = locked(&self.shared.slot);
            self.refuse_busy(&slot)?;
            *slot = Some(Slot {
                caller: caller.to_owned(),
                running: Running {
                    operation: operation.clone(),
                    progress: None,
                },
                cancel: Arc::clone(&cancel),
            });
        }
        let mailbox = Arc::new(Mailbox::default());
        let (events, steps, shared) = (
            Arc::clone(&mailbox),
            Arc::clone(&self.steps),
            Arc::clone(&self.shared),
        );
        let work = Work::new(&self.shared);
        thread::spawn(move || {
            let _work = work;
            let mut tell = |progress: Progress| {
                if let Some(slot) = &mut *locked(&shared.slot) {
                    slot.running.progress = Some(progress.clone());
                }
                events.put(Event::Progress(progress));
            };
            let ended = catch_unwind(AssertUnwindSafe(|| {
                steps().apply(&operation, &mut tell, &cancel)
            }));
            *locked(&shared.slot) = None;
            events.put(Event::Done(ended.unwrap_or_else(|_| {
                Err(AgentError::internal(
                    "the operation broke off; its transaction may still be open",
                ))
            })));
        });
        Ok(mailbox)
    }
}

/// The operation as the caller wrote it, checked.
fn parsed(text: &str) -> Result<SystemOp, AgentError> {
    let operation: SystemOp = serde_json::from_str(text).map_err(|cause| {
        AgentError::invalid_input(format!("the operation cannot be read: {cause}"))
            .detail("argument", "operation")
    })?;
    match &operation {
        SystemOp::Install { names } | SystemOp::Remove { names } => {
            if names.is_empty() {
                return Err(AgentError::invalid_input("no package is named")
                    .detail("argument", "operation"));
            }
            for name in names {
                query::check_name(name)?;
            }
        }
        SystemOp::Update => {}
        SystemOp::InstallFiles { .. } => return Err(plan::files_deferred()),
    }
    Ok(operation)
}

/// What the person reads in the question. Every name is there: one that is
/// left out would be confirmed unseen.
fn spoken(operation: &SystemOp) -> String {
    match operation {
        SystemOp::Install { names } => format!("install {}", names.join(" ")),
        SystemOp::Remove { names } => format!("remove {}", names.join(" ")),
        SystemOp::Update => "update the whole system".to_owned(),
        SystemOp::InstallFiles { files } => format!("install the files {}", files.join(" ")),
    }
}

fn caller_of(header: &Header<'_>) -> Result<String, AgentError> {
    header
        .sender()
        .map(ToString::to_string)
        .ok_or_else(|| AgentError::internal("the call came over a connection without a bus"))
}

fn json(value: &impl Serialize) -> Result<String, BusError> {
    serde_json::to_string(value).map_err(|cause| AgentError::internal(cause).into())
}

#[zbus::interface(name = "dev.rachios.Pkg1")]
impl<Asked: Authority + Send + Sync + 'static> Helper<Asked> {
    /// Carries an operation out: `SystemOp` as JSON in, `SystemOutcome` as
    /// JSON out. `ask` allows a person to be asked for a confirmation.
    async fn apply(
        &self,
        operation: String,
        ask: bool,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String, BusError> {
        let _work = Work::new(&self.shared);
        let caller = caller_of(&header)?;
        let operation = parsed(&operation)?;
        self.refuse_busy(&locked(&self.shared.slot))?;
        self.confirm(&caller, &operation, ask).await?;
        let events = self.start(&caller, operation)?;
        loop {
            match events.take().await {
                Event::Progress(progress) => {
                    // Nobody has to listen: a signal that cannot be sent does
                    // not end an operation.
                    let _ = Self::progress(&emitter, &json(&progress)?).await;
                }
                Event::Done(outcome) => return json(&outcome?),
            }
        }
    }

    /// Asks the operation of this caller to stop at its next safe point.
    /// `false` when nothing runs.
    async fn cancel(&self, #[zbus(header)] header: Header<'_>) -> Result<bool, BusError> {
        let _work = Work::new(&self.shared);
        let caller = caller_of(&header)?;
        match &*locked(&self.shared.slot) {
            None => Ok(false),
            Some(slot) if slot.caller == caller => {
                slot.cancel.store(true, Ordering::SeqCst);
                Ok(true)
            }
            Some(_) => Err(AgentError::new(
                ids::AUTH_REQUIRED,
                "only the caller that started the operation can cancel it",
            )
            .detail("action", ACTION)
            .detail("reason", "refused")
            .into()),
        }
    }

    /// What runs now: `State` as JSON.
    async fn get_state(&self) -> Result<String, BusError> {
        let _work = Work::new(&self.shared);
        json(&State {
            running: locked(&self.shared.slot)
                .as_ref()
                .map(|slot| slot.running.clone()),
        })
    }

    /// A step of the running operation: `Progress` as JSON.
    #[zbus(signal)]
    async fn progress(emitter: &SignalEmitter<'_>, step: &str) -> zbus::Result<()>;
}
