//! What an operation would do, asked of the tool itself. Needs no rights.

use rachi_agent::{AgentError, ids};
use rachi_host::{Host, HostError, Output};
use rachi_pkg_core::engine::{SystemOp, SystemPackage, SystemPlan};
use rachi_pkg_core::errors::failed;
use rachi_pkg_core::types::BackendId;

use super::{change, query};

/// Changes nothing and refuses what the tool would refuse: a name nobody
/// has, a package others need.
pub fn plan<H: Host + ?Sized>(
    host: &mut H,
    operation: &SystemOp,
) -> Result<SystemPlan, AgentError> {
    match operation {
        SystemOp::Install { names } => plan_install(host, &words(names)),
        SystemOp::Remove { names } => plan_remove(host, &words(names)),
        SystemOp::Update => plan_update(host),
        SystemOp::InstallFiles { .. } => Err(files_deferred()),
    }
}

pub(crate) fn files_deferred() -> AgentError {
    AgentError::new(
        ids::MODULE_DEFERRED,
        "installing package files is not written yet",
    )
    .detail("module", "pkg.aur")
}

fn words(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

fn package(name: String, version: String) -> SystemPackage {
    SystemPackage { name, version }
}

fn plan_install<H: Host + ?Sized>(host: &mut H, names: &[&str]) -> Result<SystemPlan, AgentError> {
    let targets = query::parse_plan(&ask(host, &query::plan_install_command(names)?)?)?;
    let state = change::observe(host)?;
    Ok(SystemPlan {
        install: targets
            .into_iter()
            .filter(|target| !state.has(&target.name, &target.version))
            .map(|target| package(target.name, target.version))
            .collect(),
        mark: state
            .not_asked_for(names)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        complete: true,
        ..SystemPlan::default()
    })
}

fn plan_remove<H: Host + ?Sized>(host: &mut H, names: &[&str]) -> Result<SystemPlan, AgentError> {
    let targets = query::parse_removal_plan(&ask(host, &query::plan_remove_command(names)?)?)?;
    Ok(SystemPlan {
        remove: targets
            .into_iter()
            .map(|target| package(target.name, target.version))
            .collect(),
        complete: true,
        ..SystemPlan::default()
    })
}

fn plan_update<H: Host + ?Sized>(host: &mut H) -> Result<SystemPlan, AgentError> {
    let targets = query::parse_plan(&ask(host, &query::plan_upgrade_command(None)?)?)?;
    Ok(SystemPlan {
        install: targets
            .into_iter()
            .map(|target| package(target.name, target.version))
            .collect(),
        ..SystemPlan::default()
    })
}

fn ask<H: Host + ?Sized>(host: &mut H, argv: &[String]) -> Result<Output, AgentError> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    host.query(&words).map_err(|error: HostError| {
        failed(
            &BackendId::new(query::BACKEND).expect("the id is well formed"),
            &format!("{}: {}", error.operation(), error.cause()),
            false,
        )
    })
}
