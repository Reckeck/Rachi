use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ErrorSpec, ExitCode, ids};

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
    fn envelope_round_trips() {
        let envelope = AgentError::internal("disk on fire").envelope();
        let text = serde_json::to_string(&envelope).unwrap();
        assert_eq!(
            serde_json::from_str::<ErrorEnvelope>(&text).unwrap(),
            envelope
        );
    }
}
