//! The real process, through `ProcessBackend`: the contract holds, what a
//! process did stays for the next one, and the misbehaviour on order is
//! met the way the daemon is to meet it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::mem::Snapshot;
use rachi_pkg_core::process::{Patience, ProcessBackend, Started, Starter};
use rachi_pkg_core::types::{BackendId, PkgRef, TxCtx};

const BINARY: &str = env!("CARGO_BIN_EXE_rachi-pkg-backend-mem");

const PATIENCE: Patience = Patience {
    handshake: Duration::from_secs(10),
    reading: Duration::from_millis(600),
    silence: Duration::from_millis(600),
    cancel: Duration::from_millis(600),
};

fn id() -> BackendId {
    BackendId::new("mem").unwrap()
}

fn package(name: &str) -> PkgRef {
    PkgRef::new(id(), name)
}

/// The process of `command`, with its streams, ended when the call is over.
fn spawned(command: &mut Command) -> std::io::Result<Started> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let input = child.stdin.take().expect("piped");
    let output = child.stdout.take().expect("piped");
    Ok(Started {
        input: Box::new(input),
        output: Box::new(output),
        end: Box::new(move || {
            let _ = child.kill();
            let _ = child.wait();
        }),
    })
}

/// Starts the real binary; `arguments` is asked for the arguments of the
/// start with that number, counted from 0.
fn starter(state: &Path, arguments: impl Fn(usize) -> Vec<String> + Send + 'static) -> Starter {
    let state = state.to_owned();
    let starts = Arc::new(AtomicUsize::new(0));
    Box::new(move || {
        let number = starts.fetch_add(1, Ordering::SeqCst);
        spawned(
            Command::new(BINARY)
                .arg("--state")
                .arg(&state)
                .args(["--offer", "editor=1.0", "--offer", "viewer=1.0"])
                .args(arguments(number)),
        )
    })
}

fn flags(flags: &[&str]) -> Vec<String> {
    flags.iter().map(|flag| (*flag).to_owned()).collect()
}

fn process(state: &Path, arguments: Vec<String>) -> ProcessBackend {
    let starter = starter(state, move |_| arguments.clone());
    ProcessBackend::start(id(), starter, PATIENCE).unwrap()
}

fn state_file() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("state.json");
    (directory, file)
}

fn quiet(backend: &mut ProcessBackend, names: &[&str]) -> rachi_pkg_core::backend::Result<()> {
    let packages: Vec<PkgRef> = names.iter().map(|name| package(name)).collect();
    backend.install(&packages, &mut Job::new(TxCtx::outside()))
}

struct RealProcess(PathBuf);

impl Fixture for RealProcess {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(process(&self.0, Vec::new()))
    }

    fn offered(&self) -> [PkgRef; 2] {
        ["editor", "viewer"].map(package)
    }

    fn unknown(&self) -> PkgRef {
        package("nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        let mut snapshot: Snapshot =
            serde_json::from_slice(&std::fs::read(&self.0).unwrap()).unwrap();
        snapshot.offers.get_mut(&package.name).unwrap().version = "2.0".to_owned();
        std::fs::write(&self.0, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        true
    }
}

#[test]
fn the_contract_holds_over_the_real_process() {
    let (_directory, state) = state_file();
    let fixture = RealProcess(state);
    for (name, case) in contract::CASES {
        println!("{name}");
        case(&fixture);
    }
}

#[test]
fn what_a_process_did_is_seen_by_the_next_one() {
    let (_directory, state) = state_file();
    quiet(&mut process(&state, Vec::new()), &["editor"]).unwrap();
    let seen = process(&state, Vec::new()).list_installed().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].name, "editor");
}

#[test]
fn killed_in_the_middle_of_an_installation_the_next_call_works() {
    let (_directory, state) = state_file();
    let starter = starter(&state, |number| {
        if number == 0 {
            flags(&["--die-in-install"])
        } else {
            Vec::new()
        }
    });
    let mut backend = ProcessBackend::start(id(), starter, PATIENCE).unwrap();

    let error = quiet(&mut backend, &["editor", "viewer"]).unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    assert_eq!(error.details()["backend"], "mem");
    assert!(!backend.is_running());

    let left: Vec<String> = backend
        .list_installed()
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    assert_eq!(left, ["editor"]);
    quiet(&mut backend, &["viewer"]).unwrap();
    assert_eq!(backend.list_installed().unwrap().len(), 2);
}

#[test]
fn a_process_that_hangs_is_given_up_after_the_patience() {
    let (_directory, state) = state_file();
    let mut backend = process(&state, flags(&["--hang"]));
    let began = Instant::now();
    let error = backend.list_installed().unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(!backend.is_running());
    let error = quiet(&mut backend, &["editor"]).unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
}

#[test]
fn rubbish_on_the_output_is_a_protocol_error() {
    let (_directory, state) = state_file();
    let mut backend = process(&state, flags(&["--rubbish"]));
    let error = backend.list_installed().unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    let reason = error.details()["reason"].as_str().unwrap();
    assert!(reason.contains("protocol"), "{reason}");
}

#[test]
fn the_switches_can_be_given_by_environment() {
    let (_directory, state) = state_file();
    let state_argument = state.clone();
    let starter: Starter = Box::new(move || {
        spawned(
            Command::new(BINARY)
                .arg("--state")
                .arg(&state_argument)
                .env("RACHI_PKG_MEM_RUBBISH", "true"),
        )
    });
    let mut backend = ProcessBackend::start(id(), starter, PATIENCE).unwrap();
    assert_eq!(
        backend.list_installed().unwrap_err().id(),
        "pkg.backend_failed"
    );
}

#[test]
fn an_offer_without_a_version_is_refused_as_invalid_input() {
    let (_directory, state) = state_file();
    let status = Command::new(BINARY)
        .arg("--state")
        .arg(&state)
        .args(["--offer", "editor"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}
