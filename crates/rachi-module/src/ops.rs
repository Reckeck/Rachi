//! The plans of `enable` and `disable`. A plan is data: nothing here touches
//! the machine; whoever runs it opens the transaction for the system steps
//! and writes the lists.
//!
//! Choices where the spec leaves room: `enable` lists the missing
//! requirements as steps before the module itself and does not ask; `disable`
//! never takes dependants down with it, it refuses.

use rachi_agent::{AgentError, output_schema};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::enabled::{Enabled, Scope};
use crate::errors::{
    CONFLICT, HAS_FINDINGS, NOT_INSTALLED, PROTECTED, REQUIRED_BY, REQUIRES_CYCLE,
};
use crate::manifest::Kind;
use crate::registry::Registry;

/// The polkit action for changing the system's list.
pub const MANAGE_ACTION: &str = "org.rachi.module.manage";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Enable,
    Disable,
}

/// One change of one list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Step {
    pub module: String,
    pub change: Change,
    /// The list it changes.
    pub scope: Scope,
    /// Whether it must run inside a transaction: the system's steps do.
    pub transaction: bool,
    /// The polkit action it asks for; none for the user's steps.
    pub polkit_action: Option<String>,
}

impl Step {
    fn new(module: &str, change: Change) -> Self {
        let scope = Kind::of(module.split_once('.').map_or("", |(kind, _)| kind))
            .map_or(Scope::System, Scope::of);
        let system = scope == Scope::System;
        Self {
            module: module.to_owned(),
            change,
            scope,
            transaction: system,
            polkit_action: system.then(|| MANAGE_ACTION.to_owned()),
        }
    }
}

/// What happens to the data a module keeps (the apps of `pkg.flatpak`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DataFate {
    /// The module has none, or the plan is not a disable.
    None,
    /// It stays where it is; the default.
    Kept,
    /// It goes with the module, because it was asked for.
    Removed,
}

/// What the caller knows about the data of a module that is being disabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisableOptions {
    pub has_data: bool,
    pub remove_data: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Plan {
    pub module: String,
    pub change: Change,
    /// In the order to run them; empty when there is nothing to do.
    pub steps: Vec<Step>,
    pub data: DataFate,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Whether any step changes the system's list: then root, a
    /// transaction and the polkit action are needed.
    pub fn needs_system(&self) -> bool {
        self.steps.iter().any(|step| step.transaction)
    }
}

fn not_installed(address: &str, required_by: Option<&str>) -> AgentError {
    let error = AgentError::new(NOT_INSTALLED, format!("{address} is not installed"))
        .detail("module", address);
    match required_by {
        Some(holder) => error.detail("required_by", holder),
        None => error,
    }
}

/// The plan to enable `address`, with the requirements that are not enabled yet.
pub fn enable(registry: &Registry, enabled: &Enabled, address: &str) -> Result<Plan, AgentError> {
    let mut plan = Plan {
        module: address.to_owned(),
        change: Change::Enable,
        steps: Vec::new(),
        data: DataFate::None,
    };
    if registry.get(address).is_none() {
        return Err(not_installed(address, None));
    }
    if enabled.contains(address) {
        return Ok(plan);
    }
    let already = enabled.addresses();
    let mut order = Vec::new();
    resolve(
        registry,
        &already,
        address,
        None,
        &mut Vec::new(),
        &mut order,
    )?;
    for module in &order {
        let conflicting = already
            .iter()
            .chain(order.iter().filter(|other| *other != module))
            .find(|other| registry.conflicts(module, other));
        if let Some(other) = conflicting {
            return Err(
                AgentError::new(CONFLICT, format!("{module} conflicts with {other}"))
                    .detail("module", module.as_str())
                    .detail("with", other.as_str()),
            );
        }
    }
    plan.steps = order
        .iter()
        .map(|module| Step::new(module, Change::Enable))
        .collect();
    Ok(plan)
}

/// Depth first, requirements before the module that needs them.
fn resolve(
    registry: &Registry,
    enabled: &std::collections::BTreeSet<String>,
    address: &str,
    required_by: Option<&str>,
    way: &mut Vec<String>,
    order: &mut Vec<String>,
) -> Result<(), AgentError> {
    if enabled.contains(address) || order.iter().any(|known| known == address) {
        return Ok(());
    }
    if way.iter().any(|known| known == address) {
        let mut cycle = way.clone();
        cycle.push(address.to_owned());
        return Err(AgentError::new(
            REQUIRES_CYCLE,
            format!("requirements lead round: {}", cycle.join(" -> ")),
        )
        .detail("module", address)
        .detail("cycle", cycle));
    }
    let installed = registry
        .get(address)
        .ok_or_else(|| not_installed(address, required_by))?;
    if !installed.findings.is_empty() {
        let ids: Vec<String> = installed
            .findings
            .iter()
            .map(|found| found.id.name())
            .collect();
        return Err(AgentError::new(
            HAS_FINDINGS,
            format!("{address} has findings: {}", ids.join(", ")),
        )
        .detail("module", address)
        .detail("findings", ids));
    }
    way.push(address.to_owned());
    for required in &installed.manifest.requires {
        resolve(registry, enabled, required, Some(address), way, order)?;
    }
    way.pop();
    order.push(address.to_owned());
    Ok(())
}

/// The plan to disable `address`.
pub fn disable(
    registry: &Registry,
    enabled: &Enabled,
    address: &str,
    options: DisableOptions,
) -> Result<Plan, AgentError> {
    let mut plan = Plan {
        module: address.to_owned(),
        change: Change::Disable,
        steps: Vec::new(),
        data: DataFate::None,
    };
    let on = enabled.addresses();
    if !on.contains(address) {
        if registry.get(address).is_none() {
            return Err(not_installed(address, None));
        }
        return Ok(plan);
    }
    let kind = address.split_once('.').and_then(|(name, _)| Kind::of(name));
    let protected = |reason: &str| {
        AgentError::new(PROTECTED, format!("{address} stays: {reason}"))
            .detail("module", address)
            .detail("reason", reason)
    };
    match kind {
        Some(Kind::Fs) => return Err(protected("the filesystem of the root cannot be changed")),
        Some(Kind::Wm) if on.iter().filter(|other| other.starts_with("wm.")).count() == 1 => {
            return Err(protected("it is the only window manager enabled"));
        }
        _ => {}
    }
    let holders: Vec<String> = on
        .iter()
        .filter(|other| {
            registry.get(other).is_some_and(|installed| {
                installed
                    .manifest
                    .requires
                    .iter()
                    .any(|name| name == address)
            })
        })
        .cloned()
        .collect();
    if !holders.is_empty() {
        return Err(AgentError::new(
            REQUIRED_BY,
            format!("{address} is required by {}", holders.join(", ")),
        )
        .detail("module", address)
        .detail("required_by", holders));
    }
    plan.steps.push(Step::new(address, Change::Disable));
    plan.data = match (options.has_data, options.remove_data) {
        (false, _) => DataFate::None,
        (true, false) => DataFate::Kept,
        (true, true) => DataFate::Removed,
    };
    Ok(plan)
}

/// The JSON Schema of a plan, as `rachi module enable --dry-run --json` will print it.
pub fn schema() -> Value {
    output_schema::<Plan>()
}
