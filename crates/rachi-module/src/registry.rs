//! The manifests installed on the system, and what is wrong with them as a set.
//!
//! One directory per kind under `modules_dir`, one `<id>.toml` in it. Reading
//! never fails for what a file says: a broken file, a file in the wrong
//! place and a second claim on one address are findings, and the rest is
//! read all the same. Order is by path, so it does not change between runs.

use std::collections::{BTreeMap, BTreeSet};

use rachi_agent::{AgentError, output_schema};
use rachi_host::Host;
use rachi_paths::SystemPaths;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::enabled::Enabled;
use crate::errors::from_host;
use crate::manifest::{Finding, FindingId, Kind, Manifest, finding};

const EXTENSION: &str = ".toml";

/// A manifest that was read.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Installed {
    /// Where it lies, relative to the modules directory: `pkg/flatpak.toml`.
    pub path: String,
    pub manifest: Manifest,
    /// The findings of the manifest and of its place; empty when it may be
    /// enabled.
    pub findings: Vec<Finding>,
}

/// A file or directory that gave no manifest.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Broken {
    pub path: String,
    pub finding: Finding,
}

/// What is installed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct Registry {
    pub modules: Vec<Installed>,
    pub broken: Vec<Broken>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub enum SetFindingId {
    /// `requires` names a module nobody installed.
    #[serde(rename = "module.requires_missing")]
    RequiresMissing,
    /// `requires` leads back to the module itself.
    #[serde(rename = "module.requires_cycle")]
    RequiresCycle,
    /// A module of the enabled lists is not installed.
    #[serde(rename = "module.enabled_missing")]
    EnabledMissing,
    /// Two enabled modules, one of which declares the other a conflict.
    #[serde(rename = "module.conflict")]
    Conflict,
    /// An enabled module whose requirement is not enabled.
    #[serde(rename = "module.requires_disabled")]
    RequiresDisabled,
    /// An enabled module whose manifest has findings.
    #[serde(rename = "module.enabled_invalid")]
    EnabledInvalid,
}

/// Something wrong with the modules taken together.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct SetFinding {
    pub id: SetFindingId,
    /// The module the finding is about, `<kind>.<id>`.
    pub module: String,
    /// The other module, or the way round a cycle.
    pub evidence: String,
}

fn set_finding(id: SetFindingId, module: &str, evidence: impl Into<String>) -> SetFinding {
    SetFinding {
        id,
        module: module.to_owned(),
        evidence: evidence.into(),
    }
}

impl Registry {
    pub fn read(host: &mut impl Host, paths: &SystemPaths) -> Result<Self, AgentError> {
        let root = paths.modules_dir();
        let mut registry = Self::default();
        let Some(names) = host.list(&root).map_err(from_host)? else {
            return Ok(registry);
        };
        for name in names {
            let Some(kind) = Kind::of(&name) else {
                registry.broken.push(Broken {
                    finding: finding(FindingId::UnknownKind, &name),
                    path: name,
                });
                continue;
            };
            let directory = root.join(&name);
            let files = host
                .list(&directory)
                .map_err(from_host)?
                .unwrap_or_default();
            for file in files {
                let Some(id) = file.strip_suffix(EXTENSION) else {
                    continue;
                };
                let path = format!("{name}/{file}");
                let Some(bytes) = host.read(&directory.join(&file)).map_err(from_host)? else {
                    continue;
                };
                registry.admit(kind, id, path, &bytes);
            }
        }
        registry.mark_duplicates();
        Ok(registry)
    }

    fn admit(&mut self, kind: Kind, id: &str, path: String, bytes: &[u8]) {
        let parsed = std::str::from_utf8(bytes)
            .map_err(|_| finding(FindingId::Invalid, "not UTF-8"))
            .and_then(Manifest::parse);
        let manifest = match parsed {
            Ok(manifest) => manifest,
            Err(finding) => {
                self.broken.push(Broken { path, finding });
                return;
            }
        };
        let mut findings = manifest.check();
        if manifest.kind != kind.name() || manifest.id != id {
            findings.push(finding(
                FindingId::Misplaced,
                format!("{path} declares {}", manifest.address()),
            ));
        }
        self.modules.push(Installed {
            path,
            manifest,
            findings,
        });
    }

    fn mark_duplicates(&mut self) {
        let mut paths_by_address: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for installed in &self.modules {
            paths_by_address
                .entry(installed.manifest.address())
                .or_default()
                .push(installed.path.clone());
        }
        for installed in &mut self.modules {
            let paths = &paths_by_address[&installed.manifest.address()];
            if paths.len() > 1 {
                installed
                    .findings
                    .push(finding(FindingId::Duplicate, paths.join(", ")));
            }
        }
    }

    /// The manifest installed for an address; of two claims, the first by
    /// path (both carry a finding).
    pub fn get(&self, address: &str) -> Option<&Installed> {
        self.modules
            .iter()
            .find(|installed| installed.manifest.address() == address)
    }

    /// Everything wrong with the set, with `enabled` as the second half. The
    /// findings of single manifests are on `Installed`, not repeated here.
    pub fn check(&self, enabled: &Enabled) -> Vec<SetFinding> {
        let enabled = enabled.addresses();
        let mut findings = BTreeSet::new();
        for installed in &self.modules {
            let manifest = &installed.manifest;
            let address = manifest.address();
            for required in &manifest.requires {
                if self.get(required).is_none() {
                    findings.insert(set_finding(
                        SetFindingId::RequiresMissing,
                        &address,
                        required,
                    ));
                }
            }
            if let Some(cycle) = self.cycle_through(&address) {
                findings.insert(set_finding(
                    SetFindingId::RequiresCycle,
                    &address,
                    cycle.join(" -> "),
                ));
            }
        }
        for address in &enabled {
            let Some(installed) = self.get(address) else {
                findings.insert(set_finding(SetFindingId::EnabledMissing, address, ""));
                continue;
            };
            if !installed.findings.is_empty() {
                let ids: Vec<String> = installed
                    .findings
                    .iter()
                    .map(|found| found.id.name())
                    .collect();
                findings.insert(set_finding(
                    SetFindingId::EnabledInvalid,
                    address,
                    ids.join(", "),
                ));
            }
            for required in &installed.manifest.requires {
                if !enabled.contains(required) {
                    findings.insert(set_finding(
                        SetFindingId::RequiresDisabled,
                        address,
                        required,
                    ));
                }
            }
            for other in enabled.iter().filter(|other| *other != address) {
                if self.conflicts(address, other) {
                    let (first, second) = if address < other {
                        (address, other)
                    } else {
                        (other, address)
                    };
                    findings.insert(set_finding(SetFindingId::Conflict, first, second));
                }
            }
        }
        findings.into_iter().collect()
    }

    /// Whether either of the two declares the other a conflict.
    pub fn conflicts(&self, first: &str, second: &str) -> bool {
        let declares = |holder: &str, other: &str| {
            self.get(holder).is_some_and(|installed| {
                installed
                    .manifest
                    .conflicts
                    .iter()
                    .any(|name| name == other)
            })
        };
        declares(first, second) || declares(second, first)
    }

    /// The way from a module through `requires` back to itself: the
    /// modules in order, the first repeated at the end.
    pub fn cycle_through(&self, address: &str) -> Option<Vec<String>> {
        let mut way = vec![address.to_owned()];
        let mut seen = BTreeSet::new();
        self.walk_back_to(address, &mut way, &mut seen)
            .then_some(way)
    }

    fn walk_back_to(&self, goal: &str, way: &mut Vec<String>, seen: &mut BTreeSet<String>) -> bool {
        let current = way.last().cloned().unwrap_or_default();
        let Some(installed) = self.get(&current) else {
            return false;
        };
        for required in &installed.manifest.requires {
            if required == goal {
                way.push(required.clone());
                return true;
            }
            if seen.insert(required.clone()) {
                way.push(required.clone());
                if self.walk_back_to(goal, way, seen) {
                    return true;
                }
                way.pop();
            }
        }
        false
    }
}

/// The JSON Schema of what `rachi module list --json` will hold.
pub fn schema() -> Value {
    output_schema::<Registry>()
}

/// The JSON Schema of the findings over the set.
pub fn findings_schema() -> Value {
    output_schema::<Vec<SetFinding>>()
}
