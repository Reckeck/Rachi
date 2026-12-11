//! The error envelope of `rachi-agent` as a D-Bus error, and back.
//!
//! One error name serves the whole project: [`ENVELOPE_NAME`]. Its text is the
//! envelope as JSON, so the client gets the id, the message, the code and the
//! details the service raised. A reply with any other name is not ours: it is
//! `internal.error`, and its `cause` names the bus error.

use rachi_agent::{AgentError, ErrorCatalog, ErrorEnvelope};
use zbus::DBusError;

/// The name of the D-Bus error that carries an envelope.
pub const ENVELOPE_NAME: &str = "dev.rachios.Error.Envelope";

/// What a method of a service returns on failure.
#[derive(DBusError, Debug)]
#[zbus(prefix = "dev.rachios.Error")]
pub enum BusError {
    /// Anything that is not an envelope: the bus's own errors and zbus's.
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The envelope as JSON.
    Envelope(String),
}

impl From<AgentError> for BusError {
    fn from(error: AgentError) -> Self {
        match serde_json::to_string(&error.envelope()) {
            Ok(text) => Self::Envelope(text),
            Err(cause) => Self::Envelope(internal_envelope(&cause.to_string())),
        }
    }
}

fn internal_envelope(cause: &str) -> String {
    serde_json::to_string(&AgentError::internal(cause).envelope()).unwrap_or_else(|_| {
        r#"{"error":{"code":1,"id":"internal.error","message":"internal error","details":{}}}"#
            .to_owned()
    })
}

/// The error a client sees for a failed call. `catalog` is the client's own
/// list of ids: an envelope with an id outside it is `internal.error`.
pub fn from_bus(error: BusError, catalog: &ErrorCatalog) -> AgentError {
    match error {
        BusError::Envelope(text) => from_envelope_text(&text, catalog),
        BusError::ZBus(cause) => from_zbus(cause, catalog),
    }
}

/// The same for the error of a proxy call, which is a `zbus::Error`.
pub fn from_zbus(error: zbus::Error, catalog: &ErrorCatalog) -> AgentError {
    match BusError::from(error) {
        BusError::Envelope(text) => from_envelope_text(&text, catalog),
        BusError::ZBus(zbus::Error::MethodError(name, description, _)) => {
            AgentError::internal(format!(
                "the bus answered {}: {}",
                name.as_str(),
                description.as_deref().unwrap_or("no description")
            ))
        }
        BusError::ZBus(other) => {
            AgentError::internal(format!("the bus connection failed: {other}"))
        }
    }
}

fn from_envelope_text(text: &str, catalog: &ErrorCatalog) -> AgentError {
    match serde_json::from_str::<ErrorEnvelope>(text) {
        Ok(envelope) => AgentError::from_envelope(envelope, catalog),
        Err(cause) => AgentError::internal(format!(
            "{ENVELOPE_NAME} does not carry an envelope: {cause}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use rachi_agent::ids;
    use serde_json::json;

    use super::*;

    fn catalog() -> ErrorCatalog {
        ErrorCatalog::core()
    }

    #[test]
    fn the_name_is_the_one_the_derive_gives() {
        let error = BusError::Envelope(String::new());
        assert_eq!(zbus::DBusError::name(&error).as_str(), ENVELOPE_NAME);
    }

    #[test]
    fn an_agent_error_comes_back_whole() {
        let sent = AgentError::new(ids::AUTH_REQUIRED, "ask again")
            .detail("action", "org.rachi.pkg.system")
            .detail("reason", "no_agent");
        let received = from_bus(BusError::from(sent.clone()), &catalog());
        assert_eq!(received, sent);
        assert_eq!(received.code(), sent.code());
    }

    #[test]
    fn a_reply_that_is_not_ours_names_the_bus_error() {
        let foreign = zbus::Error::MethodError(
            zbus::names::OwnedErrorName::try_from("org.freedesktop.DBus.Error.ServiceUnknown")
                .unwrap(),
            Some("The name is not activatable".to_owned()),
            zbus::message::Message::method_call("/", "Ping")
                .build(&())
                .unwrap(),
        );
        let received = from_zbus(foreign, &catalog());
        assert_eq!(received.id(), "internal.error");
        assert!(
            received
                .message()
                .contains("org.freedesktop.DBus.Error.ServiceUnknown"),
            "{received}"
        );
    }

    #[test]
    fn a_text_that_is_no_envelope_is_internal() {
        let received = from_bus(BusError::Envelope("{".to_owned()), &catalog());
        assert_eq!(received.id(), "internal.error");
        assert!(received.message().contains(ENVELOPE_NAME));
    }

    #[test]
    fn an_id_the_client_does_not_know_is_internal() {
        let text = json!({"error": {"code": 1, "id": "pkg.newer", "message": "m", "details": {}}});
        let received = from_bus(BusError::Envelope(text.to_string()), &catalog());
        assert_eq!(received.id(), "internal.error");
        assert!(received.message().contains("pkg.newer"));
    }

    proptest! {
        #[test]
        fn any_message_and_cause_survive(message in ".*", cause in ".*") {
            let sent = AgentError::new(ids::INTERNAL, message).detail("cause", cause);
            let received = from_bus(BusError::from(sent.clone()), &catalog());
            prop_assert_eq!(received, sent);
        }
    }
}
