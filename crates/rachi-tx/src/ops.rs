//! Opening, committing and rolling back a transaction.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rachi_agent::{AgentError, DetailField, ErrorSpec, ExitCode, ids};
use rachi_host::{FileLock, Host};
use rachi_paths::SystemPaths;
use rachi_snap::caps::fs as caps;
use rachi_snap::{
    ConfigId, Descent, Meta, RollbackOutcome, Settled, SnapKind, Snapshot, SnapshotFs, SnapshotId,
    Timestamp,
};
use schemars::JsonSchema;
use serde::Serialize;

use crate::state::{Condition, SCHEMA, TxConfig, TxId, TxState, Who};
use crate::store::TxStore;

/// The key of the transaction id among the pairs kept with a snapshot.
pub const META_TX: &str = "rachi-tx";
/// The key of who opened the transaction.
pub const META_WHO: &str = "who";

/// The error ids of this crate, for the catalogue of the binary that uses it.
pub mod errors {
    use super::{DetailField, ErrorSpec, ExitCode};

    pub const TX_BUSY: ErrorSpec = ErrorSpec {
        id: "tx.busy",
        code: ExitCode::Failure,
        summary: "A transaction is open; commit it or roll it back first",
        details: &[
            DetailField::required("id", "The id of the open transaction"),
            DetailField::required("who", "Who opened it: user, agent or app"),
        ],
    };

    pub const TX_OPEN: ErrorSpec = ErrorSpec {
        id: "tx.open",
        code: ExitCode::Failure,
        summary: "A transaction was left open by a crash or a reboot; nothing changes until it is committed or rolled back",
        details: &[DetailField::required(
            "id",
            "The id of the transaction left open",
        )],
    };

    pub const TX_NONE: ErrorSpec = ErrorSpec {
        id: "tx.none",
        code: ExitCode::Failure,
        summary: "No transaction is open",
        details: &[],
    };

    pub const TX_UNKNOWN: ErrorSpec = ErrorSpec {
        id: "tx.unknown",
        code: ExitCode::InvalidInput,
        summary: "No transaction with this id has a snapshot to roll back to",
        details: &[DetailField::required("id", "The id that was asked")],
    };

    pub const SYSTEM_SNAPSHOT_BOOT: ErrorSpec = ErrorSpec {
        id: "system.snapshot_boot",
        code: ExitCode::SnapshotBoot,
        summary: "The system is booted from a snapshot and refuses changes",
        details: &[],
    };

    pub const SYSTEM_REBOOT_PENDING: ErrorSpec = ErrorSpec {
        id: "system.reboot_pending",
        code: ExitCode::Failure,
        summary: "The root was rolled back; nothing changes until the reboot that completes it",
        details: &[],
    };

    pub const SYSTEM_BUSY: ErrorSpec = ErrorSpec {
        id: "system.busy",
        code: ExitCode::Failure,
        summary: "Another rachi is changing the system; repeat the command when it has finished",
        details: &[],
    };

    pub const ALL: &[ErrorSpec] = &[
        TX_BUSY,
        TX_OPEN,
        TX_NONE,
        TX_UNKNOWN,
        SYSTEM_SNAPSHOT_BOOT,
        SYSTEM_REBOOT_PENDING,
        SYSTEM_BUSY,
    ];
}

pub type Result<T> = std::result::Result<T, AgentError>;

/// What a commit asks before it takes the post snapshots. A refusal is
/// passed on as it is and leaves the transaction open.
pub trait Validate {
    fn validate(&self) -> Result<()>;
}

/// Nothing to check.
pub struct NoChecks;

impl Validate for NoChecks {
    fn validate(&self) -> Result<()> {
        Ok(())
    }
}

/// The moment and a salt for the id of a new transaction.
pub type Clock = fn() -> (Timestamp, u16);

fn system_clock() -> (Timestamp, u16) {
    let now = SystemTime::now();
    let nanoseconds = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    (Timestamp::from(now), (nanoseconds >> 8) as u16)
}

/// One configuration of a committed transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct CommittedConfig {
    pub config: ConfigId,
    pub pre: SnapshotId,
    pub post: SnapshotId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Committed {
    pub id: TxId,
    pub configs: Vec<CommittedConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RolledBack {
    pub id: TxId,
    /// Whether the root already shows the old content or does after a reboot.
    pub outcome: RollbackOutcome,
}

/// A transaction given up because nothing had changed in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Discarded {
    pub id: TxId,
    /// Snapshots of it that could not be deleted. They do no harm: they are
    /// orphans, and a health check names them.
    pub left: Vec<SnapshotId>,
}

/// What `recover` found to complete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Recovered {
    /// What became of an interrupted rollback. `finished` means the root is
    /// the rolled back one after the next reboot.
    pub rollback: Settled,
    /// The transaction whose decided commit was completed.
    pub commit: Option<TxId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TxRecordState {
    Open,
    /// Committed, and its changes are in the root: the root the system
    /// runs, or, while a rollback waits for its reboot, the root the next
    /// start runs.
    Committed,
    /// Its changes are not in the root: rolled back while it was open or
    /// given up before it was fully opened (the snapshots alone do not
    /// tell the two apart), or committed and then taken out by a later
    /// rollback of the root to its own or to an older snapshot.
    RolledBack,
    /// Committed once; whether a later rollback took its changes out of
    /// the root cannot be told, because the record of the rollbacks cannot
    /// be read or does not reach back far enough.
    Unknown,
}

/// One transaction as the snapshots and the state file tell of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct TxRecord {
    pub id: TxId,
    /// `None` when the snapshots do not say.
    pub who: Option<Who>,
    pub state: TxRecordState,
    pub configs: Vec<ConfigId>,
    pub opened_at: Timestamp,
}

/// Transactions of one system: its snapshots, its state file, its flags.
pub struct Transactions<'a, H: Host> {
    fs: &'a dyn SnapshotFs,
    host: RefCell<H>,
    store: TxStore,
    paths: SystemPaths,
    clock: Clock,
}

fn internal(error: rachi_host::HostError) -> AgentError {
    AgentError::internal(error)
}

fn tx_of(snapshot: &Snapshot) -> Option<&str> {
    snapshot.meta.get(META_TX).map(String::as_str)
}

fn post_of<'a>(snapshots: &'a [Snapshot], pre: &SnapshotId) -> Option<&'a SnapshotId> {
    snapshots
        .iter()
        .find(|snapshot| matches!(&snapshot.kind, SnapKind::Post { pre: of } if of == pre))
        .map(|snapshot| &snapshot.id)
}

impl<'a, H: Host> Transactions<'a, H> {
    pub fn new(fs: &'a dyn SnapshotFs, host: H, paths: &SystemPaths) -> Self {
        Self {
            fs,
            host: RefCell::new(host),
            store: TxStore::new(paths),
            paths: paths.clone(),
            clock: system_clock,
        }
    }

    /// Takes the time and the salt of new ids from `clock`.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// What the state file says now. Reads only: no root, no lock.
    pub fn condition(&self) -> Result<Condition> {
        self.store.condition(&mut *self.host.borrow_mut())
    }

    fn flag(&self, path: PathBuf) -> Result<bool> {
        self.host.borrow_mut().exists(&path).map_err(internal)
    }

    fn needs_root() -> AgentError {
        AgentError::new(ids::AUTH_REQUIRED, "changing the system needs root")
            .detail("action", "change the system")
    }

    fn booted_from_a_snapshot() -> AgentError {
        AgentError::new(
            errors::SYSTEM_SNAPSHOT_BOOT,
            "the system is booted from a snapshot",
        )
    }

    /// The way into every operation that changes something: root, then the
    /// lock of the system, kept by the caller until its last write. Two
    /// programs that both saw "no transaction" would otherwise both open one.
    fn enter(&self) -> Result<FileLock> {
        if self.host.borrow().effective_uid() != 0 {
            return Err(Self::needs_root());
        }
        let lock = self
            .host
            .borrow_mut()
            .lock(&self.paths.lock_file())
            .map_err(internal)?;
        lock.ok_or_else(|| {
            AgentError::new(
                errors::SYSTEM_BUSY,
                "another rachi is changing the system: repeat the command when it has finished",
            )
        })
    }

    fn reboot_pending() -> AgentError {
        AgentError::new(
            errors::SYSTEM_REBOOT_PENDING,
            "the root was rolled back: reboot first",
        )
    }

    fn settle(&self) -> Result<Settled> {
        if self.flag(self.paths.snapboot_flag())? {
            return Err(Self::booted_from_a_snapshot());
        }
        if self.flag(self.paths.reboot_flag())? {
            return Err(Self::reboot_pending());
        }
        self.fs.settle()
    }

    /// A rollback that `settle` completed asks for a reboot only while the
    /// root it replaced still runs; the file system says so with the flag.
    /// After a power cut the machine has started the new root already.
    fn refuse_unless_changes_are_allowed(&self) -> Result<()> {
        if self.settle()? == Settled::Finished && self.flag(self.paths.reboot_flag())? {
            return Err(Self::reboot_pending());
        }
        Ok(())
    }

    fn posts(&self, state: &TxState) -> Result<Vec<Option<SnapshotId>>> {
        let mut posts = Vec::new();
        for taking_part in &state.configs {
            let snapshots = self.fs.list(&taking_part.config)?;
            posts.push(post_of(&snapshots, &taking_part.pre).cloned());
        }
        Ok(posts)
    }

    fn meta(state: &TxState) -> Meta {
        Meta::from([
            (META_TX.to_owned(), state.id.to_string()),
            (META_WHO.to_owned(), state.who.to_string()),
        ])
    }

    fn finish_commit(&self, state: &TxState, posts: Vec<Option<SnapshotId>>) -> Result<Committed> {
        let mut configs = Vec::new();
        for (taking_part, post) in state.configs.iter().zip(posts) {
            let post = match post {
                Some(post) => post,
                None => {
                    let kind = SnapKind::Post {
                        pre: taking_part.pre.clone(),
                    };
                    self.fs
                        .create(&taking_part.config, kind, &Self::meta(state))?
                }
            };
            configs.push(CommittedConfig {
                config: taking_part.config.clone(),
                pre: taking_part.pre.clone(),
                post,
            });
        }
        self.store.clear(&mut *self.host.borrow_mut())?;
        Ok(Committed {
            id: state.id.clone(),
            configs,
        })
    }

    fn pay_commit_debt(&self) -> Result<(Condition, Option<TxId>)> {
        let condition = self.condition()?;
        if let Condition::Open(state) | Condition::Stale(state) = &condition {
            let posts = self.posts(state)?;
            if posts.iter().any(Option::is_some) {
                self.finish_commit(state, posts)?;
                return Ok((Condition::None, Some(state.id.clone())));
            }
        }
        Ok((condition, None))
    }

    fn prepare(&self) -> Result<Condition> {
        self.refuse_unless_changes_are_allowed()?;
        Ok(self.pay_commit_debt()?.0)
    }

    /// The transaction whose commit was decided (it has a post snapshot) and
    /// not completed: its state file is still there. Reads only.
    pub fn commit_debt(&self) -> Result<Option<TxId>> {
        let state = match self.condition()? {
            Condition::Open(state) | Condition::Stale(state) => state,
            Condition::None => return Ok(None),
        };
        let decided = self.posts(&state)?.iter().any(Option::is_some);
        Ok(decided.then_some(state.id))
    }

    /// Completes what an interruption left to do and says what that was: an
    /// interrupted rollback is settled, a decided commit is completed. This
    /// is the repair a health check applies; it decides nothing about a
    /// transaction that is merely open.
    pub fn recover(&self) -> Result<Recovered> {
        let _lock = self.enter()?;
        let rollback = self.settle()?;
        let commit = match rollback {
            Settled::Finished => None,
            Settled::Nothing | Settled::Discarded => self.pay_commit_debt()?.1,
        };
        Ok(Recovered { rollback, commit })
    }

    /// Removes the files a rollback left behind that no rollback owns
    /// (`SnapshotFs::litter`) and tells which: as root and under the lock
    /// of the system, so no rollback is under way while it looks and
    /// removes. It completes and decides nothing; a rollback that waits to
    /// be settled keeps everything it left.
    pub fn sweep(&self) -> Result<Vec<PathBuf>> {
        let _lock = self.enter()?;
        if self.flag(self.paths.snapboot_flag())? {
            return Err(Self::booted_from_a_snapshot());
        }
        self.fs.sweep()
    }

    fn left_open(state: &TxState) -> AgentError {
        AgentError::new(
            errors::TX_OPEN,
            format!(
                "transaction {} was left open by a crash or a reboot: commit it or roll it back",
                state.id
            ),
        )
        .detail("id", state.id.as_str())
    }

    fn busy(state: &TxState) -> AgentError {
        AgentError::new(errors::TX_BUSY, format!("transaction {} is open", state.id))
            .detail("id", state.id.as_str())
            .detail("who", state.who.as_str())
    }

    fn none_open() -> AgentError {
        AgentError::new(errors::TX_NONE, "no transaction is open")
    }

    /// What every command that changes the system asks first: root, no
    /// other rachi at work, not booted from a snapshot, no reboot pending,
    /// no transaction left open by another boot. It also completes what an
    /// interrupted rollback or commit left to do. The lock is given back
    /// when this returns: it does not cover what the caller does next.
    pub fn guard_mutation(&self) -> Result<()> {
        let _lock = self.enter()?;
        match self.prepare()? {
            Condition::Stale(state) => Err(Self::left_open(&state)),
            Condition::None | Condition::Open(_) => Ok(()),
        }
    }

    fn require_config(&self, config: &ConfigId) -> Result<()> {
        if self.fs.configs()?.contains(config) {
            return Ok(());
        }
        Err(AgentError::new(
            ids::MODULE_UNSUPPORTED,
            format!("{config} is not snapshotted on this system"),
        )
        .detail("module", self.fs.module())
        .detail("config", config.to_string()))
    }

    /// Opens a transaction: a pre snapshot of the root, of `home` too when
    /// asked, then the state file. The snapshots come first, so the file is
    /// in none of them: a root rolled back has no transaction.
    pub fn begin(&self, who: Who, description: &str, home: bool) -> Result<TxState> {
        let _lock = self.enter()?;
        match self.prepare()? {
            Condition::None => {}
            Condition::Open(state) => return Err(Self::busy(&state)),
            Condition::Stale(state) => return Err(Self::left_open(&state)),
        }
        let mut wanted = vec![ConfigId::root()];
        if home {
            self.require_config(&ConfigId::home())?;
            wanted.push(ConfigId::home());
        }
        let (opened_at, salt) = (self.clock)();
        let boot_id = self.host.borrow_mut().boot_id().map_err(internal)?;
        let mut state = TxState {
            schema: SCHEMA,
            id: TxId::generate(opened_at, salt),
            who,
            description: description.to_owned(),
            opened_at,
            boot_id,
            configs: Vec::new(),
        };
        for config in wanted {
            let pre = self
                .fs
                .create(&config, SnapKind::Pre, &Self::meta(&state))?;
            state.configs.push(TxConfig {
                config,
                pre,
                files: Vec::new(),
            });
        }
        self.store.save(&mut *self.host.borrow_mut(), &state)?;
        Ok(state)
    }

    /// Tells the open transaction that `files` of `config` are about to be
    /// changed, before they are. A configuration joins on its first file:
    /// its pre snapshot is taken here.
    pub fn track(&self, config: &ConfigId, files: &[PathBuf]) -> Result<TxState> {
        let _lock = self.enter()?;
        let mut state = match self.prepare()? {
            Condition::Open(state) => state,
            Condition::Stale(state) => return Err(Self::left_open(&state)),
            Condition::None => return Err(Self::none_open()),
        };
        if state.config(config).is_none() {
            self.require_config(config)?;
            let pre = self.fs.create(config, SnapKind::Pre, &Self::meta(&state))?;
            state.configs.push(TxConfig {
                config: config.clone(),
                pre,
                files: Vec::new(),
            });
        }
        let taking_part = state
            .configs
            .iter_mut()
            .find(|taking_part| &taking_part.config == config)
            .expect("the configuration has just been added");
        for file in files {
            if !taking_part.files.contains(file) {
                taking_part.files.push(file.clone());
            }
        }
        self.store.save(&mut *self.host.borrow_mut(), &state)?;
        Ok(state)
    }

    /// Keeps the changes: the checks, a post snapshot of every configuration
    /// that takes part, then the state file is removed. A commit interrupted
    /// after its first post snapshot is decided: this call, or any other
    /// that changes the system, completes it.
    pub fn commit(&self, checks: &dyn Validate) -> Result<Committed> {
        let _lock = self.enter()?;
        self.refuse_unless_changes_are_allowed()?;
        let state = match self.condition()? {
            Condition::Open(state) | Condition::Stale(state) => state,
            Condition::None => return Err(Self::none_open()),
        };
        let posts = self.posts(&state)?;
        if posts.iter().all(Option::is_none) {
            checks.validate()?;
        }
        self.finish_commit(&state, posts)
    }

    fn restored_by_files(state: &TxState) -> Vec<&TxConfig> {
        state
            .configs
            .iter()
            .filter(|taking_part| taking_part.config != ConfigId::root())
            .filter(|taking_part| !taking_part.files.is_empty())
            .collect()
    }

    fn require_file_restore(&self, state: &TxState) -> Result<()> {
        if Self::restored_by_files(state).is_empty() {
            return Ok(());
        }
        self.fs.caps().require(caps::FILE_RESTORE, self.fs.module())
    }

    fn restore_tracked_files(&self, state: &TxState) -> Result<()> {
        self.require_file_restore(state)?;
        for taking_part in Self::restored_by_files(state) {
            self.fs
                .restore_files(&taking_part.pre, &taking_part.files)?;
        }
        Ok(())
    }

    fn roll_back_open(&self, state: &TxState) -> Result<RolledBack> {
        self.restore_tracked_files(state)?;
        let outcome = match state.config(&ConfigId::root()) {
            Some(root) => self.fs.rollback(&root.pre)?,
            None => RollbackOutcome::Applied,
        };
        self.store.clear(&mut *self.host.borrow_mut())?;
        Ok(RolledBack {
            id: state.id.clone(),
            outcome,
        })
    }

    /// Gives up the open transaction `id` without a rollback: its state file
    /// is removed, then its snapshots. For the program that opened it and
    /// knows that nothing was changed since; what was changed all the same
    /// stays and cannot be taken back any more.
    ///
    /// Only a transaction of this boot: after a crash nobody knows what
    /// was changed. Interrupted after the file is gone it leaves snapshots
    /// nobody needs, as an interrupted `begin` does.
    pub fn discard(&self, id: &TxId) -> Result<Discarded> {
        let _lock = self.enter()?;
        let state = match self.prepare()? {
            Condition::Open(state) if &state.id == id => state,
            Condition::Open(state) => return Err(Self::busy(&state)),
            Condition::Stale(state) => return Err(Self::left_open(&state)),
            Condition::None => return Err(Self::none_open()),
        };
        self.store.clear(&mut *self.host.borrow_mut())?;
        let left = state
            .configs
            .into_iter()
            .map(|taking_part| taking_part.pre)
            .filter(|pre| self.fs.delete(pre).is_err())
            .collect();
        Ok(Discarded { id: state.id, left })
    }

    fn closed_pre(&self, id: &TxId) -> Result<SnapshotId> {
        let snapshots = self.fs.list(&ConfigId::root())?;
        snapshots
            .into_iter()
            .find(|snapshot| snapshot.kind == SnapKind::Pre && tx_of(snapshot) == Some(id.as_str()))
            .map(|snapshot| snapshot.id)
            .ok_or_else(|| {
                AgentError::new(
                    errors::TX_UNKNOWN,
                    format!("no transaction {id} has a snapshot of the root"),
                )
                .detail("id", id.as_str())
            })
    }

    /// What the operations ask before they change anything, asked without
    /// changing anything: no lock is taken, nothing is settled. A commit
    /// that was decided counts as done, as the operation would complete it.
    fn foresee(&self) -> Result<Condition> {
        if self.host.borrow().effective_uid() != 0 {
            return Err(Self::needs_root());
        }
        if self.flag(self.paths.snapboot_flag())? {
            return Err(Self::booted_from_a_snapshot());
        }
        if self.flag(self.paths.reboot_flag())? {
            return Err(Self::reboot_pending());
        }
        if self.commit_debt()?.is_some() {
            return Ok(Condition::None);
        }
        self.condition()
    }

    /// Whether `begin` would open a transaction now, and over which
    /// configurations. Reads only.
    pub fn plan_begin(&self, home: bool) -> Result<Vec<ConfigId>> {
        match self.foresee()? {
            Condition::None => {}
            Condition::Open(state) => return Err(Self::busy(&state)),
            Condition::Stale(state) => return Err(Self::left_open(&state)),
        }
        let mut wanted = vec![ConfigId::root()];
        if home {
            self.require_config(&ConfigId::home())?;
            wanted.push(ConfigId::home());
        }
        Ok(wanted)
    }

    /// The transaction `commit` would keep now; the checks are asked, no
    /// snapshot is taken. Reads only.
    pub fn plan_commit(&self, checks: &dyn Validate) -> Result<TxState> {
        if self.host.borrow().effective_uid() != 0 {
            return Err(Self::needs_root());
        }
        let state = match self.condition()? {
            Condition::Open(state) | Condition::Stale(state) => state,
            Condition::None => return Err(Self::none_open()),
        };
        if self.commit_debt()?.is_none() {
            self.foresee()?;
            checks.validate()?;
        }
        Ok(state)
    }

    /// The transaction `rollback` would take back now. Reads only.
    pub fn plan_rollback(&self, id: Option<&TxId>) -> Result<TxId> {
        match (self.foresee()?, id) {
            (Condition::Open(state) | Condition::Stale(state), None) => {
                self.require_file_restore(&state)?;
                Ok(state.id)
            }
            (Condition::Open(state) | Condition::Stale(state), Some(id)) if &state.id == id => {
                self.require_file_restore(&state)?;
                Ok(state.id)
            }
            (Condition::Open(state), Some(_)) => Err(Self::busy(&state)),
            (Condition::Stale(state), Some(_)) => Err(Self::left_open(&state)),
            (Condition::None, None) => Err(Self::none_open()),
            (Condition::None, Some(id)) => self.closed_pre(id).map(|_| id.clone()),
        }
    }

    /// Takes the changes back. Without an id, or with the id of the open
    /// transaction: the tracked files of the other configurations are
    /// restored, the root is rolled back to its pre snapshot, the state file
    /// is removed. With the id of a closed transaction, allowed only while
    /// none is open: the root is rolled back to that transaction's pre
    /// snapshot.
    pub fn rollback(&self, id: Option<&TxId>) -> Result<RolledBack> {
        let _lock = self.enter()?;
        let condition = self.prepare()?;
        match (condition, id) {
            (Condition::Open(state) | Condition::Stale(state), None) => self.roll_back_open(&state),
            (Condition::Open(state) | Condition::Stale(state), Some(id)) if &state.id == id => {
                self.roll_back_open(&state)
            }
            (Condition::Open(state), Some(_)) => Err(Self::busy(&state)),
            (Condition::Stale(state), Some(_)) => Err(Self::left_open(&state)),
            (Condition::None, None) => Err(Self::none_open()),
            (Condition::None, Some(id)) => {
                let pre = self.closed_pre(id)?;
                let outcome = self.fs.rollback(&pre)?;
                Ok(RolledBack {
                    id: id.clone(),
                    outcome,
                })
            }
        }
    }

    /// Every transaction the snapshots still tell of, oldest first, and the
    /// open one. Reads only: no root, no lock.
    ///
    /// A transaction with a post snapshot was committed; whether it still
    /// is depends on the rollbacks of the root since, and the snapshot
    /// store answers that (`SnapshotFs::descent` of its post snapshot of
    /// the root). Only the root counts: other configurations are restored
    /// file by file and only while the transaction is open.
    pub fn list(&self) -> Result<Vec<TxRecord>> {
        struct Seen {
            who: Option<Who>,
            opened_at: Timestamp,
            configs: Vec<ConfigId>,
            has_post: bool,
            root_post: Option<SnapshotId>,
        }
        let mut seen: BTreeMap<TxId, Seen> = BTreeMap::new();
        for config in self.fs.configs()? {
            for snapshot in self.fs.list(&config)? {
                let Some(id) = tx_of(&snapshot).and_then(|text| text.parse::<TxId>().ok()) else {
                    continue;
                };
                let entry = seen.entry(id).or_insert(Seen {
                    who: None,
                    opened_at: snapshot.created,
                    configs: Vec::new(),
                    has_post: false,
                    root_post: None,
                });
                entry.opened_at = entry.opened_at.min(snapshot.created);
                entry.who = entry
                    .who
                    .or_else(|| snapshot.meta.get(META_WHO)?.parse().ok());
                if matches!(snapshot.kind, SnapKind::Post { .. }) {
                    entry.has_post = true;
                    if config == ConfigId::root() {
                        entry.root_post = Some(snapshot.id.clone());
                    }
                }
                if !entry.configs.contains(&config) {
                    entry.configs.push(config.clone());
                }
            }
        }
        let open = self.store.load(&mut *self.host.borrow_mut())?;
        if let Some(state) = &open {
            let entry = seen.entry(state.id.clone()).or_insert(Seen {
                who: None,
                opened_at: state.opened_at,
                configs: Vec::new(),
                has_post: false,
                root_post: None,
            });
            entry.who = Some(state.who);
            entry.opened_at = state.opened_at;
            for taking_part in &state.configs {
                if !entry.configs.contains(&taking_part.config) {
                    entry.configs.push(taking_part.config.clone());
                }
            }
        }
        let open_id = open.map(|state| state.id);
        let descent = if seen.values().any(|entry| entry.root_post.is_some()) {
            self.fs.descent(&ConfigId::root())?
        } else {
            Descent::default()
        };
        let mut records: Vec<TxRecord> = seen
            .into_iter()
            .map(|(id, entry)| {
                let state = if let Some(post) = &entry.root_post {
                    match descent.of(post) {
                        Some(true) => TxRecordState::Committed,
                        Some(false) => TxRecordState::RolledBack,
                        None => TxRecordState::Unknown,
                    }
                } else if entry.has_post {
                    TxRecordState::Committed
                } else if open_id.as_ref() == Some(&id) {
                    TxRecordState::Open
                } else {
                    TxRecordState::RolledBack
                };
                TxRecord {
                    id,
                    who: entry.who,
                    state,
                    configs: entry.configs,
                    opened_at: entry.opened_at,
                }
            })
            .collect();
        records.sort_by(|first, second| {
            (first.opened_at, &first.id).cmp(&(second.opened_at, &second.id))
        });
        Ok(records)
    }
}
