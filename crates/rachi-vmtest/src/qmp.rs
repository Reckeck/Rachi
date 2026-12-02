//! A QMP client: one JSON object per line, asynchronous events skipped.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::error::{Result, VmError};
use crate::transport::{LineStream, connect_unix};

/// How long one QMP read or write may block once connected.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Qmp<S: Read + Write> {
    lines: LineStream<S>,
}

impl Qmp<UnixStream> {
    /// Connects (retrying until the socket accepts) and negotiates.
    pub fn connect(path: &Path, timeout: Duration) -> Result<Self> {
        let stream = connect_unix(path, timeout, "the QMP socket")?;
        for result in [
            stream.set_read_timeout(Some(IO_TIMEOUT)),
            stream.set_write_timeout(Some(IO_TIMEOUT)),
        ] {
            result.map_err(VmError::io("setting QMP socket timeouts"))?;
        }
        Self::handshake(stream)
    }
}

impl<S: Read + Write> Qmp<S> {
    /// Reads the greeting and leaves capabilities negotiation mode.
    pub fn handshake(stream: S) -> Result<Self> {
        let mut qmp = Self {
            lines: LineStream::new(stream),
        };
        let greeting = qmp.read_json()?;
        if greeting.get("QMP").is_none() {
            return Err(VmError::Protocol(format!(
                "no QMP greeting, got {greeting}"
            )));
        }
        qmp.execute("qmp_capabilities", None)?;
        Ok(qmp)
    }

    /// Runs one command and returns its `return` value.
    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> Result<Value> {
        let mut request = json!({ "execute": command });
        if let Some(arguments) = arguments {
            request["arguments"] = arguments;
        }
        self.lines
            .write_line(&request.to_string())
            .map_err(VmError::io(format!("sending QMP command {command}")))?;
        loop {
            let mut message = self.read_json()?;
            if message.get("event").is_some() {
                continue;
            }
            if let Some(value) = message.get_mut("return") {
                return Ok(value.take());
            }
            if let Some(error) = message.get("error") {
                let class = error["class"].as_str().unwrap_or("unknown");
                let description = error["desc"].as_str().unwrap_or("no description");
                return Err(VmError::Qmp(format!("{class}: {description}")));
            }
            return Err(VmError::Protocol(format!(
                "unexpected QMP message {message}"
            )));
        }
    }

    pub fn screendump(&mut self, path: &Path) -> Result<()> {
        let arguments = json!({ "filename": path.to_string_lossy(), "format": "png" });
        self.execute("screendump", Some(arguments)).map(drop)
    }

    /// Presses the keys together, e.g. `["ctrl", "alt", "f2"]`.
    pub fn send_keys(&mut self, qcodes: &[&str]) -> Result<()> {
        let keys: Vec<Value> = qcodes
            .iter()
            .map(|qcode| json!({ "type": "qcode", "data": qcode }))
            .collect();
        self.execute("send-key", Some(json!({ "keys": keys })))
            .map(drop)
    }

    pub fn quit(&mut self) -> Result<()> {
        self.execute("quit", None).map(drop)
    }

    /// The run state from `query-status`, e.g. `running` or `paused`.
    pub fn status(&mut self) -> Result<String> {
        let value = self.execute("query-status", None)?;
        value["status"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| VmError::Protocol(format!("query-status without status: {value}")))
    }

    fn read_json(&mut self) -> Result<Value> {
        let line = self
            .lines
            .read_line()
            .map_err(VmError::io("reading from QMP"))?
            .ok_or_else(|| VmError::Protocol("QMP closed the connection".into()))?;
        serde_json::from_slice(&line).map_err(|error| {
            VmError::Protocol(format!(
                "garbled QMP line {:?}: {error}",
                String::from_utf8_lossy(&line)
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::thread::{self, JoinHandle};

    use super::*;

    const GREETING: &str = r#"{"QMP":{"version":{},"capabilities":[]}}"#;

    /// Runs `script` as the QEMU side, handing it a line reader and writer.
    fn fake_server<F>(script: F) -> (UnixStream, JoinHandle<()>)
    where
        F: FnOnce(&mut BufReader<UnixStream>, &mut UnixStream) + Send + 'static,
    {
        let (client, server) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            let mut writer = server.try_clone().unwrap();
            let mut reader = BufReader::new(server);
            writeln!(writer, "{GREETING}").unwrap();
            let mut capabilities = String::new();
            reader.read_line(&mut capabilities).unwrap();
            assert_eq!(capabilities.trim(), r#"{"execute":"qmp_capabilities"}"#);
            writeln!(writer, r#"{{"return":{{}}}}"#).unwrap();
            script(&mut reader, &mut writer);
        });
        (client, handle)
    }

    fn read_request(reader: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn handshake_negotiates_capabilities() {
        let (client, server) = fake_server(|_, _| {});
        Qmp::handshake(client).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn handshake_rejects_a_non_qmp_greeting() {
        let (client, mut server) = UnixStream::pair().unwrap();
        writeln!(server, r#"{{"hello":1}}"#).unwrap();
        assert!(matches!(Qmp::handshake(client), Err(VmError::Protocol(_))));
    }

    #[test]
    fn execute_skips_events() {
        let (client, server) = fake_server(|reader, writer| {
            read_request(reader);
            writeln!(writer, r#"{{"event":"STOP","timestamp":{{}}}}"#).unwrap();
            writeln!(writer, r#"{{"return":{{"status":"paused"}}}}"#).unwrap();
        });
        let mut qmp = Qmp::handshake(client).unwrap();
        assert_eq!(qmp.status().unwrap(), "paused");
        server.join().unwrap();
    }

    #[test]
    fn error_reply_becomes_a_qmp_error() {
        let (client, server) = fake_server(|reader, writer| {
            read_request(reader);
            writeln!(
                writer,
                r#"{{"error":{{"class":"GenericError","desc":"no such device"}}}}"#
            )
            .unwrap();
        });
        let mut qmp = Qmp::handshake(client).unwrap();
        match qmp.execute("nope", None) {
            Err(VmError::Qmp(message)) => assert_eq!(message, "GenericError: no such device"),
            other => panic!("unexpected {other:?}"),
        }
        server.join().unwrap();
    }

    #[test]
    fn eof_mid_reply_is_a_protocol_error() {
        let (client, server) = fake_server(|reader, _| {
            read_request(reader);
        });
        let mut qmp = Qmp::handshake(client).unwrap();
        assert!(matches!(qmp.quit(), Err(VmError::Protocol(_))));
        server.join().unwrap();
    }

    #[test]
    fn screendump_sends_filename_and_png_format() {
        let (client, server) = fake_server(|reader, writer| {
            let request = read_request(reader);
            assert_eq!(
                request,
                json!({"execute":"screendump","arguments":{"filename":"shots/a.png","format":"png"}})
            );
            writeln!(writer, r#"{{"return":{{}}}}"#).unwrap();
        });
        let mut qmp = Qmp::handshake(client).unwrap();
        qmp.screendump(Path::new("shots/a.png")).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn send_keys_lists_qcodes() {
        let (client, server) = fake_server(|reader, writer| {
            let request = read_request(reader);
            assert_eq!(
                request,
                json!({"execute":"send-key","arguments":{"keys":[
                    {"type":"qcode","data":"ctrl"},{"type":"qcode","data":"ret"}]}})
            );
            writeln!(writer, r#"{{"return":{{}}}}"#).unwrap();
        });
        let mut qmp = Qmp::handshake(client).unwrap();
        qmp.send_keys(&["ctrl", "ret"]).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn quit_sends_no_arguments() {
        let (client, server) = fake_server(|reader, writer| {
            assert_eq!(read_request(reader), json!({"execute":"quit"}));
            writeln!(writer, r#"{{"return":{{}}}}"#).unwrap();
        });
        Qmp::handshake(client).unwrap().quit().unwrap();
        server.join().unwrap();
    }
}
