//! The wire protocol between the harness and the guest agent.
//!
//! One JSON document per line in each direction, over a virtio-serial port.
//! The host asks, the guest answers; the guest never speaks first, so a host
//! that attaches late loses nothing. Bytes that need not be text (file
//! contents, command output) travel base64-encoded.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// Name of the virtio-serial port on both sides.
pub const PORT_NAME: &str = "org.rachios.testagent";

/// The serial port the agent falls back to where there is no virtio-serial:
/// the machine's second one.
pub const SERIAL_PORT: &str = "ttyS1";

/// Bumped on any incompatible change; the harness refuses another version.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Echoed in the response, so a stale answer is never taken for a fresh one.
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Is the agent there, and which protocol does it speak.
    Ping,
    /// Run a program and wait for it.
    Exec {
        argv: Vec<String>,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default)]
        stdin: Bytes,
        /// The program is killed after this long.
        timeout_ms: u64,
    },
    ReadFile {
        path: String,
    },
    /// Replace a file's contents, creating it if needed.
    WriteFile {
        path: String,
        data: Bytes,
        /// Unix permission bits of a newly created file.
        mode: u32,
    },
    /// Flush filesystems and power the machine off. Answered before it happens.
    Poweroff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Ok {
        #[serde(flatten)]
        reply: Reply,
    },
    /// The agent could not carry the request out; a program that ran and
    /// failed is `Ok` with a non-zero exit code, not this.
    Error { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Pong {
        protocol: u32,
    },
    Exec {
        /// `None` when a signal ended the program.
        exit_code: Option<i32>,
        timed_out: bool,
        stdout: Bytes,
        stderr: Bytes,
    },
    File {
        data: Bytes,
    },
    Done,
}

/// Bytes that serialise as a base64 string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    /// The bytes as text, with invalid UTF-8 replaced.
    pub fn to_text(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

impl From<&str> for Bytes {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl Serialize for Bytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        STANDARD
            .decode(encoded)
            .map(Bytes)
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_is_one_flat_object() {
        let request = Request {
            id: 7,
            op: Op::ReadFile {
                path: "notes.txt".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"id":7,"op":"read_file","path":"notes.txt"}"#
        );
    }

    #[test]
    fn exec_defaults_are_optional_on_the_wire() {
        let request: Request =
            serde_json::from_str(r#"{"id":1,"op":"exec","argv":["true"],"timeout_ms":500}"#)
                .unwrap();
        assert_eq!(
            request.op,
            Op::Exec {
                argv: vec!["true".into()],
                env: vec![],
                stdin: Bytes::default(),
                timeout_ms: 500
            }
        );
    }

    #[test]
    fn responses_round_trip() {
        let responses = [
            Response {
                id: 1,
                outcome: Outcome::Ok {
                    reply: Reply::Pong {
                        protocol: PROTOCOL_VERSION,
                    },
                },
            },
            Response {
                id: 2,
                outcome: Outcome::Ok {
                    reply: Reply::Exec {
                        exit_code: Some(3),
                        timed_out: false,
                        stdout: Bytes(vec![0, 159, 255]),
                        stderr: "oops".into(),
                    },
                },
            },
            Response {
                id: 3,
                outcome: Outcome::Ok { reply: Reply::Done },
            },
            Response {
                id: 4,
                outcome: Outcome::Error {
                    message: "no such file".into(),
                },
            },
        ];
        for response in responses {
            let line = serde_json::to_string(&response).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), response);
        }
    }

    #[test]
    fn pong_wire_shape() {
        let response = Response {
            id: 1,
            outcome: Outcome::Ok {
                reply: Reply::Pong { protocol: 1 },
            },
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"id":1,"status":"ok","reply":"pong","protocol":1}"#
        );
    }
}
