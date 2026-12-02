//! Line-oriented transport shared by QMP and the guest agent.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Result, VmError};

const RETRY_INTERVAL: Duration = Duration::from_millis(50);
const CHUNK: usize = 4096;

/// A stream that hands out whole lines and keeps what it read past them.
pub struct LineStream<S> {
    stream: S,
    buffer: Vec<u8>,
}

impl<S: Read + Write> LineStream<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
        }
    }

    /// Writes `line` plus a newline and flushes.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.stream.write_all(line.as_bytes())?;
        self.stream.write_all(b"\n")?;
        self.stream.flush()
    }

    /// Next non-empty line without its terminator; `None` at end of stream.
    /// A read timeout surfaces as an error and loses nothing already read.
    pub fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() {
                    continue;
                }
                return Ok(Some(line));
            }
            let mut chunk = [0u8; CHUNK];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Ok(None),
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// Connects to a unix socket, retrying until it exists and accepts.
pub fn connect_unix(path: &Path, timeout: Duration, what: &str) -> Result<UnixStream> {
    let deadline = Instant::now() + timeout;
    loop {
        match UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(_) if Instant::now() < deadline => thread::sleep(RETRY_INTERVAL),
            Err(_) => {
                return Err(VmError::Timeout {
                    what: format!("{what} at {}", path.display()),
                    after: timeout,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_across_reads_and_blank_lines_skipped() {
        let data: &[u8] = b"one\r\n\ntwo\nthr";
        let mut lines = LineStream::new(Duplex(data));
        assert_eq!(lines.read_line().unwrap().unwrap(), b"one");
        assert_eq!(lines.read_line().unwrap().unwrap(), b"two");
        assert_eq!(lines.read_line().unwrap(), None);
    }

    struct Duplex<'data>(&'data [u8]);

    impl Read for Duplex<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Write for Duplex<'_> {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}
