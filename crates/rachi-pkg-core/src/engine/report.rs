//! What the operations of the engine return, all of it serialisable.

use std::fmt;

use rachi_agent::{AgentError, ErrorBody, output_schema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::diff::Diff;
use crate::plan::{Plan, Warning};
use crate::types::{BackendId, PkgRef, Progress};

/// A backend that could not answer: its own error, untouched. The answers
/// of the others stand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Unavailable {
    pub backend: BackendId,
    pub error: ErrorBody,
}

impl Unavailable {
    pub(crate) fn new(backend: &BackendId, error: &AgentError) -> Self {
        Self {
            backend: backend.clone(),
            error: error.envelope().error,
        }
    }
}

/// The answer of a read over the backends that could give one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Answered<Item> {
    pub items: Vec<Item>,
    pub unavailable: Vec<Unavailable>,
}

/// The output of `diff`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Compared {
    pub diff: Diff,
    pub unavailable: Vec<Unavailable>,
}

/// The output of `plan`: what `sync` would do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Planned {
    pub plan: Plan,
    pub unavailable: Vec<Unavailable>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    Install,
    Remove,
    Update,
}

/// One call to one backend that succeeded. For `update` the packages are
/// the updates the backend had before the call: a backend updates
/// everything it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Done {
    pub backend: BackendId,
    pub verb: Verb,
    pub packages: Vec<PkgRef>,
}

/// What a changing operation did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    /// The calls that succeeded, in the order they were made.
    pub done: Vec<Done>,
    /// Whether the system is another one now: false for an empty plan, for
    /// a dry run and for an installation of what was there already.
    pub changed: bool,
    /// The warnings of the plan of `sync`.
    pub warnings: Vec<Warning>,
    pub unavailable: Vec<Unavailable>,
    /// What still differs between the manifest and the system.
    pub diff: Diff,
}

/// An operation that stopped: the error as the backend or the engine gave
/// it, and what was done before it.
#[derive(Debug)]
pub struct EngineError(Box<Stopped>);

#[derive(Debug)]
struct Stopped {
    error: AgentError,
    done: Vec<Done>,
}

impl EngineError {
    pub(crate) fn after(error: AgentError, done: &[Done]) -> Self {
        Self(Box::new(Stopped {
            error,
            done: done.to_vec(),
        }))
    }

    pub fn error(&self) -> &AgentError {
        &self.0.error
    }

    /// The calls that succeeded before the operation stopped; the manifest
    /// and the record are as far as these.
    pub fn done(&self) -> &[Done] {
        &self.0.done
    }

    pub fn into_error(self) -> AgentError {
        self.0.error
    }

    pub fn report(&self) -> Failure {
        Failure {
            error: self.0.error.envelope().error,
            done: self.0.done.clone(),
        }
    }
}

impl From<AgentError> for EngineError {
    fn from(error: AgentError) -> Self {
        Self::after(error, &[])
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0.error)?;
        if !self.0.done.is_empty() {
            let steps: Vec<String> = self
                .0
                .done
                .iter()
                .map(|step| format!("{} {:?} {}", step.backend, step.verb, step.packages.len()))
                .collect();
            write!(formatter, "; done before it: {}", steps.join(", "))?;
        }
        Ok(())
    }
}

impl std::error::Error for EngineError {}

/// The error of a changing operation as it goes out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Failure {
    pub error: ErrorBody,
    pub done: Vec<Done>,
}

/// Progress of a backend, with the backend it comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    pub backend: BackendId,
    pub progress: Progress,
}

/// The JSON Schemas of what the operations return, by name.
pub fn schemas() -> Value {
    let mut schemas = Map::new();
    schemas.insert("search".to_owned(), output_schema::<Answered<PkgRef>>());
    schemas.insert(
        "info".to_owned(),
        output_schema::<Answered<crate::types::PkgInfo>>(),
    );
    schemas.insert(
        "updates".to_owned(),
        output_schema::<Answered<crate::types::PkgUpdate>>(),
    );
    schemas.insert("diff".to_owned(), output_schema::<Compared>());
    schemas.insert("plan".to_owned(), output_schema::<Planned>());
    schemas.insert("change".to_owned(), output_schema::<Change>());
    schemas.insert("failure".to_owned(), output_schema::<Failure>());
    schemas.insert("event".to_owned(), output_schema::<Event>());
    Value::Object(schemas)
}
