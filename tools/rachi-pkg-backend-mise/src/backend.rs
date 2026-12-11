//! `PkgBackend` over `mise`.
//!
//! The global configuration is the manifest of the user: `mise use --global`
//! writes it and installs, removing is two commands because `use --remove`
//! leaves the files (experiment E3). Every changing command is followed by a
//! look at `mise ls`: an exit code of 0 is not success until the lists show
//! the change, and a failure says what the lists show had changed.

use std::collections::BTreeSet;

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};
use rachi_host::{Host, HostError, Output, Watch};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{BackendId, Phase, PkgInfo, PkgRef, PkgUpdate, Progress};

use crate::failure::{self, with_left_behind};
use crate::listing::{self, Entry, Tools};
use crate::progress::JobWatch;
use crate::spec::Spec;
use crate::{backend_id, command};

/// What the two lists say at one moment.
struct Snapshot {
    global: Tools,
    installed: Tools,
}

impl Snapshot {
    /// The facts, as words, to compare two moments.
    fn facts(&self) -> BTreeSet<String> {
        let mut facts = BTreeSet::new();
        for (tool, entries) in &self.global {
            for entry in entries {
                let request = entry
                    .requested_version
                    .as_deref()
                    .or(entry.version.as_deref());
                facts.insert(format!(
                    "{tool} is requested as {}",
                    request.unwrap_or("any version")
                ));
            }
        }
        for (tool, entries) in &self.installed {
            for entry in entries.iter().filter(|entry| entry.installed) {
                let version = entry.version.as_deref().unwrap_or("?");
                facts.insert(format!("{tool}@{version} is on the disk"));
            }
        }
        facts
    }

    fn holds(&self, spec: &Spec) -> bool {
        self.global.get(&spec.tool).is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.installed
                    && spec.version.as_ref().is_none_or(|wanted| {
                        entry.requested_version.as_ref() == Some(wanted)
                            || entry.version.as_ref() == Some(wanted)
                    })
            })
        })
    }

    fn configured(&self, tool: &str) -> bool {
        self.global.contains_key(tool)
    }
}

/// Why a changing command did not end well.
enum Stopped {
    Cancelled,
    Failed(Output),
    Unrunnable(HostError),
}

pub struct MiseBackend<H: Host> {
    host: H,
}

impl<H: Host> MiseBackend<H> {
    /// Refuses when run as root: the configuration is the user's.
    pub fn new(host: H) -> Result<Self> {
        if host.effective_uid() == 0 {
            return Err(AgentError::invalid_input(
                "the mise backend works on the configuration of a user and refuses to run as \
                 root; start it as the user",
            ));
        }
        Ok(Self { host })
    }

    fn failed(reason: &str, changed: bool) -> AgentError {
        errors::failed(&backend_id(), reason, changed)
    }

    fn unrunnable(error: &HostError) -> String {
        format!("{}: {}", error.operation(), error.cause())
    }

    /// Runs a command that does not change anything.
    fn ask(&mut self, line: &[String]) -> Result<Output> {
        let words: Vec<&str> = line.iter().map(String::as_str).collect();
        self.host
            .query(&words)
            .map_err(|error| Self::failed(&Self::unrunnable(&error), false))
    }

    fn read(&mut self, line: &[String], requested: &[&str]) -> Result<String> {
        let output = self.ask(line)?;
        if output.success() {
            Ok(output.stdout_text())
        } else {
            Err(failure::error_of(&output, requested, ""))
        }
    }

    fn snapshot(&mut self) -> Result<Snapshot> {
        let global = listing::parse_tools(&self.read(&command::list_global(), &[])?)?;
        let installed = listing::parse_tools(&self.read(&command::list_installed(), &[])?)?;
        Ok(Snapshot { global, installed })
    }

    /// What changed in the lists since `before`, in words; empty for nothing.
    fn left_behind(&mut self, before: &Snapshot) -> String {
        let after = match self.snapshot() {
            Ok(after) => after,
            Err(error) => {
                return format!(
                    "the lists could not be read afterwards: {}",
                    error.message()
                );
            }
        };
        let (old, new) = (before.facts(), after.facts());
        let now: Vec<&String> = new.difference(&old).collect();
        let gone: Vec<&String> = old.difference(&new).collect();
        let mut what = Vec::new();
        if !now.is_empty() {
            what.push(format!("now {}", join(&now)));
        }
        if !gone.is_empty() {
            what.push(format!("no longer {}", join(&gone)));
        }
        what.join("; ")
    }

    /// Runs one changing command watched; on any failure and on a stop says
    /// what the lists show had changed since `before`.
    fn change(
        &mut self,
        line: &[String],
        job: &mut Job<'_>,
        watch: (Phase, u64),
        before: &Snapshot,
        requested: &[&str],
    ) -> Result<()> {
        let stopped = if job.is_cancelled() {
            Stopped::Cancelled
        } else {
            let words: Vec<&str> = line.iter().map(String::as_str).collect();
            let mut watching = JobWatch::new(job, watch.0, watch.1);
            match self.host.follow(&words, &mut watching) {
                Ok(_) if watching.cancelled() => Stopped::Cancelled,
                Ok(output) if output.success() => return Ok(()),
                Ok(output) => Stopped::Failed(output),
                Err(error) => Stopped::Unrunnable(error),
            }
        };
        let left = self.left_behind(before);
        Err(match stopped {
            Stopped::Cancelled => {
                Self::failed(&with_left_behind("cancelled", &left), !left.is_empty())
            }
            Stopped::Failed(output) => failure::error_of(&output, requested, &left),
            Stopped::Unrunnable(error) => Self::failed(
                &with_left_behind(&Self::unrunnable(&error), &left),
                !left.is_empty(),
            ),
        })
    }

    /// The tool said yes; the lists have to agree.
    fn confirm(
        &mut self,
        before: &Snapshot,
        disagreement: impl Fn(&Snapshot) -> Option<String>,
    ) -> Result<()> {
        let after = self.snapshot()?;
        let Some(disagreement) = disagreement(&after) else {
            return Ok(());
        };
        let left = self.left_behind(before);
        Err(Self::failed(
            &with_left_behind(&format!("mise exited with 0, but {disagreement}"), &left),
            !left.is_empty(),
        ))
    }

    /// Removes the versions a change of version left on the disk, unless a
    /// configuration other than the global one still requests them.
    fn prune_replaced(
        &mut self,
        specs: &[Spec],
        before: &Snapshot,
        job: &mut Job<'_>,
    ) -> Result<()> {
        let after = self.snapshot()?;
        let mut replaced = Vec::new();
        for spec in specs.iter().filter(|spec| spec.version.is_some()) {
            let kept: BTreeSet<&str> = after
                .global
                .get(&spec.tool)
                .into_iter()
                .flatten()
                .filter_map(|entry| entry.version.as_deref())
                .collect();
            for entry in before.global.get(&spec.tool).into_iter().flatten() {
                let (Some(old), true) = (entry.version.as_deref(), entry.installed) else {
                    continue;
                };
                if !kept.contains(old) {
                    let path = entry.source.as_ref().and_then(|source| source.path.clone());
                    replaced.push((spec.tool.as_str(), old, path));
                }
            }
        }
        if replaced.is_empty() {
            return Ok(());
        }
        let requests = listing::parse_tools(&self.read(&command::list_requests(), &[])?)?;
        for (tool, old, global_path) in replaced {
            if !requested_elsewhere(&requests, tool, old, global_path.as_deref()) {
                let line = command::uninstall_version(tool, old);
                self.change(&line, job, (Phase::Remove, 1), before, &[])?;
            }
        }
        Ok(())
    }
}

fn join(facts: &[&String]) -> String {
    facts
        .iter()
        .map(|fact| fact.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn requested_elsewhere(
    requests: &Tools,
    tool: &str,
    version: &str,
    global_path: Option<&str>,
) -> bool {
    requests
        .get(tool)
        .into_iter()
        .flatten()
        .any(|entry: &Entry| {
            entry.version.as_deref() == Some(version)
                && entry.requested_version.is_some()
                && entry
                    .source
                    .as_ref()
                    .and_then(|source| source.path.as_deref())
                    != global_path
        })
}

fn specs_of(packages: &[PkgRef]) -> Result<Vec<Spec>> {
    packages.iter().map(Spec::from_package).collect()
}

impl<H: Host> PkgBackend for MiseBackend<H> {
    fn id(&self) -> BackendId {
        backend_id()
    }

    /// `mise` has no catalogue to search without a network and the backend
    /// `http` has none at all.
    fn caps(&self) -> CapSet {
        CapSet::of(&[])
    }

    fn search(&mut self, _query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        Ok(Vec::new())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        let spec = Spec::from_package(package)?;
        let global = listing::parse_tools(&self.read(&command::list_global(), &[])?)?;
        if let Some(entry) = global.get(&spec.tool).and_then(|entries| entries.first()) {
            return Ok(info_of(&spec.tool, entry));
        }
        let remote = self.read(&command::list_remote(&spec.tool), &[&spec.tool])?;
        Ok(PkgInfo {
            backend: backend_id(),
            name: spec.tool,
            version: listing::newest_remote(&remote),
            requested: None,
            description: None,
            origin: None,
            size: None,
            installed: false,
        })
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let specs = specs_of(packages)?;
        let before = self.snapshot()?;
        let missing: Vec<Spec> = specs
            .iter()
            .filter(|spec| !before.holds(spec))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let tools: Vec<&str> = missing.iter().map(|spec| spec.tool.as_str()).collect();
        if job.dry_run() {
            let output = self.ask(&command::use_global_dry_run(&missing))?;
            return match output.success() {
                true => Ok(()),
                false => Err(failure::error_of(&output, &tools, "")),
            };
        }
        job.report(Progress::of(Phase::Resolve));
        let total = missing.len() as u64;
        self.change(
            &command::use_global(&missing),
            job,
            (Phase::Install, total),
            &before,
            &tools,
        )?;
        self.confirm(&before, |after| {
            let absent = specs.iter().find(|spec| !after.holds(spec))?;
            Some(format!("{} is not installed as requested", absent.tool))
        })?;
        self.prune_replaced(&specs, &before, job)
    }

    /// Takes the tool out of the global configuration and off the disk only
    /// the versions that configuration held and no other visible
    /// configuration requests. A tool the global configuration does not hold
    /// is not this backend's.
    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let specs = specs_of(packages)?;
        let before = self.snapshot()?;
        let present: Vec<&Spec> = specs
            .iter()
            .filter(|spec| before.configured(&spec.tool))
            .collect();
        if job.dry_run() || present.is_empty() {
            return Ok(());
        }
        let total = present.len() as u64;
        for (index, spec) in present.iter().enumerate() {
            job.report(
                Progress::of(Phase::Remove)
                    .package(&spec.tool)
                    .counted(index as u64, total),
            );
            self.change(
                &command::unuse(&spec.tool),
                job,
                (Phase::Remove, total),
                &before,
                &[],
            )?;
            let held = before.global.get(&spec.tool).into_iter().flatten();
            let versions: Vec<(&str, Option<&str>)> = held
                .filter(|entry| entry.installed)
                .filter_map(|entry| {
                    let path = entry
                        .source
                        .as_ref()
                        .and_then(|source| source.path.as_deref());
                    Some((entry.version.as_deref()?, path))
                })
                .collect();
            if versions.is_empty() {
                continue;
            }
            let requests = listing::parse_tools(&self.read(&command::list_requests(), &[])?)?;
            for (version, global_path) in versions {
                if requested_elsewhere(&requests, &spec.tool, version, global_path) {
                    continue;
                }
                let line = command::uninstall_version(&spec.tool, version);
                self.change(&line, job, (Phase::Remove, total), &before, &[])?;
            }
        }
        self.confirm(&before, |after| {
            let left = present.iter().find(|spec| after.configured(&spec.tool))?;
            Some(format!(
                "{} is still in the global configuration",
                left.tool
            ))
        })
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        let pending = self.list_updates()?;
        if pending.is_empty() || job.dry_run() {
            return Ok(());
        }
        let before = self.snapshot()?;
        let tools: Vec<String> = pending.iter().map(|update| update.name.clone()).collect();
        job.report(Progress::of(Phase::Resolve));
        let total = tools.len() as u64;
        self.change(
            &command::upgrade(&tools),
            job,
            (Phase::Install, total),
            &before,
            &[],
        )?;
        if let Some(first) = self.list_updates()?.first() {
            let left = self.left_behind(&before);
            return Err(Self::failed(
                &with_left_behind(
                    &format!(
                        "mise exited with 0, but {} still has a newer version",
                        first.name
                    ),
                    &left,
                ),
                !left.is_empty(),
            ));
        }
        Ok(())
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        let global = listing::parse_tools(&self.read(&command::list_global(), &[])?)?;
        Ok(global
            .iter()
            .flat_map(|(tool, entries)| entries.iter().map(move |entry| (tool, entry)))
            .filter(|(_, entry)| entry.installed)
            .map(|(tool, entry)| info_of(tool, entry))
            .collect())
    }

    /// What `mise outdated` says about the tools of the global
    /// configuration. A tool of the backend `http` is never outdated.
    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        let global = listing::parse_tools(&self.read(&command::list_global(), &[])?)?;
        let outdated = listing::parse_outdated(&self.read(&command::outdated(), &[])?)?;
        Ok(outdated
            .into_iter()
            .filter(|(tool, _)| global.contains_key(tool))
            .filter_map(|(tool, newer)| {
                let current = newer.current.filter(|current| *current != newer.latest)?;
                Some(PkgUpdate {
                    backend: backend_id(),
                    name: tool,
                    from: current,
                    to: newer.latest,
                })
            })
            .collect())
    }
}

fn info_of(tool: &str, entry: &Entry) -> PkgInfo {
    PkgInfo {
        backend: backend_id(),
        name: tool.to_owned(),
        version: entry.version.clone(),
        requested: entry.requested_version.clone(),
        description: None,
        origin: None,
        size: None,
        installed: entry.installed,
    }
}
