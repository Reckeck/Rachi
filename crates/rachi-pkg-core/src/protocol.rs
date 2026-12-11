//! The messages between the daemon and the process of a backend.
//!
//! One JSON document per line over the standard streams, with the line limit
//! of `rachi-ipc`. The backend speaks first; then the daemon calls and the
//! backend answers with any number of events and one result or error.

use std::fmt;

use rachi_agent::{AgentError, ErrorBody, ErrorCatalog, output_schema};
use rachi_caps::{Cap, CapSet, pkg};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors;
use crate::types::{BackendId, PkgRef, Progress, TxCtx};

/// A change the other side cannot ignore gets a new number.
pub const PROTOCOL_VERSION: u32 = 1;

/// The first line of a backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Handshake {
    pub protocol: u32,
    pub backend: String,
    /// Names from the registry of capabilities.
    #[serde(default)]
    pub caps: Vec<String>,
}

impl Handshake {
    pub fn of(backend: &BackendId, caps: &CapSet) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            backend: backend.as_str().to_owned(),
            caps: caps.iter().map(|cap| cap.name().to_owned()).collect(),
        }
    }

    /// The declared capabilities, when this is the backend expected and
    /// every one of them is in the registry. The reason otherwise: such a
    /// backend is not used at all.
    pub fn accept(&self, expected: &BackendId) -> Result<CapSet, String> {
        if self.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "it speaks version {} of the protocol, not {PROTOCOL_VERSION}",
                self.protocol
            ));
        }
        if self.backend != expected.as_str() {
            return Err(format!("it says it is the backend `{}`", self.backend));
        }
        self.caps.iter().map(|name| known_cap(name)).collect()
    }
}

fn known_cap(name: &str) -> Result<Cap, String> {
    pkg::ALL
        .into_iter()
        .find(|cap| cap.name() == name)
        .ok_or_else(|| format!("it declares `{name}`, which no registry has"))
}

/// What the daemon sends: a call with an id the answers repeat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Call {
    pub id: u64,
    #[serde(flatten)]
    pub method: Method,
}

/// The methods of the trait, and the cancelling of an earlier call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Method {
    Search {
        query: String,
    },
    Info {
        package: PkgRef,
    },
    Install {
        packages: Vec<PkgRef>,
        #[serde(flatten)]
        context: TxCtx,
    },
    Remove {
        packages: Vec<PkgRef>,
        #[serde(flatten)]
        context: TxCtx,
    },
    Update {
        #[serde(flatten)]
        context: TxCtx,
    },
    ListInstalled {},
    ListUpdates {},
    /// Has no answer of its own: the call `target` ends sooner.
    Cancel {
        target: u64,
    },
}

/// What a backend sends after its handshake.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Answer {
    Event {
        id: u64,
        #[serde(flatten)]
        event: Event,
    },
    Result {
        id: u64,
        result: Value,
    },
    Error {
        id: u64,
        error: ErrorBody,
    },
    /// Something of a later version, for the daemon to ignore.
    Other {
        id: u64,
    },
}

impl Answer {
    pub fn id(&self) -> u64 {
        match self {
            Self::Event { id, .. }
            | Self::Result { id, .. }
            | Self::Error { id, .. }
            | Self::Other { id } => *id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    Progress(Progress),
}

/// The error a backend sent, as an error of this process. An id nobody
/// declared here, as from a newer backend, becomes `pkg.backend_failed`
/// with the id in its reason.
pub fn error_of(backend: &BackendId, body: ErrorBody) -> AgentError {
    let catalog = ErrorCatalog::core().with(errors::ALL);
    let Some(spec) = catalog.get(&body.id) else {
        return errors::backend_failed(backend, &format!("{} [{}]", body.message, body.id));
    };
    let declared = body
        .details
        .into_iter()
        .filter(|(name, _)| spec.details.iter().any(|field| field.name == name));
    declared.fold(
        AgentError::new(*spec, body.message),
        |error, (name, value)| error.detail(&name, value),
    )
}

/// Reads a value of the type the method returns.
pub(crate) fn value_of<Returned: serde::de::DeserializeOwned>(
    value: Value,
) -> Result<Returned, String> {
    serde_json::from_value(value).map_err(|cause| unexpected(&cause))
}

pub(crate) fn unexpected(cause: &impl fmt::Display) -> String {
    format!("it answered with something else than the method returns: {cause}")
}

/// The JSON Schemas of the protocol, by the name of the type.
pub fn schemas() -> Value {
    let mut schemas = Map::new();
    schemas.insert("handshake".to_owned(), output_schema::<Handshake>());
    schemas.insert("call".to_owned(), output_schema::<Call>());
    schemas.insert("answer".to_owned(), output_schema::<Answer>());
    Value::Object(schemas)
}
