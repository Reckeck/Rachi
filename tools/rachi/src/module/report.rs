//! What `rachi module list` and `rachi module info` print.

use rachi_agent::AgentError;
use rachi_module::enabled::Scope;
use rachi_module::errors::NOT_INSTALLED;
use rachi_module::manifest::{Finding, Kind, Manifest};
use rachi_module::registry::{Broken, Installed, SetFinding};
use schemars::JsonSchema;
use serde::Serialize;

use super::Modules;

/// An installed module in the list.
#[derive(Serialize, JsonSchema)]
pub struct Listed {
    /// `<kind>.<id>`
    pub address: String,
    /// The manifest's file, relative to the modules directory.
    pub path: String,
    pub contract: u32,
    pub caps: Vec<String>,
    pub enabled: bool,
    /// The lists that name it: the system's, the user's, or both.
    pub enabled_in: Vec<Scope>,
    pub findings: Vec<Finding>,
}

/// A module an enabled list names and no manifest declares.
#[derive(Serialize, JsonSchema)]
pub struct Missing {
    pub address: String,
    pub enabled_in: Vec<Scope>,
}

/// What `rachi module list --json` prints.
#[derive(Serialize, JsonSchema)]
pub struct Listing {
    /// Whether the user's list was read; without a home only the system's is.
    pub user_list_read: bool,
    /// Installed modules, by address.
    pub modules: Vec<Listed>,
    /// Enabled and not installed, by address.
    pub missing: Vec<Missing>,
    /// Files that gave no manifest.
    pub broken: Vec<Broken>,
    /// What is wrong with the modules taken together.
    pub findings: Vec<SetFinding>,
}

/// What `rachi module info --json` prints.
#[derive(Serialize, JsonSchema)]
pub struct Described {
    pub address: String,
    pub path: String,
    pub manifest: Manifest,
    pub enabled: bool,
    pub enabled_in: Vec<Scope>,
    /// Whether the user's list was read; without a home only the system's is.
    pub user_list_read: bool,
    /// The findings of the manifest and of its place.
    pub findings: Vec<Finding>,
    /// The findings over the set that are about this module.
    pub set_findings: Vec<SetFinding>,
    /// The installed modules whose `requires` names it.
    pub required_by: Vec<String>,
    /// The modules it conflicts with: those it declares and those that declare it.
    pub conflicts_with: Vec<String>,
}

fn enabled_in(modules: &Modules, address: &str) -> Vec<Scope> {
    [Scope::System, Scope::User]
        .into_iter()
        .filter(|scope| {
            modules
                .enabled
                .file(*scope)
                .modules()
                .iter()
                .any(|enabled| enabled == address)
        })
        .collect()
}

fn kind_of_address(address: &str) -> &str {
    address.split_once('.').map_or("", |(kind, _)| kind)
}

fn of_kind(address: &str, kind: Option<Kind>) -> bool {
    kind.is_none_or(|kind| kind_of_address(address) == kind.name())
}

fn broken_of_kind(broken: &Broken, kind: Option<Kind>) -> bool {
    kind.is_none_or(|kind| broken.path.split('/').next() == Some(kind.name()))
}

fn listed(modules: &Modules, installed: &Installed) -> Listed {
    let address = installed.manifest.address();
    let enabled_in = enabled_in(modules, &address);
    Listed {
        address,
        path: installed.path.clone(),
        contract: installed.manifest.contract,
        caps: installed.manifest.caps.clone(),
        enabled: !enabled_in.is_empty(),
        enabled_in,
        findings: installed.findings.clone(),
    }
}

impl Listing {
    pub fn build(modules: &Modules, kind: Option<Kind>) -> Self {
        let mut installed: Vec<Listed> = modules
            .registry
            .modules
            .iter()
            .filter(|found| of_kind(&found.manifest.address(), kind))
            .map(|found| listed(modules, found))
            .collect();
        installed.sort_by(|first, second| first.address.cmp(&second.address));
        let missing = modules
            .enabled
            .addresses()
            .into_iter()
            .filter(|address| of_kind(address, kind) && modules.registry.get(address).is_none())
            .map(|address| Missing {
                enabled_in: enabled_in(modules, &address),
                address,
            })
            .collect();
        Self {
            user_list_read: modules.user_list_read,
            modules: installed,
            missing,
            broken: modules
                .registry
                .broken
                .iter()
                .filter(|broken| broken_of_kind(broken, kind))
                .cloned()
                .collect(),
            findings: modules
                .registry
                .check(&modules.enabled)
                .into_iter()
                .filter(|found| of_kind(&found.module, kind))
                .collect(),
        }
    }
}

impl Described {
    pub fn build(modules: &Modules, address: &str) -> Result<Self, AgentError> {
        let installed = modules.registry.get(address).ok_or_else(|| {
            AgentError::new(NOT_INSTALLED, format!("{address} is not installed"))
                .detail("module", address)
        })?;
        let enabled_in = enabled_in(modules, address);
        let mut required_by: Vec<String> = modules
            .registry
            .modules
            .iter()
            .filter(|other| other.manifest.requires.iter().any(|name| name == address))
            .map(|other| other.manifest.address())
            .collect();
        required_by.sort();
        let mut conflicts_with: Vec<String> = modules
            .registry
            .modules
            .iter()
            .map(|other| other.manifest.address())
            .filter(|other| other != address && modules.registry.conflicts(address, other))
            .chain(
                installed
                    .manifest
                    .conflicts
                    .iter()
                    .filter(|name| *name != address)
                    .cloned(),
            )
            .collect();
        conflicts_with.sort();
        conflicts_with.dedup();
        Ok(Self {
            address: address.to_owned(),
            path: installed.path.clone(),
            manifest: installed.manifest.clone(),
            enabled: !enabled_in.is_empty(),
            enabled_in,
            user_list_read: modules.user_list_read,
            findings: installed.findings.clone(),
            set_findings: modules
                .registry
                .check(&modules.enabled)
                .into_iter()
                .filter(|found| found.module == address)
                .collect(),
            required_by,
            conflicts_with,
        })
    }
}
