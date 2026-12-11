//! The client side of the socket.
//!
//! One connection, one thread, one request at a time. A second request that
//! must overtake the first, such as a cancel, goes over a second connection.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use rachi_agent::{AgentError, ErrorBody};
use serde_json::Value;

use crate::codec::{self, CodecError};
use crate::types::{
    Hello, Kind, Message, PROTOCOL_VERSION, Subscribed, TOPIC_HELLO, TOPIC_SUB, TOPIC_UNSUB,
    Topics, errors,
};

/// A server that is alive says hello at once; this is for a busy machine.
const HELLO_PATIENCE: Duration = Duration::from_secs(10);

/// Why a client did not get what it asked for.
#[derive(Debug)]
pub enum ClientError {
    /// Nobody answers on the socket, or the connection broke.
    Connection(io::Error),
    /// The server closed the connection without a word.
    Closed,
    /// The server sent what is not the protocol this client speaks.
    Protocol(AgentError),
    /// The server's refusal: of the request, or of the whole connection.
    Refused(ErrorBody),
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(cause) => write!(formatter, "the connection failed: {cause}"),
            Self::Closed => formatter.write_str("the server closed the connection"),
            Self::Protocol(error) => error.fmt(formatter),
            Self::Refused(body) => write!(formatter, "{} [{}]", body.message, body.id),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(cause: io::Error) -> Self {
        Self::Connection(cause)
    }
}

impl From<CodecError> for ClientError {
    fn from(error: CodecError) -> Self {
        match error {
            CodecError::Io(cause) => Self::Connection(cause),
            CodecError::Protocol(error) => Self::Protocol(error),
        }
    }
}

pub type Result<Value> = std::result::Result<Value, ClientError>;

pub struct Client {
    stream: BufReader<UnixStream>,
    hello: Hello,
    requests: u64,
    /// Events that came while an answer was waited for.
    events: VecDeque<Message>,
    silence: Option<Duration>,
}

impl Client {
    /// Connects and waits for the server's `hello`.
    pub fn connect(path: &Path) -> Result<Self> {
        Self::over(UnixStream::connect(path)?)
    }

    /// The same over a connection made elsewhere.
    pub fn over(stream: UnixStream) -> Result<Self> {
        let mut client = Self {
            stream: BufReader::new(stream),
            hello: Hello {
                proto: PROTOCOL_VERSION,
                service: String::new(),
                version: String::new(),
                topics: Vec::new(),
            },
            requests: 0,
            events: VecDeque::new(),
            silence: None,
        };
        let first = client
            .receive(Some(HELLO_PATIENCE))?
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
        if first.topic != TOPIC_HELLO || first.kind != Kind::Event {
            return Err(strange("the first message is not `hello`"));
        }
        client.hello = first.data_as().map_err(ClientError::Protocol)?;
        if client.hello.proto != PROTOCOL_VERSION {
            return Err(strange(format!(
                "the server speaks version {} of the protocol, this client {PROTOCOL_VERSION}",
                client.hello.proto
            )));
        }
        Ok(client)
    }

    /// What the server said about itself.
    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// How long a request waits without a single message from the server.
    /// `None`, the default, waits for as long as the connection lives: the
    /// server may be waiting for a person who types a password.
    pub fn set_silence_limit(&mut self, limit: Option<Duration>) {
        self.silence = limit;
    }

    /// Sends a request and returns the data of its answer. Events that come
    /// meanwhile wait for [`Client::next_event`].
    pub fn request(&mut self, topic: &str, data: Value) -> Result<Value> {
        let mut kept = std::mem::take(&mut self.events);
        let answer = self.request_with(topic, data, &mut |event| kept.push_back(event));
        self.events = kept;
        answer
    }

    /// The same with the events handed to `on_event` as they come.
    pub fn request_with(
        &mut self,
        topic: &str,
        data: Value,
        on_event: &mut dyn FnMut(Message),
    ) -> Result<Value> {
        self.requests += 1;
        let id = format!("request-{}", self.requests);
        let message = Message::request(&id, topic, data);
        if let Err(error) = codec::write_message(&mut self.stream.get_ref(), &message) {
            return Err(self.reason_of_the_end(error.into()));
        }
        loop {
            let answer = self
                .receive(self.silence)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
            match answer.kind {
                Kind::Event => on_event(answer),
                Kind::Response if answer.id == id => {
                    return match answer.error() {
                        Some(refusal) => Err(ClientError::Refused(refusal.error)),
                        None => Ok(answer.data),
                    };
                }
                // The answer to a request given up earlier, or a kind of a
                // later version.
                Kind::Response | Kind::Request | Kind::Unknown => {}
            }
        }
    }

    /// Asks for the state of `topics` and for their events from then on.
    pub fn subscribe(&mut self, topics: &[&str]) -> Result<Subscribed> {
        let answer = self.request(TOPIC_SUB, wanted(topics))?;
        serde_json::from_value(answer).map_err(|cause| strange(cause.to_string()))
    }

    pub fn unsubscribe(&mut self, topics: &[&str]) -> Result<()> {
        self.request(TOPIC_UNSUB, wanted(topics)).map(drop)
    }

    /// The next event; `None` when none came for `patience`.
    pub fn next_event(&mut self, patience: Option<Duration>) -> Result<Option<Message>> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        loop {
            match self.receive(patience)? {
                Some(message) if message.kind == Kind::Event => return Ok(Some(message)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    /// The next message; `None` when none began within `patience`.
    fn receive(&mut self, patience: Option<Duration>) -> Result<Option<Message>> {
        // Only the wait for the first byte is limited: a limit inside a line
        // would lose the part that was read.
        self.stream.get_ref().set_read_timeout(patience)?;
        let waited = loop {
            match self.stream.fill_buf() {
                Err(cause) if cause.kind() == io::ErrorKind::Interrupted => {}
                waited => break waited.map(drop),
            }
        };
        match waited {
            Err(cause) if cause.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            waited => waited?,
        }
        self.stream.get_ref().set_read_timeout(None)?;
        let message = codec::read_message(&mut self.stream)?.ok_or(ClientError::Closed)?;
        match message.error() {
            Some(farewell) if message.kind == Kind::Response && message.id.is_empty() => {
                Err(ClientError::Refused(farewell.error))
            }
            _ => Ok(Some(message)),
        }
    }

    /// A server that closes says why first, and the client may notice the
    /// closing while it writes: what it said is still there to be read.
    fn reason_of_the_end(&mut self, error: ClientError) -> ClientError {
        if !matches!(error, ClientError::Connection(_)) {
            return error;
        }
        loop {
            match self.receive(Some(HELLO_PATIENCE)) {
                Ok(Some(_)) => {}
                Err(refused @ ClientError::Refused(_)) => return refused,
                Ok(None) | Err(_) => return error,
            }
        }
    }
}

fn wanted(topics: &[&str]) -> Value {
    let topics: Vec<String> = topics.iter().map(|topic| (*topic).to_owned()).collect();
    serde_json::to_value(Topics { topics }).unwrap_or(Value::Null)
}

fn strange(reason: impl Into<String>) -> ClientError {
    ClientError::Protocol(
        AgentError::new(
            errors::INVALID_MESSAGE,
            "the server does not speak this protocol",
        )
        .detail("reason", reason.into()),
    )
}
