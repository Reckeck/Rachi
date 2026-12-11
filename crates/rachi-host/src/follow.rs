//! A command that somebody watches: its lines as they come, and a way to
//! stop it politely.

use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};

use crate::{HostError, Output, Result, Watch, command_line};

/// How often a silent command is asked whether it was cancelled.
const TICK: Duration = Duration::from_millis(50);
/// How long the readers are waited for once the command itself has exited: a
/// background child of the command may keep the pipes open for ever.
const READER_GRACE: Duration = Duration::from_secs(3);

/// The exit status as the rest of the crate reports it: `128 + signal` for a
/// command killed by a signal.
pub(crate) fn status_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(-1)
}

/// Gives the lines of a finished output to a watch: stdout, then stderr.
pub(crate) fn replay(output: &Output, watch: &mut dyn Watch) {
    for stream in [&output.stdout, &output.stderr] {
        let mut lines = Lines::default();
        lines.push(stream, watch);
        lines.finish(watch);
    }
}

/// Cuts a stream into lines; `\n` and `\r` both end one, an empty line is
/// not given, and what is left at the end counts as a line.
#[derive(Default)]
struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    fn push(&mut self, bytes: &[u8], watch: &mut dyn Watch) {
        for &byte in bytes {
            if byte == b'\n' || byte == b'\r' {
                self.flush(watch);
            } else {
                self.pending.push(byte);
            }
        }
    }

    fn finish(&mut self, watch: &mut dyn Watch) {
        self.flush(watch);
    }

    fn flush(&mut self, watch: &mut dyn Watch) {
        if !self.pending.is_empty() {
            watch.line(&String::from_utf8_lossy(&self.pending));
            self.pending.clear();
        }
    }
}

#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

fn read_pipe(
    mut pipe: impl Read + Send + 'static,
    stream: Stream,
    sender: mpsc::Sender<(Stream, Vec<u8>)>,
) {
    thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        while let Ok(count) = pipe.read(&mut buffer) {
            let chunk = buffer.get(..count).unwrap_or_default().to_vec();
            if count == 0 || sender.send((stream, chunk)).is_err() {
                break;
            }
        }
    });
}

pub(crate) fn follow(argv: &[&str], watch: &mut dyn Watch) -> Result<Output> {
    let line = command_line(argv);
    let (program, arguments) = argv
        .split_first()
        .ok_or_else(|| HostError::new("follow", "an empty command"))?;
    let mut child = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|cause| HostError::new(line.clone(), cause))?;
    let (sender, receiver) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        read_pipe(pipe, Stream::Stdout, sender.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        read_pipe(pipe, Stream::Stderr, sender.clone());
    }
    drop(sender);
    supervise(&mut child, &receiver, watch).map_err(|cause| HostError::new(line, cause))
}

fn supervise(
    child: &mut Child,
    receiver: &mpsc::Receiver<(Stream, Vec<u8>)>,
    watch: &mut dyn Watch,
) -> std::io::Result<Output> {
    let mut output = Output::default();
    let mut stdout_lines = Lines::default();
    let mut stderr_lines = Lines::default();
    let mut readers_open = true;
    let mut interrupted = false;
    let mut exit: Option<ExitStatus> = None;
    let mut deadline = None;
    loop {
        if readers_open {
            match receiver.recv_timeout(TICK) {
                Ok((Stream::Stdout, chunk)) => {
                    stdout_lines.push(&chunk, watch);
                    output.stdout.extend(chunk);
                }
                Ok((Stream::Stderr, chunk)) => {
                    stderr_lines.push(&chunk, watch);
                    output.stderr.extend(chunk);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => readers_open = false,
            }
        } else {
            thread::sleep(TICK);
        }
        if !interrupted && exit.is_none() && watch.cancelled() {
            interrupted = true;
            interrupt(child);
        }
        if exit.is_none() {
            exit = child.try_wait()?;
            if exit.is_some() {
                deadline = Some(Instant::now() + READER_GRACE);
            }
        }
        if let Some(limit) = deadline
            && (!readers_open || Instant::now() >= limit)
        {
            break;
        }
    }
    stdout_lines.finish(watch);
    stderr_lines.finish(watch);
    output.status = exit.map_or(-1, status_code);
    Ok(output)
}

/// SIGINT to the whole group, once: the children of a hook and of a build
/// are in it. Never anything harder.
fn interrupt(child: &Child) {
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::INT);
    }
}
