//! The manifest, the system and the record of what was applied, compared.
//!
//! Three sides: what is wanted (`M`), what the backends report as installed
//! (`S`) and what rachi installed by the manifest (`A`). Without `A` an empty
//! manifest on a fresh system would mean "remove everything installed", the
//! base system included.

use std::collections::{BTreeMap, BTreeSet};

use rachi_agent::output_schema;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::manifest::{Applied, Manifest};
use crate::types::{BackendId, PkgInfo, PkgRef};

/// What differs between the manifest and the system, in a stable order:
/// backends by priority (see [`BackendId::priority`]), then names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Diff {
    /// Wanted and not installed.
    pub missing: Vec<PkgRef>,
    /// Taken out of the manifest, applied by rachi before, still installed.
    pub extra: Vec<PkgRef>,
    /// Installed neither by the manifest nor by rachi from it: the base
    /// system, what a person installed by hand. Never a difference.
    pub unmanaged: Vec<PkgRef>,
    /// Installed, but not as the manifest says.
    pub drift: Vec<Drift>,
    /// Sections of backends that are not enabled.
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DriftReason {
    /// The wanted version is not the one asked for, or installed.
    Version,
    /// The settings are not those that were applied.
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Drift {
    /// What the manifest wants.
    pub package: PkgRef,
    /// What it was compared with: the version asked for, or else the
    /// version installed.
    pub have: Option<String>,
    pub reasons: Vec<DriftReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Skipped {
    pub backend: BackendId,
    pub reason: String,
    /// The names the section wants.
    pub packages: Vec<String>,
}

impl Diff {
    /// The manifest and the system agree: nothing is missing, extra or
    /// drifting. What is unmanaged or skipped is not a difference.
    pub fn is_settled(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty() && self.drift.is_empty()
    }
}

type Key = (BackendId, String);

fn key_of(package: &PkgRef) -> Key {
    (package.backend.clone(), package.name.clone())
}

fn by_priority<Item>(items: &mut [Item], backend_and_name: impl Fn(&Item) -> (&BackendId, &str)) {
    items.sort_by(|left, right| {
        let (left_backend, left_name) = backend_and_name(left);
        let (right_backend, right_name) = backend_and_name(right);
        left_backend
            .priority()
            .cmp(&right_backend.priority())
            .then_with(|| left_name.cmp(right_name))
    });
}

pub(crate) fn sort_packages(packages: &mut [PkgRef]) {
    by_priority(packages, |package| (&package.backend, &package.name));
}

/// Compares the three sides. `installed` is what the enabled backends
/// report; a section of a backend outside `enabled` is skipped, not missing.
pub fn compare(
    manifest: &Manifest,
    installed: &[PkgInfo],
    applied: &Applied,
    enabled: &BTreeSet<BackendId>,
) -> Diff {
    let mut diff = Diff::default();
    let mut wanted: BTreeMap<Key, PkgRef> = BTreeMap::new();
    for section in manifest.sections() {
        if enabled.contains(&section.backend) {
            wanted.extend(
                section
                    .packages
                    .into_iter()
                    .map(|package| (key_of(&package), package)),
            );
        } else {
            diff.skipped
                .push(skipped(section.backend, &section.packages));
        }
    }
    let system: BTreeMap<Key, &PkgInfo> = installed
        .iter()
        .filter(|info| info.installed && enabled.contains(&info.backend))
        .map(|info| ((info.backend.clone(), info.name.clone()), info))
        .collect();
    let recorded: BTreeMap<Key, PkgRef> = applied
        .packages()
        .into_iter()
        .filter(|package| enabled.contains(&package.backend))
        .map(|package| (key_of(&package), package))
        .collect();

    for (key, package) in &wanted {
        match system.get(key) {
            None => diff.missing.push(package.clone()),
            Some(info) => {
                if let Some(drift) = drift_of(package, info, applied) {
                    diff.drift.push(drift);
                }
            }
        }
    }
    for (key, package) in &recorded {
        if !wanted.contains_key(key) && system.contains_key(key) {
            diff.extra.push(package.clone());
        }
    }
    for (key, info) in &system {
        if !wanted.contains_key(key) && !recorded.contains_key(key) {
            diff.unmanaged.push(info.package());
        }
    }
    sort_packages(&mut diff.missing);
    sort_packages(&mut diff.extra);
    sort_packages(&mut diff.unmanaged);
    by_priority(&mut diff.drift, |drift| {
        (&drift.package.backend, &drift.package.name)
    });
    by_priority(&mut diff.skipped, |skipped| (&skipped.backend, ""));
    diff
}

fn skipped(backend: BackendId, packages: &[PkgRef]) -> Skipped {
    Skipped {
        reason: format!(
            "the backend `{backend}` is not enabled: enable the module `{}`",
            backend.module()
        ),
        packages: packages
            .iter()
            .map(|package| package.name.clone())
            .collect(),
        backend,
    }
}

/// A version nobody can compare with is no drift: the plan would reinstall
/// it forever.
fn drift_of(wanted: &PkgRef, info: &PkgInfo, applied: &Applied) -> Option<Drift> {
    let have = info.requested.as_ref().or(info.version.as_ref());
    let mut reasons = Vec::new();
    if let (Some(version), Some(have)) = (&wanted.version, have)
        && version != have
    {
        reasons.push(DriftReason::Version);
    }
    if applied
        .get(&wanted.backend, &wanted.name)
        .is_some_and(|record| record.settings != wanted.settings)
    {
        reasons.push(DriftReason::Settings);
    }
    (!reasons.is_empty()).then(|| Drift {
        package: wanted.clone(),
        have: have.cloned(),
        reasons,
    })
}

/// The JSON Schema of the output of `rachi pkg diff`.
pub fn schema() -> Value {
    output_schema::<Diff>()
}
