//! The text a person reads for `rachi module list` and `rachi module info`.

use rachi_module::enabled::Scope;
use rachi_module::manifest::{Finding, Kind};
use rachi_module::registry::SetFinding;
use serde::Serialize;
use serde_json::Value;

use rachi_module::ops::{Change, Step};

use super::change::Changed;
use super::report::{Described, Listing};

const NO_USER_LIST: &str = "no home directory: only the system's list of enabled modules was read";

fn word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn joined<Item>(items: &[Item], name: impl Fn(&Item) -> String, none: &str) -> String {
    if items.is_empty() {
        return none.to_owned();
    }
    items.iter().map(name).collect::<Vec<_>>().join(", ")
}

fn scopes(scopes: &[Scope]) -> String {
    joined(scopes, |scope| word(scope), "no")
}

fn finding_ids(findings: &[Finding]) -> String {
    joined(findings, |found| word(found.id), "-")
}

fn set_finding_line(found: &SetFinding) -> String {
    format!("{}  {}  {}", word(found.id), found.module, found.evidence)
        .trim_end()
        .to_owned()
}

/// Columns padded to the widest cell; the last one is left as it is.
fn table(rows: &[Vec<String>]) -> Vec<String> {
    let columns = rows.first().map_or(0, Vec::len);
    let widths: Vec<usize> = (0..columns)
        .map(|column| rows.iter().map(|row| row[column].len()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect()
}

pub fn listing(listing: &Listing, kind: Option<Kind>) -> String {
    let mut lines = Vec::new();
    if listing.modules.is_empty() {
        lines.push(kind.map_or_else(
            || "no modules are installed".to_owned(),
            |kind| format!("no {} modules are installed", kind.name()),
        ));
    } else {
        let mut rows = vec![vec![
            "MODULE".to_owned(),
            "ENABLED".to_owned(),
            "CAPS".to_owned(),
            "FINDINGS".to_owned(),
        ]];
        rows.extend(listing.modules.iter().map(|listed| {
            vec![
                listed.address.clone(),
                scopes(&listed.enabled_in),
                joined(&listed.caps, Clone::clone, "-"),
                finding_ids(&listed.findings),
            ]
        }));
        lines.extend(table(&rows));
    }
    if !listing.missing.is_empty() {
        lines.push(String::new());
        lines.push("enabled but not installed:".to_owned());
        for missing in &listing.missing {
            lines.push(format!(
                "  {}  (in the {} list)",
                missing.address,
                scopes(&missing.enabled_in)
            ));
        }
    }
    if !listing.broken.is_empty() {
        lines.push(String::new());
        lines.push("files that are not manifests:".to_owned());
        for broken in &listing.broken {
            lines.push(format!(
                "  {}  {}  {}",
                broken.path,
                word(broken.finding.id),
                broken.finding.evidence
            ));
        }
    }
    if !listing.findings.is_empty() {
        lines.push(String::new());
        lines.push("findings over the set:".to_owned());
        lines.extend(
            listing
                .findings
                .iter()
                .map(|found| format!("  {}", set_finding_line(found))),
        );
    }
    if !listing.user_list_read {
        lines.push(String::new());
        lines.push(NO_USER_LIST.to_owned());
    }
    lines.join("\n")
}

pub fn described(described: &Described) -> String {
    let manifest = &described.manifest;
    let mut lines = vec![
        format!("{}  ({})", described.address, described.path),
        format!("contract:  {}", manifest.contract),
        format!("caps:  {}", joined(&manifest.caps, Clone::clone, "-")),
        format!("enabled:  {}", scopes(&described.enabled_in)),
        format!(
            "requires:  {}",
            joined(&manifest.requires, Clone::clone, "-")
        ),
        format!(
            "required by:  {}",
            joined(&described.required_by, Clone::clone, "-")
        ),
        format!(
            "conflicts with:  {}",
            joined(&described.conflicts_with, Clone::clone, "-")
        ),
        format!(
            "polkit actions:  {}",
            joined(&manifest.polkit_actions, Clone::clone, "-")
        ),
    ];
    for found in &described.findings {
        lines.push(format!("finding  {}  {}", word(found.id), found.evidence));
    }
    for found in &described.set_findings {
        lines.push(format!("finding  {}", set_finding_line(found)));
    }
    if !described.user_list_read {
        lines.push(NO_USER_LIST.to_owned());
    }
    lines.join("\n")
}

fn step_line(step: &Step, target: &str, dry_run: bool) -> String {
    let verb = match (step.change, dry_run) {
        (Change::Enable, false) => "enabled",
        (Change::Enable, true) => "would enable",
        (Change::Disable, false) => "disabled",
        (Change::Disable, true) => "would disable",
    };
    let list = word(step.scope);
    if step.module == target {
        format!("{verb} {} ({list} list)", step.module)
    } else {
        format!("{verb} {} ({list} list, required by {target})", step.module)
    }
}

pub fn changed(changed: &Changed) -> String {
    let plan = &changed.plan;
    if plan.is_empty() {
        let state = match plan.change {
            Change::Enable => "enabled",
            Change::Disable => "disabled",
        };
        return format!("{} is {state} already", plan.module);
    }
    plan.steps
        .iter()
        .map(|step| step_line(step, &plan.module, changed.dry_run))
        .collect::<Vec<_>>()
        .join("\n")
}
