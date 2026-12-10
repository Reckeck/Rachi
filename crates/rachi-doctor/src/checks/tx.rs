use rachi_snap::{ConfigId, SnapKind, SnapshotId};
use rachi_tx::{Condition, META_TX, TxState};
use serde_json::Value;

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const OPEN_STALE: &str = "tx.open_stale";
pub const COMMIT_UNFINISHED: &str = "tx.commit_unfinished";
pub const ORPHAN_SNAPSHOT: &str = "tx.orphan_snapshot";
pub const REBOOT_PENDING: &str = "system.reboot_pending";
pub const SNAPSHOT_BOOT: &str = "system.snapshot_boot";

/// The open transaction and the snapshots transactions left behind.
pub struct Transaction;

fn open_state(condition: &Condition) -> Option<&TxState> {
    match condition {
        Condition::Open(state) | Condition::Stale(state) => Some(state),
        Condition::None => None,
    }
}

fn snapshot_named_by(record: &[u8]) -> Option<String> {
    let record: Value = serde_json::from_slice(record).unwrap_or(Value::Null);
    match record.get("snapshot") {
        Some(Value::String(key)) => Some(key.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

/// The snapshots a rollback of the root went back to, as the records name
/// them: the one that made the running root, and the one that waits for
/// its reboot. The record of the second lies in the root the next start
/// runs; the reboot flag holds a copy of it until then.
fn rolled_back_to(context: &mut Context) -> Result<Vec<String>, CheckError> {
    let records = [context.paths.rollback_record(), context.paths.reboot_flag()];
    let mut named = Vec::new();
    for record in records {
        if let Some(content) = context.host.read(&record)? {
            named.extend(snapshot_named_by(&content));
        }
    }
    Ok(named)
}

fn orphans(context: &mut Context, open: Option<&TxState>) -> Result<Vec<Finding>, CheckError> {
    let in_use: Vec<&SnapshotId> = open
        .map(|state| state.configs.iter().map(|taking_part| &taking_part.pre))
        .into_iter()
        .flatten()
        .collect();
    let rolled_back_to: Vec<String> = rolled_back_to(context)?
        .into_iter()
        .flat_map(|key| [format!("{}/{key}", ConfigId::root()), key])
        .collect();
    let mut findings = Vec::new();
    for config in context.fs.configs()? {
        for snapshot in context.fs.list(&config)? {
            let Some(transaction) = snapshot.meta.get(META_TX) else {
                continue;
            };
            let name = snapshot.id.to_string();
            let kept_for_a_reason = snapshot.kind != SnapKind::Pre
                || snapshot.pair.is_some()
                || in_use.contains(&&snapshot.id)
                || rolled_back_to.contains(&name);
            if kept_for_a_reason {
                continue;
            }
            findings.push(Finding {
                id: ORPHAN_SNAPSHOT,
                severity: Severity::Info,
                evidence: format!(
                    "snapshot {name} was taken for transaction {transaction}, which is neither open nor committed"
                ),
                fix: Some(Fix {
                    hint: "Left by a transaction that was rolled back or never fully opened; delete the snapshot when its content is not needed"
                        .to_owned(),
                    command: None,
                    auto: false,
                }),
            });
        }
    }
    Ok(findings)
}

impl Check for Transaction {
    fn id(&self) -> &'static str {
        "tx"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let transactions = context.transactions();
        let condition = transactions.condition()?;
        let debt = transactions.commit_debt()?;
        drop(transactions);
        let mut findings = Vec::new();
        match (&condition, debt) {
            (_, Some(id)) => findings.push(Finding {
                id: COMMIT_UNFINISHED,
                severity: Severity::Warning,
                evidence: format!(
                    "the commit of transaction {id} was decided and interrupted before its last step"
                ),
                fix: Some(Fix {
                    hint: "Complete the commit: the changes are kept, only the bookkeeping is left"
                        .to_owned(),
                    command: Some("rachi doctor --fix".to_owned()),
                    auto: true,
                }),
            }),
            (Condition::Stale(state), None) => findings.push(Finding {
                id: OPEN_STALE,
                severity: Severity::Critical,
                evidence: format!(
                    "transaction {} ({}) was opened at {} in another boot and never closed",
                    state.id, state.who, state.opened_at
                ),
                fix: Some(Fix {
                    hint: "Decide: keep the changes with `rachi tx commit` or take them back with `rachi tx rollback`; until then nothing else changes the system"
                        .to_owned(),
                    command: Some("rachi tx rollback".to_owned()),
                    auto: false,
                }),
            }),
            (Condition::Open(_) | Condition::None, None) => {}
        }
        findings.extend(orphans(context, open_state(&condition))?);
        Ok(findings)
    }

    fn fix(&self, context: &mut Context, _finding: &Finding) -> Result<(), CheckError> {
        context.recover().map(|_| ())
    }
}

/// The flags under which the system refuses changes.
pub struct SystemFlags;

impl Check for SystemFlags {
    fn id(&self) -> &'static str {
        "flags"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let mut findings = Vec::new();
        if context.host.exists(&context.paths.snapboot_flag())? {
            findings.push(Finding {
                id: SNAPSHOT_BOOT,
                severity: Severity::Warning,
                evidence: "the system is booted from a snapshot: every change is refused"
                    .to_owned(),
                fix: Some(Fix {
                    hint:
                        "Reboot into the installed system, or roll the root back to this snapshot"
                            .to_owned(),
                    command: None,
                    auto: false,
                }),
            });
        }
        if context.host.exists(&context.paths.reboot_flag())? {
            findings.push(Finding {
                id: REBOOT_PENDING,
                severity: Severity::Warning,
                evidence: "the root was rolled back and the system still runs on the root it left: every change is refused"
                    .to_owned(),
                fix: Some(Fix {
                    hint: "Reboot: what is written until then stays in the root that was left"
                        .to_owned(),
                    command: Some("systemctl reboot".to_owned()),
                    auto: false,
                }),
            });
        }
        Ok(findings)
    }
}
