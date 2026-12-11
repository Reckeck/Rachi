//! The types of the snapshot trait.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use rachi_agent::{AgentError, DetailField, ErrorSpec, ExitCode};
use rachi_caps::CapSet;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, AgentError>;

/// The error ids of this crate, for the catalogue of the binary that uses it.
pub mod errors {
    use super::{DetailField, ErrorSpec, ExitCode};

    pub const SNAPSHOT_UNKNOWN: ErrorSpec = ErrorSpec {
        id: "snapshot.unknown",
        code: ExitCode::InvalidInput,
        summary: "There is no such snapshot, or no such snapshot configuration",
        details: &[
            DetailField::required("config", "The snapshot configuration that was asked"),
            DetailField::optional("snapshot", "The snapshot id that was not found"),
        ],
    };

    pub const ALL: &[ErrorSpec] = &[SNAPSHOT_UNKNOWN];
}

pub(crate) fn unknown_snapshot(id: &SnapshotId) -> AgentError {
    AgentError::new(
        errors::SNAPSHOT_UNKNOWN,
        format!("there is no snapshot {id}"),
    )
    .detail("config", id.config().as_str())
    .detail("snapshot", id.to_string())
}

pub(crate) fn unknown_config(config: &ConfigId) -> AgentError {
    AgentError::new(
        errors::SNAPSHOT_UNKNOWN,
        format!("there is no snapshot configuration {config}"),
    )
    .detail("config", config.as_str())
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|symbol| {
            symbol.is_ascii_lowercase() || symbol.is_ascii_digit() || symbol == '-' || symbol == '_'
        })
}

/// What is snapshotted together: `root`, `home`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(into = "String", try_from = "String")]
pub struct ConfigId(String);

impl ConfigId {
    /// # Panics
    /// When the name is not lowercase letters, digits, `-` and `_`: the names
    /// are written in code, a wrong one is a programming error.
    pub fn new(name: &str) -> Self {
        name.parse()
            .expect("a configuration name is a lowercase word")
    }

    pub fn root() -> Self {
        Self("root".to_owned())
    }

    pub fn home() -> Self {
        Self("home".to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConfigId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ConfigId {
    type Err = AgentError;

    fn from_str(text: &str) -> Result<Self> {
        if is_name(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(
                AgentError::invalid_input(format!("`{text}` is not a configuration name"))
                    .detail("value", text)
                    .detail("expected", "lowercase letters, digits, - and _"),
            )
        }
    }
}

impl TryFrom<String> for ConfigId {
    type Error = AgentError;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<ConfigId> for String {
    fn from(config: ConfigId) -> String {
        config.0
    }
}

/// One snapshot. What the key means is the implementation's business; a
/// caller only passes the id back. In text it is `<config>/<key>`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(into = "String", try_from = "String")]
pub struct SnapshotId {
    config: ConfigId,
    key: String,
}

impl SnapshotId {
    pub(crate) fn new(config: ConfigId, key: impl Into<String>) -> Self {
        Self {
            config,
            key: key.into(),
        }
    }

    pub fn config(&self) -> &ConfigId {
        &self.config
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }
}

impl fmt::Display for SnapshotId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.config, self.key)
    }
}

impl FromStr for SnapshotId {
    type Err = AgentError;

    fn from_str(text: &str) -> Result<Self> {
        let malformed = || {
            AgentError::invalid_input(format!("`{text}` is not a snapshot id"))
                .detail("value", text)
                .detail("expected", "<config>/<key>")
        };
        let (config, key) = text.split_once('/').ok_or_else(malformed)?;
        if !is_name(key) {
            return Err(malformed());
        }
        let config = config.parse().map_err(|_| malformed())?;
        Ok(Self::new(config, key))
    }
}

impl TryFrom<String> for SnapshotId {
    type Error = AgentError;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<SnapshotId> for String {
    fn from(id: SnapshotId) -> String {
        id.to_string()
    }
}

/// A moment, to the second, in UTC. In text it is `2026-12-10T04:32:29Z`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(into = "String", try_from = "String")]
pub struct Timestamp(u64);

const SECONDS_PER_DAY: u64 = 86_400;

impl Timestamp {
    pub fn now() -> Self {
        Self::from(SystemTime::now())
    }

    pub fn from_unix(seconds: u64) -> Self {
        Self(seconds)
    }

    pub fn unix(self) -> u64 {
        self.0
    }

    /// A date and time of the Gregorian calendar in UTC; `None` when there is
    /// no such date or it lies before 1970.
    pub fn from_civil(
        year: u64,
        month: u64,
        day: u64,
        hour: u64,
        minute: u64,
        second: u64,
    ) -> Option<Self> {
        let in_range = year >= 1970
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day)
            && hour < 24
            && minute < 60
            && second < 60;
        if !in_range {
            return None;
        }
        let shifted_year = if month <= 2 { year - 1 } else { year };
        let era = shifted_year / 400;
        let year_of_era = shifted_year - era * 400;
        let shifted_month = (month + 9) % 12;
        let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146_097 + day_of_era - 719_468;
        Some(Self(
            days * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second,
        ))
    }

    /// Year, month, day, hour, minute, second in UTC.
    pub fn civil(self) -> (u64, u64, u64, u64, u64, u64) {
        let days = self.0 / SECONDS_PER_DAY + 719_468;
        let second_of_day = self.0 % SECONDS_PER_DAY;
        let era = days / 146_097;
        let day_of_era = days - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        let year = year_of_era + era * 400 + u64::from(month <= 2);
        (
            year,
            month,
            day,
            second_of_day / 3600,
            second_of_day % 3600 / 60,
            second_of_day % 60,
        )
    }
}

fn days_in_month(year: u64, month: u64) -> u64 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(since_epoch.as_secs())
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day, hour, minute, second) = self.civil();
        write!(
            formatter,
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        )
    }
}

impl FromStr for Timestamp {
    type Err = AgentError;

    /// Reads `2026-12-10T04:32:29Z`; a space may stand for the `T` and the
    /// `Z` may be left out, the time is UTC either way.
    fn from_str(text: &str) -> Result<Self> {
        let malformed = || {
            AgentError::invalid_input(format!("`{text}` is not a time"))
                .detail("value", text)
                .detail("expected", "YYYY-MM-DDTHH:MM:SSZ")
        };
        let body = text.strip_suffix('Z').unwrap_or(text);
        let (date, time) = body.split_once(['T', ' ']).ok_or_else(malformed)?;
        let numbers = |part: &str, separator: char, widths: [usize; 3]| -> Option<[u64; 3]> {
            let mut fields = part.split(separator);
            let mut values = [0; 3];
            for (value, width) in values.iter_mut().zip(widths) {
                let field = fields.next()?;
                if field.len() != width || !field.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                *value = field.parse().ok()?;
            }
            fields.next().is_none().then_some(values)
        };
        let [year, month, day] = numbers(date, '-', [4, 2, 2]).ok_or_else(malformed)?;
        let [hour, minute, second] = numbers(time, ':', [2, 2, 2]).ok_or_else(malformed)?;
        Self::from_civil(year, month, day, hour, minute, second).ok_or_else(malformed)
    }
}

impl TryFrom<String> for Timestamp {
    type Error = AgentError;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Timestamp> for String {
    fn from(time: Timestamp) -> String {
        time.to_string()
    }
}

/// What a snapshot is to the others of its configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SnapKind {
    /// Stands alone.
    Single,
    /// Taken before a change; a `Post` may follow.
    Pre,
    /// Taken after the change that `pre` was taken before.
    Post { pre: SnapshotId },
}

/// Free pairs of text kept with a snapshot. A key is lowercase letters,
/// digits, `-` and `_`; a value is not empty and has no `,`, `=` or control
/// character, so that every implementation can store it.
pub type Meta = BTreeMap<String, String>;

pub(crate) fn check_meta(meta: &Meta) -> Result<()> {
    for (key, value) in meta {
        let value_fits = !value.is_empty()
            && !value
                .chars()
                .any(|symbol| symbol == ',' || symbol == '=' || symbol.is_control());
        if !is_name(key) || !value_fits {
            return Err(AgentError::invalid_input(format!(
                "`{key}={value}` cannot be kept with a snapshot"
            ))
            .detail("argument", key.as_str())
            .detail("value", value.as_str())
            .detail(
                "expected",
                "a key of lowercase letters, digits, - and _; a value that is not empty and has no comma, = or control character",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub id: SnapshotId,
    #[serde(flatten)]
    pub kind: SnapKind,
    /// The other half: the post snapshot of a pre one and the reverse.
    pub pair: Option<SnapshotId>,
    pub created: Timestamp,
    pub meta: Meta,
    /// Bytes held by this snapshot alone; `None` when the file system does
    /// not account for it.
    pub size: Option<u64>,
}

/// One difference between two snapshots.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "change", content = "path", rename_all = "snake_case")]
pub enum Change {
    Created(PathBuf),
    Modified(PathBuf),
    Deleted(PathBuf),
}

impl Change {
    pub fn path(&self) -> &Path {
        match self {
            Change::Created(path) | Change::Modified(path) | Change::Deleted(path) => path,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RollbackOutcome {
    /// The running system already shows the snapshot's content.
    Applied,
    /// The snapshot's content is in place for the next boot.
    NeedsReboot,
}

/// What `settle` found of a rollback that was interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Settled {
    /// No rollback was left half done.
    Nothing,
    /// The rollback had not reached its point of no return: its leftovers
    /// are gone, the system is as before it.
    Discarded,
    /// The rollback had passed its point of no return: it was completed.
    Finished,
}

/// Which snapshots of one configuration its content descends from: the
/// content of the running system, or, while a rollback waits for its
/// reboot, the content the next start runs.
///
/// A rollback takes out of the content every state that came after the
/// snapshot it went back to, and a later rollback to a snapshot taken in
/// between brings some of them back; this is the answer after all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Descent(BTreeMap<SnapshotId, Option<bool>>);

impl Descent {
    pub(crate) fn new(answers: BTreeMap<SnapshotId, Option<bool>>) -> Self {
        Self(answers)
    }

    /// `Some(true)`: the content was made on top of the state the snapshot
    /// holds, so what was changed before the snapshot is still in it.
    /// `Some(false)`: a rollback took that state out. `None`: not known,
    /// because the rollbacks cannot all be told any more, or the snapshot
    /// is not listed.
    pub fn of(&self, id: &SnapshotId) -> Option<bool> {
        self.0.get(id).copied().flatten()
    }
}

/// Space, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    /// Held by the snapshots of the configuration.
    pub used: u64,
    /// Free on the file system that holds them.
    pub free: u64,
    /// What the snapshots may hold before cleanup; `None` when unlimited.
    pub limit: Option<u64>,
}

/// Where a snapshot can be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountPoint(PathBuf);

impl MountPoint {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Snapshots of a file system. Callers see ids and `meta` only; what differs
/// between implementations is told by `caps`.
pub trait SnapshotFs {
    /// The module id of the implementation, `fs.<id>`: what a refusal for a
    /// missing capability names.
    fn module(&self) -> &'static str;

    fn caps(&self) -> &CapSet;

    /// The configurations that can be snapshotted, in the order of their names.
    fn configs(&self) -> Result<Vec<ConfigId>>;

    fn create(&self, config: &ConfigId, kind: SnapKind, meta: &Meta) -> Result<SnapshotId>;

    /// The snapshots of a configuration, oldest first.
    fn list(&self, config: &ConfigId) -> Result<Vec<Snapshot>>;

    /// What changed from one snapshot to another of the same configuration,
    /// in the order of the paths.
    fn diff(&self, from: &SnapshotId, to: &SnapshotId) -> Result<Vec<Change>>;

    fn delete(&self, id: &SnapshotId) -> Result<()>;

    fn mount_ro(&self, id: &SnapshotId) -> Result<MountPoint>;

    /// Makes the snapshot's content the content of its configuration.
    ///
    /// The caller holds the lock of the system (`SystemPaths::lock_file`,
    /// taken by `rachi-tx` before its first check) for the whole call, and
    /// for `settle` too. An implementation relies on that and takes no lock
    /// of its own: a second lock on the same file would be refused.
    fn rollback(&self, id: &SnapshotId) -> Result<RollbackOutcome>;

    /// Brings single files back to what they were in the snapshot; a file
    /// the snapshot does not have is removed. Needs `snapshot.file_restore`
    /// and refuses before any change without it.
    fn restore_files(&self, id: &SnapshotId, paths: &[PathBuf]) -> Result<()>;

    fn usage(&self, config: &ConfigId) -> Result<Usage>;

    /// Which of the listed snapshots of the configuration its content
    /// descends from, after every rollback there was. Reads only. Where the
    /// implementation cannot tell, the answer for a snapshot is "not
    /// known", never a guess.
    fn descent(&self, config: &ConfigId) -> Result<Descent>;

    /// Completes or discards a rollback that was interrupted. Calling it
    /// again changes nothing more.
    fn settle(&self) -> Result<Settled>;

    /// Files a rollback left behind that no rollback will ever use, neither
    /// one that waits for `settle` nor one that waits for its reboot. Reads
    /// only. An implementation whose rollback leaves no file keeps this
    /// answer.
    fn litter(&self) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }

    /// Removes what `litter` names and tells what it removed. It looks
    /// again itself: the caller holds the lock of the system as for
    /// `rollback`, so no rollback can be under way.
    fn sweep(&self) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }

    /// A directory of kernel modules a rollback put into the root to bridge
    /// one start (a power cut between the exchange of the roots and the
    /// switch of the boot loader) and that nothing needs any more: `settle`
    /// removes it. `None` while it may still be needed: before the first
    /// start of the new root, while its kernel runs, and while a rollback
    /// is half done. Reads only.
    fn spare_modules(&self) -> Result<Option<PathBuf>> {
        Ok(None)
    }

    /// Whether an interrupted rollback waits for `settle`. Reads only, so a
    /// health check can tell without changing anything. An implementation
    /// whose rollback cannot be interrupted keeps this answer.
    fn unsettled(&self) -> Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_reads_back_what_it_prints() {
        let time = Timestamp::from_civil(2026, 12, 10, 4, 32, 29).unwrap();
        assert_eq!(time.unix(), 1_796_877_149);
        assert_eq!(time.to_string(), "2026-12-10T04:32:29Z");
        assert_eq!("2026-12-10T04:32:29Z".parse::<Timestamp>().unwrap(), time);
        assert_eq!("2026-12-10 04:32:29".parse::<Timestamp>().unwrap(), time);
        assert_eq!(Timestamp::from_unix(0).to_string(), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn leap_days_and_year_ends_are_days_like_any_other() {
        for text in [
            "2024-02-29T23:59:59Z",
            "2024-03-01T00:00:00Z",
            "2000-02-29T12:00:00Z",
            "2099-12-31T23:59:59Z",
            "2100-03-01T00:00:00Z",
        ] {
            assert_eq!(text.parse::<Timestamp>().unwrap().to_string(), text);
        }
        let last_of_february = "2024-02-29T23:59:59Z".parse::<Timestamp>().unwrap();
        let first_of_march = "2024-03-01T00:00:00Z".parse::<Timestamp>().unwrap();
        assert_eq!(last_of_february.unix() + 1, first_of_march.unix());
    }

    #[test]
    fn a_time_that_does_not_exist_is_refused() {
        for text in [
            "2026-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-12-10T24:00:00Z",
            "2026-12-10",
            "1969-12-31T23:59:59Z",
            "2026-12-1T04:32:29Z",
            "yesterday",
        ] {
            let error = text.parse::<Timestamp>().unwrap_err();
            assert_eq!(error.id(), "input.invalid", "{text}");
        }
    }

    #[test]
    fn a_snapshot_id_is_config_slash_key_in_text() {
        let id = SnapshotId::new(ConfigId::root(), "17");
        assert_eq!(id.to_string(), "root/17");
        assert_eq!("root/17".parse::<SnapshotId>().unwrap(), id);
        assert_eq!(serde_json::to_value(&id).unwrap(), "root/17");
        assert_eq!(
            serde_json::from_str::<SnapshotId>("\"root/17\"").unwrap(),
            id
        );
        for text in ["root", "root/", "/17", "Root/17", "root/1/2", "root/1 2"] {
            assert_eq!(
                text.parse::<SnapshotId>().unwrap_err().id(),
                "input.invalid",
                "{text}"
            );
        }
    }

    #[test]
    fn meta_takes_only_what_every_implementation_can_keep() {
        let meta = |key: &str, value: &str| Meta::from([(key.to_owned(), value.to_owned())]);
        assert!(check_meta(&meta("rachi-tx", "20261210-043229-1a2b")).is_ok());
        assert!(check_meta(&meta("who", "agent")).is_ok());
        for (key, value) in [
            ("who", ""),
            ("who", "a,b"),
            ("who", "a=b"),
            ("Who", "a"),
            ("w ho", "a"),
            ("", "a"),
            ("who", "a\nb"),
        ] {
            let error = check_meta(&meta(key, value)).unwrap_err();
            assert_eq!(error.id(), "input.invalid", "{key}={value}");
        }
    }

    #[test]
    fn an_unknown_snapshot_is_wrong_input_with_its_id() {
        let error = unknown_snapshot(&SnapshotId::new(ConfigId::home(), "3"));
        assert_eq!(error.id(), "snapshot.unknown");
        assert_eq!(error.code().as_u8(), 2);
        assert_eq!(error.details()["config"], "home");
        assert_eq!(error.details()["snapshot"], "home/3");
        assert!(
            unknown_config(&ConfigId::home())
                .missing_details()
                .is_empty()
        );
    }
}
