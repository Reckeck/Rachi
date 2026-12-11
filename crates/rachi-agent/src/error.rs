use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ErrorCatalog, ErrorSpec, ExitCode, ids};

/// An error of the agent contract: a declared id, a human message and details.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentError {
    spec: ErrorSpec,
    message: String,
    details: Map<String, Value>,
}

impl AgentError {
    /// `message` is for humans and may be localised; the id and details are not.
    pub fn new(spec: ErrorSpec, message: impl Into<String>) -> Self {
        Self {
            spec,
            message: message.into(),
            details: Map::new(),
        }
    }

    /// Sets one field of `details`.
    ///
    /// # Panics
    /// In debug builds, when the field is not declared for this id: the
    /// published schema would otherwise lie about what `details` holds.
    pub fn detail(mut self, name: &str, value: impl Into<Value>) -> Self {
        debug_assert!(
            self.spec.details.iter().any(|field| field.name == name),
            "detail `{name}` is not declared for error id `{}`",
            self.spec.id
        );
        self.details.insert(name.to_owned(), value.into());
        self
    }

    pub fn internal(cause: impl fmt::Display) -> Self {
        let cause = cause.to_string();
        Self::new(ids::INTERNAL, cause.clone()).detail("cause", cause)
    }

    /// The error an envelope that crossed a process boundary stands for. The
    /// details are kept as they came, so a newer sender's extra fields survive.
    /// An id the `catalog` does not know is `internal.error` that names it.
    pub fn from_envelope(envelope: ErrorEnvelope, catalog: &ErrorCatalog) -> Self {
        let ErrorBody {
            id,
            message,
            details,
            ..
        } = envelope.error;
        match catalog.get(&id) {
            Some(spec) => Self {
                spec: *spec,
                message,
                details,
            },
            None => Self::internal(format!("{message} [unknown error id {id}]")),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ids::INPUT_INVALID, message)
    }

    pub fn id(&self) -> &'static str {
        self.spec.id
    }

    pub fn code(&self) -> ExitCode {
        self.spec.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn details(&self) -> &Map<String, Value> {
        &self.details
    }

    /// Declared required fields that were never set.
    pub fn missing_details(&self) -> Vec<&'static str> {
        self.spec
            .details
            .iter()
            .filter(|field| field.required && !self.details.contains_key(field.name))
            .map(|field| field.name)
            .collect()
    }

    pub fn envelope(&self) -> ErrorEnvelope {
        ErrorEnvelope {
            error: ErrorBody {
                code: self.spec.code,
                id: self.spec.id.to_owned(),
                message: self.message.clone(),
                details: self.details.clone(),
            },
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} [{}]", self.message, self.spec.id)
    }
}

impl std::error::Error for AgentError {}

/// The one shape of an error under `--json`: `{"error":{code,id,message,details}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorBody {
    #[schemars(with = "u8")]
    pub code: ExitCode,
    pub id: String,
    pub message: String,
    pub details: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_matches_the_published_shape() {
        let error = AgentError::new(ids::MODULE_UNSUPPORTED, "Module fs.lvm-thin is unavailable")
            .detail("module", "fs.lvm-thin")
            .detail("cap", "snapshot.send");
        let rendered = serde_json::to_value(error.envelope()).unwrap();
        assert_eq!(
            rendered,
            serde_json::json!({"error": {
                "code": 6,
                "id": "module.unsupported",
                "message": "Module fs.lvm-thin is unavailable",
                "details": {"module": "fs.lvm-thin", "cap": "snapshot.send"}
            }})
        );
    }

    #[test]
    fn missing_required_detail_is_reported() {
        let error = AgentError::new(ids::MODULE_DEFERRED, "later");
        assert_eq!(error.missing_details(), ["module"]);
    }

    #[test]
    #[should_panic(expected = "is not declared")]
    fn undeclared_detail_is_refused() {
        let _ = AgentError::new(ids::MODULE_DEFERRED, "later").detail("colour", "red");
    }

    #[test]
    fn an_envelope_becomes_the_same_error_again() {
        let error = AgentError::new(ids::MODULE_UNSUPPORTED, "gone")
            .detail("module", "fs.mem")
            .detail("cap", "snapshot.send");
        let back = AgentError::from_envelope(error.envelope(), &ErrorCatalog::core());
        assert_eq!(back, error);
    }

    #[test]
    fn an_envelope_with_an_unknown_id_is_internal_and_names_it() {
        let mut envelope = AgentError::internal("x").envelope();
        envelope.error.id = "other.thing".to_owned();
        envelope.error.message = "boom".to_owned();
        let error = AgentError::from_envelope(envelope, &ErrorCatalog::core());
        assert_eq!(error.id(), "internal.error");
        assert_eq!(error.message(), "boom [unknown error id other.thing]");
    }

    #[test]
    fn envelope_round_trips() {
        let envelope = AgentError::internal("disk on fire").envelope();
        let text = serde_json::to_string(&envelope).unwrap();
        assert_eq!(
            serde_json::from_str::<ErrorEnvelope>(&text).unwrap(),
            envelope
        );
    }
}
