//! The contract of the package backends over the real `pacman`: the backend
//! of the user's daemon, with the helper's core in process behind its port,
//! a local repository and snapshots in memory. It changes the packages of
//! the machine it runs on: `scripts/test-pacman.sh` runs it as root in a
//! container of its own.

use std::cell::Cell;
use std::fs;
use std::sync::atomic::AtomicBool;

use rachi_agent::AgentError;
use rachi_host::RealHost;
use rachi_paths::SystemPaths;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
use rachi_pkg_core::types::{BackendId, PkgRef, Progress};
use rachi_pkgd::helper::core::Core;
use rachi_pkgd::pacman::backend::PacmanBackend;
use rachi_pkgd::pacman::plan;
use rachi_snap::MemSnapshotFs;
use rachi_tx::Who;

#[path = "common/container.rs"]
mod container;
use container::{REPOSITORY, offer, require_container, shell, use_test_repository};

const PRIVATE_DATABASE: &str = "/tmp/rachi-private-database";

/// The port the helper stands behind, with the real parts and no bus.
struct InProcessSteps {
    fs: MemSnapshotFs,
    paths: SystemPaths,
}

impl SystemSteps for InProcessSteps {
    fn plan(&mut self, operation: &SystemOp) -> Result<SystemPlan, AgentError> {
        plan::plan(&mut RealHost, operation)
    }

    fn apply(
        &mut self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        Core::new(&self.fs, RealHost, &self.paths).apply(operation, Who::User, progress, &|| {
            cancel.load(std::sync::atomic::Ordering::SeqCst)
        })
    }
}

/// A repository of two packages, rebuilt for every case.
struct Machine {
    release: Cell<u32>,
}

impl Machine {
    /// Nothing of an earlier case is left: no package of the tests, a
    /// repository with the first versions, the databases fresh. The synced
    /// database is removed: a rebuilt one within the same second looks
    /// unchanged to `pacman -Sy`, which then keeps the old checksums.
    fn start_clean(&self) {
        let left: Vec<String> = shell("pacman -Qq")
            .lines()
            .filter(|name| name.starts_with("rt-"))
            .map(str::to_owned)
            .collect();
        if !left.is_empty() {
            shell(&format!("pacman -Rns --noconfirm {}", left.join(" ")));
        }
        shell(&format!(
            "rm -rf {REPOSITORY} {PRIVATE_DATABASE} /var/cache/pacman/pkg/rt-* /var/lib/pacman/sync/rachi-test.* /var/lib/pacman/db.lck"
        ));
        offer("rt-first", "1.0-1", "");
        offer("rt-second", "1.0-1", "");
        shell("pacman -Sy");
        self.release.set(1);
    }
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

fn reference(name: &str) -> PkgRef {
    PkgRef::new(BackendId::new("pacman").expect("a well formed id"), name)
}

impl Fixture for Machine {
    fn backend(&self) -> Box<dyn PkgBackend> {
        self.start_clean();
        let steps = InProcessSteps {
            fs: MemSnapshotFs::new(),
            paths: SystemPaths::new("/"),
        };
        Box::new(PacmanBackend::new(RealHost, steps, PRIVATE_DATABASE))
    }

    fn offered(&self) -> [PkgRef; 2] {
        [reference("rt-first"), reference("rt-second")]
    }

    fn unknown(&self) -> PkgRef {
        reference("rt-nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        self.release.set(self.release.get() + 1);
        offer(
            leak(&package.name),
            leak(&format!("{}.0-1", self.release.get())),
            "",
        );
        true
    }
}

#[test]
#[ignore = "changes the packages of the machine: scripts/test-pacman.sh"]
fn the_contract_holds_over_a_real_pacman() {
    require_container();
    use_test_repository();
    fs::create_dir_all("/var/lib/pacman").unwrap();
    for (name, case) in contract::CASES {
        let machine = Machine {
            release: Cell::new(1),
        };
        println!("case {name}");
        case(&machine);
    }
}
