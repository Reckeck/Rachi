//! The package daemon as a service of `rachi-ipc`: the topics it answers,
//! what they are asked with, and the events it sends. A client uses the same
//! types.
//!
//! An operation belongs to the daemon, not to the client that asked for it:
//! a window that closes does not end it. Every request is answered from a
//! thread of its own, so a connection hears a cancel while another request of
//! it is under way.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use crate::engine::{
    Change, Control, Engine, EngineError, Event, Failure, InstallRequest, RemoveRequest,
    UpdateRequest,
};
use crate::errors;
use crate::manifest::Shape;
use crate::types::{BackendId, TxCtx};
use rachi_agent::{AgentError, ids};
use rachi_host::RealHost;
use rachi_ipc::server::{Publisher, Reply, Request, Service};
use rachi_ipc::types::{Hello, PROTOCOL_VERSION};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The name of the daemon, as in the name of its socket.
pub const SERVICE: &str = "pkgd";

pub const SEARCH: &str = "pkg.search";
pub const INFO: &str = "pkg.info";
pub const LIST: &str = "pkg.list";
pub const UPDATES: &str = "pkg.updates";
pub const DIFF: &str = "pkg.diff";
pub const PLAN: &str = "pkg.plan";
pub const INSTALL: &str = "pkg.install";
pub const REMOVE: &str = "pkg.remove";
pub const UPDATE: &str = "pkg.update";
pub const SYNC: &str = "pkg.sync";
pub const CANCEL: &str = "pkg.cancel";
pub const DAEMON: &str = "pkg.daemon";
pub const PROGRESS: &str = "pkg.progress";
pub const DONE: &str = "pkg.done";

const TOPICS: [&str; 14] = [
    SEARCH, INFO, LIST, UPDATES, DIFF, PLAN, INSTALL, REMOVE, UPDATE, SYNC, CANCEL, DAEMON,
    PROGRESS, DONE,
];

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SearchData {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InfoData {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct PlanData {
    #[serde(default)]
    pub prune: bool,
}

/// Where the service gets its backends from.
pub trait Sources: Send + Sync + 'static {
    /// The backends that are on now. Asked at every request: a module may
    /// have been enabled since the last one.
    fn enabled(&self) -> Result<Vec<BackendId>, AgentError>;

    /// Whether a module for the backend is installed, enabled or not.
    fn is_installed(&self, backend: &BackendId) -> Result<bool, AgentError>;

    fn engine(&self, enabled: &[BackendId]) -> Result<Engine<RealHost>, AgentError>;
}

/// What every change is asked with.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct How {
    #[serde(default)]
    pub dry_run: bool,
    /// Whether a person may be asked to confirm a step that needs root.
    #[serde(default)]
    pub ask: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InstallData {
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub settings: Map<String, Value>,
    #[serde(default)]
    pub shape: Option<Shape>,
    #[serde(flatten)]
    pub how: How,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RemoveData {
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
    #[serde(flatten)]
    pub how: How,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpdateData {
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<BackendId>,
    #[serde(flatten)]
    pub how: How,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SyncData {
    #[serde(default)]
    pub prune: bool,
    #[serde(flatten)]
    pub how: How,
}

/// The answer to `pkg.daemon`. An agent that asks for a password registers
/// for this process; the credentials of the socket may name the process that
/// made it, which is the service manager.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct About {
    pub pid: u32,
}

/// The event `pkg.progress`, and the state of that topic while something
/// runs (`null` when nothing does).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Running {
    /// The topic of the request, `pkg.install`.
    pub operation: String,
    /// The last step heard of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Event>,
}

/// The event `pkg.done`, and the state of that topic: how the last operation
/// ended, `null` before the first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Ended {
    pub operation: String,
    #[serde(flatten)]
    pub how: Ending,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Change(Change),
    Failure(Failure),
}

struct Slot {
    running: Running,
    cancel: Arc<AtomicBool>,
}

type Built = (Vec<BackendId>, Arc<Engine<RealHost>>);

struct Inner {
    sources: Box<dyn Sources>,
    may_ask: Arc<AtomicBool>,
    engine: Mutex<Option<Built>>,
    slot: Mutex<Option<Slot>>,
    last: Mutex<Option<Ended>>,
    requests: AtomicUsize,
    stopping: AtomicBool,
    publisher: OnceLock<Publisher>,
}

/// The package daemon as a service of `rachi-ipc`.
#[derive(Clone)]
pub struct Daemon(Arc<Inner>);

fn locked<Guarded>(mutex: &Mutex<Guarded>) -> MutexGuard<'_, Guarded> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn json(value: &impl Serialize) -> Result<Value, AgentError> {
    serde_json::to_value(value).map_err(AgentError::internal)
}

fn read<Data: DeserializeOwned>(request: &Request) -> Result<Data, AgentError> {
    let data = match &request.data {
        Value::Null => Value::Object(Map::new()),
        data => data.clone(),
    };
    serde_json::from_value(data).map_err(|cause| {
        AgentError::invalid_input(format!("the data of `{}`: {cause}", request.topic))
            .detail("argument", "data")
    })
}

/// The one place for a change; given back whatever ends the work.
struct Place<'inner>(&'inner Inner);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        *locked(&self.0.slot) = None;
    }
}

struct Counted<'inner>(&'inner Inner);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.requests.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Daemon {
    /// `may_ask` is the flag the steps of root read: it is set before every
    /// change from what the client said.
    pub fn new(sources: impl Sources, may_ask: Arc<AtomicBool>) -> Self {
        Self(Arc::new(Inner {
            sources: Box::new(sources),
            may_ask,
            engine: Mutex::new(None),
            slot: Mutex::new(None),
            last: Mutex::new(None),
            requests: AtomicUsize::new(0),
            stopping: AtomicBool::new(false),
            publisher: OnceLock::new(),
        }))
    }

    /// Where the events go; nobody hears them before this is called.
    pub fn publish_through(&self, publisher: Publisher) {
        let _ = self.0.publisher.set(publisher);
    }

    /// Whether a request is being answered.
    pub fn is_working(&self) -> bool {
        self.0.requests.load(Ordering::SeqCst) > 0
    }

    /// Whether a change is under way.
    pub fn is_changing(&self) -> bool {
        locked(&self.0.slot).is_some()
    }

    /// Takes no new change and asks the running one to stop.
    pub fn stop(&self) {
        self.0.stopping.store(true, Ordering::SeqCst);
        self.0.cancel();
    }
}

impl Inner {
    fn cancel(&self) -> bool {
        match &*locked(&self.slot) {
            Some(slot) => {
                slot.cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// The engine over the backends that are on now. One that is in use goes
    /// on being used by whoever has it. `via` that is installed and off is
    /// told apart from one nobody knows, which the engine refuses.
    fn engine(&self, via: Option<&BackendId>) -> Result<Arc<Engine<RealHost>>, AgentError> {
        let enabled = self.sources.enabled()?;
        if let Some(via) = via
            && !enabled.contains(via)
            && self.sources.is_installed(via)?
        {
            let module = format!("pkg.{via}");
            return Err(AgentError::new(
                ids::MODULE_UNSUPPORTED,
                format!("the module `{module}` is not enabled: `rachi module enable {module}`"),
            )
            .detail("module", module));
        }
        let mut built = locked(&self.engine);
        if let Some((with, engine)) = &*built
            && *with == enabled
        {
            return Ok(Arc::clone(engine));
        }
        let engine = Arc::new(self.sources.engine(&enabled)?);
        *built = Some((enabled, Arc::clone(&engine)));
        Ok(engine)
    }

    fn publish(&self, topic: &str, data: &impl Serialize) {
        if let (Some(publisher), Ok(data)) = (self.publisher.get(), json(data)) {
            // An event that does not fit a line is lost to the listeners,
            // not to the operation.
            let _ = publisher.publish(topic, data);
        }
    }

    fn take_place(&self, operation: &str) -> Result<(Place<'_>, Arc<AtomicBool>), AgentError> {
        let mut slot = locked(&self.slot);
        if self.stopping.load(Ordering::SeqCst) {
            return Err(AgentError::new(errors::BUSY, "the daemon is stopping"));
        }
        if let Some(slot) = &*slot {
            return Err(AgentError::new(
                errors::BUSY,
                format!("`{}` is still under way", slot.running.operation),
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *slot = Some(Slot {
            running: Running {
                operation: operation.to_owned(),
                step: None,
            },
            cancel: Arc::clone(&cancel),
        });
        Ok((Place(self), cancel))
    }

    fn change(
        &self,
        operation: &str,
        how: How,
        via: Option<&BackendId>,
        run: impl FnOnce(&Engine<RealHost>, &mut Control<'_>) -> Result<Change, EngineError>,
    ) -> Result<Value, AgentError> {
        let (place, cancel) = self.take_place(operation)?;
        let engine = self.engine(via)?;
        self.may_ask.store(how.ask, Ordering::SeqCst);
        let mut tell = |step: Event| {
            let running = Running {
                operation: operation.to_owned(),
                step: Some(step),
            };
            if let Some(slot) = &mut *locked(&self.slot) {
                slot.running = running.clone();
            }
            self.publish(PROGRESS, &running);
        };
        let tx = if how.dry_run {
            TxCtx::dry_run()
        } else {
            TxCtx::outside()
        };
        let mut control = Control::new(tx)
            .with_progress(&mut tell)
            .with_cancel(&cancel);
        let outcome = run(&engine, &mut control);
        let (answer, ending) = match outcome {
            Ok(change) => (json(&change), Ending::Change(change)),
            Err(error) => {
                let failure = error.report();
                (Err(error.into_error()), Ending::Failure(failure))
            }
        };
        let ended = Ended {
            operation: operation.to_owned(),
            how: ending,
        };
        *locked(&self.last) = Some(ended.clone());
        drop(place);
        self.publish(DONE, &ended);
        answer
    }

    fn answer(&self, request: &Request) -> Result<Value, AgentError> {
        match request.topic.as_str() {
            SEARCH => {
                let data: SearchData = read(request)?;
                let engine = self.engine(data.via.as_ref())?;
                json(&engine.search(&data.query, data.via.as_ref())?)
            }
            INFO => {
                let data: InfoData = read(request)?;
                let engine = self.engine(data.via.as_ref())?;
                json(&engine.info(&data.name, data.via.as_ref())?)
            }
            LIST => {
                let data: ListData = read(request)?;
                let engine = self.engine(data.via.as_ref())?;
                json(&engine.list_installed(data.via.as_ref())?)
            }
            UPDATES => {
                let data: ListData = read(request)?;
                let engine = self.engine(data.via.as_ref())?;
                json(&engine.list_updates(data.via.as_ref())?)
            }
            DIFF => json(&self.engine(None)?.diff()?),
            PLAN => {
                let data: PlanData = read(request)?;
                json(&self.engine(None)?.plan(data.prune)?)
            }
            INSTALL => {
                let data: InstallData = read(request)?;
                let wanted = InstallRequest {
                    names: data.names,
                    via: data.via,
                    version: data.version,
                    settings: data.settings,
                    shape: data.shape,
                };
                self.change(INSTALL, data.how, wanted.via.as_ref(), |engine, control| {
                    engine.install(&wanted, control)
                })
            }
            REMOVE => {
                let data: RemoveData = read(request)?;
                let wanted = RemoveRequest {
                    names: data.names,
                    via: data.via,
                };
                self.change(REMOVE, data.how, wanted.via.as_ref(), |engine, control| {
                    engine.remove(&wanted, control)
                })
            }
            UPDATE => {
                let data: UpdateData = read(request)?;
                let wanted = UpdateRequest {
                    names: data.names,
                    via: data.via,
                };
                self.change(UPDATE, data.how, wanted.via.as_ref(), |engine, control| {
                    engine.update(&wanted, control)
                })
            }
            SYNC => {
                let data: SyncData = read(request)?;
                self.change(SYNC, data.how, None, |engine, control| {
                    engine.sync(data.prune, control)
                })
            }
            CANCEL => json(&self.cancel()),
            DAEMON => json(&About {
                pid: std::process::id(),
            }),
            topic => Err(AgentError::invalid_input(format!(
                "`{topic}` is an event: subscribe to it"
            ))
            .detail("argument", "topic")
            .detail("value", topic)),
        }
    }
}

impl Service for Daemon {
    fn hello(&self) -> Hello {
        Hello {
            proto: PROTOCOL_VERSION,
            service: SERVICE.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            topics: TOPICS.iter().map(|topic| (*topic).to_owned()).collect(),
        }
    }

    fn request(&self, request: Request, reply: Reply) {
        self.0.requests.fetch_add(1, Ordering::SeqCst);
        let inner = Arc::clone(&self.0);
        thread::spawn(move || {
            let counted = Counted(&inner);
            let answer = catch_unwind(AssertUnwindSafe(|| inner.answer(&request)));
            reply.send(answer.unwrap_or_else(|_| {
                Err(AgentError::internal(format!(
                    "the daemon broke off `{}`",
                    request.topic
                )))
            }));
            drop(counted);
        });
    }

    fn state(&self, topic: &str) -> Option<Value> {
        match topic {
            PROGRESS => json(&locked(&self.0.slot).as_ref().map(|slot| &slot.running)).ok(),
            DONE => json(&*locked(&self.0.last)).ok(),
            _ => None,
        }
    }
}
