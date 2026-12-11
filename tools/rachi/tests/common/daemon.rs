//! The package daemon's own service on a socket, with backends in memory.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use rachi_agent::testing::assert_json_ok;
use rachi_agent::{AgentError, ExitCode, ids};
use rachi_caps::CapSet;
use rachi_host::RealHost;
use rachi_ipc::server::{Options, Server, Stopper};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::engine::Engine;
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::service::{Daemon, Sources};
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};
use serde_json::Value;

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

/// The backend in memory; its changes are refused, as those of the system
/// are, while a person would have to confirm them.
#[derive(Clone)]
struct Guarded {
    inner: MemBackend,
    needs_confirmation: Arc<AtomicBool>,
}

impl Guarded {
    fn confirmed(&self) -> Result<()> {
        if self.needs_confirmation.load(Ordering::SeqCst) {
            return Err(AgentError::new(ids::AUTH_REQUIRED, "nobody could be asked")
                .detail("reason", "no_agent"));
        }
        Ok(())
    }
}

impl PkgBackend for Guarded {
    fn id(&self) -> BackendId {
        self.inner.id()
    }

    fn caps(&self) -> CapSet {
        self.inner.caps()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.inner.search(query)
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.inner.info(package)
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.confirmed()?;
        self.inner.install(packages, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.confirmed()?;
        self.inner.remove(packages, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.confirmed()?;
        self.inner.update(job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.inner.list_installed()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.inner.list_updates()
    }
}

struct MemSources {
    home: PathBuf,
    pacman: Guarded,
    mise: MemBackend,
}

impl Sources for MemSources {
    fn enabled(&self) -> Result<Vec<BackendId>> {
        Ok(vec![id("pacman"), id("mise")])
    }

    fn is_installed(&self, backend: &BackendId) -> Result<bool> {
        Ok(["mise", "flatpak"].contains(&backend.as_str()))
    }

    fn engine(&self, _: &[BackendId]) -> Result<Engine<RealHost>> {
        let mut engine = Engine::new(
            RealHost,
            self.home.join("packages.toml"),
            self.home.join("packages.applied.toml"),
        );
        engine.enable_shared(self.pacman.clone())?;
        engine.enable_shared(self.mise.clone())?;
        Ok(engine)
    }
}

pub struct World {
    pub directory: tempfile::TempDir,
    pub pacman: MemBackend,
    pub daemon: Daemon,
    needs_confirmation: Arc<AtomicBool>,
    stopper: Stopper,
    server: Mutex<Option<thread::JoinHandle<()>>>,
}

impl World {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let pacman = MemBackend::new(id("pacman"));
        pacman.offer("editor", "1.0");
        pacman.offer("viewer", "2.0");
        let mise = MemBackend::new(id("mise"));
        mise.offer("node", "22");
        let needs_confirmation = Arc::new(AtomicBool::new(false));
        let daemon = Daemon::new(
            MemSources {
                home: directory.path().to_owned(),
                pacman: Guarded {
                    inner: pacman.clone(),
                    needs_confirmation: Arc::clone(&needs_confirmation),
                },
                mise,
            },
            Arc::new(AtomicBool::new(false)),
        );
        let sockets = directory.path().join("rachi");
        std::fs::create_dir(&sockets).unwrap();
        std::fs::set_permissions(&sockets, std::fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::bind(
            &sockets.join("pkgd.sock"),
            Arc::new(daemon.clone()),
            Options::default(),
        )
        .unwrap();
        daemon.publish_through(server.publisher());
        Self {
            directory,
            pacman,
            daemon,
            needs_confirmation,
            stopper: server.stopper(),
            server: Mutex::new(Some(thread::spawn(move || server.run()))),
        }
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rachi"));
        command
            .arg("pkg")
            .args(arguments)
            .env("XDG_RUNTIME_DIR", self.directory.path())
            .env("HOME", self.directory.path())
            .stdin(Stdio::null());
        command
    }

    pub fn rachi(&self, arguments: &[&str]) -> Output {
        self.command(arguments).arg("--json").output().unwrap()
    }

    pub fn plain(&self, arguments: &[&str]) -> String {
        let output = self.command(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    pub fn change(&self, arguments: &[&str]) -> Value {
        assert_json_ok(&self.rachi(arguments), ExitCode::Ok)
    }

    /// From now on a change needs a person, and there is none.
    pub fn need_confirmation(&self) {
        self.needs_confirmation.store(true, Ordering::SeqCst);
    }

    pub fn write_manifest(&self, text: &str) {
        std::fs::write(self.directory.path().join("packages.toml"), text).unwrap();
    }

    pub fn manifest(&self) -> String {
        std::fs::read_to_string(self.directory.path().join("packages.toml")).unwrap_or_default()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.daemon.stop();
        self.stopper.stop();
        if let Some(server) = self.server.lock().unwrap().take() {
            let _ = server.join();
        }
    }
}
