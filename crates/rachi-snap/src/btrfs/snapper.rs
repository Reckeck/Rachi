//! Talking to snapper: the commands and what they print.

use std::path::PathBuf;

use rachi_agent::AgentError;
use rachi_host::Output;
use serde::Deserialize;

use crate::types::{
    Change, ConfigId, Meta, Result, SnapKind, Snapshot, SnapshotId, Timestamp, unknown_config,
    unknown_snapshot,
};

pub(super) const SNAPPER: &str = "snapper";
/// Without the bus snapper acts as the caller, who is root; times are asked
/// in UTC because the output carries no zone.
pub(super) const GLOBAL: [&str; 3] = [SNAPPER, "--no-dbus", "--utc"];

/// A configuration as snapper lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListedConfig {
    pub config: ConfigId,
    /// Where the snapshotted subvolume is mounted.
    pub subvolume: PathBuf,
}

/// The number snapper gave a snapshot; `None` for a key that is not one.
/// Number 0 is the running system, never a snapshot.
pub(super) fn number_of(id: &SnapshotId) -> Option<u64> {
    let key = id.key();
    let is_number = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit());
    key.parse().ok().filter(|number| is_number && *number > 0)
}

fn unexpected(what: &str, cause: impl std::fmt::Display) -> AgentError {
    AgentError::internal(format!(
        "{SNAPPER} printed {what} that cannot be read: {cause}"
    ))
}

#[derive(Deserialize)]
struct RawConfigs {
    configs: Vec<RawConfig>,
}

#[derive(Deserialize)]
struct RawConfig {
    config: String,
    subvolume: PathBuf,
}

/// Configurations whose name cannot be a `ConfigId` are left out: nothing
/// of rachi could have asked for them.
pub(super) fn parse_configs(stdout: &[u8]) -> Result<Vec<ListedConfig>> {
    let raw: RawConfigs = serde_json::from_slice(stdout)
        .map_err(|error| unexpected("a list of configurations", error))?;
    let mut configs: Vec<ListedConfig> = raw
        .configs
        .into_iter()
        .filter_map(|listed| {
            Some(ListedConfig {
                config: listed.config.parse().ok()?,
                subvolume: listed.subvolume,
            })
        })
        .collect();
    configs.sort_by(|first, second| first.config.cmp(&second.config));
    Ok(configs)
}

#[derive(Deserialize)]
struct RawSnapshot {
    number: u64,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "pre-number")]
    pre_number: Option<u64>,
    date: String,
    #[serde(rename = "used-space")]
    used_space: Option<u64>,
    userdata: Option<Meta>,
}

pub(super) fn parse_list(stdout: &[u8], config: &ConfigId) -> Result<Vec<Snapshot>> {
    let mut by_config: std::collections::BTreeMap<String, Vec<RawSnapshot>> =
        serde_json::from_slice(stdout).map_err(|error| unexpected("a list of snapshots", error))?;
    let raw = by_config
        .remove(config.as_str())
        .ok_or_else(|| unexpected("a list of snapshots", format!("no key {config}")))?;
    let id_of = |number: u64| SnapshotId::new(config.clone(), number.to_string());
    let mut snapshots = Vec::new();
    for listed in raw.iter().filter(|listed| listed.number != 0) {
        let kind = match (listed.kind.as_str(), listed.pre_number) {
            ("single", _) => SnapKind::Single,
            ("pre", _) => SnapKind::Pre,
            ("post", Some(pre)) => SnapKind::Post { pre: id_of(pre) },
            (other, _) => {
                return Err(unexpected(
                    "a list of snapshots",
                    format!("snapshot {} is of type `{other}`", listed.number),
                ));
            }
        };
        let pair = match &kind {
            SnapKind::Single => None,
            SnapKind::Pre => raw
                .iter()
                .find(|other| other.kind == "post" && other.pre_number == Some(listed.number))
                .map(|other| id_of(other.number)),
            SnapKind::Post { pre } => raw
                .iter()
                .any(|other| other.kind == "pre" && Some(other.number) == listed.pre_number)
                .then(|| pre.clone()),
        };
        let created = listed.date.parse::<Timestamp>().map_err(|_| {
            unexpected("a list of snapshots", format!("the date `{}`", listed.date))
        })?;
        snapshots.push(Snapshot {
            id: id_of(listed.number),
            kind,
            pair,
            created,
            meta: listed.userdata.clone().unwrap_or_default(),
            size: listed.used_space,
        });
    }
    snapshots.sort_by_key(|snapshot| number_of(&snapshot.id));
    Ok(snapshots)
}

pub(super) fn parse_created(stdout: &[u8], config: &ConfigId) -> Result<SnapshotId> {
    let text = String::from_utf8_lossy(stdout);
    let id = SnapshotId::new(config.clone(), text.trim());
    match number_of(&id) {
        Some(_) => Ok(id),
        None => Err(unexpected(
            "the number of the new snapshot",
            format!("`{}`", text.trim()),
        )),
    }
}

const STATUS_FLAGS: usize = 6;

/// One line is six flag characters, a space and the path. The first flag is
/// `+` for a created path and `-` for a deleted one; anything else, content
/// or attributes, is a modification.
pub(super) fn parse_status(stdout: &[u8]) -> Vec<Change> {
    let text = String::from_utf8_lossy(stdout);
    let mut changes: Vec<Change> = text
        .lines()
        .filter_map(|line| {
            let path = PathBuf::from(
                line.get(STATUS_FLAGS + 1..)
                    .filter(|path| !path.is_empty())?,
            );
            Some(match line.as_bytes()[0] {
                b'+' => Change::Created(path),
                b'-' => Change::Deleted(path),
                _ => Change::Modified(path),
            })
        })
        .collect();
    changes.sort_by(|first, second| first.path().cmp(second.path()));
    changes
}

/// The share of the file system the snapshots may hold.
pub(super) fn parse_space_limit(stdout: &[u8]) -> Result<Option<f64>> {
    let settings: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(stdout).map_err(|error| unexpected("a configuration", error))?;
    Ok(settings
        .get("SPACE_LIMIT")
        .and_then(|share| share.parse::<f64>().ok())
        .filter(|share| *share > 0.0 && *share <= 1.0))
}

/// Size and free bytes from `df -B1 --output=size,used,avail`.
pub(super) fn parse_df(stdout: &[u8]) -> Result<(u64, u64)> {
    let text = String::from_utf8_lossy(stdout);
    let numbers: Vec<u64> = text
        .lines()
        .last()
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|field| field.parse().ok())
        .collect();
    match numbers[..] {
        [size, _, available] => Ok((size, available)),
        _ => Err(AgentError::internal(format!(
            "df printed sizes that cannot be read: `{}`",
            text.trim()
        ))),
    }
}

pub(super) fn userdata(meta: &Meta) -> String {
    let pairs: Vec<String> = meta
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    pairs.join(",")
}

/// What a refusal of snapper means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    UnknownConfig,
    UnknownSnapshot,
    IdenticalSnapshots,
    Other,
}

pub(super) fn refusal(stderr: &[u8]) -> Refusal {
    let text = String::from_utf8_lossy(stderr);
    let line = text.trim();
    if line.starts_with("Config '") && line.ends_with("' not found.") {
        Refusal::UnknownConfig
    } else if (line.starts_with("Snapshot '") && line.ends_with("' not found."))
        || line.starts_with("Invalid snapshot '")
    {
        Refusal::UnknownSnapshot
    } else if line == "Identical snapshots." {
        Refusal::IdenticalSnapshots
    } else {
        Refusal::Other
    }
}

/// The output of a command that succeeded; a refusal becomes the error the
/// trait promises, with `asked` as the snapshot that was not found.
pub(super) fn accepted(
    output: Output,
    argv: &[&str],
    config: &ConfigId,
    asked: Option<&SnapshotId>,
) -> Result<Output> {
    if output.success() {
        return Ok(output);
    }
    match (refusal(&output.stderr), asked) {
        (Refusal::UnknownConfig, _) => Err(unknown_config(config)),
        (Refusal::UnknownSnapshot, Some(id)) => Err(unknown_snapshot(id)),
        _ => output.checked(argv).map_err(AgentError::internal),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../tests/fixtures/snapper/", $name)).as_slice()
        };
    }

    fn root_id(key: &str) -> SnapshotId {
        SnapshotId::new(ConfigId::root(), key)
    }

    #[test]
    fn the_list_leaves_out_the_running_system_and_pairs_pre_with_post() {
        let snapshots = parse_list(fixture!("list-json.stdout"), &ConfigId::root()).unwrap();
        let keys: Vec<String> = snapshots
            .iter()
            .map(|snapshot| snapshot.id.to_string())
            .collect();
        assert_eq!(keys, ["root/1", "root/2", "root/3", "root/4"]);

        let installer = &snapshots[0];
        assert_eq!(installer.kind, SnapKind::Single);
        assert_eq!(installer.pair, None);
        assert!(installer.meta.is_empty());
        assert_eq!(installer.created.to_string(), "2026-12-10T04:29:31Z");
        assert_eq!(installer.size, None);

        let (pre, post) = (&snapshots[1], &snapshots[2]);
        assert_eq!(pre.kind, SnapKind::Pre);
        assert_eq!(pre.pair, Some(root_id("3")));
        assert_eq!(post.kind, SnapKind::Post { pre: root_id("2") });
        assert_eq!(post.pair, Some(root_id("2")));
        let tags = Meta::from([
            ("rachi-tx".to_owned(), "t2-0001".to_owned()),
            ("who".to_owned(), "agent".to_owned()),
        ]);
        assert_eq!(pre.meta, tags);
        assert_eq!(post.meta, tags);
        assert_eq!(snapshots[3].meta["key"], "value with space");
    }

    #[test]
    fn a_post_whose_pre_is_gone_has_no_pair_and_a_size_is_read_when_given() {
        let listed = br#"{"home": [
            {"number": 0, "type": "single", "pre-number": null, "date": "", "userdata": null},
            {"number": 7, "type": "post", "pre-number": 5, "date": "2026-12-10 04:32:30",
             "used-space": 16384, "userdata": null}
        ]}"#;
        let snapshots = parse_list(listed, &ConfigId::home()).unwrap();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].pair, None);
        assert_eq!(snapshots[0].size, Some(16384));
        assert_eq!(
            snapshots[0].kind,
            SnapKind::Post {
                pre: SnapshotId::new(ConfigId::home(), "5")
            }
        );
    }

    #[test]
    fn output_that_is_not_the_list_is_an_internal_error() {
        for stdout in [
            &b"not json"[..],
            b"{}",
            br#"{"root": [{"number": 1, "type": "odd", "date": ""}]}"#,
        ] {
            let error = parse_list(stdout, &ConfigId::root()).unwrap_err();
            assert_eq!(error.id(), "internal.error");
        }
        assert_eq!(
            parse_created(b"", &ConfigId::root()).unwrap_err().id(),
            "internal.error"
        );
        assert_eq!(
            parse_created(b"0\n", &ConfigId::root()).unwrap_err().id(),
            "internal.error"
        );
    }

    #[test]
    fn the_configurations_come_with_their_subvolumes() {
        assert_eq!(
            parse_configs(fixture!("list-configs-json.stdout")).unwrap(),
            [ListedConfig {
                config: ConfigId::root(),
                subvolume: "/".into()
            }]
        );
    }

    #[test]
    fn a_created_snapshot_is_its_printed_number() {
        assert_eq!(
            parse_created(fixture!("create-pre.stdout"), &ConfigId::root()).unwrap(),
            root_id("2")
        );
    }

    #[test]
    fn the_status_is_one_change_per_line_in_path_order() {
        let changes = parse_status(fixture!("status-pre-post.stdout"));
        assert_eq!(
            changes[..5],
            [
                Change::Created("/etc/t2-created".into()),
                Change::Deleted("/etc/t2-deleted".into()),
                Change::Created("/etc/t2-dir".into()),
                Change::Created("/etc/t2-dir/inner".into()),
                Change::Modified("/etc/t2-modified".into()),
            ]
        );
        assert_eq!(changes.len(), 10);
        assert_eq!(
            parse_status(b".p.... /srv/only mode\n+..... /srv/a file with spaces\n"),
            [
                Change::Created("/srv/a file with spaces".into()),
                Change::Modified("/srv/only mode".into()),
            ]
        );
    }

    #[test]
    fn the_space_limit_and_the_free_space_are_read() {
        assert_eq!(
            parse_space_limit(fixture!("get-config-json.stdout")).unwrap(),
            Some(0.5)
        );
        assert_eq!(parse_space_limit(b"{}").unwrap(), None);
        assert_eq!(
            parse_df(fixture!("df-handmade.stdout")).unwrap(),
            (14_539_169_792, 14_287_720_448)
        );
        assert_eq!(parse_df(b"no numbers").unwrap_err().id(), "internal.error");
    }

    #[test]
    fn userdata_is_key_value_pairs_joined_by_commas() {
        let meta = Meta::from([
            ("who".to_owned(), "agent".to_owned()),
            ("rachi-tx".to_owned(), "20261210-043229-1a2b".to_owned()),
        ]);
        assert_eq!(userdata(&meta), "rachi-tx=20261210-043229-1a2b,who=agent");
    }

    #[test]
    fn refusals_are_told_apart_by_what_snapper_prints() {
        assert_eq!(
            refusal(fixture!("err-unknown-number-delete.stderr")),
            Refusal::UnknownSnapshot
        );
        assert_eq!(
            refusal(fixture!("err-bad-number.stderr")),
            Refusal::UnknownSnapshot
        );
        assert_eq!(
            refusal(fixture!("err-unknown-config-list.stderr")),
            Refusal::UnknownConfig
        );
        assert_eq!(
            refusal(fixture!("status-same.stderr")),
            Refusal::IdenticalSnapshots
        );
        assert_eq!(refusal(b"IO error"), Refusal::Other);

        let argv = ["snapper", "delete", "999"];
        let asked = root_id("999");
        let failed = |stderr: &[u8]| Output::failed(1, stderr);
        let error = accepted(
            failed(fixture!("err-unknown-number-delete.stderr")),
            &argv,
            &ConfigId::root(),
            Some(&asked),
        )
        .unwrap_err();
        assert_eq!(error.id(), "snapshot.unknown");
        assert_eq!(error.details()["snapshot"], "root/999");
        let error = accepted(
            failed(fixture!("err-unknown-config-list.stderr")),
            &argv,
            &ConfigId::new("nosuch"),
            None,
        )
        .unwrap_err();
        assert_eq!(error.details()["config"], "nosuch");
        let error =
            accepted(failed(b"IO error"), &argv, &ConfigId::root(), Some(&asked)).unwrap_err();
        assert_eq!(error.id(), "internal.error");
        assert!(
            error.message().contains("snapper delete 999"),
            "{}",
            error.message()
        );
        assert!(accepted(Output::ok("1\n"), &argv, &ConfigId::root(), None).is_ok());
    }

    #[test]
    fn only_a_positive_number_is_a_snapshot_of_snapper() {
        assert_eq!(number_of(&root_id("17")), Some(17));
        for key in ["0", "abc", "1a", "-1"] {
            assert_eq!(number_of(&root_id(key)), None, "{key}");
        }
    }
}
