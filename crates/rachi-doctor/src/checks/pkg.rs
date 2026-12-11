use rachi_host::Host;
use rachi_module::enabled::Enabled;
use rachi_module::manifest::FindingId;
use rachi_module::registry::{Installed, Registry};
use rachi_paths::UserPaths;
use rachi_pkg_core::errors::{APPLIED_INVALID, MANIFEST_INVALID as MANIFEST_ERROR};
use rachi_pkg_core::manifest::{Applied, Manifest};
use rachi_pkg_core::types::{CONTRACT_VERSION, MODULE_KIND};

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const MODULE_DISABLED_SECTION: &str = "pkg.module_disabled_section";
pub const BACKEND_INCOMPATIBLE: &str = "pkg.backend_incompatible";
pub const MANIFEST_INVALID: &str = "pkg.manifest_invalid";

/// The user's package manifest, the record of what was applied and the
/// package modules they enable. Without a home directory there is nothing
/// to look at and nothing is said.
pub struct PackageManifest;

fn unreadable(path: &str, reason: &str) -> Finding {
    Finding {
        id: MANIFEST_INVALID,
        severity: Severity::Critical,
        evidence: format!("{path}: {reason}"),
        fix: Some(Fix {
            hint: "Correct the file; `rachi pkg` commands refuse to run while it cannot be read. \
                   The record of what was applied may be deleted, at the price of forgetting what \
                   was removed from the manifest since"
                .to_owned(),
            command: None,
            auto: false,
        }),
    }
}

/// The manifest, or the finding for a file that is there and is not valid;
/// any other failure to read a file is the check's own.
fn read_files(
    host: &mut dyn Host,
    user: &UserPaths,
) -> Result<Result<Manifest, Finding>, CheckError> {
    let mut host = host;
    let manifest_path = user.packages_manifest();
    let applied_path = user.packages_applied();
    let manifest = match Manifest::read(&mut host, &manifest_path) {
        Ok(manifest) => manifest,
        Err(error) if error.id() == MANIFEST_ERROR.id => {
            return Ok(Err(unreadable(
                &manifest_path.display().to_string(),
                error.message(),
            )));
        }
        Err(error) => return Err(error.into()),
    };
    match Applied::read(&mut host, &applied_path) {
        Ok(_) => Ok(Ok(manifest)),
        Err(error) if error.id() == APPLIED_INVALID.id => Ok(Err(unreadable(
            &applied_path.display().to_string(),
            error.message(),
        ))),
        Err(error) => Err(error.into()),
    }
}

fn disabled_sections(manifest: &Manifest, enabled: &Enabled) -> Vec<Finding> {
    manifest
        .sections()
        .into_iter()
        .filter(|section| !section.backend.is_system())
        .filter(|section| !enabled.contains(&section.backend.module()))
        .map(|section| {
            let module = section.backend.module();
            Finding {
                id: MODULE_DISABLED_SECTION,
                severity: Severity::Warning,
                evidence: format!(
                    "the manifest has a section `{}` with {} package(s) and the module {module} is not enabled: `rachi pkg sync` skips it",
                    section.backend,
                    section.packages.len()
                ),
                fix: Some(Fix {
                    hint: "Enable the module, or remove the section from the manifest".to_owned(),
                    command: Some(format!("rachi module enable {module}")),
                    auto: false,
                }),
            }
        })
        .collect()
}

fn incompatibility(installed: &Installed) -> Option<String> {
    let mut reasons = Vec::new();
    let contract = installed.manifest.contract;
    if contract != CONTRACT_VERSION {
        reasons.push(format!(
            "contract {contract}, this system speaks {CONTRACT_VERSION}"
        ));
    }
    let unknown: Vec<&str> = installed
        .findings
        .iter()
        .filter(|finding| finding.id == FindingId::UnknownCap)
        .map(|finding| finding.evidence.as_str())
        .collect();
    if !unknown.is_empty() {
        reasons.push(format!(
            "capabilities outside the registry: {}",
            unknown.join(", ")
        ));
    }
    (!reasons.is_empty()).then(|| reasons.join("; "))
}

fn incompatible_backends(registry: &Registry, enabled: &Enabled) -> Vec<Finding> {
    let prefix = format!("{MODULE_KIND}.");
    enabled
        .addresses()
        .iter()
        .filter(|address| address.starts_with(&prefix))
        .filter_map(|address| {
            let installed = registry.get(address)?;
            let reason = incompatibility(installed)?;
            Some(Finding {
                id: BACKEND_INCOMPATIBLE,
                severity: Severity::Warning,
                evidence: format!("{address}: {reason}"),
                fix: Some(Fix {
                    hint: "Install a version of the module that fits this system, or disable it"
                        .to_owned(),
                    command: Some(format!("rachi module disable {address}")),
                    auto: false,
                }),
            })
        })
        .collect()
}

impl Check for PackageManifest {
    fn id(&self) -> &'static str {
        "pkg.manifest"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let Some(user) = context.user else {
            return Ok(Vec::new());
        };
        let manifest = match read_files(&mut *context.host, user)? {
            Ok(manifest) => manifest,
            Err(finding) => return Ok(vec![finding]),
        };
        let mut host = &mut *context.host;
        let enabled = Enabled::read(&mut host, context.paths, user)?;
        let registry = Registry::read(&mut host, context.paths)?;
        let mut findings = disabled_sections(&manifest, &enabled);
        findings.extend(incompatible_backends(&registry, &enabled));
        Ok(findings)
    }
}
