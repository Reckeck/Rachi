//! The polkit check behind the trait [`Authority`]: the real one and a fake.
//!
//! The question is about the caller's unique bus name, which the bus itself
//! vouches for; a process id could be reused. The answer is [`Answer`], and
//! [`Answer::into_result`] is the one place that turns a refusal into
//! `auth.required`.
//!
//! The trait is not object safe: its method returns `impl Future`, so a
//! service is generic over its authority. That keeps a boxed future out of
//! every call and needs no crate for it.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::Mutex;

use rachi_agent::{AgentError, ids};
use zbus::Variant;
use zbus::{Connection, Proxy};

const SERVICE: &str = "org.freedesktop.PolicyKit1";
const PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
/// `AllowUserInteraction` of `CheckAuthorization`.
const ALLOW_INTERACTION: u32 = 1;

/// May this caller do this action?
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// The unique bus name of the caller, `:1.42`.
    pub caller: String,
    /// The polkit action id, `org.rachi.pkg.system`.
    pub action: String,
    /// Shown in the dialog (`$(packages)` in the action's message).
    pub details: BTreeMap<String, String>,
    /// Whether a person may be asked when the policy says "authenticate".
    pub ask: bool,
}

impl Question {
    pub fn new(caller: impl Into<String>, action: impl Into<String>, ask: bool) -> Self {
        Self {
            caller: caller.into(),
            action: action.into(),
            details: BTreeMap::new(),
            ask,
        }
    }

    pub fn detail(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.details.insert(name.into(), value.into());
        self
    }
}

/// What polkit said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allowed,
    /// A person was asked and did not confirm.
    Refused,
    /// The answer needs a person and nobody could be asked: no agent, or the
    /// question was not allowed to ask.
    NoAgent,
}

impl Answer {
    /// The flags `CheckAuthorization` returns: `is_authorized`, `is_challenge`.
    pub fn from_polkit(authorized: bool, challenge: bool) -> Self {
        match (authorized, challenge) {
            (true, _) => Self::Allowed,
            (false, true) => Self::NoAgent,
            (false, false) => Self::Refused,
        }
    }

    /// `Ok` when allowed, else `auth.required` with `details.reason` of
    /// `no_agent` or `refused` and the action.
    pub fn into_result(self, action: &str) -> Result<(), AgentError> {
        let (reason, message) = match self {
            Self::Allowed => return Ok(()),
            Self::NoAgent => (
                "no_agent",
                format!("{action} needs a confirmation and no authentication agent is running"),
            ),
            Self::Refused => ("refused", format!("{action} was not confirmed")),
        };
        Err(AgentError::new(ids::AUTH_REQUIRED, message)
            .detail("action", action)
            .detail("reason", reason))
    }
}

pub trait Authority {
    /// Asks polkit. `Err` is a failure to ask, not a refusal.
    fn check(&self, question: &Question)
    -> impl Future<Output = Result<Answer, AgentError>> + Send;
}

/// The real polkit, over a connection to the system bus. Only async calls are
/// made on it: `zbus` runs the connection on the thread inside its `block_on`,
/// so nothing here may block that thread.
#[derive(Clone)]
pub struct SystemAuthority {
    connection: Connection,
}

impl SystemAuthority {
    pub fn new(connection: Connection) -> Self {
        Self { connection }
    }
}

type Reply = (bool, bool, HashMap<String, String>);

impl Authority for SystemAuthority {
    async fn check(&self, question: &Question) -> Result<Answer, AgentError> {
        let authority = Proxy::new(&self.connection, SERVICE, PATH, INTERFACE)
            .await
            .map_err(AgentError::internal)?;
        let subject = (
            "system-bus-name",
            HashMap::from([("name", Variant::from(question.caller.as_str()))]),
        );
        let flags = if question.ask { ALLOW_INTERACTION } else { 0 };
        let reply: Reply = authority
            .call(
                "CheckAuthorization",
                &(subject, &question.action, &question.details, flags, ""),
            )
            .await
            .map_err(|cause| AgentError::internal(format!("polkit did not answer: {cause}")))?;
        Ok(Answer::from_polkit(reply.0, reply.1))
    }
}

/// An authority for tests: every question gets the same answer and is kept.
pub struct FakeAuthority {
    answer: Answer,
    asked: Mutex<Vec<Question>>,
}

impl FakeAuthority {
    pub fn answering(answer: Answer) -> Self {
        Self {
            answer,
            asked: Mutex::new(Vec::new()),
        }
    }

    /// The questions so far, oldest first.
    pub fn asked(&self) -> Vec<Question> {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Authority for FakeAuthority {
    async fn check(&self, question: &Question) -> Result<Answer, AgentError> {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(question.clone());
        Ok(self.answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polkit_flags_become_answers() {
        assert_eq!(Answer::from_polkit(true, false), Answer::Allowed);
        assert_eq!(Answer::from_polkit(false, true), Answer::NoAgent);
        assert_eq!(Answer::from_polkit(false, false), Answer::Refused);
    }

    #[test]
    fn allowed_is_ok() {
        assert!(Answer::Allowed.into_result("org.rachi.x").is_ok());
    }

    #[test]
    fn a_refusal_is_auth_required_with_its_reason() {
        for (answer, reason) in [(Answer::NoAgent, "no_agent"), (Answer::Refused, "refused")] {
            let error = answer.into_result("org.rachi.x").unwrap_err();
            assert_eq!(error.id(), "auth.required");
            assert_eq!(error.code(), rachi_agent::ExitCode::AuthRequired);
            assert_eq!(error.details()["reason"], reason);
            assert_eq!(error.details()["action"], "org.rachi.x");
        }
    }

    #[test]
    fn the_fake_answers_and_remembers_what_it_was_asked() {
        let fake = FakeAuthority::answering(Answer::Refused);
        let question =
            Question::new(":1.7", "org.rachi.pkg.system", true).detail("packages", "ripgrep, fd");
        let answer = zbus::block_on(fake.check(&question)).unwrap();
        assert_eq!(answer, Answer::Refused);
        assert_eq!(fake.asked(), [question]);
    }
}
