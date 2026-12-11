//! Which backend and which package a name means. Every name is resolved
//! before anything is changed.

use std::collections::BTreeMap;

use rachi_agent::{AgentError, ids};
use rachi_host::Host;
use serde_json::{Map, Value};

use super::change::{InstallRequest, RemoveRequest, UpdateRequest};
use super::report::Unavailable;
use super::{Engine, Installed};
use crate::backend::Result;
use crate::errors;
use crate::manifest::{Applied, Manifest, Shape};
use crate::plan::{self, ChooseError};
use crate::types::{BackendId, PkgRef};

fn candidates_of(packages: &[PkgRef]) -> Value {
    serde_json::to_value(packages).unwrap_or_default()
}

fn ambiguous(name: &str, candidates: &[PkgRef]) -> AgentError {
    AgentError::new(
        ids::INPUT_INVALID,
        format!("`{name}` is offered by more than one source: say which with --via"),
    )
    .detail("argument", "name")
    .detail("value", name)
    .detail("expected", candidates_of(candidates))
}

fn missing(backends: &[BackendId], name: &str, not_asked: &str) -> AgentError {
    let asked: Vec<&str> = backends.iter().map(BackendId::as_str).collect();
    let asked = asked.join(",");
    AgentError::new(
        errors::NOT_FOUND,
        format!("no source has a package `{name}`{not_asked}"),
    )
    .detail("backend", asked)
    .detail("package", name)
}

fn unique(names: &[String]) -> Vec<&String> {
    let mut seen = Vec::new();
    for name in names {
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}

/// The settings of a `packages` section are the section's: one more
/// package cannot bring its own.
fn shared_settings(manifest: &Manifest, backend: &BackendId) -> Option<Map<String, Value>> {
    manifest
        .sections()
        .into_iter()
        .find(|section| section.backend == *backend && section.shape == Shape::Packages)
        .and_then(|section| section.packages.into_iter().next())
        .map(|package| package.settings)
}

fn settings_for(
    manifest: &Manifest,
    backend: &BackendId,
    asked: &Map<String, Value>,
) -> Result<Map<String, Value>> {
    let Some(shared) = shared_settings(manifest, backend) else {
        return Ok(asked.clone());
    };
    if asked.is_empty() || *asked == shared {
        return Ok(shared);
    }
    Err(AgentError::new(
        ids::INPUT_INVALID,
        format!(
            "the section of `{backend}` in the manifest has settings of its own for all its \
             packages; these differ"
        ),
    )
    .detail("argument", "settings")
    .detail("value", Value::Object(asked.clone()))
    .detail("expected", Value::Object(shared)))
}

/// The package of each name, from the backend of `--via` or the one the
/// catalogues say (`plan::choose`). With them the sources that could not
/// answer: a choice made without one of them must not look complete.
pub(super) fn install_targets<H: Host>(
    engine: &Engine<H>,
    manifest: &Manifest,
    request: &InstallRequest,
) -> Result<(Vec<PkgRef>, Vec<Unavailable>)> {
    let backends = engine.targets(request.via.as_ref())?;
    let mut found = Vec::new();
    let mut unavailable = Vec::new();
    for name in unique(&request.names) {
        let backend = match &request.via {
            Some(via) => via.clone(),
            None => choose_source(engine, &backends, name, &mut unavailable)?,
        };
        let mut package = PkgRef::new(backend.clone(), name.as_str());
        package.version.clone_from(&request.version);
        package.settings = settings_for(manifest, &backend, &request.settings)?;
        found.push(package);
    }
    Ok((found, unavailable))
}

fn choose_source<H: Host>(
    engine: &Engine<H>,
    backends: &[BackendId],
    name: &str,
    unavailable: &mut Vec<Unavailable>,
) -> Result<BackendId> {
    let mut hits = BTreeMap::new();
    let mut not_asked = Vec::new();
    for (backend, answer) in engine.gather(backends, |backend| backend.search(name)) {
        match answer {
            Ok(found) => {
                hits.insert(backend, found);
            }
            Err(error) => {
                not_asked.push(format!("{backend}: {}", error.message()));
                let silent = Unavailable::new(&backend, &error);
                if !unavailable.contains(&silent) {
                    unavailable.push(silent);
                }
            }
        }
    }
    match plan::choose(name, &hits) {
        Ok(package) => Ok(package.backend),
        Err(ChooseError::Ambiguous(candidates)) => Err(ambiguous(name, &candidates)),
        Err(ChooseError::NotFound) => {
            let note = if not_asked.is_empty() {
                String::new()
            } else {
                format!(" (not asked: {})", not_asked.join("; "))
            };
            Err(missing(backends, name, &note))
        }
    }
}

/// The backend that holds each name: the one whose section or record names
/// it, else the one that reports it installed. Several are not guessed.
pub(super) fn removal_targets<H: Host>(
    engine: &Engine<H>,
    manifest: &Manifest,
    applied: &Applied,
    installed: &Installed,
    request: &RemoveRequest,
) -> Result<Vec<PkgRef>> {
    let backends = engine.targets(request.via.as_ref())?;
    let mut found = Vec::new();
    for name in unique(&request.names) {
        let named: Vec<PkgRef> = backends
            .iter()
            .filter_map(|backend| {
                manifest
                    .wanted(backend)
                    .into_iter()
                    .find(|package| package.name == *name)
                    .or_else(|| applied.get(backend, name))
            })
            .collect();
        let owners = if named.is_empty() {
            reported_installed(installed, &backends, name)
        } else {
            named
        };
        found.push(only_one(owners, &backends, name)?);
    }
    Ok(found)
}

fn reported_installed(installed: &Installed, backends: &[BackendId], name: &str) -> Vec<PkgRef> {
    installed
        .packages
        .iter()
        .filter(|info| info.name == name && backends.contains(&info.backend))
        .map(|info| PkgRef::new(info.backend.clone(), name))
        .collect()
}

fn only_one(mut owners: Vec<PkgRef>, backends: &[BackendId], name: &str) -> Result<PkgRef> {
    match owners.len() {
        0 => Err(missing(backends, name, "")),
        1 => Ok(owners.remove(0)),
        _ => Err(ambiguous(name, &owners)),
    }
}

/// The backends to update, by priority: those that hold the names, the one
/// of `--via`, or all.
pub(super) fn update_targets<H: Host>(
    engine: &Engine<H>,
    installed: &Installed,
    request: &UpdateRequest,
) -> Result<Vec<BackendId>> {
    let backends = engine.targets(request.via.as_ref())?;
    if request.names.is_empty() {
        return Ok(backends);
    }
    let mut chosen: Vec<BackendId> = Vec::new();
    for name in unique(&request.names) {
        let owners = reported_installed(installed, &backends, name);
        let owner = only_one(owners, &backends, name)?;
        if !chosen.contains(&owner.backend) {
            chosen.push(owner.backend);
        }
    }
    chosen.sort_by(|left, right| left.priority().cmp(&right.priority()));
    Ok(chosen)
}
