//! Handlers for the requests of the protocol.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rachi_vmtest::protocol::{Bytes, Op, Outcome, PROTOCOL_VERSION, Reply};

const POLL_STEP: Duration = Duration::from_millis(10);

type Shared = Arc<Mutex<Vec<u8>>>;

/// Carries one request out. `Poweroff` only answers; the caller powers off
/// once the answer has been written.
pub fn handle(op: Op) -> Outcome {
    let result = match op {
        Op::Ping => Ok(Reply::Pong {
            protocol: PROTOCOL_VERSION,
        }),
        Op::Exec {
            argv,
            env,
            stdin,
            timeout_ms,
        } => exec(&argv, &env, stdin.0, Duration::from_millis(timeout_ms)),
        Op::ReadFile { path } => read_file(&path),
        Op::WriteFile { path, data, mode } => write_file(&path, &data.0, mode),
        Op::Poweroff => Ok(Reply::Done),
    };
    match result {
        Ok(reply) => Outcome::Ok { reply },
        Err(message) => Outcome::Error { message },
    }
}

fn collect(mut source: impl Read + Send + 'static) -> (Shared, JoinHandle<()>) {
    let buffer: Shared = Arc::default();
    let sink = Arc::clone(&buffer);
    let handle = thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(count) = source.read(&mut chunk) {
            if count == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&chunk[..count]);
        }
    });
    (buffer, handle)
}

fn snapshot(buffer: &Shared) -> Bytes {
    Bytes(buffer.lock().unwrap().clone())
}

fn exec(
    argv: &[String],
    env: &[(String, String)],
    stdin: Vec<u8>,
    timeout: Duration,
) -> Result<Reply, String> {
    let (program, arguments) = argv.split_first().ok_or("exec: empty argv")?;
    let mut child = Command::new(program)
        .args(arguments)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start {program}: {error}"))?;

    if let Some(mut pipe) = child.stdin.take() {
        // Detached: a program that never reads must not block us, and the
        // write fails with a broken pipe once the program is gone.
        thread::spawn(move || {
            let _ = pipe.write_all(&stdin);
        });
    }
    let (stdout, stdout_reader) = collect(child.stdout.take().ok_or("no stdout pipe")?);
    let (stderr, stderr_reader) = collect(child.stderr.take().ok_or("no stderr pipe")?);

    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), false),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
            Ok(None) => thread::sleep(POLL_STEP),
            Err(error) => return Err(format!("waiting for {program}: {error}")),
        }
    };
    if !timed_out {
        let _ = stdout_reader.join();
        let _ = stderr_reader.join();
    }
    // On timeout a grandchild may still hold the pipes: take what arrived.
    Ok(Reply::Exec {
        exit_code: status.and_then(|status| status.code()),
        timed_out,
        stdout: snapshot(&stdout),
        stderr: snapshot(&stderr),
    })
}

fn read_file(path: &str) -> Result<Reply, String> {
    fs::read(path)
        .map(|data| Reply::File { data: Bytes(data) })
        .map_err(|error| format!("cannot read {path}: {error}"))
}

fn write_file(path: &str, data: &[u8], mode: u32) -> Result<Reply, String> {
    write_atomically(Path::new(path), data, mode)
        .map(|()| Reply::Done)
        .map_err(|error| format!("cannot write {path}: {error}"))
}

fn write_atomically(target: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".tmp{}", std::process::id()));
    let temporary = parent.join(temporary_name);
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(data)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&temporary, target)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec_op(argv: &[&str], stdin: Vec<u8>, timeout_ms: u64) -> Outcome {
        handle(Op::Exec {
            argv: argv.iter().map(|part| part.to_string()).collect(),
            env: vec![],
            stdin: Bytes(stdin),
            timeout_ms,
        })
    }

    fn exec_reply(outcome: Outcome) -> (Option<i32>, bool, Vec<u8>, Vec<u8>) {
        match outcome {
            Outcome::Ok {
                reply:
                    Reply::Exec {
                        exit_code,
                        timed_out,
                        stdout,
                        stderr,
                    },
            } => (exit_code, timed_out, stdout.0, stderr.0),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn exit_code_and_both_streams() {
        let outcome = exec_op(
            &["sh", "-c", "printf out; printf err >&2; exit 3"],
            vec![],
            5000,
        );
        assert_eq!(
            exec_reply(outcome),
            (Some(3), false, b"out".to_vec(), b"err".to_vec())
        );
    }

    #[test]
    fn stdin_reaches_the_program() {
        let (code, _, stdout, _) = exec_reply(exec_op(&["cat"], b"hello".to_vec(), 5000));
        assert_eq!((code, stdout), (Some(0), b"hello".to_vec()));
    }

    #[test]
    fn env_is_added() {
        let outcome = handle(Op::Exec {
            argv: vec!["sh".into(), "-c".into(), "printf %s \"$RACHI_TEST\"".into()],
            env: vec![("RACHI_TEST".into(), "yes".into())],
            stdin: Bytes::default(),
            timeout_ms: 5000,
        });
        assert_eq!(exec_reply(outcome).2, b"yes".to_vec());
    }

    #[test]
    fn timeout_kills_the_program() {
        let started = Instant::now();
        let (code, timed_out, _, _) = exec_reply(exec_op(&["sleep", "5"], vec![], 200));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(timed_out);
        assert_eq!(code, None);
    }

    #[test]
    fn program_ignoring_big_stdin_does_not_hang() {
        let started = Instant::now();
        let (code, timed_out, _, _) = exec_reply(exec_op(&["true"], vec![7u8; 1 << 20], 5000));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!((code, timed_out), (Some(0), false));
    }

    #[test]
    fn unknown_program_is_an_error_naming_it() {
        match exec_op(&["rachi-no-such-program"], vec![], 1000) {
            Outcome::Error { message } => assert!(message.contains("rachi-no-such-program")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn empty_argv_is_an_error() {
        assert!(matches!(exec_op(&[], vec![], 1000), Outcome::Error { .. }));
    }

    #[test]
    fn large_stdout_is_collected_fully() {
        let (_, _, stdout, _) = exec_reply(exec_op(
            &["head", "-c", "1048576", "/dev/zero"],
            vec![],
            10_000,
        ));
        assert_eq!(stdout.len(), 1 << 20);
    }

    fn write(path: &Path, data: &[u8], mode: u32) -> Outcome {
        handle(Op::WriteFile {
            path: path.to_str().unwrap().into(),
            data: Bytes(data.to_vec()),
            mode,
        })
    }

    #[test]
    fn binary_round_trip_with_nested_parents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/c.bin");
        let data = vec![0, 159, 255, 10, 13];
        assert_eq!(
            write(&path, &data, 0o644),
            Outcome::Ok { reply: Reply::Done }
        );
        let outcome = handle(Op::ReadFile {
            path: path.to_str().unwrap().into(),
        });
        assert_eq!(
            outcome,
            Outcome::Ok {
                reply: Reply::File { data: Bytes(data) }
            }
        );
    }

    #[test]
    fn mode_is_applied_and_existing_file_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        write(&path, b"first, longer", 0o644);
        write(&path, b"second", 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let leftovers = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1);
    }

    #[test]
    fn reading_a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = handle(Op::ReadFile {
            path: dir.path().join("missing").to_str().unwrap().into(),
        });
        assert!(matches!(outcome, Outcome::Error { .. }));
    }
}
