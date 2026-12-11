//! The envelope, `hello`, `sub` and `unsub`, the error ids `ipc.*`.
//!
//! A client and a daemon are updated one package at a time, so two versions
//! talking is the normal case: a field nobody knows is ignored, and so is a
//! `kind` nobody knows (it arrives as [`Kind::Unknown`] and is dropped by
//! whoever reads it).

use std::collections::BTreeMap;

use rachi_agent::{AgentError, ErrorBody, ErrorEnvelope, output_schema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The version of the envelope, the field `v`. A change the other side
/// cannot ignore gets a new number.
pub const PROTOCOL_VERSION: u32 = 1;

/// The first message of a server; a client sends nothing before it.
pub const TOPIC_HELLO: &str = "hello";
/// Asks for the current state of topics and then for their events.
pub const TOPIC_SUB: &str = "sub";
/// Ends a subscription.
pub const TOPIC_UNSUB: &str = "unsub";

/// What a message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Request,
    /// Carries the `id` of its request.
    Response,
    /// Carries an `id` of its own.
    Event,
    /// A kind of a later version of the protocol: the message is ignored.
    #[serde(other)]
    Unknown,
}

/// One line of the protocol.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Message {
    pub v: u32,
    /// Chosen by whoever starts the exchange; a response repeats it.
    pub id: String,
    pub kind: Kind,
    /// `<service>.<name>`, or one of `hello`, `sub`, `unsub`.
    pub topic: String,
    /// What the topic defines; `{"error": {…}}` in a response that refuses.
    #[serde(default)]
    pub data: Value,
}

impl Message {
    pub fn request(id: impl Into<String>, topic: impl Into<String>, data: Value) -> Self {
        Self::new(id, Kind::Request, topic, data)
    }

    pub fn event(id: impl Into<String>, topic: impl Into<String>, data: Value) -> Self {
        Self::new(id, Kind::Event, topic, data)
    }

    /// The answer to `request`: its id and its topic.
    pub fn response(request: &Message, data: Value) -> Self {
        Self::new(&request.id, Kind::Response, &request.topic, data)
    }

    /// The refusal of the request `id`: the same envelope a command prints
    /// under `--json`, as the data of a response.
    pub fn refusal(id: impl Into<String>, topic: impl Into<String>, error: &AgentError) -> Self {
        // The envelope has no value that JSON cannot hold.
        let data = serde_json::to_value(error.envelope()).unwrap_or(Value::Null);
        Self::new(id, Kind::Response, topic, data)
    }

    /// The error a server closes a connection with. It answers no request,
    /// so its id and its topic are empty.
    pub fn farewell(error: &AgentError) -> Self {
        Self::refusal("", "", error)
    }

    fn new(id: impl Into<String>, kind: Kind, topic: impl Into<String>, data: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id: id.into(),
            kind,
            topic: topic.into(),
            data,
        }
    }

    /// The error this message carries, when it is a refusal.
    pub fn error(&self) -> Option<ErrorEnvelope> {
        self.data.as_object()?.get("error")?;
        serde_json::from_value(self.data.clone()).ok()
    }

    /// The data as the type its topic defines.
    pub fn data_as<Data: for<'de> Deserialize<'de>>(&self) -> Result<Data, AgentError> {
        serde_json::from_value(self.data.clone()).map_err(|cause| {
            AgentError::new(
                errors::INVALID_MESSAGE,
                format!("the data of `{}` is not what the topic defines", self.topic),
            )
            .detail("reason", cause.to_string())
        })
    }
}

/// The data of the event `hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hello {
    /// The version of the protocol the server speaks.
    pub proto: u32,
    /// The name of the service, as in the name of its socket.
    pub service: String,
    /// The version of the package the server comes from.
    pub version: String,
    /// The topics the server answers and sends.
    pub topics: Vec<String>,
}

/// The data of the requests `sub` and `unsub`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Topics {
    /// Topics or patterns ending in `.*`.
    pub topics: Vec<String>,
}

/// The answer to `sub`. A topic nobody knows does not stand in the way of
/// the others.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Subscribed {
    /// The current state of every topic subscribed to; its events follow.
    pub state: BTreeMap<String, Value>,
    /// One `ipc.unknown_topic` for every topic or pattern that meant nothing.
    #[serde(default)]
    pub errors: Vec<ErrorBody>,
}

/// The JSON Schemas of the protocol, by the name of the type.
pub fn schemas() -> Value {
    let mut schemas = Map::new();
    schemas.insert("message".to_owned(), output_schema::<Message>());
    schemas.insert("hello".to_owned(), output_schema::<Hello>());
    schemas.insert("topics".to_owned(), output_schema::<Topics>());
    schemas.insert("subscribed".to_owned(), output_schema::<Subscribed>());
    Value::Object(schemas)
}

/// The error ids of the protocol.
pub mod errors {
    use rachi_agent::{DetailField, ErrorSpec, ExitCode};

    pub const FRAME_TOO_LARGE: ErrorSpec = ErrorSpec {
        id: "ipc.frame_too_large",
        code: ExitCode::InvalidInput,
        summary: "A line is longer than the protocol allows; the connection is closed",
        details: &[DetailField::required(
            "limit",
            "The longest line allowed, in bytes",
        )],
    };

    pub const INVALID_MESSAGE: ErrorSpec = ErrorSpec {
        id: "ipc.invalid_message",
        code: ExitCode::InvalidInput,
        summary: "A line is not a message of the protocol",
        details: &[DetailField::optional(
            "reason",
            "What the parser says, not localised",
        )],
    };

    pub const UNKNOWN_TOPIC: ErrorSpec = ErrorSpec {
        id: "ipc.unknown_topic",
        code: ExitCode::InvalidInput,
        summary: "The service has no such topic; the other topics of the request stand",
        details: &[DetailField::required("topic", "The topic nobody answers")],
    };

    pub const SLOW_CONSUMER: ErrorSpec = ErrorSpec {
        id: "ipc.slow_consumer",
        code: ExitCode::Failure,
        summary: "The client did not read its events in time; the connection is closed",
        details: &[DetailField::required(
            "queue",
            "How many messages the server keeps for one connection",
        )],
    };

    /// Every id of the protocol, in the order they are published.
    pub const ALL: &[ErrorSpec] = &[
        FRAME_TOO_LARGE,
        INVALID_MESSAGE,
        UNKNOWN_TOPIC,
        SLOW_CONSUMER,
    ];
}
