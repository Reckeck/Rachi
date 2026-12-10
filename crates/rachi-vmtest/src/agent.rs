//! The host's client of the guest agent (see [`crate::protocol`]).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::{Result, VmError};
use crate::protocol::{Bytes, Op, Outcome, PROTOCOL_VERSION, Reply, Request, Response};
use crate::transport::{LineStream, connect_unix};

const DEFAULT_EXEC_TIMEOUT: Duration = Duration::from_secs(60);
const PING_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(1);
/// Read timeout once connected; must outlast any `exec` timeout in use.
const SESSION_READ_TIMEOUT: Duration = Duration::from_secs(600);
const ERROR_TAIL_BYTES: usize = 1000;

#[derive(Clone, Debug)]
pub struct ExecRequest {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Vec<u8>,
    pub timeout: Duration,
}

impl ExecRequest {
    pub fn new(argv: &[&str]) -> Self {
        Self {
            argv: argv.iter().map(|part| part.to_string()).collect(),
            env: Vec::new(),
            stdin: Vec::new(),
            timeout: DEFAULT_EXEC_TIMEOUT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutput {
    /// The command line, kept for error messages.
    pub command: String,
    /// `None` when a signal ended the program.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }

    /// Passes a successful run through; anything else becomes `VmError::Agent`.
    pub fn check(self) -> Result<Self> {
        if self.success() {
            return Ok(self);
        }
        let stderr = self.stderr_text();
        let tail_start = stderr.len().saturating_sub(ERROR_TAIL_BYTES);
        let tail_start = (tail_start..=stderr.len())
            .find(|index| stderr.is_char_boundary(*index))
            .unwrap_or(stderr.len());
        let outcome = if self.timed_out {
            "timed out".to_owned()
        } else {
            match self.exit_code {
                Some(code) => format!("exited with {code}"),
                None => "was killed by a signal".to_owned(),
            }
        };
        Err(VmError::Agent(format!(
            "`{}` {outcome}; stderr: {}",
            self.command,
            &stderr[tail_start..]
        )))
    }
}

pub struct AgentClient<S: Read + Write> {
    lines: LineStream<S>,
    next_id: u64,
}

impl AgentClient<UnixStream> {
    /// Connects to the agent socket and pings until the agent answers.
    pub fn connect(path: &Path, timeout: Duration) -> Result<Self> {
        Self::connect_with(path, timeout, PING_ATTEMPT_TIMEOUT)
    }

    /// Every attempt is a connection of its own. One that was made before
    /// the guest was ready may never be answered: a system restored from
    /// hibernation does not serve the connection its boot kernel saw.
    fn connect_with(path: &Path, timeout: Duration, attempt: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let stream = connect_unix(path, left, "the agent socket")?;
            for result in [
                stream.set_read_timeout(Some(attempt)),
                stream.set_write_timeout(Some(SESSION_READ_TIMEOUT)),
            ] {
                result.map_err(VmError::io("setting agent socket timeouts"))?;
            }
            let control = stream
                .try_clone()
                .map_err(VmError::io("cloning the agent socket"))?;
            let mut client = Self::new(stream);
            match client.request(Op::Ping) {
                Ok(reply) => {
                    Self::check_pong(reply)?;
                    control
                        .set_read_timeout(Some(SESSION_READ_TIMEOUT))
                        .map_err(VmError::io("setting agent read timeout"))?;
                    return Ok(client);
                }
                Err(error) if error.is_io_timeout() => {}
                Err(VmError::Protocol(_)) => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                return Err(VmError::Timeout {
                    what: "the guest agent to answer ping".into(),
                    after: timeout,
                });
            }
        }
    }
}

impl<S: Read + Write> AgentClient<S> {
    pub fn new(stream: S) -> Self {
        Self {
            lines: LineStream::new(stream),
            next_id: 1,
        }
    }

    pub fn ping(&mut self) -> Result<()> {
        let reply = self.request(Op::Ping)?;
        Self::check_pong(reply)
    }

    pub fn exec(&mut self, argv: &[&str]) -> Result<ExecOutput> {
        self.exec_with(ExecRequest::new(argv))
    }

    pub fn exec_with(&mut self, request: ExecRequest) -> Result<ExecOutput> {
        let command = request.argv.join(" ");
        let operation = Op::Exec {
            argv: request.argv,
            env: request.env,
            stdin: Bytes(request.stdin),
            timeout_ms: u64::try_from(request.timeout.as_millis()).unwrap_or(u64::MAX),
        };
        match self.request(operation)? {
            Reply::Exec {
                exit_code,
                timed_out,
                stdout,
                stderr,
            } => Ok(ExecOutput {
                command,
                exit_code,
                timed_out,
                stdout: stdout.0,
                stderr: stderr.0,
            }),
            other => Err(wrong_reply("exec", &other)),
        }
    }

    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        match self.request(Op::ReadFile { path: path.into() })? {
            Reply::File { data } => Ok(data.0),
            other => Err(wrong_reply("read_file", &other)),
        }
    }

    pub fn write_file(&mut self, path: &str, data: &[u8], mode: u32) -> Result<()> {
        let operation = Op::WriteFile {
            path: path.into(),
            data: Bytes(data.to_vec()),
            mode,
        };
        match self.request(operation)? {
            Reply::Done => Ok(()),
            other => Err(wrong_reply("write_file", &other)),
        }
    }

    pub fn poweroff(&mut self) -> Result<()> {
        match self.request(Op::Poweroff)? {
            Reply::Done => Ok(()),
            other => Err(wrong_reply("poweroff", &other)),
        }
    }

    fn check_pong(reply: Reply) -> Result<()> {
        match reply {
            Reply::Pong { protocol } if protocol == PROTOCOL_VERSION => Ok(()),
            Reply::Pong { protocol } => Err(VmError::Protocol(format!(
                "agent speaks protocol {protocol}, harness speaks {PROTOCOL_VERSION}"
            ))),
            other => Err(wrong_reply("ping", &other)),
        }
    }

    /// Sends one request and returns the reply carrying its id.
    fn request(&mut self, op: Op) -> Result<Reply> {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&Request { id, op })
            .map_err(|error| VmError::Protocol(format!("cannot encode request: {error}")))?;
        self.lines
            .write_line(&line)
            .map_err(VmError::io("sending a request to the agent"))?;
        loop {
            let raw = self
                .lines
                .read_line()
                .map_err(VmError::io("reading from the agent"))?
                .ok_or_else(|| VmError::Protocol("the agent closed the connection".into()))?;
            let response: Response = serde_json::from_slice(&raw).map_err(|error| {
                VmError::Protocol(format!(
                    "garbled agent line {:?}: {error}",
                    String::from_utf8_lossy(&raw)
                ))
            })?;
            if response.id < id {
                continue;
            }
            if response.id > id {
                return Err(VmError::Protocol(format!(
                    "response id {} is ahead of request id {id}",
                    response.id
                )));
            }
            return match response.outcome {
                Outcome::Ok { reply } => Ok(reply),
                Outcome::Error { message } => Err(VmError::Agent(message)),
            };
        }
    }
}

fn wrong_reply(operation: &str, reply: &Reply) -> VmError {
    VmError::Protocol(format!("unexpected reply to {operation}: {reply:?}"))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    use std::thread::{self, JoinHandle};

    use super::*;

    fn ok(id: u64, reply: Reply) -> Response {
        Response {
            id,
            outcome: Outcome::Ok { reply },
        }
    }

    fn pong(id: u64) -> Response {
        ok(
            id,
            Reply::Pong {
                protocol: PROTOCOL_VERSION,
            },
        )
    }

    /// Answers each request with what `respond` makes of it, until EOF.
    fn fake_agent<F>(mut respond: F) -> (AgentClient<UnixStream>, JoinHandle<()>)
    where
        F: FnMut(Request, &mut UnixStream) + Send + 'static,
    {
        let (client, server) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            let mut writer = server.try_clone().unwrap();
            for line in BufReader::new(server).lines() {
                let request: Request = serde_json::from_str(&line.unwrap()).unwrap();
                respond(request, &mut writer);
            }
        });
        (AgentClient::new(client), handle)
    }

    fn send(writer: &mut UnixStream, response: &Response) {
        writeln!(writer, "{}", serde_json::to_string(response).unwrap()).unwrap();
    }

    fn exec_reply(id: u64, exit_code: Option<i32>, timed_out: bool) -> Response {
        ok(
            id,
            Reply::Exec {
                exit_code,
                timed_out,
                stdout: "out\n".into(),
                stderr: "boom".into(),
            },
        )
    }

    #[test]
    fn ping_succeeds_on_matching_version() {
        let (mut client, server) = fake_agent(|request, writer| {
            assert_eq!(request.op, Op::Ping);
            send(writer, &pong(request.id));
        });
        client.ping().unwrap();
        client.ping().unwrap();
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn ping_rejects_another_protocol_version() {
        let (mut client, _server) = fake_agent(|request, writer| {
            send(writer, &ok(request.id, Reply::Pong { protocol: 99 }));
        });
        assert!(matches!(client.ping(), Err(VmError::Protocol(_))));
    }

    #[test]
    fn exec_maps_output_and_sends_the_request() {
        let (mut client, _server) = fake_agent(|request, writer| {
            assert_eq!(
                request.op,
                Op::Exec {
                    argv: vec!["ls".into(), "-l".into()],
                    env: vec![("A".into(), "b".into())],
                    stdin: "in".into(),
                    timeout_ms: 2500,
                }
            );
            send(writer, &exec_reply(request.id, Some(0), false));
        });
        let mut request = ExecRequest::new(&["ls", "-l"]);
        request.env.push(("A".into(), "b".into()));
        request.stdin = b"in".to_vec();
        request.timeout = Duration::from_millis(2500);
        let output = client.exec_with(request).unwrap();
        assert!(output.success());
        assert_eq!(output.stdout_text(), "out\n");
        assert_eq!(output.stderr_text(), "boom");
        assert_eq!(output.check().unwrap().exit_code, Some(0));
    }

    #[test]
    fn check_reports_command_and_stderr_on_failure() {
        let (mut client, _server) = fake_agent(|request, writer| {
            send(writer, &exec_reply(request.id, Some(3), false));
        });
        let output = client.exec(&["false", "now"]).unwrap();
        assert!(!output.success());
        match output.check() {
            Err(VmError::Agent(message)) => {
                assert!(message.contains("`false now`"), "{message}");
                assert!(message.contains("exited with 3"), "{message}");
                assert!(message.contains("boom"), "{message}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn check_fails_on_timeout_and_signal() {
        let (mut client, _server) = fake_agent(|request, writer| {
            let timed_out = request.id == 1;
            send(writer, &exec_reply(request.id, None, timed_out));
        });
        let timed_out = client.exec(&["sleep"]).unwrap();
        assert!(timed_out.timed_out && !timed_out.success());
        assert!(matches!(timed_out.check(), Err(VmError::Agent(_))));
        let signalled = client.exec(&["sleep"]).unwrap();
        assert!(matches!(signalled.check(), Err(VmError::Agent(_))));
    }

    #[test]
    fn files_round_trip() {
        let mut stored: Vec<u8> = Vec::new();
        let (mut client, _server) = fake_agent(move |request, writer| match request.op {
            Op::WriteFile { path, data, mode } => {
                assert_eq!((path.as_str(), mode), ("note.bin", 0o640));
                stored = data.0;
                send(writer, &ok(request.id, Reply::Done));
            }
            Op::ReadFile { .. } => send(
                writer,
                &ok(
                    request.id,
                    Reply::File {
                        data: stored.clone().into(),
                    },
                ),
            ),
            other => panic!("unexpected {other:?}"),
        });
        client
            .write_file("note.bin", &[0, 159, 255], 0o640)
            .unwrap();
        assert_eq!(client.read_file("note.bin").unwrap(), vec![0, 159, 255]);
    }

    #[test]
    fn poweroff_expects_done() {
        let (mut client, _server) = fake_agent(|request, writer| {
            assert_eq!(request.op, Op::Poweroff);
            send(writer, &ok(request.id, Reply::Done));
        });
        client.poweroff().unwrap();
    }

    #[test]
    fn error_outcome_becomes_an_agent_error() {
        let (mut client, _server) = fake_agent(|request, writer| {
            let outcome = Outcome::Error {
                message: "no such file".into(),
            };
            send(
                writer,
                &Response {
                    id: request.id,
                    outcome,
                },
            );
        });
        match client.read_file("missing") {
            Err(VmError::Agent(message)) => assert_eq!(message, "no such file"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn stale_lower_id_is_skipped_but_higher_id_is_a_violation() {
        let (mut client, _server) = fake_agent(|request, writer| {
            if request.id == 2 {
                send(writer, &pong(1));
                send(writer, &pong(2));
            } else if request.id == 3 {
                send(writer, &pong(9));
            } else {
                send(writer, &pong(request.id));
            }
        });
        client.ping().unwrap();
        client.ping().unwrap();
        assert!(matches!(client.ping(), Err(VmError::Protocol(_))));
    }

    #[test]
    fn wrong_reply_kind_is_a_protocol_error() {
        let (mut client, _server) = fake_agent(|request, writer| {
            send(writer, &ok(request.id, Reply::Done));
        });
        assert!(matches!(client.exec(&["x"]), Err(VmError::Protocol(_))));
        assert!(matches!(client.read_file("x"), Err(VmError::Protocol(_))));
        assert!(matches!(client.ping(), Err(VmError::Protocol(_))));
    }

    #[test]
    fn garbage_line_is_a_protocol_error() {
        let (client, mut server) = UnixStream::pair().unwrap();
        writeln!(server, "not json").unwrap();
        let mut client = AgentClient::new(client);
        assert!(matches!(client.ping(), Err(VmError::Protocol(_))));
    }

    #[test]
    fn connect_tries_new_connections_until_the_agent_answers() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = thread::spawn(move || {
            // Kept open and never answered, as a connection that a
            // restored system does not serve.
            let (deaf, _) = listener.accept().unwrap();
            let (garbled, _) = listener.accept().unwrap();
            writeln!(&garbled, "garbage").unwrap();
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let request: Request = serde_json::from_str(&line.unwrap()).unwrap();
                send(&mut writer, &pong(request.id));
            }
            drop((deaf, garbled));
        });
        let mut client =
            AgentClient::connect_with(&socket, Duration::from_secs(10), Duration::from_millis(100))
                .unwrap();
        client.ping().unwrap();
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn connect_times_out_when_the_agent_stays_silent() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("agent.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let result = AgentClient::connect_with(
            &socket,
            Duration::from_millis(300),
            Duration::from_millis(50),
        );
        assert!(matches!(result, Err(VmError::Timeout { .. })));
    }
}
