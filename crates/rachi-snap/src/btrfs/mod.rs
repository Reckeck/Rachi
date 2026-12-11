//! Snapshots on btrfs, kept by snapper.

pub mod boot;
pub mod model;
mod rollback;
mod signature;
mod snapper;

use std::cell::RefCell;
use std::path::PathBuf;

use rachi_agent::{AgentError, ids};
use rachi_caps::{CapSet, fs as caps};
use rachi_host::{Host, HostError};
use rachi_paths::SystemPaths;

pub use self::rollback::{EarlierRollback, RollbackRecord, errors};
use self::snapper::{GLOBAL, Refusal, accepted, number_of};
use crate::types::{
    Change, ConfigId, Descent, Meta, MountPoint, Result, RollbackOutcome, Settled, SnapKind,
    Snapshot, SnapshotFs, SnapshotId, Timestamp, Usage, check_meta, unknown_config,
    unknown_snapshot,
};

const MODULE: &str = "fs.btrfs";
const SNAPSHOTS_DIRECTORY: &str = ".snapshots";
const META_TX: &str = "rachi-tx";
const SNAPPER_CONFIGS: &str = "etc/snapper/configs";
const UNREADABLE_CONFIG: &str = "reading config '";
/// The name of the root at the top level of the file system: what the kernel
/// command line asks for.
const ROOT_SUBVOLUME: &str = "@";
/// The name a copy of a snapshot has until one exchange makes it the root,
/// and the replaced root has from then until it gets its backup name.
const NEXT_SUBVOLUME: &str = "@.next";

/// Snapshots of a btrfs system through the snapper command, and the
/// rollback of its root by an exchange of two subvolume names.
pub struct Btrfs<H: Host> {
    host: RefCell<H>,
    paths: SystemPaths,
    caps: CapSet,
    clock: fn() -> Timestamp,
}

fn internal(error: HostError) -> AgentError {
    AgentError::internal(error)
}

impl<H: Host> Btrfs<H> {
    pub fn new(host: H, paths: &SystemPaths) -> Self {
        Self {
            host: RefCell::new(host),
            paths: paths.clone(),
            caps: CapSet::of(&caps::ALL),
            clock: Timestamp::now,
        }
    }

    /// Takes the time from `clock`: the id of a rollback and the name of its
    /// backup are made of it.
    pub fn with_clock(mut self, clock: fn() -> Timestamp) -> Self {
        self.clock = clock;
        self
    }

    fn command<'words>(
        config: Option<&'words ConfigId>,
        json: bool,
        words: &[&'words str],
    ) -> Vec<&'words str> {
        let mut argv = GLOBAL.to_vec();
        if json {
            argv.push("--jsonout");
        }
        if let Some(config) = config {
            argv.extend(["-c", config.as_str()]);
        }
        argv.extend(words);
        argv
    }

    fn ask(
        &self,
        config: &ConfigId,
        asked: Option<&SnapshotId>,
        json: bool,
        words: &[&str],
    ) -> Result<Vec<u8>> {
        let argv = Self::command(Some(config), json, words);
        let output = self.host.borrow_mut().query(&argv).map_err(internal)?;
        let accepted = accepted(output, &argv, config, asked);
        Ok(self.or_needs_root(accepted, config)?.stdout)
    }

    fn needs_root() -> AgentError {
        AgentError::new(ids::AUTH_REQUIRED, "reading the snapshots needs root")
            .detail("action", "read the snapshots")
    }

    fn is_root(&self) -> bool {
        self.host.borrow().effective_uid() == 0
    }

    /// snapper never tells a normal user that rights are missing: the
    /// configuration only root may read is "not found". When its file is
    /// there, that answer is about the caller, not about the system.
    fn or_needs_root<Done>(&self, answer: Result<Done>, config: &ConfigId) -> Result<Done> {
        let Err(error) = answer else {
            return answer;
        };
        if self.is_root()
            || error.id() != crate::types::errors::SNAPSHOT_UNKNOWN.id
            || error.details().contains_key("snapshot")
        {
            return Err(error);
        }
        let file = self
            .paths
            .root()
            .join(SNAPPER_CONFIGS)
            .join(config.as_str());
        match self.host.borrow_mut().exists(&file) {
            Ok(true) => Err(Self::needs_root()),
            Ok(false) | Err(_) => Err(error),
        }
    }

    fn change(
        &self,
        config: &ConfigId,
        asked: Option<&SnapshotId>,
        words: &[&str],
    ) -> Result<Vec<u8>> {
        let argv = Self::command(Some(config), false, words);
        let output = self.host.borrow_mut().run(&argv, None).map_err(internal)?;
        let accepted = accepted(output, &argv, config, asked);
        Ok(self.or_needs_root(accepted, config)?.stdout)
    }

    fn listed_configs(&self) -> Result<Vec<snapper::ListedConfig>> {
        let argv = Self::command(None, true, &["list-configs"]);
        let output = self.host.borrow_mut().query(&argv).map_err(internal)?;
        let output = output.checked(&argv).map_err(internal)?;
        let complaint = String::from_utf8_lossy(&output.stderr);
        if !self.is_root() && complaint.contains(UNREADABLE_CONFIG) {
            return Err(Self::needs_root());
        }
        snapper::parse_configs(&output.stdout)
    }

    fn snapshots_directory(&self, config: &ConfigId) -> Result<PathBuf> {
        let listed = self.listed_configs()?;
        let found = listed
            .iter()
            .find(|listed| &listed.config == config)
            .ok_or_else(|| unknown_config(config))?;
        let below_root = found
            .subvolume
            .strip_prefix("/")
            .unwrap_or(&found.subvolume);
        Ok(self.paths.root().join(below_root).join(SNAPSHOTS_DIRECTORY))
    }

    fn number(id: &SnapshotId) -> Result<String> {
        number_of(id)
            .map(|number| number.to_string())
            .ok_or_else(|| unknown_snapshot(id))
    }
}

impl<H: Host> SnapshotFs for Btrfs<H> {
    fn module(&self) -> &'static str {
        MODULE
    }

    fn caps(&self) -> &CapSet {
        &self.caps
    }

    fn configs(&self) -> Result<Vec<ConfigId>> {
        let listed = self.listed_configs()?;
        Ok(listed.into_iter().map(|listed| listed.config).collect())
    }

    fn create(&self, config: &ConfigId, kind: SnapKind, meta: &Meta) -> Result<SnapshotId> {
        check_meta(meta)?;
        let description = match meta.get(META_TX) {
            Some(transaction) => format!("rachi tx {transaction}"),
            None => "rachi".to_owned(),
        };
        let userdata = snapper::userdata(meta);
        let pre_number = match &kind {
            SnapKind::Post { pre } if pre.config() != config => return Err(unknown_snapshot(pre)),
            SnapKind::Post { pre } => Some(Self::number(pre)?),
            SnapKind::Single | SnapKind::Pre => None,
        };
        let mut words = vec!["create", "--type"];
        match (&kind, &pre_number) {
            (SnapKind::Single, _) => words.push("single"),
            (SnapKind::Pre, _) => words.push("pre"),
            (SnapKind::Post { .. }, Some(number)) => {
                words.extend(["post", "--pre-number", number.as_str()])
            }
            (SnapKind::Post { .. }, None) => {
                unreachable!("a post snapshot has the number of its pre")
            }
        }
        words.extend(["--print-number", "--description", description.as_str()]);
        if !meta.is_empty() {
            words.extend(["--userdata", userdata.as_str()]);
        }
        let asked = match &kind {
            SnapKind::Post { pre } => Some(pre),
            SnapKind::Single | SnapKind::Pre => None,
        };
        let stdout = self.change(config, asked, &words)?;
        snapper::parse_created(&stdout, config)
    }

    fn list(&self, config: &ConfigId) -> Result<Vec<Snapshot>> {
        let stdout = self.ask(config, None, true, &["list"])?;
        snapper::parse_list(&stdout, config)
    }

    fn diff(&self, from: &SnapshotId, to: &SnapshotId) -> Result<Vec<Change>> {
        let (first, second) = (Self::number(from)?, Self::number(to)?);
        if from.config() != to.config() {
            return Err(AgentError::invalid_input(format!(
                "{from} and {to} are snapshots of different configurations"
            )));
        }
        let config = from.config();
        let range = format!("{first}..{second}");
        let argv = Self::command(Some(config), false, &["status", range.as_str()]);
        let output = self.host.borrow_mut().query(&argv).map_err(internal)?;
        if !output.success() && snapper::refusal(&output.stderr) == Refusal::IdenticalSnapshots {
            return Ok(Vec::new());
        }
        let named_first = String::from_utf8_lossy(&output.stderr).contains(&format!("'{first}'"));
        let missing = if named_first { from } else { to };
        let accepted = accepted(output, &argv, config, Some(missing));
        let output = self.or_needs_root(accepted, config)?;
        Ok(snapper::parse_status(&output.stdout))
    }

    fn delete(&self, id: &SnapshotId) -> Result<()> {
        let number = Self::number(id)?;
        self.change(id.config(), Some(id), &["delete", number.as_str()])?;
        Ok(())
    }

    /// A snapshot of snapper is a read-only subvolume that is reachable
    /// already: nothing is mounted.
    fn mount_ro(&self, id: &SnapshotId) -> Result<MountPoint> {
        let number = Self::number(id)?;
        let directory =
            self.snapshots_directory(id.config())
                .map_err(|error| match error.id() {
                    "auth.required" => error,
                    _ => unknown_snapshot(id),
                })?;
        let path = directory.join(number).join("snapshot");
        if self.host.borrow_mut().exists(&path).map_err(internal)? {
            Ok(MountPoint::new(path))
        } else {
            Err(unknown_snapshot(id))
        }
    }

    /// Prepares the snapshot as the root of the next start; see the crate's
    /// README for the steps and for what an interruption leaves.
    fn rollback(&self, id: &SnapshotId) -> Result<RollbackOutcome> {
        self.roll_back(id)
    }

    /// Undoes the changes of the named files between the snapshot and the
    /// running system. With no file named nothing is asked of snapper: it
    /// would undo every change.
    fn restore_files(&self, id: &SnapshotId, paths: &[PathBuf]) -> Result<()> {
        self.caps.require(caps::FILE_RESTORE, MODULE)?;
        let range = format!("{}..0", Self::number(id)?);
        if paths.is_empty() {
            return Ok(());
        }
        let files: Vec<String> = paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let mut words = vec!["undochange", range.as_str()];
        words.extend(files.iter().map(String::as_str));
        self.change(id.config(), Some(id), &words)?;
        Ok(())
    }

    /// `used` counts what snapper accounts to single snapshots, which is
    /// nothing while quotas are off.
    fn usage(&self, config: &ConfigId) -> Result<Usage> {
        let snapshots = self.list(config)?;
        let used = snapshots.iter().filter_map(|snapshot| snapshot.size).sum();
        let share = snapper::parse_space_limit(&self.ask(config, None, true, &["get-config"])?)?;
        let directory = self.snapshots_directory(config)?;
        let directory = directory.to_string_lossy();
        let argv = ["df", "-B1", "--output=size,used,avail", directory.as_ref()];
        let output = self.host.borrow_mut().query(&argv).map_err(internal)?;
        let output = output.checked(&argv).map_err(internal)?;
        let (size, free) = snapper::parse_df(&output.stdout)?;
        Ok(Usage {
            used,
            free,
            limit: share.map(|share| (size as f64 * share) as u64),
        })
    }

    /// Only the root is ever rolled back whole; see "What a rollback took
    /// out" in the crate's README for where the answer comes from.
    fn descent(&self, config: &ConfigId) -> Result<Descent> {
        self.descent_of(config)
    }

    fn settle(&self) -> Result<Settled> {
        self.settle_rollback()
    }

    fn unsettled(&self) -> Result<bool> {
        self.rollback_unsettled()
    }

    fn litter(&self) -> Result<Vec<PathBuf>> {
        self.stray_images()
    }

    fn sweep(&self) -> Result<Vec<PathBuf>> {
        self.remove_stray_images()
    }

    fn spare_modules(&self) -> Result<Option<PathBuf>> {
        self.spare_bridge()
    }
}

#[cfg(test)]
mod tests {
    use rachi_host::{FakeHost, Output};

    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../tests/fixtures/snapper/", $name)).as_slice()
        };
    }

    const LIST: &str = "snapper --no-dbus --utc --jsonout -c root list";

    fn machine() -> FakeHost {
        FakeHost::new()
            .with_reply(
                "snapper --no-dbus --utc --jsonout list-configs",
                Output::ok(fixture!("list-configs-json.stdout")),
            )
            .with_reply(LIST, Output::ok(fixture!("list-json.stdout")))
    }

    fn btrfs(host: &FakeHost) -> Btrfs<FakeHost> {
        Btrfs::new(host.clone(), &SystemPaths::new("/sysroot"))
    }

    fn root_id(key: &str) -> SnapshotId {
        SnapshotId::new(ConfigId::root(), key)
    }

    fn tags() -> Meta {
        Meta::from([
            ("who".to_owned(), "agent".to_owned()),
            ("rachi-tx".to_owned(), "20261210-043229-1a2b".to_owned()),
        ])
    }

    #[test]
    fn a_pair_is_created_with_its_userdata() {
        let host = machine()
            .with_reply(
                "snapper --no-dbus --utc -c root create --type pre",
                Output::ok("2\n"),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root create --type post",
                Output::ok("3\n"),
            );
        let fs = btrfs(&host);
        let pre = fs
            .create(&ConfigId::root(), SnapKind::Pre, &tags())
            .unwrap();
        let post = fs
            .create(
                &ConfigId::root(),
                SnapKind::Post { pre: pre.clone() },
                &tags(),
            )
            .unwrap();
        assert_eq!((pre, post), (root_id("2"), root_id("3")));
        assert_eq!(
            host.transcript(),
            [
                "run: snapper --no-dbus --utc -c root create --type pre --print-number \
                 --description rachi tx 20261210-043229-1a2b \
                 --userdata rachi-tx=20261210-043229-1a2b,who=agent",
                "run: snapper --no-dbus --utc -c root create --type post --pre-number 2 --print-number \
                 --description rachi tx 20261210-043229-1a2b \
                 --userdata rachi-tx=20261210-043229-1a2b,who=agent",
            ]
        );
    }

    #[test]
    fn a_single_snapshot_without_meta_has_no_userdata() {
        let host =
            machine().with_reply("snapper --no-dbus --utc -c root create", Output::ok("4\n"));
        let created = btrfs(&host).create(&ConfigId::root(), SnapKind::Single, &Meta::new());
        assert_eq!(created.unwrap(), root_id("4"));
        assert_eq!(
            host.transcript(),
            [
                "run: snapper --no-dbus --utc -c root create --type single --print-number --description rachi"
            ]
        );
    }

    #[test]
    fn a_creation_that_cannot_work_is_refused_before_snapper_runs() {
        let host = machine();
        let fs = btrfs(&host);
        let foreign_pre = SnapshotId::new(ConfigId::home(), "2");
        let refusals = [
            (
                fs.create(
                    &ConfigId::root(),
                    SnapKind::Post { pre: foreign_pre },
                    &tags(),
                ),
                "snapshot.unknown",
            ),
            (
                fs.create(
                    &ConfigId::root(),
                    SnapKind::Post { pre: root_id("0") },
                    &tags(),
                ),
                "snapshot.unknown",
            ),
            (
                fs.create(
                    &ConfigId::root(),
                    SnapKind::Single,
                    &Meta::from([("who".to_owned(), "a,b".to_owned())]),
                ),
                "input.invalid",
            ),
        ];
        for (refusal, id) in refusals {
            assert_eq!(refusal.unwrap_err().id(), id);
        }
        assert!(host.transcript().is_empty());
    }

    #[test]
    fn what_snapper_refuses_becomes_the_error_of_the_trait() {
        let host = machine()
            .with_reply(
                "snapper --no-dbus --utc -c nosuch",
                Output::failed(1, fixture!("err-unknown-config-list.stderr")),
            )
            .with_reply(
                "snapper --no-dbus --utc --jsonout -c nosuch",
                Output::failed(1, fixture!("err-unknown-config-list.stderr")),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root delete 999",
                Output::failed(1, fixture!("err-unknown-number-delete.stderr")),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root create --type post --pre-number 999",
                Output::failed(1, fixture!("err-unknown-number-delete.stderr")),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root delete 4",
                Output::failed(1, "IO error\n"),
            );
        let fs = btrfs(&host);
        let nosuch = ConfigId::new("nosuch");

        let error = fs
            .create(&nosuch, SnapKind::Single, &Meta::new())
            .unwrap_err();
        assert_eq!(
            (error.id(), error.details()["config"].as_str()),
            ("snapshot.unknown", Some("nosuch"))
        );
        assert_eq!(fs.list(&nosuch).unwrap_err().id(), "snapshot.unknown");
        assert_eq!(fs.usage(&nosuch).unwrap_err().id(), "snapshot.unknown");

        let error = fs.delete(&root_id("999")).unwrap_err();
        assert_eq!(
            (error.id(), error.details()["snapshot"].as_str()),
            ("snapshot.unknown", Some("root/999"))
        );
        let error = fs
            .create(
                &ConfigId::root(),
                SnapKind::Post {
                    pre: root_id("999"),
                },
                &Meta::new(),
            )
            .unwrap_err();
        assert_eq!(error.details()["snapshot"], "root/999");

        let error = fs.delete(&root_id("4")).unwrap_err();
        assert_eq!(error.id(), "internal.error");
        assert!(error.message().contains("IO error"), "{}", error.message());
    }

    #[test]
    fn deleting_asks_snapper_once_and_never_for_the_running_system() {
        let host = machine();
        let fs = btrfs(&host);
        fs.delete(&root_id("4")).unwrap();
        for key in ["0", "abc"] {
            assert_eq!(
                fs.delete(&root_id(key)).unwrap_err().id(),
                "snapshot.unknown"
            );
        }
        assert_eq!(
            host.transcript(),
            ["run: snapper --no-dbus --utc -c root delete 4"]
        );
    }

    #[test]
    fn an_interrupted_command_is_an_error_and_nothing_is_assumed() {
        let host = machine();
        host.fail_on("run: snapper");
        let error = btrfs(&host)
            .create(&ConfigId::root(), SnapKind::Pre, &tags())
            .unwrap_err();
        assert_eq!(error.id(), "internal.error");
        assert!(host.transcript().is_empty());
    }

    #[test]
    fn listing_reads_only() {
        let host = machine();
        let fs = btrfs(&host);
        assert_eq!(fs.list(&ConfigId::root()).unwrap().len(), 4);
        assert_eq!(fs.configs().unwrap(), [ConfigId::root()]);
        assert_eq!(fs.module(), "fs.btrfs");
        for cap in caps::ALL {
            assert!(fs.caps().has(cap));
        }
        assert!(host.transcript().is_empty());
    }

    #[test]
    fn a_diff_is_the_status_of_two_snapshots() {
        let host = machine()
            .with_reply(
                "snapper --no-dbus --utc -c root status 2..3",
                Output::ok(fixture!("status-pre-post.stdout")),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root status 2..999",
                Output::failed(1, fixture!("err-unknown-number-delete.stderr")),
            )
            .with_reply(
                "snapper --no-dbus --utc -c root status 3..3",
                Output::failed(1, fixture!("status-same.stderr")),
            );
        let fs = btrfs(&host);
        let changes = fs.diff(&root_id("2"), &root_id("3")).unwrap();
        assert_eq!(changes[0], Change::Created("/etc/t2-created".into()));
        assert_eq!(changes.len(), 10);
        assert_eq!(fs.diff(&root_id("3"), &root_id("3")).unwrap(), []);
        assert_eq!(
            fs.diff(&root_id("2"), &root_id("999")).unwrap_err().id(),
            "snapshot.unknown"
        );
        assert_eq!(
            fs.diff(&root_id("0"), &root_id("3")).unwrap_err().id(),
            "snapshot.unknown"
        );
        let foreign = SnapshotId::new(ConfigId::home(), "3");
        assert_eq!(
            fs.diff(&root_id("2"), &foreign).unwrap_err().id(),
            "input.invalid"
        );
        assert!(host.transcript().is_empty());
    }

    #[test]
    fn a_snapshot_is_read_where_snapper_keeps_it() {
        let host = machine().with_dir("/sysroot/.snapshots/2/snapshot");
        let fs = btrfs(&host);
        assert_eq!(
            fs.mount_ro(&root_id("2")).unwrap().path(),
            std::path::Path::new("/sysroot/.snapshots/2/snapshot")
        );
        assert_eq!(
            fs.mount_ro(&root_id("7")).unwrap_err().id(),
            "snapshot.unknown"
        );
        assert_eq!(
            fs.mount_ro(&root_id("0")).unwrap_err().id(),
            "snapshot.unknown"
        );
        let foreign = SnapshotId::new(ConfigId::home(), "2");
        assert_eq!(fs.mount_ro(&foreign).unwrap_err().id(), "snapshot.unknown");
        assert!(host.transcript().is_empty());
    }

    #[test]
    fn usage_is_the_free_space_and_the_share_snapper_allows() {
        let host = machine()
            .with_reply(
                "snapper --no-dbus --utc --jsonout -c root get-config",
                Output::ok(fixture!("get-config-json.stdout")),
            )
            .with_reply(
                "df -B1 --output=size,used,avail /sysroot/.snapshots",
                Output::ok(fixture!("df-handmade.stdout")),
            );
        let usage = btrfs(&host).usage(&ConfigId::root()).unwrap();
        assert_eq!(
            usage,
            Usage {
                used: 0,
                free: 14_287_720_448,
                limit: Some(7_269_584_896),
            }
        );
    }

    #[test]
    fn files_are_restored_by_undoing_their_changes_since_the_snapshot() {
        let host = machine().with_reply(
            "snapper --no-dbus --utc -c root undochange 999..0",
            Output::failed(1, fixture!("err-unknown-number-delete.stderr")),
        );
        let fs = btrfs(&host);
        let files = [PathBuf::from("/srv/one"), PathBuf::from("/srv/two words")];
        fs.restore_files(&root_id("2"), &files).unwrap();
        fs.restore_files(&root_id("2"), &[]).unwrap();
        assert_eq!(
            fs.restore_files(&root_id("999"), &files).unwrap_err().id(),
            "snapshot.unknown"
        );
        assert_eq!(
            fs.restore_files(&root_id("0"), &files).unwrap_err().id(),
            "snapshot.unknown"
        );
        assert_eq!(
            host.transcript(),
            [
                "run: snapper --no-dbus --utc -c root undochange 2..0 /srv/one /srv/two words",
                "run: snapper --no-dbus --utc -c root undochange 999..0 /srv/one /srv/two words",
            ]
        );
    }
}
