//! The steps that need root, asked of `rachi-pkg-helper` over the bus.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use futures_util::{FutureExt, StreamExt, select_biased};
use rachi_agent::AgentError;
use rachi_dbus::error::from_zbus;
use rachi_host::RealHost;
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
use rachi_pkg_core::errors::failed;
use rachi_pkg_core::types::{BackendId, Progress};
use zbus::connection::Builder;
use zbus::{Connection, DBusError, Proxy, block_on};

use crate::helper::service::{BUS_NAME, OBJECT_PATH, catalog};
use crate::mailbox::Mailbox;
use crate::pacman::{plan, query};

/// How often a running call looks whether it was cancelled meanwhile.
const CANCEL_CHECK: Duration = Duration::from_millis(100);

/// The bus the helper is on.
#[derive(Clone, Debug)]
pub enum Bus {
    System,
    At(String),
}

/// Works the plan out itself, without rights, and has the helper carry an
/// operation out.
#[derive(Clone)]
pub struct HelperSteps {
    bus: Bus,
    may_ask: Arc<AtomicBool>,
}

impl HelperSteps {
    /// `may_ask` says, at the moment of a call, whether a person may be asked
    /// for a confirmation.
    pub fn new(bus: Bus, may_ask: Arc<AtomicBool>) -> Self {
        Self { bus, may_ask }
    }

    async fn connect(&self) -> zbus::Result<Connection> {
        match &self.bus {
            Bus::System => Connection::system().await,
            Bus::At(address) => Builder::address(address.as_str()).build().await,
        }
    }

    async fn carry_out(
        &self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        let text = serde_json::to_string(operation).map_err(AgentError::internal)?;
        let connection = self.connect().await.map_err(not_reached)?;
        let helper = Proxy::new(&connection, BUS_NAME, OBJECT_PATH, BUS_NAME)
            .await
            .map_err(not_reached)?;
        let mut steps = helper
            .receive_signal("Progress")
            .await
            .map_err(not_reached)?
            .fuse();
        let ask = self.may_ask.load(Ordering::SeqCst);
        let arguments = (text, ask);
        let mut call = pin!(helper.call::<_, _, String>("Apply", &arguments).fuse());
        let clock = ticking();
        let mut heard = false;
        let answer = loop {
            select_biased! {
                step = steps.select_next_some() => {
                    let step = step
                        .body()
                        .deserialize::<String>()
                        .ok()
                        .and_then(|text| serde_json::from_str(&text).ok());
                    if let Some(step) = step {
                        progress(step);
                    }
                }
                answer = call => break answer,
                () = clock.take().fuse() => {
                    if !heard && cancel.load(Ordering::SeqCst) {
                        // `false` while the person is still being asked:
                        // there is nothing to stop yet.
                        heard = helper.call("Cancel", &()).await.unwrap_or(false);
                    }
                }
            }
        };
        let answer = answer.map_err(refused)?;
        serde_json::from_str(&answer).map_err(AgentError::internal)
    }
}

/// Ticks until nobody holds the mailbox any more.
fn ticking() -> Arc<Mailbox<()>> {
    let clock = Arc::new(Mailbox::default());
    let held: Weak<Mailbox<()>> = Arc::downgrade(&clock);
    thread::spawn(move || {
        while let Some(clock) = held.upgrade() {
            clock.put(());
            drop(clock);
            thread::sleep(CANCEL_CHECK);
        }
    });
    clock
}

fn pacman() -> BackendId {
    BackendId::new(query::BACKEND).expect("the id is well formed")
}

fn not_reached(cause: zbus::Error) -> AgentError {
    failed(
        &pacman(),
        &format!("rachi-pkg-helper cannot be reached: {cause}"),
        false,
    )
}

/// The name of the error on the bus, when the bus gave one.
fn bus_name_of(cause: &zbus::Error) -> Option<String> {
    match cause {
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        zbus::Error::FDO(error) => Some(error.name().to_string()),
        _ => None,
    }
}

/// Errors of a bus that found nobody to deliver the call to.
const NEVER_STARTED: [&str; 5] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
    "org.freedesktop.DBus.Error.AccessDenied",
    "org.freedesktop.DBus.Error.Spawn.",
    "org.freedesktop.systemd1.",
];
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";

/// The error of a call: the helper's own, or that of a bus that could not
/// deliver the call or the answer.
fn refused(cause: zbus::Error) -> AgentError {
    let name = bus_name_of(&cause);
    let name = name.as_deref().unwrap_or_default();
    if NEVER_STARTED.iter().any(|known| name.starts_with(known)) {
        return not_reached(cause);
    }
    if name == NO_REPLY || matches!(cause, zbus::Error::InputOutput(_)) {
        return failed(
            &pacman(),
            &format!(
                "rachi-pkg-helper went away before it answered ({cause}); packages may have \
                 changed and its transaction may still be open: see `rachi tx list`"
            ),
            true,
        );
    }
    from_zbus(cause, &catalog())
}

impl SystemSteps for HelperSteps {
    fn plan(&mut self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        plan::plan(&mut RealHost, operation)
    }

    fn apply(
        &mut self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        block_on(self.carry_out(operation, progress, cancel))
    }
}
