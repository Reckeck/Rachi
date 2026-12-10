//! A system for the tests of the binary, present in debug builds only: the
//! snapshots are kept in memory and in one file under the root, no command
//! of the machine is run, and the uid the checks see can be chosen.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_host::{FileLock, Host, HostError, Output, RealHost};
use rachi_snap::caps::CapSet;
use rachi_snap::{
    Change, ConfigId, Descent, MemSnapshotFs, Meta, MountPoint, RollbackOutcome, Settled, SnapKind,
    Snapshot, SnapshotFs, SnapshotId, Usage,
};

const REPLIES: &str = "sandbox/replies";
const BOOT_ID: &str = "sandbox/boot-id";
const SNAPSHOTS: &str = "sandbox/snapshots.json";

/// Files are the real ones under the root. A reading command is answered
/// with the content of `sandbox/replies/<program>`; a changing command is
/// refused. `sandbox/boot-id`, when present, is the id of the boot.
pub struct SandboxHost {
    root: PathBuf,
    uid: Option<u32>,
    files: RealHost,
}

impl SandboxHost {
    pub fn new(root: &Path, uid: Option<u32>) -> Self {
        Self {
            root: root.to_path_buf(),
            uid,
            files: RealHost,
        }
    }
}

impl Host for SandboxHost {
    fn run(&mut self, argv: &[&str], _stdin: Option<&[u8]>) -> rachi_host::Result<Output> {
        Err(HostError::new(
            argv.join(" "),
            "the sandbox runs no command that changes the machine",
        ))
    }

    fn query(&mut self, argv: &[&str]) -> rachi_host::Result<Output> {
        let program = argv.first().copied().unwrap_or_default();
        let reply = self.root.join(REPLIES).join(program);
        match self.files.read(&reply)? {
            Some(stdout) => Ok(Output::ok(stdout)),
            None => Err(HostError::new(
                argv.join(" "),
                "the sandbox has no reply for this command",
            )),
        }
    }

    fn read(&mut self, path: &Path) -> rachi_host::Result<Option<Vec<u8>>> {
        self.files.read(path)
    }

    fn exists(&mut self, path: &Path) -> rachi_host::Result<bool> {
        self.files.exists(path)
    }

    fn list(&mut self, path: &Path) -> rachi_host::Result<Option<Vec<String>>> {
        self.files.list(path)
    }

    fn lock(&mut self, path: &Path) -> rachi_host::Result<Option<FileLock>> {
        self.files.lock(path)
    }

    fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> rachi_host::Result<()> {
        self.files.write_atomic(path, content, mode)
    }

    fn create_dir(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.files.create_dir(path)
    }

    fn remove(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.files.remove(path)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> rachi_host::Result<()> {
        self.files.rename(from, to)
    }

    fn exchange(&mut self, first: &Path, second: &Path) -> rachi_host::Result<()> {
        self.files.exchange(first, second)
    }

    fn sync(&mut self, path: &Path) -> rachi_host::Result<()> {
        self.files.sync(path)
    }

    fn effective_uid(&self) -> u32 {
        self.uid.unwrap_or_else(|| self.files.effective_uid())
    }

    fn boot_id(&mut self) -> rachi_host::Result<String> {
        match self.files.read(&self.root.join(BOOT_ID))? {
            Some(content) => Ok(String::from_utf8_lossy(&content).trim().to_owned()),
            None => self.files.boot_id(),
        }
    }
}

/// `MemSnapshotFs` that lives in `sandbox/snapshots.json` between two runs:
/// every call reads the file, and a call that changed the store writes it.
pub struct SandboxFs {
    file: PathBuf,
    caps: CapSet,
}

impl SandboxFs {
    pub fn new(root: &Path) -> Self {
        Self {
            file: root.join(SNAPSHOTS),
            caps: MemSnapshotFs::new().caps().clone(),
        }
    }

    fn broken(&self, cause: impl std::fmt::Display) -> AgentError {
        AgentError::internal(format!("{}: {cause}", self.file.display()))
    }

    fn load(&self) -> rachi_snap::Result<MemSnapshotFs> {
        let content = match fs::read(&self.file) {
            Ok(content) => content,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                return Ok(MemSnapshotFs::new());
            }
            Err(cause) => return Err(self.broken(cause)),
        };
        let document = serde_json::from_slice(&content).map_err(|cause| self.broken(cause))?;
        MemSnapshotFs::restore(document)
    }

    fn save(&self, store: &MemSnapshotFs) -> rachi_snap::Result<()> {
        let content =
            serde_json::to_vec_pretty(&store.dump()).map_err(|cause| self.broken(cause))?;
        if let Some(directory) = self.file.parent() {
            fs::create_dir_all(directory).map_err(|cause| self.broken(cause))?;
        }
        fs::write(&self.file, content).map_err(|cause| self.broken(cause))
    }

    fn change<Answer>(
        &self,
        apply: impl FnOnce(&MemSnapshotFs) -> rachi_snap::Result<Answer>,
    ) -> rachi_snap::Result<Answer> {
        let store = self.load()?;
        let answer = apply(&store)?;
        self.save(&store)?;
        Ok(answer)
    }
}

impl SnapshotFs for SandboxFs {
    fn module(&self) -> &'static str {
        "fs.mem"
    }

    fn caps(&self) -> &CapSet {
        &self.caps
    }

    fn configs(&self) -> rachi_snap::Result<Vec<ConfigId>> {
        self.load()?.configs()
    }

    fn create(
        &self,
        config: &ConfigId,
        kind: SnapKind,
        meta: &Meta,
    ) -> rachi_snap::Result<SnapshotId> {
        self.change(|store| store.create(config, kind, meta))
    }

    fn list(&self, config: &ConfigId) -> rachi_snap::Result<Vec<Snapshot>> {
        self.load()?.list(config)
    }

    fn diff(&self, from: &SnapshotId, to: &SnapshotId) -> rachi_snap::Result<Vec<Change>> {
        self.load()?.diff(from, to)
    }

    fn delete(&self, id: &SnapshotId) -> rachi_snap::Result<()> {
        self.change(|store| store.delete(id))
    }

    fn mount_ro(&self, id: &SnapshotId) -> rachi_snap::Result<MountPoint> {
        self.load()?.mount_ro(id)
    }

    fn rollback(&self, id: &SnapshotId) -> rachi_snap::Result<RollbackOutcome> {
        self.change(|store| store.rollback(id))
    }

    fn restore_files(&self, id: &SnapshotId, paths: &[PathBuf]) -> rachi_snap::Result<()> {
        self.change(|store| store.restore_files(id, paths))
    }

    fn usage(&self, config: &ConfigId) -> rachi_snap::Result<Usage> {
        self.load()?.usage(config)
    }

    fn descent(&self, config: &ConfigId) -> rachi_snap::Result<Descent> {
        self.load()?.descent(config)
    }

    fn settle(&self) -> rachi_snap::Result<Settled> {
        let store = self.load()?;
        let settled = store.settle()?;
        if settled != Settled::Nothing {
            self.save(&store)?;
        }
        Ok(settled)
    }

    fn unsettled(&self) -> rachi_snap::Result<bool> {
        self.load()?.unsettled()
    }
}
