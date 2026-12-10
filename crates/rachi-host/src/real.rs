//! The running system itself.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use rustix::fs::{CWD, FlockOperation, RenameFlags};

use crate::{FileLock, Host, HostError, Output, Result, command_line};

/// Where the kernel publishes the id of the current boot.
const BOOT_ID_FILE: &str = "/proc/sys/kernel/random/boot_id";

const LOCK_FILE_MODE: u32 = 0o600;

/// The machine the process runs on. Commands get the `C` locale, so what they
/// print can be parsed whatever language the user has chosen.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealHost;

fn failed(action: &str, path: &Path, cause: impl std::fmt::Display) -> HostError {
    HostError::new(format!("{action}: {}", path.display()), cause)
}

/// A reading call the system refused: for want of rights it is `denied`,
/// so that the caller can tell a normal user from a broken machine.
fn unread(action: &str, path: &Path, cause: io::Error) -> HostError {
    let operation = format!("{action}: {}", path.display());
    if cause.kind() == io::ErrorKind::PermissionDenied {
        HostError::denied(operation, cause)
    } else {
        HostError::new(operation, cause)
    }
}

fn flush_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn temporary_beside(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| failed("write", path, "the path names no file"))?;
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".tmp.{}", std::process::id()));
    Ok(parent_of(path).join(temporary_name))
}

fn write_and_flush(temporary: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(temporary)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(content)?;
    file.sync_all()
}

fn execute(argv: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
    let line = command_line(argv);
    let (program, arguments) = argv
        .split_first()
        .ok_or_else(|| HostError::new("run", "an empty command"))?;
    let mut child = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|cause| HostError::new(line.clone(), cause))?;
    let pipe = child.stdin.take();
    let finished = thread::scope(|scope| {
        if let (Some(mut pipe), Some(input)) = (pipe, stdin) {
            scope.spawn(move || {
                let _ = pipe.write_all(input);
            });
        }
        child.wait_with_output()
    })
    .map_err(|cause| HostError::new(line, cause))?;
    let status = finished
        .status
        .code()
        .or_else(|| finished.status.signal().map(|signal| 128 + signal))
        .unwrap_or(-1);
    Ok(Output {
        status,
        stdout: finished.stdout,
        stderr: finished.stderr,
    })
}

impl Host for RealHost {
    fn run(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
        execute(argv, stdin)
    }

    fn query(&mut self, argv: &[&str]) -> Result<Output> {
        execute(argv, None)
    }

    fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>> {
        match fs::read(path) {
            Ok(content) => Ok(Some(content)),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(cause) => Err(unread("read", path, cause)),
        }
    }

    fn exists(&mut self, path: &Path) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(cause) => Err(unread("stat", path, cause)),
        }
    }

    fn list(&mut self, path: &Path) -> Result<Option<Vec<String>>> {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(unread("list", path, cause)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|cause| failed("list", path, cause))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(Some(names))
    }

    fn lock(&mut self, path: &Path) -> Result<Option<FileLock>> {
        let opened = fs::create_dir_all(parent_of(path)).and_then(|()| {
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(LOCK_FILE_MODE)
                .open(path)
        });
        let file = opened.map_err(|cause| failed("lock", path, cause))?;
        match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(FileLock::holding(file))),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(cause) => Err(failed("lock", path, cause)),
        }
    }

    fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> Result<()> {
        let directory = parent_of(path);
        let temporary = temporary_beside(path)?;
        let written = fs::create_dir_all(directory)
            .and_then(|()| write_and_flush(&temporary, content, mode))
            .and_then(|()| fs::rename(&temporary, path))
            .and_then(|()| flush_directory(directory));
        written.map_err(|cause| {
            let _ = fs::remove_file(&temporary);
            failed("write", path, cause)
        })
    }

    fn create_dir(&mut self, path: &Path) -> Result<()> {
        fs::create_dir_all(path).map_err(|cause| failed("mkdir", path, cause))
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(cause) => Err(failed("remove", path, cause)),
        }
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        fs::rename(from, to)
            .and_then(|()| flush_directory(parent_of(to)))
            .map_err(|cause| failed("rename", from, cause))
    }

    fn exchange(&mut self, first: &Path, second: &Path) -> Result<()> {
        rustix::fs::renameat_with(CWD, first, CWD, second, RenameFlags::EXCHANGE)
            .map_err(|cause| failed("exchange", first, cause))
    }

    fn sync(&mut self, path: &Path) -> Result<()> {
        let opened = File::open(path).map_err(|cause| failed("sync", path, cause))?;
        rustix::fs::syncfs(&opened).map_err(|cause| failed("sync", path, cause))
    }

    fn effective_uid(&self) -> u32 {
        rustix::process::geteuid().as_raw()
    }

    fn boot_id(&mut self) -> Result<String> {
        let path = Path::new(BOOT_ID_FILE);
        let content = fs::read_to_string(path).map_err(|cause| failed("read", path, cause))?;
        let id = content.trim();
        if id.is_empty() {
            return Err(failed("read", path, "the boot id is empty"));
        }
        Ok(id.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn names_in(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn what_a_closed_directory_holds_is_denied_and_not_a_failure() {
        use std::os::unix::fs::PermissionsExt;
        let root = TempDir::new().unwrap();
        let closed = root.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("file"), b"content").unwrap();
        let mut host = RealHost;
        if host.effective_uid() == 0 {
            return;
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let answers = [
            host.read(&closed.join("file")).map(|_| ()),
            host.exists(&closed.join("file")).map(|_| ()),
            host.list(&closed).map(|_| ()),
        ];
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        for answer in answers {
            assert!(answer.unwrap_err().is_denied());
        }
        assert!(
            !host
                .read(&root.path().join("closed/file/below"))
                .unwrap_err()
                .is_denied()
        );
    }

    #[test]
    fn list_gives_the_sorted_names_and_none_without_the_directory() {
        let root = TempDir::new().unwrap();
        let mut host = RealHost;
        assert_eq!(host.list(&root.path().join("absent")).unwrap(), None);
        fs::write(root.path().join("second"), b"").unwrap();
        fs::create_dir(root.path().join("first")).unwrap();
        assert_eq!(
            host.list(root.path()).unwrap(),
            Some(vec!["first".to_owned(), "second".to_owned()])
        );
    }

    #[test]
    fn a_lock_is_exclusive_until_it_is_dropped() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("volatile/lock");
        let mut host = RealHost;
        let held = host.lock(&path).unwrap();
        assert!(held.is_some());
        assert!(host.lock(&path).unwrap().is_none());
        drop(held);
        // Another test of this binary may be starting a command right now:
        // its child holds a copy of the descriptor from fork to exec.
        let taken_again = (0..200).any(|_| {
            let taken = host.lock(&path).unwrap().is_some();
            if !taken {
                thread::sleep(std::time::Duration::from_millis(5));
            }
            taken
        });
        assert!(taken_again);
    }

    #[test]
    fn write_atomic_makes_the_file_with_its_mode_and_leaves_nothing_else() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("state/tx/current.json");
        let mut host = RealHost;
        host.write_atomic(&path, b"first", 0o600).unwrap();
        host.write_atomic(&path, b"second", 0o640).unwrap();
        assert_eq!(host.read(&path).unwrap().as_deref(), Some(&b"second"[..]));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(names_in(path.parent().unwrap()), ["current.json"]);
    }

    #[test]
    fn a_missing_file_reads_as_none_and_is_removed_without_error() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("absent");
        let mut host = RealHost;
        assert_eq!(host.read(&path).unwrap(), None);
        assert!(!host.exists(&path).unwrap());
        host.remove(&path).unwrap();
        host.write_atomic(&path, b"here", 0o644).unwrap();
        assert!(host.exists(&path).unwrap());
        host.remove(&path).unwrap();
        assert!(!host.exists(&path).unwrap());
    }

    #[test]
    fn rename_moves_a_file_over_another() {
        let root = TempDir::new().unwrap();
        let (side, main) = (root.path().join("image.next"), root.path().join("image"));
        let mut host = RealHost;
        host.write_atomic(&main, b"old", 0o644).unwrap();
        host.write_atomic(&side, b"new", 0o644).unwrap();
        host.rename(&side, &main).unwrap();
        assert_eq!(fs::read(&main).unwrap(), b"new");
        assert_eq!(names_in(root.path()), ["image"]);
        assert!(host.rename(&side, &main).is_err());
    }

    #[test]
    fn exchange_swaps_two_directories() {
        let root = TempDir::new().unwrap();
        let (current, next) = (root.path().join("current"), root.path().join("next"));
        let mut host = RealHost;
        host.create_dir(&current.join("etc")).unwrap();
        host.create_dir(&next).unwrap();
        fs::write(current.join("etc/marker"), "old root").unwrap();
        fs::write(next.join("marker"), "new root").unwrap();
        host.exchange(&current, &next).unwrap();
        assert_eq!(fs::read(current.join("marker")).unwrap(), b"new root");
        assert_eq!(fs::read(next.join("etc/marker")).unwrap(), b"old root");
        assert_eq!(names_in(root.path()), ["current", "next"]);
        host.sync(root.path()).unwrap();
    }

    #[test]
    fn exchange_needs_both_names() {
        let root = TempDir::new().unwrap();
        let (present, absent) = (root.path().join("present"), root.path().join("absent"));
        let mut host = RealHost;
        host.create_dir(&present).unwrap();
        let error = host.exchange(&present, &absent).unwrap_err();
        assert!(error.operation().starts_with("exchange: "));
        assert!(present.is_dir());
    }

    #[test]
    fn a_command_gets_its_input_and_returns_its_output_and_status() {
        let mut host = RealHost;
        let echoed = host.run(&["cat"], Some(b"through the pipe")).unwrap();
        assert_eq!(echoed, Output::ok("through the pipe"));
        let refused = host.query(&["sh", "-c", "echo oops >&2; exit 3"]).unwrap();
        assert_eq!(refused.status, 3);
        assert_eq!(refused.stderr, b"oops\n");
        assert!(refused.checked(&["sh"]).is_err());
    }

    #[test]
    fn a_command_runs_in_the_c_locale() {
        let printed = RealHost.query(&["sh", "-c", "printf %s \"$LC_ALL\""]);
        assert_eq!(printed.unwrap().stdout, b"C");
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error() {
        let error = RealHost
            .query(&["rachi-host-test-no-such-program", "--flag"])
            .unwrap_err();
        assert_eq!(error.operation(), "rachi-host-test-no-such-program --flag");
        assert!(RealHost.run(&[], None).is_err());
    }

    #[test]
    fn the_boot_id_is_stable_and_the_uid_is_the_process_one() {
        let mut host = RealHost;
        let first = host.boot_id().unwrap();
        assert!(!first.is_empty());
        assert_eq!(host.boot_id().unwrap(), first);
        let printed = host.query(&["id", "-u"]).unwrap().stdout_text();
        assert_eq!(host.effective_uid().to_string(), printed.trim());
    }
}
