//! The core of the helper over the real `pacman`, the real process runner
//! and snapshots in memory. It changes the packages of the machine it runs
//! on: `scripts/test-pacman.sh` runs it as root in a container of its own.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rachi_agent::AgentError;
use rachi_host::RealHost;
use rachi_paths::SystemPaths;
use rachi_pkg_core::engine::{SystemOp, SystemOutcome};
use rachi_pkg_core::types::{Phase, Progress};
use rachi_pkgd::helper::core::Core;
use rachi_snap::MemSnapshotFs;
use rachi_tx::{Condition, Transactions, TxRecordState, Who};

const REPOSITORY: &str = "/srv/rachi-test";
const DATABASE: &str = "rachi-test.db.tar.gz";

fn shell(script: &str) -> String {
    let output = Command::new("bash")
        .args(["-euo", "pipefail", "-c", script])
        .env("LC_ALL", "C")
        .output()
        .expect("bash runs");
    assert!(
        output.status.success(),
        "{script}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A package made by hand: its description, the files it owns, its archive.
struct Recipe {
    name: &'static str,
    version: &'static str,
    needs: &'static str,
    /// Lines of shell that fill the directory of the package.
    files: &'static str,
}

impl Recipe {
    fn offer(&self) {
        let Self {
            name,
            version,
            needs,
            files,
        } = self;
        shell(&format!(
            r#"stage=$(mktemp -d); cd "$stage"; mkdir -p usr/share/{name}
            {files}
            {{
              echo "pkgname = {name}"; echo "pkgbase = {name}"; echo "xdata = pkgtype=pkg"
              echo "pkgver = {version}"; echo "pkgdesc = a package of a test"
              echo "url = https://example.invalid"; echo "builddate = 1700000000"
              echo "packager = Test <test@example.invalid>"; echo "size = 1000"; echo "arch = any"
              for need in {needs}; do echo "depend = $need"; done
            }} > .PKGINFO
            bsdtar -czf .MTREE --format=mtree \
              --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link' .PKGINFO usr
            mkdir -p {REPOSITORY}
            bsdtar --uid 0 --gid 0 -cf - .MTREE .PKGINFO usr | zstd -q -f -o {REPOSITORY}/{name}-{version}-any.pkg.tar.zst
            cd {REPOSITORY}; repo-add -q {DATABASE} {name}-{version}-any.pkg.tar.zst; rm -rf "$stage""#
        ));
    }
}

fn offer(name: &'static str, version: &'static str, needs: &'static str) {
    Recipe {
        name,
        version,
        needs,
        files: "echo content > usr/share/$(ls usr/share)/file",
    }
    .offer();
}

struct World {
    fs: MemSnapshotFs,
    /// The state of `rachi` is kept here; the packages are the machine's.
    paths: SystemPaths,
}

impl World {
    fn new() -> Self {
        assert!(
            Path::new("/run/.containerenv").exists() && rachi_is_root(),
            "this test changes the packages of the machine: run scripts/test-pacman.sh"
        );
        Self {
            fs: MemSnapshotFs::new(),
            paths: SystemPaths::new("/"),
        }
    }

    fn tx(&self) -> Transactions<'_, RealHost> {
        Transactions::new(&self.fs, RealHost, &self.paths)
    }

    fn apply(&self, operation: &SystemOp) -> Result<SystemOutcome, AgentError> {
        self.watched(operation, &mut |_| {}, &|| false)
    }

    fn watched(
        &self,
        operation: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<SystemOutcome, AgentError> {
        Core::new(&self.fs, RealHost, &self.paths).apply(operation, Who::User, progress, stop)
    }

    fn last_state(&self) -> Option<TxRecordState> {
        let records = self.tx().list().unwrap();
        records.last().map(|record| record.state)
    }

    fn count(&self) -> usize {
        self.tx().list().unwrap().len()
    }

    fn is_settled(&self) {
        assert_eq!(self.tx().condition().unwrap(), Condition::None);
    }
}

fn rachi_is_root() -> bool {
    shell("id -u").trim() == "0"
}

fn installed(name: &str) -> Option<String> {
    let listed = shell("pacman -Q");
    listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(known, _)| *known == name)
        .map(|(_, version)| version.to_owned())
}

fn install(names: &[&str]) -> SystemOp {
    SystemOp::Install {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn remove(names: &[&str]) -> SystemOp {
    SystemOp::Remove {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

#[test]
#[ignore = "changes the packages of the machine: scripts/test-pacman.sh"]
fn the_core_over_a_real_pacman() {
    let world = World::new();
    fs::write(
        "/etc/pacman.conf",
        format!(
            "[options]\nArchitecture = auto\nCheckSpace\nSigLevel = Never\nLocalFileSigLevel = Never\n\
             [rachi-test]\nServer = file://{REPOSITORY}\n"
        ),
    )
    .unwrap();
    offer("rt-lib", "1.0-1", "");
    offer("rt-tool", "1.0-1", "rt-lib");
    offer("rt-last", "1.0-1", "");
    Recipe {
        name: "rt-many",
        version: "1.0-1",
        needs: "",
        files: "for count in $(seq 4000); do echo $count > usr/share/rt-many/$count; done",
    }
    .offer();
    Recipe {
        name: "rt-thief",
        version: "1.0-1",
        needs: "",
        files: "mkdir -p usr/share/rt-lib; echo mine > usr/share/rt-lib/file",
    }
    .offer();
    shell("pacman -Sy");

    installs_and_is_idempotent(&world);
    refuses_before_a_transaction(&world);
    a_conflict_leaves_no_trace(&world);
    a_cancelled_installation_is_rolled_back(&world);
    a_locked_database_is_busy(&world);
    updates(&world);
    removes(&world);
}

fn installs_and_is_idempotent(world: &World) {
    let mut steps = Vec::new();
    let outcome = world
        .watched(
            &install(&["rt-tool"]),
            &mut |step| steps.push(step),
            &|| false,
        )
        .unwrap();
    println!("installed: {outcome:?}");
    assert!(outcome.changed);
    assert_eq!(installed("rt-lib").unwrap(), "1.0-1");
    assert_eq!(world.last_state(), Some(TxRecordState::Committed));
    let named: Vec<&str> = steps
        .iter()
        .filter(|step| step.phase == Phase::Install)
        .filter_map(|step| step.package.as_deref())
        .collect();
    assert_eq!(named, ["rt-lib", "rt-tool"]);

    assert_eq!(
        world.apply(&install(&["rt-tool"])).unwrap(),
        SystemOutcome::default()
    );
    assert_eq!(world.count(), 1);

    let marked = world.apply(&install(&["rt-lib"])).unwrap();
    assert_eq!(marked.what.unwrap(), "rt-lib was marked as asked for");
    assert!(shell("pacman -Qqe").lines().any(|name| name == "rt-lib"));
    assert_eq!(
        world.apply(&install(&["rt-lib"])).unwrap(),
        SystemOutcome::default()
    );
    world.is_settled();
}

fn refuses_before_a_transaction(world: &World) {
    let count = world.count();
    let unknown = world.apply(&install(&["rt-nothing"])).unwrap_err();
    assert_eq!(unknown.id(), "pkg.not_found", "{unknown:?}");
    let needed = world.apply(&remove(&["rt-lib"])).unwrap_err();
    println!("needed by another: {}", needed.message());
    assert_eq!(needed.id(), "pkg.failed");
    assert_eq!(world.count(), count);
}

fn a_conflict_leaves_no_trace(world: &World) {
    let count = world.count();
    let error = world.apply(&install(&["rt-thief"])).unwrap_err();
    println!("conflict: {}", error.message());
    assert_eq!(error.details()["changed"], false);
    assert_eq!(world.count(), count);
    world.is_settled();
}

fn a_cancelled_installation_is_rolled_back(world: &World) {
    let begun = Cell::new(false);
    let error = world
        .watched(
            &install(&["rt-many", "rt-last"]),
            &mut |step| {
                if step.phase == Phase::Install && step.package.is_some() {
                    begun.set(true);
                }
            },
            &|| begun.get(),
        )
        .unwrap_err();
    println!("cancelled: {:?}", error.details());
    assert_eq!(error.details()["rolled_back"], true);
    assert_eq!(world.last_state(), Some(TxRecordState::RolledBack));
    assert!(!PathBuf::from("/var/lib/pacman/db.lck").exists());
    let both = installed("rt-many").is_some() && installed("rt-last").is_some();
    assert!(
        !both,
        "the snapshots are in memory: what was installed stays, and it is not everything"
    );
    shell(
        "pacman -Rs --noconfirm rt-many rt-last 2>/dev/null || pacman -Rs --noconfirm rt-many || pacman -Rs --noconfirm rt-last",
    );
}

fn a_locked_database_is_busy(world: &World) {
    let count = world.count();
    fs::write("/var/lib/pacman/db.lck", "").unwrap();
    let error = world.apply(&install(&["rt-last"])).unwrap_err();
    fs::remove_file("/var/lib/pacman/db.lck").unwrap();
    assert_eq!(error.id(), "pkg.busy", "{error:?}");
    assert_eq!(world.count(), count);
    world.is_settled();
}

fn updates(world: &World) {
    let count = world.count();
    assert_eq!(
        world.apply(&SystemOp::Update).unwrap(),
        SystemOutcome::default()
    );
    assert_eq!(world.count(), count);
    offer("rt-lib", "2.0-1", "");
    let outcome = world.apply(&SystemOp::Update).unwrap();
    assert_eq!(outcome.what.unwrap(), "rt-lib 1.0-1 became 2.0-1");
    assert_eq!(world.last_state(), Some(TxRecordState::Committed));
}

fn removes(world: &World) {
    shell("pacman -D --asdeps rt-lib");
    let outcome = world.apply(&remove(&["rt-tool"])).unwrap();
    println!("removed: {outcome:?}");
    assert_eq!(installed("rt-tool"), None);
    assert_eq!(installed("rt-lib"), None, "nothing else needs it");
    assert_eq!(world.last_state(), Some(TxRecordState::Committed));
    world.is_settled();
}
