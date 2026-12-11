//! The modules that are enabled and the packages the manifest wants.
//!
//! Only files are read: the lists of enabled modules, the manifests of the
//! installed ones, the package manifest and the record of what was applied.

use std::collections::BTreeMap;

use rachi_host::Host;
use rachi_module::enabled::{Enabled, Scope};
use rachi_module::registry::Registry;
use rachi_paths::{SystemPaths, UserPaths};
use rachi_pkg_core::manifest::{Applied, Manifest};
use rachi_pkg_core::types::BackendId;
use schemars::JsonSchema;
use serde::Serialize;

const NO_USER: &str = "no home directory is known, so the user's files cannot be read";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Modules {
    /// The system's list first, then the user's; each in the order of its file.
    pub enabled: Vec<EnabledModule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct EnabledModule {
    /// `<kind>.<id>`.
    pub address: String,
    /// Whose list it is in.
    pub scope: Scope,
    /// The version of the kind's contract its manifest names; `null` when no
    /// manifest of this module is installed.
    pub contract: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Packages {
    /// Every backend the manifest or the record mentions, the system's own
    /// first.
    pub backends: Vec<BackendPackages>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct BackendPackages {
    pub backend: BackendId,
    /// Packages the manifest wants.
    pub wanted: usize,
    /// Packages the record says `rachi` installed by the manifest.
    pub applied: usize,
}

pub(crate) fn modules(
    host: &mut dyn Host,
    paths: &SystemPaths,
    user: Option<&UserPaths>,
) -> Result<Modules, String> {
    let user = user.ok_or(NO_USER)?;
    let mut host = host;
    let enabled = Enabled::read(&mut host, paths, user).map_err(|cause| cause.to_string())?;
    let registry = Registry::read(&mut host, paths).map_err(|cause| cause.to_string())?;
    let enabled = [Scope::System, Scope::User]
        .into_iter()
        .flat_map(|scope| {
            enabled
                .file(scope)
                .modules()
                .into_iter()
                .map(move |address| (scope, address))
        })
        .map(|(scope, address)| EnabledModule {
            contract: registry
                .get(&address)
                .map(|installed| installed.manifest.contract),
            address,
            scope,
        })
        .collect();
    Ok(Modules { enabled })
}

pub(crate) fn packages(host: &mut dyn Host, user: Option<&UserPaths>) -> Result<Packages, String> {
    let user = user.ok_or(NO_USER)?;
    let mut host = host;
    let manifest =
        Manifest::read(&mut host, &user.packages_manifest()).map_err(|cause| cause.to_string())?;
    let applied =
        Applied::read(&mut host, &user.packages_applied()).map_err(|cause| cause.to_string())?;
    let mut counts: BTreeMap<BackendId, (usize, usize)> = BTreeMap::new();
    for section in manifest.sections() {
        counts.entry(section.backend).or_default().0 += section.packages.len();
    }
    for package in applied.packages() {
        counts.entry(package.backend).or_default().1 += 1;
    }
    let mut backends: Vec<BackendPackages> = counts
        .into_iter()
        .map(|(backend, (wanted, applied))| BackendPackages {
            backend,
            wanted,
            applied,
        })
        .collect();
    backends.sort_by(|first, second| first.backend.priority().cmp(&second.backend.priority()));
    Ok(Packages { backends })
}
