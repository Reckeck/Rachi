//! One message per line, with the limit on the length of a line.
//!
//! The limit is checked while reading, before the line is held in memory: a
//! peer that never sends a line end cannot make the reader grow.
//!
//! The line is the same for every document, so a protocol with messages of
//! its own, as between the package daemon and its backends, uses it too.

use std::fmt;
use std::io::{self, BufRead, Read, Write};

use rachi_agent::AgentError;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::types::{Message, errors};

/// The longest line, without its line end: 1 MiB.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

const LINE_END: u8 = b'\n';

/// Why a message was not read or written.
#[derive(Debug)]
pub enum CodecError {
    /// The stream failed; nothing says the peer broke the protocol.
    Io(io::Error),
    /// The protocol was broken: the error to answer with before closing.
    Protocol(AgentError),
}

impl CodecError {
    /// The protocol error, when the peer is to blame.
    pub fn protocol(&self) -> Option<&AgentError> {
        match self {
            Self::Io(_) => None,
            Self::Protocol(error) => Some(error),
        }
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(cause) => write!(formatter, "the connection failed: {cause}"),
            Self::Protocol(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for CodecError {}

impl From<io::Error> for CodecError {
    fn from(cause: io::Error) -> Self {
        Self::Io(cause)
    }
}

impl From<AgentError> for CodecError {
    fn from(error: AgentError) -> Self {
        Self::Protocol(error)
    }
}

fn too_large() -> AgentError {
    AgentError::new(
        errors::FRAME_TOO_LARGE,
        format!("a line is longer than {MAX_LINE_BYTES} bytes"),
    )
    .detail("limit", MAX_LINE_BYTES)
}

fn invalid(reason: impl fmt::Display) -> AgentError {
    AgentError::new(errors::INVALID_MESSAGE, "a line is not a message")
        .detail("reason", reason.to_string())
}

/// The document as its line, the line end included.
pub fn encode(document: &impl Serialize) -> Result<Vec<u8>, AgentError> {
    let mut line = serde_json::to_vec(document).map_err(invalid)?;
    if line.len() > MAX_LINE_BYTES {
        return Err(too_large());
    }
    line.push(LINE_END);
    Ok(line)
}

/// The message of one line, with or without its line end.
pub fn decode(line: &[u8]) -> Result<Message, AgentError> {
    let line = line.strip_suffix(&[LINE_END]).unwrap_or(line);
    if line.len() > MAX_LINE_BYTES {
        return Err(too_large());
    }
    serde_json::from_slice(line).map_err(invalid)
}

/// Writes one document and flushes: the peer waits for whole lines.
pub fn write_document(
    stream: &mut impl Write,
    document: &impl Serialize,
) -> Result<(), CodecError> {
    stream.write_all(&encode(document)?)?;
    stream.flush()?;
    Ok(())
}

pub fn write_message(stream: &mut impl Write, message: &Message) -> Result<(), CodecError> {
    write_document(stream, message)
}

pub fn read_message(stream: &mut impl BufRead) -> Result<Option<Message>, CodecError> {
    read_document(stream)
}

/// Reads the next document; `None` when the peer closed the stream between
/// two lines. Empty lines are skipped. After a protocol error the stream is
/// in the middle of a line and must be closed.
pub fn read_document<Document: DeserializeOwned>(
    stream: &mut impl BufRead,
) -> Result<Option<Document>, CodecError> {
    // One byte over the limit tells a line of exactly the limit (its line
    // end is the extra byte) from a longer one.
    let allowed = u64::try_from(MAX_LINE_BYTES + 1).unwrap_or(u64::MAX);
    loop {
        let mut line = Vec::new();
        let read = stream
            .by_ref()
            .take(allowed)
            .read_until(LINE_END, &mut line)?;
        if read == 0 {
            return Ok(None);
        }
        if line.last() != Some(&LINE_END) {
            if line.len() > MAX_LINE_BYTES {
                return Err(too_large().into());
            }
            return Err(invalid("the stream ended in the middle of a line").into());
        }
        line.pop();
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        return Ok(Some(serde_json::from_slice(&line).map_err(invalid)?));
    }
}
