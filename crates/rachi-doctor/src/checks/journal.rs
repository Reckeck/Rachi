use std::collections::BTreeMap;

use serde_json::Value;

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const JOURNAL_ERRORS: &str = "journal.errors";
pub const JOURNAL_HARMLESS: &str = "journal.harmless";

const READ_ERRORS: &[&str] = &[
    "journalctl",
    "--boot",
    "--priority=err",
    "--quiet",
    "--no-pager",
    "--output=json",
];
const SOURCES_NAMED: usize = 5;

/// A message the kernel logs as an error on a machine that has no error.
struct Harmless {
    message: &'static str,
    why: &'static str,
}

/// Whole messages, told apart only when the kernel itself logged them. An
/// entry is added when the cause was looked up, never to quiet a machine.
const HARMLESS: &[Harmless] = &[Harmless {
    message: "virt/tdx: TDX not supported by the host platform",
    why: "the processor cannot run Intel's encrypted guests, and nothing here asks it to",
}];

/// Messages of priority `err` and worse in the journal of this boot.
pub struct Journal;

fn harmless(entry: &Value) -> Option<&'static Harmless> {
    if entry.get("_TRANSPORT")?.as_str()? != "kernel" {
        return None;
    }
    let message = entry.get("MESSAGE")?.as_str()?;
    HARMLESS.iter().find(|known| known.message == message)
}

fn harmless_finding(known: &Harmless) -> Finding {
    Finding {
        id: JOURNAL_HARMLESS,
        severity: Severity::Info,
        evidence: format!(
            "the kernel logs `{}` as an error: {}",
            known.message, known.why
        ),
        fix: None,
    }
}

fn source_of(entry: &Value) -> String {
    ["_SYSTEMD_UNIT", "SYSLOG_IDENTIFIER", "_COMM"]
        .iter()
        .find_map(|name| entry.get(*name)?.as_str())
        .unwrap_or("unknown")
        .to_owned()
}

impl Check for Journal {
    fn id(&self) -> &'static str {
        "journal"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let output = context.host.query(READ_ERRORS)?.checked(READ_ERRORS)?;
        let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
        let mut known: BTreeMap<&str, &Harmless> = BTreeMap::new();
        for line in output.stdout_text().lines() {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            match harmless(&entry) {
                Some(found) => {
                    known.insert(found.message, found);
                }
                None => *by_source.entry(source_of(&entry)).or_default() += 1,
            }
        }
        let mut findings: Vec<Finding> = known.into_values().map(harmless_finding).collect();
        let total: usize = by_source.values().sum();
        if total == 0 {
            return Ok(findings);
        }
        let mut sources: Vec<(String, usize)> = by_source.into_iter().collect();
        sources.sort_by(|first, second| second.1.cmp(&first.1).then(first.0.cmp(&second.0)));
        let named: Vec<String> = sources
            .iter()
            .take(SOURCES_NAMED)
            .map(|(source, count)| format!("{source} ({count})"))
            .collect();
        let others = sources.len().saturating_sub(SOURCES_NAMED);
        let tail = if others > 0 {
            format!(" and {others} more")
        } else {
            String::new()
        };
        findings.push(Finding {
            id: JOURNAL_ERRORS,
            severity: Severity::Warning,
            evidence: format!(
                "{total} error messages in the journal since boot: {}{tail}",
                named.join(", ")
            ),
            fix: Some(Fix {
                hint: "Read the messages; one that repeats on every boot names something to repair"
                    .to_owned(),
                command: Some("journalctl --boot --priority=err --no-pager".to_owned()),
                auto: false,
            }),
        });
        Ok(findings)
    }
}
