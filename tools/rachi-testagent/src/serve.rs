//! The request loop: one JSON line in, one JSON line out.

use std::io::{self, BufRead, Write};

use rachi_vmtest::protocol::{Op, Outcome, Request, Response};

use crate::ops;
use crate::power::Power;

/// Serves requests until `reader` reaches EOF.
pub fn serve(
    reader: impl BufRead,
    mut writer: impl Write,
    power: &mut dyn Power,
) -> io::Result<()> {
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Request>(&line) {
            Ok(Request { id, op }) => {
                let powering_off = op == Op::Poweroff;
                let response = Response {
                    id,
                    outcome: ops::handle(op),
                };
                send(&mut writer, &response)?;
                if powering_off {
                    power.poweroff();
                }
            }
            Err(error) => {
                let response = Response {
                    id: 0,
                    outcome: Outcome::Error {
                        message: format!("invalid request: {error}"),
                    },
                };
                send(&mut writer, &response)?;
            }
        }
    }
    Ok(())
}

fn send(writer: &mut impl Write, response: &Response) -> io::Result<()> {
    let mut line = serde_json::to_vec(response).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use rachi_vmtest::protocol::{PROTOCOL_VERSION, Reply};

    use super::*;

    #[derive(Default)]
    struct NoPower {
        called: bool,
    }

    impl Power for NoPower {
        fn poweroff(&mut self) {
            self.called = true;
        }
    }

    fn run(input: &str) -> Vec<Response> {
        let mut output = Vec::new();
        serve(
            Cursor::new(input.as_bytes()),
            &mut output,
            &mut NoPower::default(),
        )
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn pong(id: u64) -> Response {
        Response {
            id,
            outcome: Outcome::Ok {
                reply: Reply::Pong {
                    protocol: PROTOCOL_VERSION,
                },
            },
        }
    }

    #[test]
    fn ping_is_answered() {
        assert_eq!(run("{\"id\":1,\"op\":\"ping\"}\n"), vec![pong(1)]);
    }

    #[test]
    fn invalid_line_gets_id_zero_error_and_loop_continues() {
        let responses = run("not json\n{\"id\":5,\"op\":\"ping\"}\n");
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].id, 0);
        assert!(matches!(responses[0].outcome, Outcome::Error { .. }));
        assert_eq!(responses[1], pong(5));
    }

    #[test]
    fn blank_lines_are_ignored() {
        let responses = run("\n  \n{\"id\":2,\"op\":\"ping\"}\n\n");
        assert_eq!(responses, vec![pong(2)]);
    }

    #[test]
    fn several_requests_answered_in_order_with_their_ids() {
        let input = "{\"id\":10,\"op\":\"ping\"}\n{\"id\":3,\"op\":\"ping\"}\n{\"id\":99,\"op\":\"ping\"}\n";
        let ids: Vec<u64> = run(input).iter().map(|response| response.id).collect();
        assert_eq!(ids, vec![10, 3, 99]);
    }

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct RecordingPower {
        output: SharedBuffer,
        written_at_call: Option<Vec<u8>>,
    }

    impl Power for RecordingPower {
        fn poweroff(&mut self) {
            self.written_at_call = Some(self.output.0.lock().unwrap().clone());
        }
    }

    #[test]
    fn poweroff_is_answered_before_it_happens() {
        let output = SharedBuffer::default();
        let mut power = RecordingPower {
            output: output.clone(),
            written_at_call: None,
        };
        serve(
            Cursor::new(b"{\"id\":4,\"op\":\"poweroff\"}\n".as_slice()),
            output,
            &mut power,
        )
        .unwrap();
        let seen = String::from_utf8(power.written_at_call.expect("poweroff called")).unwrap();
        let response: Response = serde_json::from_str(seen.trim_end()).unwrap();
        assert!(seen.ends_with('\n'));
        assert_eq!(
            response,
            Response {
                id: 4,
                outcome: Outcome::Ok { reply: Reply::Done }
            }
        );
    }

    #[test]
    fn other_requests_do_not_power_off() {
        let mut power = NoPower::default();
        let mut output = Vec::new();
        serve(
            Cursor::new(b"{\"id\":1,\"op\":\"ping\"}\n".as_slice()),
            &mut output,
            &mut power,
        )
        .unwrap();
        assert!(!power.called);
    }

    #[test]
    fn works_over_a_real_socket() {
        let (agent_side, host_side) = UnixStream::pair().unwrap();
        let reader = BufReader::new(agent_side.try_clone().unwrap());
        let server = thread::spawn(move || serve(reader, agent_side, &mut NoPower::default()));

        let mut host_writer = host_side.try_clone().unwrap();
        let mut host_reader = BufReader::new(host_side.try_clone().unwrap());
        for id in [1u64, 2] {
            writeln!(host_writer, "{{\"id\":{id},\"op\":\"ping\"}}").unwrap();
            let mut line = String::new();
            host_reader.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), pong(id));
        }
        host_side.shutdown(std::net::Shutdown::Both).unwrap();
        drop((host_writer, host_reader, host_side));
        assert!(server.join().unwrap().is_ok());
    }
}
