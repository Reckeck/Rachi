use rachi_snap::ConfigId;
use serde_json::Value;

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const NO_CONFIG: &str = "snapshots.no_config";
pub const SNAPSHOT_SPACE_LOW: &str = "snapshots.space_low";
pub const ROLLBACK_INTERRUPTED: &str = "rollback.interrupted";
pub const ROLLBACK_DONE: &str = "rollback.done";

const WARNING_FROM_PERCENT: u128 = 90;
const GIB: f64 = (1u64 << 30) as f64;

/// Whether the root can be snapshotted at all.
pub struct SnapshotConfig;

impl Check for SnapshotConfig {
    fn id(&self) -> &'static str {
        "snapshots.config"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let root = ConfigId::root();
        if context.fs.configs()?.contains(&root) {
            return Ok(Vec::new());
        }
        Ok(vec![Finding {
            id: NO_CONFIG,
            severity: Severity::Critical,
            evidence: format!(
                "{} has no snapshot configuration `{root}`: no transaction can be opened and nothing can be rolled back",
                context.fs.module()
            ),
            fix: Some(Fix {
                hint: "The installer creates this configuration; on a system it did not set up, create it with the snapshot tool of the file system"
                    .to_owned(),
                command: None,
                auto: false,
            }),
        }])
    }
}

/// The room snapshots may take, where the file system sets a limit.
pub struct SnapshotSpace;

impl Check for SnapshotSpace {
    fn id(&self) -> &'static str {
        "snapshots.space"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let root = ConfigId::root();
        if !context.fs.configs()?.contains(&root) {
            return Ok(Vec::new());
        }
        let usage = context.fs.usage(&root)?;
        let Some(limit) = usage.limit.filter(|limit| *limit > 0) else {
            return Ok(Vec::new());
        };
        if u128::from(usage.used) * 100 < u128::from(limit) * WARNING_FROM_PERCENT {
            return Ok(Vec::new());
        }
        Ok(vec![Finding {
            id: SNAPSHOT_SPACE_LOW,
            severity: Severity::Warning,
            evidence: format!(
                "the snapshots of `{root}` take {:.1} GiB of the {:.1} GiB they may take",
                usage.used as f64 / GIB,
                limit as f64 / GIB
            ),
            fix: Some(Fix {
                hint: "Delete snapshots that are not needed any more".to_owned(),
                command: None,
                auto: false,
            }),
        }])
    }
}

/// A rollback of the root: one that was interrupted, and the last one done.
pub struct RootRollback;

fn field(record: &Value, name: &str) -> Option<String> {
    match record.get(name)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

impl Check for RootRollback {
    fn id(&self) -> &'static str {
        "rollback"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let mut findings = Vec::new();
        if context.fs.unsettled()? {
            findings.push(Finding {
                id: ROLLBACK_INTERRUPTED,
                severity: Severity::Critical,
                evidence: "a rollback of the root was interrupted and waits to be completed or discarded"
                    .to_owned(),
                fix: Some(Fix {
                    hint: "Settle it: past its point of no return the rollback is completed, before it what it prepared is discarded; no subvolume with data is deleted"
                        .to_owned(),
                    command: Some("rachi doctor --fix".to_owned()),
                    auto: true,
                }),
            });
        }
        let path = context.paths.rollback_record();
        if let Some(content) = context.host.read(&path)? {
            let record: Value = serde_json::from_slice(&content).map_err(|cause| {
                CheckError::new(format!("{} cannot be read: {cause}", path.display()))
            })?;
            let snapshot = field(&record, "snapshot").unwrap_or_else(|| "unknown".to_owned());
            let kept = match field(&record, "backup") {
                Some(backup) => format!("the root it replaced is kept as {backup}"),
                None => "the record does not name a backup".to_owned(),
            };
            findings.push(Finding {
                id: ROLLBACK_DONE,
                severity: Severity::Info,
                evidence: format!("the root was rolled back to snapshot {snapshot}; {kept}"),
                fix: None,
            });
        }
        Ok(findings)
    }

    fn fix(&self, context: &mut Context, _finding: &Finding) -> Result<(), CheckError> {
        context.recover().map(|_| ())
    }
}
