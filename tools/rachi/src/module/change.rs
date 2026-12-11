//! `rachi module enable` and `rachi module disable`: the plan of `rachi-module`
//! run against the two lists.
//!
//! The system's list is a change of the system: root, the guard of
//! `rachi-tx`, and the file joins the open transaction before it is written.
//! The user's list is the user's own file: no root, no transaction. Nothing
//! here starts or stops a service.

use rachi_agent::{AgentError, Report, ids};
use rachi_module::enabled::Scope;
use rachi_module::ops::{self, Change, DisableOptions, MANAGE_ACTION, Plan, Step};
use rachi_snap::ConfigId;
use rachi_tx::{Condition, Transactions};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::{Modules, load, printed, require_address};
use crate::Environment;

/// What `rachi module enable` and `rachi module disable` print.
#[derive(Serialize, JsonSchema)]
pub struct Changed {
    /// Nothing was written: this is what would change.
    pub dry_run: bool,
    /// The steps taken, in order: the requirements an enable brought in first,
    /// the module last. No steps: the module was in the wanted state already.
    pub plan: Plan,
}

fn plan_for(modules: &Modules, change: Change, address: &str) -> Result<Plan, AgentError> {
    match change {
        Change::Enable => ops::enable(&modules.registry, &modules.enabled, address),
        Change::Disable => ops::disable(
            &modules.registry,
            &modules.enabled,
            address,
            DisableOptions::default(),
        ),
    }
}

fn steps_in(plan: &Plan, scope: Scope) -> impl Iterator<Item = &Step> {
    plan.steps.iter().filter(move |step| step.scope == scope)
}

fn needs_root() -> AgentError {
    AgentError::new(
        ids::AUTH_REQUIRED,
        "this changes the system's list of modules: run it as root (the polkit way comes with the helper)",
    )
    .detail("action", MANAGE_ACTION)
}

fn refuse_root_for_the_users_list(address: &str) -> AgentError {
    AgentError::invalid_input(
        "this changes the user's list of modules and root's list is not meant: run it without sudo, as the user",
    )
    .detail("argument", "module")
    .detail("value", address)
    .detail("expected", "run as the user whose list is meant")
}

fn no_home() -> AgentError {
    AgentError::internal(
        "a user's module is kept in the user's own list, and neither HOME nor XDG_CONFIG_HOME \
         says where it is",
    )
}

/// The refusals that depend on who runs the command; the dry run gives them too.
fn check_rights(plan: &Plan, modules: &Modules, address: &str, uid: u32) -> Result<(), AgentError> {
    if plan.needs_system() && uid != 0 {
        return Err(needs_root());
    }
    if steps_in(plan, Scope::User).next().is_some() {
        if uid == 0 {
            return Err(refuse_root_for_the_users_list(address));
        }
        if !modules.user_list_read {
            return Err(no_home());
        }
    }
    Ok(())
}

/// The system's list is changed under the guard of the transactions, and joins
/// the open one, so that a rollback takes the change back.
fn guard_system(environment: &Environment) -> Result<(), AgentError> {
    let snapshots = environment.snapshots()?;
    let transactions = Transactions::new(&*snapshots, environment.host()?, &environment.system);
    transactions.guard_mutation()?;
    if matches!(transactions.condition()?, Condition::Open(_)) {
        transactions.track(&ConfigId::root(), &[environment.system.modules_config()])?;
    }
    Ok(())
}

fn write(plan: &Plan, mut modules: Modules, environment: &Environment) -> Result<(), AgentError> {
    if plan.needs_system() {
        guard_system(environment)?;
    }
    let mut host = environment.host()?;
    for scope in [Scope::System, Scope::User] {
        let mut changed = false;
        for step in steps_in(plan, scope) {
            let file = modules.enabled.file_mut(scope);
            changed |= match step.change {
                Change::Enable => file.add(&step.module),
                Change::Disable => file.remove(&step.module),
            };
        }
        if changed {
            modules.enabled.file(scope).write(&mut host)?;
        }
    }
    Ok(())
}

pub fn run(
    change: Change,
    address: &str,
    dry_run: bool,
    environment: &Environment,
) -> Result<Report<Value>, AgentError> {
    require_address(address)?;
    let modules = load(environment)?;
    let plan = plan_for(&modules, change, address)?;
    if !plan.is_empty() {
        check_rights(
            &plan,
            &modules,
            address,
            environment.reader().effective_uid(),
        )?;
        if !dry_run {
            write(&plan, modules, environment)?;
        }
    }
    let changed = Changed { dry_run, plan };
    Ok(Report::ok(
        printed(&changed)?,
        super::render::changed(&changed),
    ))
}
