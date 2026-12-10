//! Snapshots of a file tree kept in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_caps::{CapSet, fs as caps};
use serde::{Deserialize, Serialize};

use crate::lineage::{self, History, Step};
use crate::types::{
    Change, ConfigId, Descent, Meta, MountPoint, Result, RollbackOutcome, Settled, SnapKind,
    Snapshot, SnapshotFs, SnapshotId, Timestamp, Usage, check_meta, unknown_config,
    unknown_snapshot,
};

const MODULE: &str = "fs.mem";
const CAPACITY: u64 = 1 << 30;
const FIRST_SNAPSHOT_AT: u64 = 1_767_225_600;

type Tree = BTreeMap<PathBuf, Vec<u8>>;
type Files = Vec<(PathBuf, Vec<u8>)>;

struct Stored {
    snapshot: Snapshot,
    tree: Tree,
}

/// The store as one document: what `dump` writes and `restore` reads.
#[derive(Serialize, Deserialize)]
struct Dump {
    trees: Vec<(ConfigId, Files)>,
    snapshots: Vec<(Snapshot, Files)>,
    created: u64,
    rollback_interrupted: bool,
    /// Every rollback: the configuration, the number of the snapshot it
    /// went back to, the number of the newest snapshot there was then.
    #[serde(default)]
    rollbacks: Vec<(ConfigId, u64, u64)>,
}

#[derive(Default)]
struct State {
    trees: BTreeMap<ConfigId, Tree>,
    snapshots: Vec<Stored>,
    created: u64,
    transcript: Vec<String>,
    fail_on: Option<String>,
    rollback_interrupted: bool,
    rollbacks: Vec<(ConfigId, u64, u64)>,
}

/// Snapshots of file trees in memory: one tree per configuration, written
/// and read by the test, and the snapshots taken of them.
///
/// It differs from the implementation on a disk on purpose, so that a caller
/// cannot pass its tests by knowing one file system: `new` declares neither
/// `snapshot.send` nor `snapshot.file_restore`, and a rollback is `Applied`.
pub struct MemSnapshotFs {
    caps: CapSet,
    state: RefCell<State>,
}

impl Default for MemSnapshotFs {
    fn default() -> Self {
        Self::new()
    }
}

impl MemSnapshotFs {
    /// One configuration, `root`, with an empty tree.
    pub fn new() -> Self {
        Self::with_caps(CapSet::of(&[caps::COMPRESS, caps::BOOT]))
    }

    /// As `new`, declaring `caps` instead: for callers that have a branch
    /// for each answer.
    pub fn with_caps(caps: CapSet) -> Self {
        let mut state = State::default();
        state.trees.insert(ConfigId::root(), Tree::new());
        Self {
            caps,
            state: RefCell::new(state),
        }
    }

    /// Adds a configuration with an empty tree.
    pub fn with_config(self, config: ConfigId) -> Self {
        self.state.borrow_mut().trees.entry(config).or_default();
        self
    }

    /// Writes a file of the live tree.
    ///
    /// # Panics
    /// When there is no such configuration: a test names its own.
    pub fn write(&self, config: &ConfigId, path: impl Into<PathBuf>, content: impl Into<Vec<u8>>) {
        let mut state = self.state.borrow_mut();
        let tree = state
            .trees
            .get_mut(config)
            .expect("the configuration exists");
        tree.insert(path.into(), content.into());
    }

    pub fn read(&self, config: &ConfigId, path: impl AsRef<Path>) -> Option<Vec<u8>> {
        let state = self.state.borrow();
        state.trees.get(config)?.get(path.as_ref()).cloned()
    }

    pub fn remove(&self, config: &ConfigId, path: impl AsRef<Path>) {
        if let Some(tree) = self.state.borrow_mut().trees.get_mut(config) {
            tree.remove(path.as_ref());
        }
    }

    /// The trees, the snapshots and the counter as one JSON document, for a
    /// development tool that keeps the store between two runs. The
    /// transcript and `fail_on` are not part of it.
    pub fn dump(&self) -> serde_json::Value {
        let state = self.state.borrow();
        let pairs = |tree: &Tree| tree.clone().into_iter().collect();
        let dump = Dump {
            trees: state
                .trees
                .iter()
                .map(|(config, tree)| (config.clone(), pairs(tree)))
                .collect(),
            snapshots: state
                .snapshots
                .iter()
                .map(|stored| (stored.snapshot.clone(), pairs(&stored.tree)))
                .collect(),
            created: state.created,
            rollback_interrupted: state.rollback_interrupted,
            rollbacks: state.rollbacks.clone(),
        };
        serde_json::to_value(dump).unwrap_or(serde_json::Value::Null)
    }

    /// The store a `dump` describes, declaring the capabilities of `new`.
    pub fn restore(document: serde_json::Value) -> Result<Self> {
        let dump: Dump = serde_json::from_value(document).map_err(|cause| {
            AgentError::internal(format!("not a dump of snapshots in memory: {cause}"))
        })?;
        let restored = Self::new();
        {
            let mut state = restored.state.borrow_mut();
            state.trees = dump
                .trees
                .into_iter()
                .map(|(config, tree)| (config, tree.into_iter().collect()))
                .collect();
            state.snapshots = dump
                .snapshots
                .into_iter()
                .map(|(snapshot, tree)| Stored {
                    snapshot,
                    tree: tree.into_iter().collect(),
                })
                .collect();
            state.created = dump.created;
            state.rollback_interrupted = dump.rollback_interrupted;
            state.rollbacks = dump.rollbacks;
        }
        Ok(restored)
    }

    /// Leaves the store as after a rollback that lost power before its point
    /// of no return: `unsettled` says so until `settle` discards it.
    pub fn interrupt_rollback(&self) {
        self.state.borrow_mut().rollback_interrupted = true;
    }

    /// The next changing call whose transcript line starts with `prefix`
    /// fails and changes nothing; the calls after it work again.
    pub fn fail_on(&self, prefix: &str) {
        self.state.borrow_mut().fail_on = Some(prefix.to_owned());
    }

    /// The changing calls so far, one line each, in order: `create root pre`,
    /// `create root post of root/1`, `delete root/1`, `rollback root/1`,
    /// `restore_files home/1: 2 files`.
    pub fn transcript(&self) -> Vec<String> {
        self.state.borrow().transcript.clone()
    }
}

impl State {
    fn interrupt(&mut self, line: &str) -> Result<()> {
        if let Some(prefix) = &self.fail_on
            && line.starts_with(prefix.as_str())
        {
            self.fail_on = None;
            return Err(AgentError::internal(format!("{line}: injected failure")));
        }
        Ok(())
    }

    fn tree(&self, config: &ConfigId) -> Result<&Tree> {
        self.trees.get(config).ok_or_else(|| unknown_config(config))
    }

    fn stored(&self, id: &SnapshotId) -> Result<&Stored> {
        self.snapshots
            .iter()
            .find(|stored| &stored.snapshot.id == id)
            .ok_or_else(|| unknown_snapshot(id))
    }

    fn pair_of(&self, snapshot: &Snapshot) -> Option<SnapshotId> {
        match &snapshot.kind {
            SnapKind::Single => None,
            SnapKind::Post { pre } => Some(pre.clone()),
            SnapKind::Pre => self
                .snapshots
                .iter()
                .find(|other| matches!(&other.snapshot.kind, SnapKind::Post { pre } if pre == &snapshot.id))
                .map(|other| other.snapshot.id.clone()),
        }
    }
}

/// The place of a snapshot among all that were ever taken here: its key is
/// the count of snapshots when it was taken.
fn number_of(id: &SnapshotId) -> u64 {
    id.key().parse().unwrap_or(0)
}

fn bytes_of(tree: &Tree) -> u64 {
    tree.values().map(|content| content.len() as u64).sum()
}

fn kind_words(kind: &SnapKind) -> String {
    match kind {
        SnapKind::Single => "single".to_owned(),
        SnapKind::Pre => "pre".to_owned(),
        SnapKind::Post { pre } => format!("post of {pre}"),
    }
}

impl SnapshotFs for MemSnapshotFs {
    fn module(&self) -> &'static str {
        MODULE
    }

    fn caps(&self) -> &CapSet {
        &self.caps
    }

    fn configs(&self) -> Result<Vec<ConfigId>> {
        Ok(self.state.borrow().trees.keys().cloned().collect())
    }

    fn create(&self, config: &ConfigId, kind: SnapKind, meta: &Meta) -> Result<SnapshotId> {
        check_meta(meta)?;
        let mut state = self.state.borrow_mut();
        let tree = state.tree(config)?.clone();
        if let SnapKind::Post { pre } = &kind {
            let is_pre_here =
                pre.config() == config && state.stored(pre)?.snapshot.kind == SnapKind::Pre;
            if !is_pre_here {
                return Err(unknown_snapshot(pre));
            }
        }
        let line = format!("create {config} {}", kind_words(&kind));
        state.interrupt(&line)?;
        state.created += 1;
        let id = SnapshotId::new(config.clone(), state.created.to_string());
        let snapshot = Snapshot {
            id: id.clone(),
            kind,
            pair: None,
            created: Timestamp::from_unix(FIRST_SNAPSHOT_AT + state.created),
            meta: meta.clone(),
            size: Some(bytes_of(&tree)),
        };
        state.snapshots.push(Stored { snapshot, tree });
        state.transcript.push(line);
        Ok(id)
    }

    fn list(&self, config: &ConfigId) -> Result<Vec<Snapshot>> {
        let state = self.state.borrow();
        state.tree(config)?;
        let listed = state
            .snapshots
            .iter()
            .filter(|stored| stored.snapshot.id.config() == config)
            .map(|stored| Snapshot {
                pair: state
                    .pair_of(&stored.snapshot)
                    .filter(|pair| state.stored(pair).is_ok()),
                ..stored.snapshot.clone()
            })
            .collect();
        Ok(listed)
    }

    fn diff(&self, from: &SnapshotId, to: &SnapshotId) -> Result<Vec<Change>> {
        let state = self.state.borrow();
        let (old, new) = (&state.stored(from)?.tree, &state.stored(to)?.tree);
        if from.config() != to.config() {
            return Err(AgentError::invalid_input(format!(
                "{from} and {to} are snapshots of different configurations"
            )));
        }
        let mut changes: Vec<Change> = Vec::new();
        for (path, content) in new {
            match old.get(path) {
                None => changes.push(Change::Created(path.clone())),
                Some(before) if before != content => changes.push(Change::Modified(path.clone())),
                Some(_) => {}
            }
        }
        let deleted = old.keys().filter(|path| !new.contains_key(*path));
        changes.extend(deleted.map(|path| Change::Deleted(path.clone())));
        changes.sort_by(|first, second| first.path().cmp(second.path()));
        Ok(changes)
    }

    fn delete(&self, id: &SnapshotId) -> Result<()> {
        let mut state = self.state.borrow_mut();
        state.stored(id)?;
        let line = format!("delete {id}");
        state.interrupt(&line)?;
        state.snapshots.retain(|stored| &stored.snapshot.id != id);
        state.transcript.push(line);
        Ok(())
    }

    fn mount_ro(&self, id: &SnapshotId) -> Result<MountPoint> {
        self.state.borrow().stored(id)?;
        Ok(MountPoint::new(format!("mem:{id}")))
    }

    fn rollback(&self, id: &SnapshotId) -> Result<RollbackOutcome> {
        let mut state = self.state.borrow_mut();
        let tree = state.stored(id)?.tree.clone();
        let line = format!("rollback {id}");
        state.interrupt(&line)?;
        state.trees.insert(id.config().clone(), tree);
        let newest = state.created;
        state
            .rollbacks
            .push((id.config().clone(), number_of(id), newest));
        state.transcript.push(line);
        Ok(RollbackOutcome::Applied)
    }

    fn restore_files(&self, id: &SnapshotId, paths: &[PathBuf]) -> Result<()> {
        self.caps.require(caps::FILE_RESTORE, MODULE)?;
        let mut state = self.state.borrow_mut();
        let snapshot_tree = state.stored(id)?.tree.clone();
        let line = format!("restore_files {id}: {} files", paths.len());
        state.interrupt(&line)?;
        let live = state.trees.entry(id.config().clone()).or_default();
        for path in paths {
            match snapshot_tree.get(path) {
                Some(content) => live.insert(path.clone(), content.clone()),
                None => live.remove(path),
            };
        }
        state.transcript.push(line);
        Ok(())
    }

    fn usage(&self, config: &ConfigId) -> Result<Usage> {
        let state = self.state.borrow();
        state.tree(config)?;
        let used = state
            .snapshots
            .iter()
            .filter(|stored| stored.snapshot.id.config() == config)
            .map(|stored| bytes_of(&stored.tree))
            .sum();
        Ok(Usage {
            used,
            free: CAPACITY.saturating_sub(used),
            limit: None,
        })
    }

    fn descent(&self, config: &ConfigId) -> Result<Descent> {
        let state = self.state.borrow();
        state.tree(config)?;
        let of_config = |stored: &&Stored| stored.snapshot.id.config() == config;
        let listed: Vec<&SnapshotId> = state
            .snapshots
            .iter()
            .filter(of_config)
            .map(|stored| &stored.snapshot.id)
            .collect();
        let numbers: Vec<u64> = listed.iter().map(|id| number_of(id)).collect();
        let steps = state
            .rollbacks
            .iter()
            .filter(|(rolled_back, _, _)| rolled_back == config)
            .map(|(_, to, after)| Step {
                to: *to,
                after: *after,
            })
            .collect();
        let answers = lineage::descent(&numbers, &History::Whole(steps));
        Ok(Descent::new(
            listed
                .into_iter()
                .map(|id| (id.clone(), answers.get(&number_of(id)).copied().flatten()))
                .collect(),
        ))
    }

    fn settle(&self) -> Result<Settled> {
        let mut state = self.state.borrow_mut();
        if !state.rollback_interrupted {
            return Ok(Settled::Nothing);
        }
        state.interrupt("settle")?;
        state.rollback_interrupted = false;
        state.transcript.push("settle".to_owned());
        Ok(Settled::Discarded)
    }

    fn unsettled(&self) -> Result<bool> {
        Ok(self.state.borrow().rollback_interrupted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restored_dump_is_the_same_store() {
        let fs = MemSnapshotFs::new();
        fs.write(&root(), "/conf/file", "before");
        let pre = fs
            .create(&root(), SnapKind::Pre, &meta(&[("who", "user")]))
            .unwrap();
        fs.write(&root(), "/conf/file", "after");
        fs.interrupt_rollback();

        let restored = MemSnapshotFs::restore(fs.dump()).unwrap();
        assert_eq!(restored.list(&root()).unwrap(), fs.list(&root()).unwrap());
        assert_eq!(restored.read(&root(), "/conf/file").unwrap(), b"after");
        assert!(restored.unsettled().unwrap());
        restored.rollback(&pre).unwrap();
        assert_eq!(restored.read(&root(), "/conf/file").unwrap(), b"before");
        let next = restored
            .create(&root(), SnapKind::Single, &Meta::new())
            .unwrap();
        assert_eq!(next.to_string(), "root/2");
        assert!(MemSnapshotFs::restore(serde_json::json!({"trees": 1})).is_err());
    }

    #[test]
    fn an_interrupted_rollback_is_seen_and_then_discarded_once() {
        let fs = MemSnapshotFs::new();
        assert!(!fs.unsettled().unwrap());
        fs.interrupt_rollback();
        assert!(fs.unsettled().unwrap());
        assert!(fs.transcript().is_empty());
        assert_eq!(fs.settle().unwrap(), Settled::Discarded);
        assert!(!fs.unsettled().unwrap());
        assert_eq!(fs.settle().unwrap(), Settled::Nothing);
        assert_eq!(fs.transcript(), ["settle"]);
    }

    fn root() -> ConfigId {
        ConfigId::root()
    }

    fn meta(pairs: &[(&str, &str)]) -> Meta {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_rollback_brings_the_tree_of_the_snapshot_back() {
        let fs = MemSnapshotFs::new();
        fs.write(&root(), "/conf/kept", "one");
        fs.write(&root(), "/conf/changed", "before");
        fs.write(&root(), "/conf/removed", "gone later");
        let before = fs.create(&root(), SnapKind::Pre, &Meta::new()).unwrap();

        fs.write(&root(), "/conf/changed", "after");
        fs.write(&root(), "/conf/added", "new");
        fs.remove(&root(), "/conf/removed");
        let after = fs
            .create(
                &root(),
                SnapKind::Post {
                    pre: before.clone(),
                },
                &Meta::new(),
            )
            .unwrap();

        assert_eq!(
            fs.diff(&before, &after).unwrap(),
            [
                Change::Created("/conf/added".into()),
                Change::Modified("/conf/changed".into()),
                Change::Deleted("/conf/removed".into()),
            ]
        );
        assert_eq!(fs.rollback(&before).unwrap(), RollbackOutcome::Applied);
        assert_eq!(fs.read(&root(), "/conf/changed").unwrap(), b"before");
        assert_eq!(fs.read(&root(), "/conf/removed").unwrap(), b"gone later");
        assert_eq!(fs.read(&root(), "/conf/added"), None);
        assert_eq!(fs.read(&root(), "/conf/kept").unwrap(), b"one");
        assert_eq!(fs.list(&root()).unwrap().len(), 2);
    }

    #[test]
    fn a_pre_and_its_post_point_at_each_other() {
        let fs = MemSnapshotFs::new();
        let tags = meta(&[("rachi-tx", "t-1"), ("who", "agent")]);
        let single = fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        let pre = fs.create(&root(), SnapKind::Pre, &tags).unwrap();
        let post = fs
            .create(&root(), SnapKind::Post { pre: pre.clone() }, &tags)
            .unwrap();
        let listed = fs.list(&root()).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|snapshot| &snapshot.id)
                .collect::<Vec<_>>(),
            [&single, &pre, &post]
        );
        assert_eq!(listed[0].pair, None);
        assert_eq!(listed[1].pair.as_ref(), Some(&post));
        assert_eq!(listed[2].pair.as_ref(), Some(&pre));
        assert_eq!(listed[2].kind, SnapKind::Post { pre });
        assert_eq!(listed[1].meta, tags);
        assert!(listed[0].created < listed[1].created);
    }

    #[test]
    fn a_post_needs_a_pre_of_the_same_configuration() {
        let fs = MemSnapshotFs::new().with_config(ConfigId::home());
        let single = fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        let home_pre = fs
            .create(&ConfigId::home(), SnapKind::Pre, &Meta::new())
            .unwrap();
        for pre in [single, home_pre] {
            let error = fs
                .create(&root(), SnapKind::Post { pre }, &Meta::new())
                .unwrap_err();
            assert_eq!(error.id(), "snapshot.unknown");
        }
    }

    #[test]
    fn restoring_files_is_refused_without_the_capability() {
        let fs = MemSnapshotFs::new();
        fs.write(&root(), "/conf/file", "before");
        let snapshot = fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        fs.write(&root(), "/conf/file", "after");
        let error = fs
            .restore_files(&snapshot, &["/conf/file".into()])
            .unwrap_err();
        assert_eq!(error.id(), "module.unsupported");
        assert_eq!(error.code().as_u8(), 6);
        assert_eq!(error.details()["cap"], "snapshot.file_restore");
        assert_eq!(fs.read(&root(), "/conf/file").unwrap(), b"after");
        assert_eq!(fs.transcript(), ["create root single"]);
    }

    #[test]
    fn with_the_capability_only_the_named_files_come_back() {
        let fs = MemSnapshotFs::with_caps(CapSet::of(&[caps::FILE_RESTORE]));
        fs.write(&root(), "/conf/mine", "before");
        fs.write(&root(), "/conf/theirs", "before");
        let snapshot = fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        fs.write(&root(), "/conf/mine", "after");
        fs.write(&root(), "/conf/theirs", "after");
        fs.write(&root(), "/conf/new", "made later");
        fs.restore_files(&snapshot, &["/conf/mine".into(), "/conf/new".into()])
            .unwrap();
        assert_eq!(fs.read(&root(), "/conf/mine").unwrap(), b"before");
        assert_eq!(fs.read(&root(), "/conf/theirs").unwrap(), b"after");
        assert_eq!(fs.read(&root(), "/conf/new"), None);
    }

    #[test]
    fn what_is_not_there_is_unknown() {
        let fs = MemSnapshotFs::new();
        let snapshot = fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        fs.delete(&snapshot).unwrap();
        assert!(fs.list(&root()).unwrap().is_empty());
        assert_eq!(fs.delete(&snapshot).unwrap_err().id(), "snapshot.unknown");
        assert_eq!(fs.rollback(&snapshot).unwrap_err().id(), "snapshot.unknown");
        assert_eq!(fs.mount_ro(&snapshot).unwrap_err().id(), "snapshot.unknown");
        let home = ConfigId::home();
        assert_eq!(fs.list(&home).unwrap_err().id(), "snapshot.unknown");
        assert_eq!(fs.usage(&home).unwrap_err().id(), "snapshot.unknown");
        assert_eq!(
            fs.create(&home, SnapKind::Single, &Meta::new())
                .unwrap_err()
                .id(),
            "snapshot.unknown"
        );
        assert_eq!(fs.configs().unwrap(), [root()]);
    }

    #[test]
    fn fail_on_stops_one_changing_call_before_it_acts() {
        let fs = MemSnapshotFs::new();
        fs.fail_on("create root pre");
        let error = fs.create(&root(), SnapKind::Pre, &Meta::new()).unwrap_err();
        assert_eq!(error.id(), "internal.error");
        assert!(fs.list(&root()).unwrap().is_empty());
        let pre = fs.create(&root(), SnapKind::Pre, &Meta::new()).unwrap();
        fs.fail_on("rollback");
        assert!(fs.rollback(&pre).is_err());
        fs.rollback(&pre).unwrap();
        assert_eq!(
            fs.transcript(),
            ["create root pre", format!("rollback {pre}").as_str()]
        );
    }

    #[test]
    fn usage_counts_what_the_snapshots_hold() {
        let fs = MemSnapshotFs::new();
        assert_eq!(fs.usage(&root()).unwrap().used, 0);
        fs.write(&root(), "/conf/file", "12345");
        fs.create(&root(), SnapKind::Single, &Meta::new()).unwrap();
        let usage = fs.usage(&root()).unwrap();
        assert_eq!(usage.used, 5);
        assert_eq!(usage.free + usage.used, CAPACITY);
        assert_eq!(fs.list(&root()).unwrap()[0].size, Some(5));
        assert_eq!(fs.settle().unwrap(), Settled::Nothing);
    }
}
