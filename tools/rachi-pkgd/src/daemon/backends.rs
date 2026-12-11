//! Which backends are on, and the engine over them.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use rachi_caps::CapSet;
use rachi_host::RealHost;
use rachi_module::enabled::Enabled;
use rachi_module::registry::Registry;
use rachi_paths::{SystemPaths, UserPaths};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::engine::Engine;
use rachi_pkg_core::process::{Patience, ProcessBackend, Started, Starter};
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};

use super::helper::{Bus, HelperSteps};
use crate::pacman::backend::PacmanBackend;
use crate::pacman::query;

const MODULE_PREFIX: &str = "pkg.";
const PROGRAM_PREFIX: &str = "rachi-pkg-backend-";
/// How long a backend process has to end by itself once its input is closed.
const FAREWELL: Duration = Duration::from_secs(2);

/// Where the daemon gets its backends from.
pub trait Sources: Send + Sync + 'static {
    /// The backends that are on now. Asked at every request: a module may
    /// have been enabled since the last one.
    fn enabled(&self) -> Result<Vec<BackendId>>;

    fn engine(&self, enabled: &[BackendId]) -> Result<Engine<RealHost>>;
}

/// The backends of the running system: `pacman` always, and a process for
/// every enabled module of the kind `pkg`.
pub struct SystemSources {
    system: SystemPaths,
    user: UserPaths,
    programs: PathBuf,
    steps: HelperSteps,
}

impl SystemSources {
    /// `programs` is the directory with the `rachi-pkg-backend-*` programs.
    pub fn new(
        system: SystemPaths,
        user: UserPaths,
        programs: impl Into<PathBuf>,
        bus: Bus,
        may_ask: Arc<AtomicBool>,
    ) -> Self {
        Self {
            system,
            user,
            programs: programs.into(),
            steps: HelperSteps::new(bus, may_ask),
        }
    }

    fn pacman(&self) -> Box<PacmanBackend<RealHost, HelperSteps>> {
        Box::new(PacmanBackend::new(
            RealHost,
            self.steps.clone(),
            self.user.pkg_database_dir(),
        ))
    }

    fn process(&self, id: &BackendId) -> Box<OnDemand> {
        let program = self.programs.join(format!("{PROGRAM_PREFIX}{id}"));
        Box::new(OnDemand::new(id.clone(), program))
    }
}

impl Sources for SystemSources {
    fn enabled(&self) -> Result<Vec<BackendId>> {
        let pacman = BackendId::new(query::BACKEND)?;
        let registry = Registry::read(&mut RealHost, &self.system)?;
        let enabled = Enabled::read(&mut RealHost, &self.system, &self.user)?;
        let mut ids = vec![pacman.clone()];
        for address in enabled.addresses() {
            let Some(id) = address.strip_prefix(MODULE_PREFIX) else {
                continue;
            };
            let sound = registry
                .get(&address)
                .is_some_and(|installed| installed.findings.is_empty());
            let id = BackendId::new(id)?;
            if sound && id != pacman {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    fn engine(&self, enabled: &[BackendId]) -> Result<Engine<RealHost>> {
        let mut engine = Engine::new(
            RealHost,
            self.user.packages_manifest(),
            self.user.packages_applied(),
        );
        for id in enabled {
            if id.as_str() == query::BACKEND {
                engine.enable(self.pacman(), self.pacman())?;
            } else {
                engine.enable(self.process(id), self.process(id))?;
            }
        }
        Ok(engine)
    }
}

/// A backend process that is started by the first call. One that cannot be
/// started answers every call with its error, so the others go on working.
pub struct OnDemand {
    id: BackendId,
    program: PathBuf,
    process: Option<ProcessBackend>,
}

impl OnDemand {
    pub fn new(id: BackendId, program: impl Into<PathBuf>) -> Self {
        Self {
            id,
            program: program.into(),
            process: None,
        }
    }

    fn process(&mut self) -> Result<&mut ProcessBackend> {
        let process = match self.process.take() {
            Some(process) => process,
            None => {
                ProcessBackend::start(self.id.clone(), starter(&self.program), Patience::default())?
            }
        };
        Ok(self.process.insert(process))
    }
}

fn starter(program: &Path) -> Starter {
    let program = program.to_owned();
    Box::new(move || {
        let mut child = Command::new(&program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|cause| {
                io::Error::new(cause.kind(), format!("{}: {cause}", program.display()))
            })?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("the process has no pipes"));
        };
        Ok(Started {
            input: Box::new(input),
            output: Box::new(output),
            end: Box::new(move || end(child)),
        })
    })
}

/// The input is closed already, which asks the process to end.
fn end(mut child: Child) {
    let until = Instant::now() + FAREWELL;
    while Instant::now() < until {
        match child.try_wait() {
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Ok(Some(_)) => return,
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl PkgBackend for OnDemand {
    fn id(&self) -> BackendId {
        self.id.clone()
    }

    /// Empty until the process was started.
    fn caps(&self) -> CapSet {
        self.process
            .as_ref()
            .map(ProcessBackend::caps)
            .unwrap_or_default()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.process()?.search(query)
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.process()?.info(package)
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.process()?.install(packages, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.process()?.remove(packages, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.process()?.update(job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.process()?.list_installed()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.process()?.list_updates()
    }
}
